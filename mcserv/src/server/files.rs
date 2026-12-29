use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::provisioner::cfgmaker::GameplayConfig;

pub fn accept_eula(server_dir: &Path) -> Result<()> {
    let path = server_dir.join("eula.txt");
    fs::write(&path, "# Accepted through mcserv: https://aka.ms/MinecraftEULA\neula=true\n")
        .with_context(|| format!("could not write {}", path.display()))
}

/// Applies the gameplay config to server.properties and leaves every other option alone.
/// Minecraft fills in whatever is missing when it starts.
pub fn apply_gameplay(server_dir: &Path, gameplay: &GameplayConfig, released: &str) -> Result<()> {
    let path = server_dir.join("server.properties");
    let current = read_properties(&path)?;
    // Both enums are declared in the order Minecraft numbers them
    let (difficulty, gamemode) = if uses_numeric_options(released) {
        ((gameplay.difficulty as u8).to_string(), (gameplay.gamemode as u8).to_string())
    } else {
        (gameplay.difficulty.to_string(), gameplay.gamemode.to_string())
    };
    let updated = set_properties(
        &current,
        &[
            ("difficulty", difficulty),
            ("gamemode", gamemode),
            ("force-gamemode", gameplay.force_gamemode.to_string()),
            ("hardcore", gameplay.hardcore.to_string()),
        ],
    );
    fs::write(&path, updated).with_context(|| format!("could not write {}", path.display()))
}

/// Versions before 1.14 only understand numbers for difficulty and gamemode, and reset names to defaults.
fn uses_numeric_options(released: &str) -> bool {
    released < "2019-04-23"
}

/// Holds every world, each in its own folder.
pub const WORLDS_DIR: &str = "worlds";

/// Returns the name of the active world, and whether a world already exists there.
pub fn world(server_dir: &Path) -> Result<(String, bool)> {
    let properties = read_properties(&server_dir.join("server.properties"))?;
    let name = get_property(&properties, "level-name")
        .filter(|name| !name.is_empty())
        .unwrap_or("world")
        .to_string();
    let exists = server_dir.join(WORLDS_DIR).join(&name).join("level.dat").is_file();
    Ok((name, exists))
}

/// The parts of server.properties shown in the status.
pub struct NetworkSettings {
    pub ip: String,
    pub port: u16,
    /// `None` until the server has written its settings, as the default depends on the version.
    pub whitelist: Option<bool>,
}

/// 1.2.5 can't be told where worlds are kept, so give it a link that leads there.
pub fn link_world(server_dir: &Path, name: &str, released: &str) -> Result<()> {
    let link = server_dir.join(name);
    if released >= "2012-07-25" || link.exists() {
        return Ok(());
    }
    let world = Path::new(WORLDS_DIR).join(name);
    fs::create_dir_all(server_dir.join(&world))?;
    std::os::unix::fs::symlink(&world, &link).with_context(|| format!("could not create {}", link.display()))
}

pub fn network_settings(server_dir: &Path) -> Result<NetworkSettings> {
    let properties = read_properties(&server_dir.join("server.properties"))?;
    let get = |key| get_property(&properties, key).filter(|value| !value.is_empty());
    Ok(NetworkSettings {
        ip: get("server-ip").unwrap_or("127.0.0.1").to_string(),
        port: get("server-port").and_then(|port| port.parse().ok()).unwrap_or(25565),
        whitelist: get("white-list").map(|value| value == "true"),
    })
}

fn read_properties(path: &Path) -> Result<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
}

fn split_property(line: &str) -> Option<(&str, &str)> {
    if line.trim_start().starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

fn get_property<'a>(properties: &'a str, key: &str) -> Option<&'a str> {
    properties
        .lines()
        .filter_map(split_property)
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

fn set_properties(properties: &str, changes: &[(&str, String)]) -> String {
    let mut lines: Vec<String> = properties.lines().map(String::from).collect();
    for (key, value) in changes {
        let new_line = format!("{key}={value}");
        let existing = lines
            .iter_mut()
            .find(|line| split_property(line).is_some_and(|(name, _)| name == *key));
        match existing {
            Some(line) => *line = new_line,
            None => lines.push(new_line),
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provisioner::cfgmaker::{Difficulty, Gamemode};

    #[test]
    fn changes_only_the_given_properties() {
        let before = "#Minecraft server properties\n#difficulty=old\nmotd=A = B\ndifficulty=easy\nforce-gamemode=false\n";
        let after = set_properties(before, &[("difficulty", "hard".into()), ("gamemode", "creative".into())]);
        assert_eq!(
            after,
            "#Minecraft server properties\n#difficulty=old\nmotd=A = B\ndifficulty=hard\nforce-gamemode=false\ngamemode=creative\n"
        );
    }

    #[test]
    fn creates_properties_from_nothing() {
        assert_eq!(set_properties("", &[("hardcore", "true".into())]), "hardcore=true\n");
    }

    #[test]
    fn numbers_match_the_order_minecraft_uses() {
        assert!(uses_numeric_options("2018-10-22T11:41:07+00:00")); // 1.13.2
        assert!(!uses_numeric_options("2019-04-23T14:52:44+00:00")); // 1.14
        let difficulties: Vec<u8> = Difficulty::ALL.iter().map(|difficulty| *difficulty as u8).collect();
        let gamemodes: Vec<u8> = Gamemode::ALL.iter().map(|gamemode| *gamemode as u8).collect();
        assert_eq!((difficulties, gamemodes), (vec![0, 1, 2, 3], vec![0, 1, 2, 3]));
    }

    #[test]
    fn reads_values() {
        assert_eq!(get_property("#level-name=no\nlevel-name=my world\n", "level-name"), Some("my world"));
    }
}
