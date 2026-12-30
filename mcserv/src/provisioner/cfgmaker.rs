//! The settings file and the types in it.

use std::fmt;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::Version;
use crate::schedule::ClockTime;
use crate::server::{state_dir, write_file};

/// The settings that are kept in `config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// The selected server software and version.
    pub server: ServerConfig,
    /// The preview setting of each jar type.
    #[serde(default)]
    pub snapshots: SnapshotConfig,
    /// The settings for automatic backups.
    #[serde(default)]
    pub backups: BackupConfig,
    /// The settings for daily restarts.
    #[serde(default)]
    pub restarts: RestartConfig,
}

/// A kind of server software in a specific version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// The Minecraft version.
    pub version: String,
    /// The kind of server software.
    #[serde(default)]
    pub jar_type: JarType,
}

/// Whether the version picker shows previews of each jar type.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotConfig {
    /// Whether previews of Vanilla are shown.
    pub vanilla: bool,
    /// Whether previews of Paper are shown.
    pub paper: bool,
    /// Whether previews of Fabric are shown.
    pub fabric: bool,
}

/// When to back up automatically, and how many backups to keep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    /// The times of day to back up at, in order. Automatic backups are off if there are none.
    pub times: Vec<ClockTime>,
    /// The number of backups to keep per world.
    pub keep: usize,
}

/// When to restart the server.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RestartConfig {
    /// The times of day to restart at, in order. Daily restarts are off if there are none.
    pub times: Vec<ClockTime>,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self { times: vec![], keep: 2 }
    }
}

/// The kinds of server software.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JarType {
    /// The original server from Mojang.
    #[default]
    Vanilla,
    /// The Paper server, which runs plugins.
    Paper,
    /// The Fabric server, which runs mods.
    Fabric,
}

impl JarType {
    /// Every jar type, in the order they are shown.
    pub const ALL: &[JarType] = &[JarType::Vanilla, JarType::Paper, JarType::Fabric];
}

impl fmt::Display for JarType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            JarType::Vanilla => "Vanilla",
            JarType::Paper => "Paper",
            JarType::Fabric => "Fabric",
        })
    }
}

impl SnapshotConfig {
    /// Returns whether previews of a jar type are shown.
    pub fn get(&self, jar_type: JarType) -> bool {
        match jar_type {
            JarType::Vanilla => self.vanilla,
            JarType::Paper => self.paper,
            JarType::Fabric => self.fabric,
        }
    }

    /// Sets whether previews of a jar type are shown.
    pub fn set(&mut self, jar_type: JarType, shown: bool) {
        match jar_type {
            JarType::Vanilla => self.vanilla = shown,
            JarType::Paper => self.paper = shown,
            JarType::Fabric => self.fabric = shown,
        }
    }
}

/// Returns the path of the settings file.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn config_path() -> Result<PathBuf> {
    Ok(state_dir()?.join("config.toml"))
}

/// Reads the settings file, or returns `None` if it does not exist.
///
/// The number of backups to keep is raised to 1 if it is lower, and the times are sorted.
///
/// # Errors
///
/// Returns an error if the file cannot be read or is not a valid config.
pub fn load_config() -> Result<Option<Config>> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let mut config: Config =
        toml::from_str(&text).with_context(|| format!("invalid config in {}", path.display()))?;
    config.backups.keep = config.backups.keep.max(1);
    for times in [&mut config.backups.times, &mut config.restarts.times] {
        times.sort();
        times.dedup();
    }
    Ok(Some(config))
}

/// Writes the settings to the settings file.
///
/// # Errors
///
/// Returns an error if the file cannot be written.
pub fn save_config(config: &Config) -> Result<()> {
    write_file(&config_path()?, &toml::to_string_pretty(config)?)
}

/// Creates and saves the default settings, with the newest release of Vanilla.
///
/// # Errors
///
/// Returns an error if `versions` contains no release, or the config cannot be saved.
pub fn generate_config(versions: &[Version]) -> Result<Config> {
    let latest = versions.iter().find(|version| !version.preview).context("Mojang lists no release versions")?;
    let config = Config {
        server: ServerConfig { version: latest.id.clone(), jar_type: JarType::Vanilla },
        snapshots: SnapshotConfig::default(),
        backups: BackupConfig::default(),
        restarts: RestartConfig::default(),
    };
    save_config(&config)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_survives_a_round_trip() {
        let mut config: Config = toml::from_str("[server]\nversion = \"26.4.1\"\njar_type = \"paper\"").unwrap();
        config.snapshots.set(JarType::Paper, true);
        config.backups.times = ["4:00", "16:30"].map(|time| time.parse().unwrap()).into();
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert!(config.snapshots.get(JarType::Paper) && !config.snapshots.get(JarType::Vanilla));
    }

    #[test]
    fn missing_options_use_defaults() {
        let config: Config = toml::from_str("[server]\nversion = \"1.21.11\"").unwrap();
        assert_eq!(config.server.jar_type, JarType::Vanilla);
        assert_eq!(config.backups, BackupConfig { times: vec![], keep: 2 });
        assert!(toml::from_str::<BackupConfig>("times = [\"25:00\"]").is_err());
    }

    #[test]
    fn unknown_values_are_rejected() {
        assert!(toml::from_str::<Config>("[server]\nversion = \"1\"\njar_type = \"nope\"").is_err());
    }
}
