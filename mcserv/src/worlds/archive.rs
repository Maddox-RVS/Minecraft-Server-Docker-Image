//! Packs and unpacks zip files, and copies folders. Compression is spread over half the processor's
//! cores at low priority, so the game keeps the rest.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::server::staging_dir;

/// Set when the container is stopping, so long jobs end early.
pub static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Always left free, as a full disk can damage the world that's being played.
pub const RESERVED_SPACE: u64 = 512 * 1024 * 1024;
/// Files above this are compressed straight into the archive instead of in memory first.
const IN_MEMORY_LIMIT: u64 = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = 1_000_000;
/// Changes all the time, belongs to a running server, or is litter from other computers.
const SKIPPED: [&str; 4] = ["session.lock", ".DS_Store", "Thumbs.db", "__MACOSX"];

fn check_cancelled() -> io::Result<()> {
    if CANCELLED.load(Ordering::Relaxed) {
        return Err(io::Error::other("the container is stopping"));
    }
    Ok(())
}

/// Creates an empty folder for unfinished work.
pub fn new_staging(purpose: &str) -> Result<PathBuf> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let number = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = staging_dir()?.join(format!("{purpose}-{}-{number}", std::process::id()));
    fs::create_dir_all(&path).with_context(|| format!("could not create {}", path.display()))?;
    Ok(path)
}

pub fn free_space(path: &Path) -> Result<u64> {
    let disk = rustix::fs::statvfs(path).with_context(|| format!("could not check the disk of {}", path.display()))?;
    Ok(disk.f_bavail * disk.f_frsize)
}

pub fn ensure_space(path: &Path, needed: u64) -> Result<()> {
    let free = free_space(path)?;
    ensure!(
        needed.saturating_add(RESERVED_SPACE) <= free,
        "not enough disk space: this needs {}, but only {} is free",
        size_text(needed.saturating_add(RESERVED_SPACE)),
        size_text(free)
    );
    Ok(())
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

pub struct Entry {
    path: PathBuf,
    name: String,
    size: u64,
    is_dir: bool,
}

/// Lists a folder's contents as they'd be named in an archive. Links are left out.
fn entries(root: &Path, prefix: &str) -> Result<Vec<Entry>> {
    let mut found = vec![Entry { path: root.into(), name: prefix.into(), size: 0, is_dir: true }];
    let mut index = 0;
    while index < found.len() {
        if found[index].is_dir {
            let (path, name) = (found[index].path.clone(), found[index].name.clone());
            let listing = match fs::read_dir(&path) {
                // Deleted by the server in the meantime
                Err(error) if index > 0 && error.kind() == io::ErrorKind::NotFound => {
                    index += 1;
                    continue;
                }
                listing => listing.with_context(|| format!("could not read {}", path.display()))?,
            };
            for entry in listing {
                let entry = entry?;
                let Ok(file_name) = entry.file_name().into_string() else { continue };
                let Ok(metadata) = entry.metadata() else { continue }; // deleted in the meantime
                if SKIPPED.contains(&file_name.as_str()) || !(metadata.is_dir() || metadata.is_file()) {
                    continue;
                }
                found.push(Entry {
                    path: entry.path(),
                    name: format!("{name}/{file_name}"),
                    size: if metadata.is_file() { metadata.len() } else { 0 },
                    is_dir: metadata.is_dir(),
                });
            }
        }
        index += 1;
    }
    Ok(found)
}

pub fn folder_size(path: &Path) -> u64 {
    entries(path, "").map(|entries| entries.iter().map(|entry| entry.size).sum()).unwrap_or(0)
}

/// When anything in a folder was last written to.
pub fn last_change(folder: &Path) -> Option<SystemTime> {
    let files = entries(folder, "").ok()?;
    files.iter().filter_map(|entry| fs::metadata(&entry.path).ok()?.modified().ok()).max()
}

/// Copies a folder that a running server may still write to. Whatever changed in the meantime is
/// copied again, as a file that's written during its copy ends up as a mix of old and new.
pub fn copy_folder(from: &Path, to: &Path, mut progress: impl FnMut(u64)) -> Result<()> {
    const MAX_PASSES: usize = 10;
    let mut copied: HashMap<PathBuf, (SystemTime, u64)> = HashMap::new();
    for pass in 0..MAX_PASSES {
        let (mut changed, mut torn) = (false, false);
        for entry in entries(from, "")? {
            check_cancelled()?;
            let target = to.join(entry.name.trim_start_matches('/'));
            if entry.is_dir {
                fs::create_dir_all(&target)?;
                continue;
            }
            let state = || fs::metadata(&entry.path).and_then(|metadata| Ok((metadata.modified()?, metadata.len())));
            let copy = state().and_then(|before| {
                if copied.get(&entry.path) == Some(&before) {
                    return Ok(None);
                }
                let size = fs::copy(&entry.path, &target)?;
                Ok(Some((before, size, state()? != before)))
            });
            match copy {
                Ok(None) => {}
                Ok(Some((before, size, during))) => {
                    copied.insert(entry.path, before);
                    changed = true;
                    torn |= during;
                    if pass == 0 {
                        progress(size);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).with_context(|| format!("could not copy {}", entry.name)),
            }
        }
        // Someone exploring keeps changing files, so in the end it's enough that each one is whole
        if !changed || !torn && pass + 1 >= MAX_PASSES {
            return Ok(());
        }
        if pass > 0 {
            thread::sleep(Duration::from_millis(250));
        }
    }
    bail!("the files kept changing while they were copied, try again in a moment")
}

pub fn worker_count() -> usize {
    (thread::available_parallelism().map_or(1, usize::from) / 2).max(1)
}

/// Lets everything else on the machine go first.
fn lower_priority() {
    rustix::process::setpriority_process(Some(rustix::thread::gettid()), 19).ok();
}

/// World files are compressed already, so squeezing harder costs a lot and saves next to nothing.
fn options(size: u64) -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1))
        .large_file(size >= u64::from(u32::MAX) / 2)
}

