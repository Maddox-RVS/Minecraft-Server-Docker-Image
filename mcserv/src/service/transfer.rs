//! The two folders that are shared over SFTP.
//!
//! Uploads stay until they are imported or deleted. Downloads are deleted after a while.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use super::Service;
use crate::protocol::Upload;
use crate::server::transfer_dir;
use crate::worlds::archive;

/// How long files stay in the download folder.
const KEPT: Duration = Duration::from_secs(5 * 60);

/// The state of an upload when its size last changed.
pub struct Seen {
    /// The size in bytes.
    size: u64,
    /// When the size last changed.
    since: Instant,
    /// Whether the transfer was found to be finished.
    complete: bool,
}

impl Service {
    /// Returns the path of an upload.
    ///
    /// Only names of existing entries are accepted, so the path is always inside the upload folder.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no such upload.
    pub fn upload_path(&self, name: &str) -> Result<PathBuf> {
        ensure!(names(&uploads_dir()).iter().any(|existing| existing == name), "that upload is gone");
        Ok(uploads_dir().join(name))
    }

    /// Stops the countdown to emptying the download folder.
    pub fn hold_downloads(&self) {
        self.state().downloads_clear_at = None;
    }

    /// Starts the countdown to emptying the download folder from the beginning.
    pub fn start_download_timer(&self) {
        self.state().downloads_clear_at = Some(Instant::now() + KEPT);
    }

    /// Lists the uploads, and updates whether each transfer is finished.
    pub fn scan_uploads(&self) -> Vec<Upload> {
        let dir = uploads_dir();
        let names = names(&dir);
        let sizes: HashMap<&String, u64> = names.iter().map(|name| (name, size(&dir.join(name)))).collect();
        let mut state = self.state();
        state.uploads.retain(|name, _| sizes.contains_key(name));
        names
            .iter()
            .map(|name| {
                let size = sizes[name];
                let seen = state.uploads.entry(name.clone()).or_insert(Seen { size, since: Instant::now(), complete: false });
                if seen.size != size {
                    *seen = Seen { size, since: Instant::now(), complete: false };
                }
                seen.complete = seen.complete || is_complete(&dir.join(name), seen.since.elapsed());
                Upload { name: name.clone(), size, complete: seen.complete }
            })
            .collect()
    }

    /// Empties the download folder when its time is up, and returns the files in it.
    pub fn watch_downloads(&self) -> Vec<(String, u64)> {
        let dir = downloads_dir();
        let names = names(&dir);
        let mut state = self.state();
        let busy = state.side_job.is_some();
        match state.downloads_clear_at {
            _ if names.is_empty() => {
                if !busy {
                    state.downloads_clear_at = None;
                }
            }
            Some(at) if Instant::now() >= at => {
                state.downloads_clear_at = None;
                drop(state);
                // An SFTP transfer in progress keeps its open file and is not interrupted
                names.iter().for_each(|name| {
                    remove(&dir.join(name)).ok();
                });
                return vec![];
            }
            // These files have no countdown yet, for example after a restart of the container
            None if !busy => state.downloads_clear_at = Some(Instant::now() + KEPT),
            _ => {}
        }
        drop(state);
        let finished = names.into_iter().filter(|name| !name.ends_with(".part"));
        finished.map(|name| (size(&dir.join(&name)), name)).map(|(size, name)| (name, size)).collect()
    }
}

/// Returns the path of the upload folder.
fn uploads_dir() -> PathBuf {
    transfer_dir().join("upload")
}

/// Returns the path of the download folder.
fn downloads_dir() -> PathBuf {
    transfer_dir().join("download")
}

/// Returns the sorted names of everything in a folder.
fn names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries.filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.sort();
    names
}

/// Returns the size of a file, or of everything in a folder, in bytes.
fn size(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => archive::folder_size(path),
        Ok(metadata) => metadata.len(),
        Err(_) => 0,
    }
}

/// Removes a file or folder. For a link, only the link itself is removed.
///
/// # Errors
///
/// Returns an error if the path does not exist or cannot be removed.
pub fn remove(path: &Path) -> Result<()> {
    let is_dir = fs::symlink_metadata(path)?.is_dir();
    if is_dir { fs::remove_dir_all(path) } else { fs::remove_file(path) }.context("could not remove the file")
}

/// Returns whether a transfer has finished, given how long the size has not changed.
///
/// SFTP does not announce the end of a transfer. Zip and jar files end with an index, so they are
/// recognized after 2 seconds. Without the index they count as finished after 30 seconds, and other
/// uploads after 8 seconds.
fn is_complete(path: &Path, quiet: Duration) -> bool {
    let is_archive = path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("zip") || extension.eq_ignore_ascii_case("jar")
    });
    if is_archive && path.is_file() {
        return quiet >= Duration::from_secs(30) || quiet >= Duration::from_secs(2) && has_zip_index(path);
    }
    quiet >= Duration::from_secs(8)
}

/// Returns whether the last part of a file contains the end record of a zip archive.
fn has_zip_index(path: &Path) -> bool {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(66_000)))?;
        let mut end = vec![];
        file.read_to_end(&mut end)?;
        Ok(end)
    };
    read().is_ok_and(|end| end.windows(4).any(|bytes| bytes == b"PK\x05\x06"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_an_archive_is_not_complete() {
        let path = std::env::temp_dir().join(format!("mcserv-upload-{}.zip", std::process::id()));
        fs::write(&path, b"PK\x03\x04 only the beginning").unwrap();
        assert!(!is_complete(&path, Duration::from_secs(5)));
        assert!(is_complete(&path, Duration::from_secs(31))); // reported as damaged when it's checked
        fs::write(&path, b"PK\x03\x04 all of it PK\x05\x06 end").unwrap();
        assert!(is_complete(&path, Duration::from_secs(3)));
        assert!(!is_complete(&path, Duration::from_secs(1)));
        fs::remove_file(&path).unwrap();
    }
}
