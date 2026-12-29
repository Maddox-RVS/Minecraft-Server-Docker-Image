//! Reads and writes server.properties, which uses Java's own escaping rules.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result};

use super::write_file;

pub const FILE_NAME: &str = "server.properties";
const DIFFICULTIES: [&str; 4] = ["peaceful", "easy", "normal", "hard"];
const GAMEMODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];

/// The options that pick from a fixed list.
pub fn choices(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "difficulty" => Some(&DIFFICULTIES),
        "gamemode" => Some(&GAMEMODES),
        _ => None,
    }
}

/// Options that hold text, even when that text happens to be a number or "true".
pub fn is_text(key: &str) -> bool {
    const TEXT: [&str; 12] = [
        "motd", "server-name", "texture-pack", "resource-pack", "resource-pack-id", "resource-pack-prompt",
        "resource-pack-sha1", "resource-pack-hash", "rcon.password", "bug-report-link", "initial-enabled-packs",
        "initial-disabled-packs",
    ];
    TEXT.contains(&key) || key.starts_with("management-server-") && !key.ends_with("-port") && !key.ends_with("-enabled")
}

/// Versions before 1.14 only understand numbers for difficulty and gamemode, newer ones use names.
pub fn native_value(key: &str, value: &str, released: &str) -> String {
    let Some(choices) = choices(key) else { return value.into() };
    let index = value.parse().ok().or_else(|| choices.iter().position(|choice| *choice == value));
    match index.filter(|index| *index < choices.len()) {
        Some(index) if released < "2019-04-23" => index.to_string(),
        Some(index) => choices[index].into(),
        None => value.into(),
    }
}

/// Reads a file's options in the order it lists them.
pub fn read(server_dir: &Path) -> Result<Vec<(String, String)>> {
    let path = server_dir.join(FILE_NAME);
    match fs::read(&path) {
        Ok(bytes) => Ok(parse(&decode(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

pub fn get<'a>(properties: &'a [(String, String)], key: &str) -> Option<&'a str> {
    // Java keeps the last one when an option is listed twice
    properties.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
}

/// Changes some options and leaves the rest of the file alone.
pub fn write(server_dir: &Path, changes: &BTreeMap<String, String>) -> Result<()> {
    static CHANGING: Mutex<()> = Mutex::new(());
    let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let path = server_dir.join(FILE_NAME);
    let current = match fs::read(&path) {
        Ok(bytes) => decode(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("could not read {}", path.display())),
    };
    write_file(&path, &updated(&current, changes))
}

/// Older versions write Latin-1 rather than UTF-8.
fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
    }
}

fn parse(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(split_line).collect()
}

fn split_line(line: &str) -> Option<(String, String)> {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with(['#', '!']) {
        return None;
    }
    let mut escaped = false;
    let end = line.find(|character| {
        let separator = !escaped && matches!(character, '=' | ':');
        escaped = !escaped && character == '\\';
        separator
    })?;
    Some((unescape(line[..end].trim_end()), unescape(line[end + 1..].trim_start())))
}

fn unescape(text: &str) -> String {
    let mut units: Vec<u16> = vec![];
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        let character = match character {
            '\\' => match characters.next() {
                Some('u') => {
                    let digits: String = characters.by_ref().take(4).collect();
                    units.push(u16::from_str_radix(&digits, 16).unwrap_or(0xfffd));
                    continue;
                }
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(other) => other,
                None => break,
            },
            other => other,
        };
        units.extend(character.encode_utf16(&mut [0; 2]).iter());
    }
    String::from_utf16_lossy(&units)
}

fn escape(value: &str) -> String {
    let mut text = String::new();
    for (index, character) in value.chars().enumerate() {
        match character {
            '\\' => text += "\\\\",
            '\n' => text += "\\n",
            '\r' => text += "\\r",
            '\t' => text += "\\t",
            ' ' if index == 0 => text += "\\ ",
            ' '..='~' => text.push(character),
            _ => character.encode_utf16(&mut [0; 2]).iter().for_each(|unit| text += &format!("\\u{unit:04X}")),
        }
    }
    text
}

fn updated(text: &str, changes: &BTreeMap<String, String>) -> String {
    let mut remaining = changes.clone();
    let mut lines: Vec<String> = vec![];
    for line in text.lines() {
        match split_line(line).filter(|(key, _)| changes.contains_key(key)) {
            // A second line for the same option would win over the changed one
            Some((key, _)) => {
                if let Some(value) = remaining.remove(&key) {
                    lines.push(format!("{key}={}", escape(&value)));
                }
            }
            None => lines.push(line.into()),
        }
    }
    lines.extend(remaining.iter().map(|(key, value)| format!("{key}={}", escape(value))));
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    #[test]
    fn changes_only_the_given_properties() {
        let before = "#Minecraft server properties\n#difficulty=old\nmotd=A = B\ndifficulty=easy\nforce-gamemode=false\n";
        let after = updated(before, &changes(&[("difficulty", "hard"), ("gamemode", "creative")]));
        assert_eq!(
            after,
            "#Minecraft server properties\n#difficulty=old\nmotd=A = B\ndifficulty=hard\nforce-gamemode=false\ngamemode=creative\n"
        );
        assert_eq!(updated("", &changes(&[("hardcore", "true")])), "hardcore=true\n");
        assert_eq!(updated("a=1\na=2\n", &changes(&[("a", "3")])), "a=3\n");
    }

    #[test]
    fn values_survive_escaping() {
        for value in ["§aGreen \\o/", " leading", "a=b:c#d", "tab\tnew\nline", "🎮 é", ""] {
            let text = updated("", &changes(&[("motd", value)]));
            assert!(text.is_ascii());
            assert_eq!(get(&parse(&text), "motd"), Some(value));
        }
        assert_eq!(get(&parse("level-type=minecraft\\:normal\n"), "level-type"), Some("minecraft:normal"));
    }

    #[test]
    fn reads_values() {
        let properties = parse("#level-name=no\nlevel-name=my world\nempty=\n");
        assert_eq!(get(&properties, "level-name"), Some("my world"));
        assert_eq!(get(&properties, "empty"), Some(""));
        assert_eq!(get(&properties, "#level-name"), None);
        assert_eq!(decode(b"motd=\xa7a"), "motd=§a");
    }

    #[test]
    fn each_version_gets_the_values_it_understands() {
        let (old, new) = ("2018-10-22T11:41:07+00:00", "2019-04-23T14:52:44+00:00"); // 1.13.2 and 1.14
        assert_eq!(native_value("difficulty", "hard", old), "3");
        assert_eq!(native_value("difficulty", "3", new), "hard");
        assert_eq!(native_value("gamemode", "creative", new), "creative");
        assert_eq!(native_value("gamemode", "1", old), "1");
        assert_eq!(native_value("motd", "1", new), "1");
    }
}
