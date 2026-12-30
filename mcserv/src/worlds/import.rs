//! Checking uploaded worlds before they are imported.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use super::archive;
use crate::server::level::{self, Level};

/// The maximum depth at which worlds and region files are searched for.
const MAX_DEPTH: usize = 5;

/// The locations of a world's folders before they are moved into place.
#[derive(Debug, PartialEq)]
pub struct Layout {
    /// The folder with the world's `level.dat`.
    pub main: PathBuf,
    /// The separate folder of the Nether, if there is one.
    pub nether: Option<PathBuf>,
    /// The separate folder of the End, if there is one.
    pub end: Option<PathBuf>,
}

impl Layout {
    /// Returns the folders, each with the suffix that follows the world's name.
    pub fn folders(&self) -> impl Iterator<Item = (&Path, &'static str)> {
        [(Some(&self.main), ""), (self.nether.as_ref(), "_nether"), (self.end.as_ref(), "_the_end")]
            .into_iter()
            .filter_map(|(folder, suffix)| Some((folder?.as_path(), suffix)))
    }
}

/// A world that passed the check.
#[derive(Debug)]
pub struct Checked {
    /// The holding folder, which contains everything else.
    pub staging: PathBuf,
    /// Where the world's folders are.
    pub layout: Layout,
    /// What the world's `level.dat` says.
    pub level: Level,
    /// The name of the world's folder.
    pub name: String,
    /// Whether the world contains any terrain.
    pub has_chunks: bool,
}

/// Copies or unpacks an upload into a holding folder, and examines what is inside.
///
/// The holding folder is removed if the check fails.
///
/// # Errors
///
/// Returns an error if the upload cannot be read or copied, or does not contain exactly one Java
/// Edition world.
pub fn check(upload: &Path, progress: impl FnMut(u64, u64)) -> Result<Checked> {
    let staging = archive::new_staging("import")?;
    let result = check_in(upload, &staging, progress);
    if result.is_err() {
        fs::remove_dir_all(&staging).ok();
    }
    result
}

/// Fills the holding folder for [`check`] and examines its contents.
///
/// # Errors
///
/// Returns an error in the same cases as [`check`].
fn check_in(upload: &Path, staging: &Path, mut progress: impl FnMut(u64, u64)) -> Result<Checked> {
    let metadata = fs::symlink_metadata(upload).context("the upload is gone")?;
    let upload_name = upload.file_name().and_then(|name| name.to_str()).context("the upload has an unreadable name")?;
    // The folder gives the world its name if level.dat is at the top level of the upload
    let root = staging.join(folder_name(upload_name));
    fs::create_dir_all(&root)?;
    if metadata.is_dir() {
        let total = archive::folder_size(upload);
        archive::ensure_space(staging, total)?;
        let mut done = 0;
        archive::copy_folder(upload, &root, |size| {
            done += size;
            progress(done, total);
        })?;
    } else if metadata.is_file() {
        let is_zip = upload_name.to_lowercase().ends_with(".zip");
        if upload_name.to_lowercase().ends_with(".mcworld") {
            bail!("this is a Bedrock Edition world, only Java Edition worlds work here");
        }
        ensure!(is_zip, "a world has to be a .zip file or a folder");
        archive::unpack(upload, &root, progress)?;
    } else {
        bail!("the upload is a link, not a file or folder");
    }

    let layout = find_layout(&root)?;
    let level = level::read(&layout.main)?;
    let name = layout.main.file_name().and_then(|name| name.to_str()).unwrap_or("world").to_string();
    let has_chunks = contains_chunks(&layout.main, 0);
    Ok(Checked { staging: staging.into(), layout, level, name, has_chunks })
}

/// Returns the name of the folder for an upload: its own name without `.zip`.
fn folder_name(upload: &str) -> &str {
    let name = if upload.to_lowercase().ends_with(".zip") { &upload[..upload.len() - 4] } else { upload };
    if name.trim_matches('.').is_empty() { "world" } else { name }
}

