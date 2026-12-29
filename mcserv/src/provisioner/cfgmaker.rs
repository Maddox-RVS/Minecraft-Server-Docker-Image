use std::path::PathBuf;

use anyhow::{Context, Result};

pub fn config_path() -> Result<PathBuf> {
    let mut path = PathBuf::new();
    path.push(std::env::var_os("HOME").context("HOME is not set")?);
    path.push(".config");
    path.push("mcserv");
    path.push("config");
    path.set_extension("toml");
    Ok(path)
}

pub fn generate_config() -> Result<()> {
    
    
    Ok(())
}