//! The resource pack that players download when they join.
//!
//! Minecraft only sends players a link to a pack, so mcserv offers the file over HTTP itself. The
//! file is named after its checksum, which gives every pack a new link that no player has cached.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};
use zip::ZipArchive;

use super::state_dir;
use crate::worlds::archive;

/// The port inside the container on which packs are offered.
const PORT: u16 = 25566;
/// The largest pack that Minecraft downloads, in bytes.
pub const MAX_SIZE: u64 = 250 * 1024 * 1024;
/// The maximum number of downloads at the same time.
const MAX_DOWNLOADS: usize = 64;
/// The maximum size of a request in bytes.
const MAX_REQUEST: usize = 8 * 1024;
/// How long a client can take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// What a pack is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackKind {
    /// A resource pack, which changes how the game looks for players.
    Resource,
    /// A data pack, which changes a world.
    Data,
}

impl std::fmt::Display for PackKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(if *self == PackKind::Data { "data pack" } else { "resource pack" })
    }
}

/// The link to a pack that mcserv offers.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// The name or IP address under which players reach this machine.
    pub address: String,
    /// The port on the host.
    pub port: String,
    /// The SHA-1 checksum of the pack, as 40 lowercase hexadecimal digits.
    pub checksum: String,
}

impl Link {
    /// Splits a link, or returns `None` if it does not lead to a pack that mcserv offers.
    pub fn parse(url: &str) -> Option<Self> {
        let (host, file) = url.strip_prefix("http://")?.split_once('/')?;
        let (address, port) = host.rsplit_once(':')?;
        Some(Self { address: address.into(), port: port.into(), checksum: checksum_in(file)?.into() })
    }
}

impl std::fmt::Display for Link {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "http://{}:{}/{}.zip", self.address, self.port, self.checksum)
    }
}

/// Returns the checksum in the name of a pack's file, or `None` for any other name.
fn checksum_in(file: &str) -> Option<&str> {
    let checksum = file.strip_suffix(".zip")?;
    let valid = checksum.len() == 40 && checksum.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    valid.then_some(checksum)
}

/// Returns the name of the option that holds the checksum, for a version with this release date.
pub fn checksum_option(released: &str) -> &'static str {
    // 1.9 renamed it
    if released < "2016-02-29" { "resource-pack-hash" } else { "resource-pack-sha1" }
}

/// Checks that an address is a host name or an IP address, without a protocol or a port.
///
/// # Errors
///
/// Returns an error that tells how to write the address.
pub fn check_address(address: &str) -> Result<()> {
    let is_name = address.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    let is_ipv6 = address.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).is_some_and(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok());
    ensure!(!address.is_empty(), "enter the address that players join with, such as 192.168.1.20 or play.example.com");
    ensure!(address.len() <= 253 && (is_name || is_ipv6), "enter only the address, without http:// or a port");
    Ok(())
}

/// Checks an uploaded pack, and packs it into a zip file if it is a folder.
///
/// Returns the zip file, and the holding folder it is in if it had to be made. `progress` receives
/// the number of bytes packed and the total.
///
/// # Errors
///
/// Returns an error if the upload is not a pack of this kind or cannot be packed.
pub fn open(upload: &Path, kind: PackKind, progress: impl FnMut(u64, u64)) -> Result<(PathBuf, Option<PathBuf>)> {
    if !fs::symlink_metadata(upload).context("the upload is gone")?.is_dir() {
        check(upload, kind)?;
        return Ok((upload.into(), None));
    }
    let is_pack = |folder: &PathBuf| folder.join("pack.mcmeta").is_file();
    let inner = || {
        let entries = fs::read_dir(upload).ok()?.flatten();
        entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path()).find(is_pack)
    };
    let folder = Some(upload.to_path_buf()).filter(is_pack).or_else(inner);
    let folder = folder.with_context(|| format!("this isn't a {kind}, it has no pack.mcmeta file"))?;
    let staging = archive::new_staging("pack")?;
    let file = staging.join("pack.zip");
    // Minecraft needs the files at the top of the archive, without the folder and hidden files
    let rename = |name: &str| {
        let name = name.strip_prefix("pack/")?;
        (!name.split('/').any(|part| part.starts_with('.'))).then(|| name.to_string())
    };
    let result = archive::ensure_space(&staging, archive::folder_size(&folder))
        .and_then(|()| archive::pack(&[(folder, "pack".into())], &file, rename, progress))
        .and_then(|()| check(&file, kind));
    if let Err(error) = result {
        fs::remove_dir_all(&staging).ok();
        return Err(error);
    }
    Ok((file, Some(staging)))
}