/// Packs folders into a zip, each under its own name. The file only appears once it's complete.
/// `rename` can put files somewhere else in it, or leave them out.
pub fn pack(
    folders: &[(PathBuf, String)],
    target: &Path,
    rename: impl Fn(&str) -> Option<String>,
    progress: impl FnMut(u64, u64),
) -> Result<()> {
    let mut part = target.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = pack_into(folders, &part, rename, progress)
        .and_then(|()| fs::rename(&part, target).context("could not finish the zip file"));
    if result.is_err() {
        fs::remove_file(&part).ok();
    }
    result
}

fn pack_into(
    folders: &[(PathBuf, String)],
    part: &Path,
    rename: impl Fn(&str) -> Option<String>,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    fs::remove_file(part).ok();
    let file = File::options().write(true).create_new(true).open(part).context("could not create the zip file")?;
    let mut entries_found = vec![];
    for (folder, name) in folders {
        let found = entries(folder, name)?.into_iter();
        entries_found.extend(found.filter_map(|entry| Some(Entry { name: rename(&entry.name)?, ..entry })));
    }
    let total: u64 = entries_found.iter().map(|entry| entry.size).sum();
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let (directories, files): (Vec<Entry>, Vec<Entry>) = entries_found.into_iter().partition(|entry| entry.is_dir);
    for directory in &directories {
        zip.add_directory(directory.name.as_str(), SimpleFileOptions::default())?;
    }
    let (large, small): (Vec<Entry>, Vec<Entry>) = files.into_iter().partition(|entry| entry.size > IN_MEMORY_LIMIT);

    let workers = worker_count();
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let mut done = 0;
    thread::scope(|scope| -> Result<()> {
        // Little waits in memory at once, as Minecraft needs most of what the container can use
        let (sender, results) = sync_channel::<Result<(Vec<u8>, u64)>>(2);
        for _ in 0..workers {
            let (sender, next, small, failed) = (sender.clone(), &next, &small, &failed);
            scope.spawn(move || {
                lower_priority();
                while let Some(entry) = small.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if failed.load(Ordering::Relaxed) || sender.send(compressed(entry)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(sender);
        let mut collect = || -> Result<()> {
            for result in &results {
                check_cancelled()?;
                let (bytes, size) = result?;
                let mut single = ZipArchive::new(Cursor::new(bytes))?;
                zip.raw_copy_file(single.by_index_raw(0)?)?;
                done += size;
                progress(done, total);
            }
            Ok(())
        };
        let result = collect();
        if result.is_err() {
            failed.store(true, Ordering::Relaxed);
            for _ in &results {} // lets workers that are waiting to hand something over finish
        }
        result
    })?;

    let mut buffer = vec![0; 256 * 1024];
    for entry in &large {
        zip.start_file(entry.name.as_str(), options(entry.size))?;
        let mut file = File::open(&entry.path)?;
        loop {
            check_cancelled()?;
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            zip.write_all(&buffer[..count])?;
            done += count as u64;
            progress(done, total);
        }
    }
    let file = zip.finish()?.into_inner().map_err(|error| error.into_error())?;
    file.sync_all()?;
    Ok(())
}

/// Compresses one file into a little archive of its own, which can be copied over as it is.
fn compressed(entry: &Entry) -> Result<(Vec<u8>, u64)> {
    check_cancelled()?;
    let mut file = File::open(&entry.path).with_context(|| format!("could not read {}", entry.name))?;
    let mut zip = ZipWriter::new(Cursor::new(vec![]));
    zip.start_file(entry.name.as_str(), options(entry.size))?;
    let size = io::copy(&mut file, &mut zip)?;
    Ok((zip.finish()?.into_inner(), size))
}

/// Unpacks an archive nobody vouches for: nothing can end up outside the target folder, links are
/// refused, and it can't grow beyond the size it claims or the space there is.
pub fn unpack(source: &Path, target: &Path, mut progress: impl FnMut(u64, u64)) -> Result<()> {
    let file = File::open(source).with_context(|| format!("could not open {}", source.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file)).context("the zip file is damaged or incomplete")?;
    ensure!(archive.len() <= MAX_ENTRIES, "the zip file has too many files in it");
    let mut total: u64 = 0;
    for index in 0..archive.len() {
        total = total.saturating_add(archive.by_index_raw(index)?.size());
    }
    ensure_space(target, total)?;

    let mut done = 0;
    let mut buffer = vec![0; 256 * 1024];
    for index in 0..archive.len() {
        check_cancelled()?;
        let entry = archive.by_index_raw(index)?;
        ensure!(!entry.encrypted(), "the zip file is password protected");
        ensure!(!entry.is_symlink(), "the zip file contains links, which aren't allowed");
        let name = entry.name().context("a file in the zip has an unreadable name")?.into_owned();
        let is_dir = entry.is_dir() || name.ends_with('\\');
        drop(entry);
        let relative = safe_path(&name)?;
        if relative.components().any(|part| SKIPPED.iter().any(|skipped| part.as_os_str() == *skipped)) {
            continue;
        }
        let path = target.join(relative);
        if is_dir {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut entry = archive.by_index(index).with_context(|| format!("could not unpack {name}"))?;
        let mut file =
            File::options().write(true).create_new(true).open(&path).with_context(|| format!("could not unpack {name}"))?;
        loop {
            check_cancelled()?;
            let count = entry.read(&mut buffer).with_context(|| format!("{name} is damaged"))?;
            if count == 0 {
                break;
            }
            done += count as u64;
            ensure!(done <= total, "the zip file is bigger than it says it is");
            file.write_all(&buffer[..count])?;
            progress(done, total);
        }
    }
    Ok(())
}

fn safe_path(name: &str) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    if name.starts_with(['/', '\\']) || name.contains('\0') {
        bail!("the zip file has an unsafe path in it: {name}");
    }
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => bail!("the zip file has an unsafe path in it: {name}"),
            _ if part.contains(':') => bail!("the zip file has an unsafe path in it: {name}"),
            _ => path.push(part),
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcserv-archive-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn zip_with(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, content) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn copies_of_changing_folders_are_whole() {
        let dir = dir("changing");
        let (from, to) = (dir.join("from"), dir.join("to"));
        fs::create_dir_all(&from).unwrap();
        let write = |index: usize, value: u8| fs::write(from.join(format!("{index}")), vec![value; 400_000]).unwrap();
        (0..20).for_each(|index| write(index, 0));
        let copier = thread::spawn({
            let (from, to) = (from.clone(), to.clone());
            move || copy_folder(&from, &to, |_| {})
        });
        // Including files that are new since the copy started
        for value in 1..=60 {
            write(usize::from(value) % 30, value);
            thread::sleep(Duration::from_millis(2));
        }
        copier.join().unwrap().unwrap();
        for file in fs::read_dir(&to).unwrap() {
            let content = fs::read(file.unwrap().path()).unwrap();
            assert!(content.len() == 400_000 && content.iter().all(|value| *value == content[0]));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_survive_packing_and_unpacking() {
        let dir = dir("roundtrip");
        let world = dir.join("castle");
        fs::create_dir_all(world.join("region")).unwrap();
        fs::create_dir_all(world.join("empty")).unwrap();
        for index in 0..100u32 {
            fs::write(world.join(format!("region/r.{index}.mca")), index.to_le_bytes().repeat(500)).unwrap();
        }
        fs::write(world.join("big.dat"), vec![7; IN_MEMORY_LIMIT as usize + 10]).unwrap();
        fs::write(world.join("session.lock"), "x").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", world.join("link")).unwrap();

        let (zip, out) = (dir.join("a.zip"), dir.join("out"));
        fs::create_dir(&out).unwrap();
        let mut last = (0, 0);
        pack(&[(world, "castle".into())], &zip, |name| Some(name.into()), |done, total| last = (done, total)).unwrap();
        assert_eq!(last.0, last.1);
        assert!(!dir.join("a.zip.part").exists());
        unpack(&zip, &out, |_, _| {}).unwrap();
        for index in 0..100u32 {
            let content = fs::read(out.join(format!("castle/region/r.{index}.mca"))).unwrap();
            assert_eq!(content, index.to_le_bytes().repeat(500));
        }
        assert_eq!(fs::metadata(out.join("castle/big.dat")).unwrap().len(), IN_MEMORY_LIMIT + 10);
        assert!(out.join("castle/empty").is_dir());
        assert!(!out.join("castle/session.lock").exists() && !out.join("castle/link").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unsafe_archives_are_refused() {
        let dir = dir("unsafe");
        for name in ["../escape", "/etc/x", "a/../../b", "..\\escape", "C:\\x", "a/.."] {
            let zip = dir.join("bad.zip");
            zip_with(&zip, &[(name, b"x")]);
            let out = dir.join("out");
            fs::create_dir_all(&out).unwrap();
            assert!(unpack(&zip, &out, |_, _| {}).is_err(), "{name}");
            fs::remove_dir_all(&out).unwrap();
        }
        assert!(!dir.join("escape").exists());

        let zip = dir.join("link.zip");
        let mut writer = ZipWriter::new(File::create(&zip).unwrap());
        writer.add_symlink("link", "/etc/passwd", SimpleFileOptions::default()).unwrap();
        writer.finish().unwrap();
        assert!(unpack(&zip, &dir, |_, _| {}).is_err());
        fs::write(dir.join("half.zip"), &fs::read(&zip).unwrap()[..20]).unwrap();
        assert!(unpack(&dir.join("half.zip"), &dir, |_, _| {}).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_paths_become_folders() {
        assert_eq!(safe_path("world\\region\\r.mca").unwrap(), Path::new("world/region/r.mca"));
    }
}