/// Finds the only world in a folder, at any depth up to [`MAX_DEPTH`].
///
/// # Errors
///
/// Returns an error if there is no world, more than one world, or a Bedrock Edition world.
pub fn find_layout(root: &Path) -> Result<Layout> {
    let mut found = vec![];
    find_levels(root, 0, &mut found)?;
    let sibling = |main: &Path, suffix: &str| {
        let path = main.with_file_name(format!("{}{suffix}", main.file_name()?.to_str()?));
        (main != root && path.is_dir()).then_some(path)
    };
    let is_part = |path: &PathBuf| {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
        ["_nether", "_the_end"].iter().any(|suffix| {
            name.strip_suffix(suffix).is_some_and(|base| found.contains(&path.with_file_name(base)))
        })
    };
    let mut worlds: Vec<&PathBuf> = found.iter().filter(|path| !is_part(path)).collect();
    match (worlds.pop(), worlds.len()) {
        (Some(main), 0) => {
            Ok(Layout { main: main.clone(), nether: sibling(main, "_nether"), end: sibling(main, "_the_end") })
        }
        (Some(_), others) => bail!("there are {} worlds in here, upload them one at a time", others + 1),
        (None, _) => bail!("there is no level.dat in here, so it isn't a Minecraft world"),
    }
}

/// Collects the folders that contain a `level.dat`, without looking inside them any further.
///
/// # Errors
///
/// Returns an error if a folder cannot be read or contains a Bedrock Edition world.
fn find_levels(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) -> Result<()> {
    if dir.join("level.dat").is_file() {
        ensure!(
            !dir.join("db").is_dir() && !dir.join("levelname.txt").is_file(),
            "this is a Bedrock Edition world, only Java Edition worlds work here"
        );
        found.push(dir.into());
        return Ok(());
    }
    if depth < MAX_DEPTH {
        for entry in fs::read_dir(dir)?.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                find_levels(&entry.path(), depth + 1, found)?;
            }
        }
    }
    Ok(())
}

/// Returns whether a folder contains region files, in a `region` folder at any depth up to
/// [`MAX_DEPTH`].
fn contains_chunks(dir: &Path, depth: usize) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return depth < MAX_DEPTH && contains_chunks(&path, depth + 1);
        }
        dir.ends_with("region") && path.extension().is_some_and(|extension| extension == "mca" || extension == "mcr")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcserv-import-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn world(path: &Path) {
        fs::create_dir_all(path.join("region")).unwrap();
        fs::write(path.join("level.dat"), level::sample(Some("1.21.11"), false)).unwrap();
        fs::write(path.join("region/r.0.0.mca"), "x").unwrap();
    }

    #[test]
    fn finds_the_world_wherever_it_is() {
        for path in ["", "Castle", "saves/Castle"] {
            let root = dir("find").join("root");
            world(&root.join(path));
            let layout = find_layout(&root).unwrap();
            assert_eq!(layout.main, root.join(path));
            assert!(contains_chunks(&layout.main, 0) && layout.nether.is_none());
        }
    }

    #[test]
    fn paper_dimensions_belong_to_their_world() {
        let root = dir("parts");
        ["Castle", "Castle_nether", "Castle_the_end"].iter().for_each(|name| world(&root.join(name)));
        let layout = find_layout(&root).unwrap();
        assert_eq!(layout.main, root.join("Castle"));
        assert_eq!(layout.folders().count(), 3);
        world(&root.join("Other"));
        assert!(find_layout(&root).unwrap_err().to_string().contains("2 worlds"));
    }

    #[test]
    fn other_things_are_refused() {
        let root = dir("other");
        assert!(find_layout(&root).unwrap_err().to_string().contains("level.dat"));
        world(&root.join("Bedrock"));
        fs::create_dir(root.join("Bedrock/db")).unwrap();
        assert!(find_layout(&root).unwrap_err().to_string().contains("Bedrock"));
    }

    #[test]
    fn worlds_are_named_after_the_upload() {
        assert_eq!(folder_name("Castle.ZIP"), "Castle");
        assert_eq!(folder_name("My.World"), "My.World");
        assert_eq!(folder_name("...zip"), "world");
    }
}