/// Checks that a file is a pack of this kind.
///
/// # Errors
///
/// Returns an error that tells what is wrong with the file.
pub fn check(upload: &Path, kind: PackKind) -> Result<()> {
    let metadata = fs::symlink_metadata(upload).context("the upload is gone")?;
    let is_zip = upload.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
    ensure!(metadata.is_file() && is_zip, "a {kind} has to be a .zip file or a folder");
    ensure!(kind == PackKind::Data || metadata.len() <= MAX_SIZE, "the pack is bigger than 250 MB, which Minecraft doesn't download");
    let zip = ZipArchive::new(std::io::BufReader::new(File::open(upload)?)).context("the file is damaged or incomplete")?;
    if zip.index_for_name("pack.mcmeta").is_none() {
        if zip.file_names().flatten().any(|name| name.ends_with("/pack.mcmeta")) {
            bail!("the pack is inside a folder in the zip file, zip the files in that folder instead of the folder itself");
        }
        bail!("this isn't a {kind}, it has no pack.mcmeta file");
    }
    // A data pack can keep everything in folders for certain versions
    let has_data = || zip.file_names().flatten().any(|name| name.starts_with("data/") || name.contains("/data/"));
    ensure!(kind == PackKind::Resource || has_data(), "this isn't a data pack, it has no data folder. Resource packs go in the Settings tab.");
    Ok(())
}

/// Returns the folder that holds the packs.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
fn directory() -> Result<PathBuf> {
    Ok(state_dir()?.join("resource-pack"))
}

/// Copies an uploaded pack to where it is offered from, and returns its checksum.
///
/// # Errors
///
/// Returns an error if [`check`] refuses the upload, the disk has too little space, or the file
/// cannot be copied.
pub fn install(upload: &Path) -> Result<String> {
    check(upload, PackKind::Resource)?;
    let dir = directory()?;
    fs::create_dir_all(&dir)?;
    archive::ensure_space(&dir, fs::metadata(upload)?.len())?;
    let part = dir.join("new.part");
    let copy = || -> std::io::Result<String> {
        let (mut from, mut to) = (File::open(upload)?, File::create(&part)?);
        let mut hasher = Sha1::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = from.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
            to.write_all(&buffer[..count])?;
        }
        let checksum: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        fs::rename(&part, dir.join(format!("{checksum}.zip")))?;
        Ok(checksum)
    };
    copy().context("could not copy the pack")
}

/// Deletes every pack except the one with this checksum.
pub fn clean(kept: Option<&str>) {
    let Ok(dir) = directory() else { return };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if kept.is_none() || name.to_str().and_then(checksum_in) != kept {
            fs::remove_file(entry.path()).ok();
        }
    }
}

/// Starts the thread that offers the packs to players.
///
/// # Errors
///
/// Returns an error if the port cannot be opened.
pub fn serve() -> Result<()> {
    static DOWNLOADS: AtomicUsize = AtomicUsize::new(0);
    let listener = TcpListener::bind(("0.0.0.0", PORT)).context("could not open the port for resource packs")?;
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                thread::sleep(Duration::from_millis(100)); // for example too many open files
                continue;
            };
            if DOWNLOADS.load(Ordering::Relaxed) >= MAX_DOWNLOADS {
                continue;
            }
            DOWNLOADS.fetch_add(1, Ordering::Relaxed);
            let answer = move || {
                directory().and_then(|dir| answer(stream, &dir)).ok();
                DOWNLOADS.fetch_sub(1, Ordering::Relaxed);
            };
            if thread::Builder::new().spawn(answer).is_err() {
                DOWNLOADS.fetch_sub(1, Ordering::Relaxed);
            }
        }
    });
    Ok(())
}

