pub mod java;
pub mod level;
pub mod log;
pub mod log4shell;
pub mod ping;
pub mod players;
pub mod properties;
pub mod session;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result};

/// mcserv's own files, kept with the server so they survive a new container.
pub const STATE_DIR: &str = ".mcserv";
/// Holds every world, each in its own folder.
pub const WORLDS_DIR: &str = "worlds";

pub fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).context("HOME is not set")
}

pub fn server_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join("mcserver"))
}

pub fn state_dir() -> Result<PathBuf> {
    Ok(server_dir()?.join(STATE_DIR))
}

/// Unfinished work, on the same disk as the worlds. Emptied whenever the container starts.
pub fn staging_dir() -> Result<PathBuf> {
    Ok(state_dir()?.join("tmp"))
}

pub fn worlds_dir() -> Result<PathBuf> {
    Ok(server_dir()?.join(WORLDS_DIR))
}

pub fn backups_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join("backups"))
}

/// The folder the `files` login sees.
pub fn transfer_dir() -> PathBuf {
    std::env::var_os("MCSERV_TRANSFER").map_or_else(|| "/srv/transfer".into(), PathBuf::from)
}

pub fn socket_path() -> Result<PathBuf> {
    Ok(home_dir()?.join(".mcserv.sock"))
}

/// Replaces a file in one step, so a crash or full disk never leaves half of it behind.
pub fn write_file(path: &Path, text: &str) -> Result<()> {
    static WRITING: Mutex<()> = Mutex::new(()); // two at once would use the same temporary file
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
