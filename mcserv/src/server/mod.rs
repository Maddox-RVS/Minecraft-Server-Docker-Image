//! The Minecraft server's files, process, console and network status.

pub mod java;
pub mod icon;
pub mod level;
pub mod log;
pub mod log4shell;
pub mod pack;
pub mod ping;
pub mod players;
pub mod properties;
pub mod session;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result};

/// The name of the folder with mcserv's own files, inside the server folder.
pub const STATE_DIR: &str = ".mcserv";
/// The name of the folder with the worlds, inside the server folder.
pub const WORLDS_DIR: &str = "worlds";

/// Returns the home folder of the current user.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).context("HOME is not set")
}

/// Returns the folder of the Minecraft server.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn server_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join("mcserver"))
}

/// Returns the folder of mcserv's own files.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn state_dir() -> Result<PathBuf> {
    Ok(server_dir()?.join(STATE_DIR))
}

/// Returns the folder for unfinished work, which is emptied when the service starts.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn staging_dir() -> Result<PathBuf> {
    Ok(state_dir()?.join("tmp"))
}

/// Returns the folder that contains the worlds.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn worlds_dir() -> Result<PathBuf> {
    Ok(server_dir()?.join(WORLDS_DIR))
}

/// Returns the folder that contains the backups.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn backups_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join("backups"))
}

/// Returns the folder that is shared over SFTP.
///
/// The `MCSERV_TRANSFER` variable overrides the default path.
pub fn transfer_dir() -> PathBuf {
    std::env::var_os("MCSERV_TRANSFER").map_or_else(|| "/srv/transfer".into(), PathBuf::from)
}

/// Returns the path of the service's socket.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn socket_path() -> Result<PathBuf> {
    Ok(home_dir()?.join(".mcserv.sock"))
}

/// Copies the contents of a file to a new or existing file, and returns the number of bytes.
///
/// # Errors
///
/// Returns an error if a file cannot be opened, read or written.
pub fn copy_file(from: &Path, to: &Path) -> std::io::Result<u64> {
    // Unlike this, `fs::copy` also copies the permissions, which fails on drives that have none
    std::io::copy(&mut fs::File::open(from)?, &mut fs::File::create(to)?)
}

/// Replaces the contents of a file in one step, so that it is never left half written.
///
/// Missing parent folders are created.
///
/// # Errors
///
/// Returns an error if a folder or file cannot be created, written or renamed.
pub fn write_file(path: &Path, text: &str) -> Result<()> {
    static WRITING: Mutex<()> = Mutex::new(()); // two calls for one file would share its temporary file
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".new");
        let new = path.with_file_name(name);
        let mut file = fs::File::create(&new)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, path)
    };
    write().with_context(|| format!("could not write {}", path.display()))
}