/// Answers one HTTP request with a pack from `dir`, and closes the connection.
///
/// Only names of packs are accepted, so no other file can be requested.
///
/// # Errors
///
/// Returns an error if the client is too slow, sends too much, or disconnects.
fn answer(mut stream: TcpStream, dir: &Path) -> Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let started = Instant::now();
    let mut request = vec![];
    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
        let left = REQUEST_TIMEOUT.saturating_sub(started.elapsed());
        ensure!(!left.is_zero() && request.len() < MAX_REQUEST, "the request is too slow or too long");
        stream.set_read_timeout(Some(left))?;
        let mut buffer = [0; 1024];
        let count = stream.read(&mut buffer)?;
        ensure!(count > 0, "the client disconnected");
        request.extend_from_slice(&buffer[..count]);
    }
    let request = String::from_utf8_lossy(&request);
    let mut words = request.split_whitespace();
    let (method, target) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let checksum = target.strip_prefix('/').and_then(checksum_in).filter(|_| matches!(method, "GET" | "HEAD"));
    let file = checksum.and_then(|checksum| File::open(dir.join(format!("{checksum}.zip"))).ok());
    let Some(mut file) = file else {
        stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    };
    let size = file.metadata()?.len();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n")?;
    if method == "GET" {
        std::io::copy(&mut file, &mut stream)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKSUM: &str = "da39a3ee5e6b4b0d3255bfef95601890afd80709";

    #[test]
    fn recognizes_its_own_links() {
        let link = Link { address: "play.example.com".into(), port: "25566".into(), checksum: CHECKSUM.into() };
        assert_eq!(Link::parse(&link.to_string()), Some(link));
        assert_eq!(Link::parse(&format!("http://[::1]:80/{CHECKSUM}.zip")).unwrap().address, "[::1]");
        for other in ["", "https://example.com/pack.zip", "http://example.com:80/pack.zip", "http://example.com:80/../x.zip"] {
            assert_eq!(Link::parse(other), None, "{other}");
        }
    }

    #[test]
    fn addresses_are_names_or_numbers() {
        for good in ["localhost", "192.168.1.20", "play.example.com", "[2001:db8::1]"] {
            assert!(check_address(good).is_ok(), "{good}");
        }
        for bad in ["", "http://example.com", "example.com:25565", "example.com/x", "a b", "::1", "[x]"] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_packs_can_be_downloaded() {
        let dir = std::env::temp_dir().join(format!("mcserv-pack-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{CHECKSUM}.zip")), "the pack").unwrap();
        fs::write(dir.join("secret.zip"), "secret").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ask = |request: String| {
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.write_all(request.as_bytes()).unwrap();
            answer(listener.accept().unwrap().0, &dir).ok();
            let mut reply = String::new();
            client.read_to_string(&mut reply).ok();
            reply
        };
        let reply = ask(format!("GET /{CHECKSUM}.zip HTTP/1.1\r\nHost: x\r\n\r\n"));
        assert!(reply.starts_with("HTTP/1.1 200") && reply.contains("Content-Length: 8\r\n") && reply.ends_with("\r\n\r\nthe pack"));
        assert!(ask(format!("HEAD /{CHECKSUM}.zip HTTP/1.1\r\n\r\n")).ends_with("\r\n\r\n"));
        for other in ["GET /secret.zip", "GET /../secret.zip", "GET /", "GET", &format!("POST /{CHECKSUM}.zip")] {
            assert!(ask(format!("{other} HTTP/1.1\r\n\r\n")).starts_with("HTTP/1.1 404"), "{other}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
