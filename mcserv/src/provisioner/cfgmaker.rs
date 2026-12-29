use std::fmt;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::Version;
use crate::server::{state_dir, write_file};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub server: ServerConfig,
    #[serde(default)]
    pub snapshots: SnapshotConfig,
    #[serde(default)]
    pub backups: BackupConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub version: String,
    #[serde(default)]
    pub jar_type: JarType,
}

/// Whether the version picker shows snapshots, remembered for each jar type.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotConfig {
    pub vanilla: bool,
    pub paper: bool,
    pub fabric: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    /// Minutes between automatic backups, zero turns them off.
    pub every: u64,
    /// How many backups each world keeps.
    pub keep: usize,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self { every: 0, keep: 2 }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JarType {
    #[default]
    Vanilla,
    Paper,
    Fabric,
}

impl JarType {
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
    pub fn get(&self, jar_type: JarType) -> bool {
        match jar_type {
            JarType::Vanilla => self.vanilla,
            JarType::Paper => self.paper,
            JarType::Fabric => self.fabric,
        }
    }

    pub fn set(&mut self, jar_type: JarType, shown: bool) {
        match jar_type {
            JarType::Vanilla => self.vanilla = shown,
            JarType::Paper => self.paper = shown,
            JarType::Fabric => self.fabric = shown,
        }
    }
}

pub fn config_path() -> Result<PathBuf> {
    Ok(state_dir()?.join("config.toml"))
}

/// Reads the config, or returns `None` if it hasn't been created yet.
pub fn load_config() -> Result<Option<Config>> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let mut config: Config =
        toml::from_str(&text).with_context(|| format!("invalid config in {}", path.display()))?;
    config.backups.keep = config.backups.keep.max(1);
    Ok(Some(config))
}

pub fn save_config(config: &Config) -> Result<()> {
    write_file(&config_path()?, &toml::to_string_pretty(config)?)
}

/// Creates and saves the default config: the latest release, vanilla.
pub fn generate_config(versions: &[Version]) -> Result<Config> {
    let latest = versions.iter().find(|version| !version.preview).context("Mojang lists no release versions")?;
    let config = Config {
        server: ServerConfig { version: latest.id.clone(), jar_type: JarType::Vanilla },
        snapshots: SnapshotConfig::default(),
        backups: BackupConfig::default(),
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
        config.backups.every = 60;
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert!(config.snapshots.get(JarType::Paper) && !config.snapshots.get(JarType::Vanilla));
    }

    #[test]
    fn missing_options_use_defaults() {
        let config: Config = toml::from_str("[server]\nversion = \"1.21.11\"").unwrap();
        assert_eq!(config.server.jar_type, JarType::Vanilla);
        assert_eq!(config.backups, BackupConfig { every: 0, keep: 2 });
    }

    #[test]
    fn unknown_values_are_rejected() {
        assert!(toml::from_str::<Config>("[server]\nversion = \"1\"\njar_type = \"nope\"").is_err());
    }
}
