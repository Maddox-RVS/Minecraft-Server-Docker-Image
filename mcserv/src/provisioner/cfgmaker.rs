use std::fmt;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::jarfinder::JarVersion;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub server: ServerConfig,
    #[serde(default)]
    pub gameplay: GameplayConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub version: String,
    #[serde(default)]
    pub jar_type: JarType,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameplayConfig {
    pub difficulty: Difficulty,
    pub gamemode: Gamemode,
    pub force_gamemode: bool,
    pub hardcore: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JarType {
    #[default]
    Vanilla,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Peaceful,
    #[default]
    Easy,
    Normal,
    Hard,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gamemode {
    #[default]
    Survival,
    Creative,
    Adventure,
    Spectator,
}

impl JarType {
    pub const ALL: &[JarType] = &[JarType::Vanilla];
}

impl Difficulty {
    pub const ALL: &[Difficulty] = &[Difficulty::Peaceful, Difficulty::Easy, Difficulty::Normal, Difficulty::Hard];
}

impl Gamemode {
    pub const ALL: &[Gamemode] =
        &[Gamemode::Survival, Gamemode::Creative, Gamemode::Adventure, Gamemode::Spectator];
}

impl fmt::Display for JarType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            JarType::Vanilla => "vanilla",
        })
    }
}

impl fmt::Display for Difficulty {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Difficulty::Peaceful => "peaceful",
            Difficulty::Easy => "easy",
            Difficulty::Normal => "normal",
            Difficulty::Hard => "hard",
        })
    }
}

impl fmt::Display for Gamemode {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Gamemode::Survival => "survival",
            Gamemode::Creative => "creative",
            Gamemode::Adventure => "adventure",
            Gamemode::Spectator => "spectator",
        })
    }
}

pub fn config_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".config/mcserv/config.toml"))
}

/// Reads the config, or returns `None` if it hasn't been created yet.
pub fn load_config() -> Result<Option<Config>> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let config = toml::from_str(&text).with_context(|| format!("invalid config in {}", path.display()))?;
    Ok(Some(config))
}

pub fn save_config(config: &Config) -> Result<()> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    fs::write(&path, toml::to_string_pretty(config)?)
        .with_context(|| format!("could not write {}", path.display()))
}

/// Creates and saves the default config: the latest release, vanilla.
pub fn generate_config(versions: &[JarVersion]) -> Result<Config> {
    let latest = versions
        .iter()
        .find(|version| version.version_type == "release") // Mojang lists the newest first
        .context("Mojang's manifest has no release versions")?;
    let config = Config {
        server: ServerConfig {
            version: latest.version_id.clone(),
            jar_type: JarType::Vanilla,
        },
        gameplay: GameplayConfig::default(),
    };
    save_config(&config)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_survives_a_round_trip() {
        let config = Config {
            server: ServerConfig { version: "26.4.1".into(), jar_type: JarType::Vanilla },
            gameplay: GameplayConfig { difficulty: Difficulty::Hard, hardcore: true, ..Default::default() },
        };
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
    }

    #[test]
    fn missing_options_use_defaults() {
        let config: Config = toml::from_str("[server]\nversion = \"1.21.11\"").unwrap();
        assert_eq!(config.server.jar_type, JarType::Vanilla);
        assert_eq!(config.gameplay, GameplayConfig::default());
    }

    #[test]
    fn unknown_values_are_rejected() {
        assert!(toml::from_str::<Config>("[server]\nversion = \"1\"\njar_type = \"nope\"").is_err());
    }
}
