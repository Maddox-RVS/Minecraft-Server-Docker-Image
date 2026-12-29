pub mod files;
pub mod java;
pub mod log4shell;
pub mod log;
pub mod session;
pub mod ping;
pub mod start;
pub mod status;

use std::path::PathBuf;

use anyhow::{Context, Result};

pub fn server_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join("mcserver"))
}
