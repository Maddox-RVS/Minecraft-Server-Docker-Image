//! The whitelist, the operators and the bans.
//!
//! A running server changes these lists through console commands. While the server is stopped,
//! [`set`] edits its files, which are JSON since 1.7.6 and plain text before that.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::write_file;
use crate::provisioner::http;

/// A list that players can be on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum List {
    /// Players who can join while the whitelist is on.
    Whitelist,
    /// Players who can use operator commands.
    Operators,
    /// Players who cannot join.
    Bans,
}

/// A player and the lists they are on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Player {
    /// The player's name.
    pub name: String,
    /// Whether the player is on the server.
    pub online: bool,
    /// Whether the player is on the whitelist.
    pub whitelisted: bool,
    /// Whether the player is an operator.
    pub operator: bool,
    /// Whether the player is banned.
    pub banned: bool,
}

impl List {
    /// Every list.
    const ALL: [List; 3] = [List::Whitelist, List::Operators, List::Bans];

    /// Returns the name of the list's JSON file.
    fn json_name(self) -> &'static str {
        match self {
            List::Whitelist => "whitelist.json",
            List::Operators => "ops.json",
            List::Bans => "banned-players.json",
        }
    }

    /// Returns the name of the list's text file, for versions before 1.7.6.
    fn text_name(self) -> &'static str {
        match self {
            List::Whitelist => "white-list.txt",
            List::Operators => "ops.txt",
            List::Bans => "banned-players.txt",
        }
    }

    /// Returns the console command that puts a player on this list or takes them off it.
    pub fn command(self, name: &str, listed: bool) -> String {
        let command = match (self, listed) {
            (List::Whitelist, true) => "whitelist add",
            (List::Whitelist, false) => "whitelist remove",
            (List::Operators, true) => "op",
            (List::Operators, false) => "deop",
            (List::Bans, true) => "ban",
            (List::Bans, false) => "pardon",
        };
        format!("{command} {name}")
    }
}

/// Returns whether a name follows the rules for Minecraft account names.
pub fn is_valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Returns everyone who is online, on a list, or known to the server from before.
///
/// Players who are online come first, and names are sorted within each group.
pub fn read(server_dir: &Path, released: &str, online: &[String]) -> Vec<Player> {
    let mut players: BTreeMap<String, Player> = BTreeMap::new();
    let mut entry = |name: &str, change: &dyn Fn(&mut Player)| {
        // Old versions store names in lowercase, so a spelling with uppercase letters is the real one
        let player = players.entry(name.to_lowercase()).or_default();
        if player.name.is_empty() || name.chars().any(char::is_uppercase) {
            player.name = name.into();
        }
        change(player);
    };
    if let Ok(known) = read_json(&server_dir.join("usercache.json")) {
        known.iter().filter_map(entry_name).for_each(|name| entry(name, &|_| {}));
    }
    for list in List::ALL {
        for name in names(server_dir, released, list) {
            entry(&name, &|player| match list {
                List::Whitelist => player.whitelisted = true,
                List::Operators => player.operator = true,
                List::Bans => player.banned = true,
            });
        }
    }
    online.iter().for_each(|name| entry(name, &|player| player.online = true));
    let mut players: Vec<Player> = players.into_values().collect();
    players.sort_by_key(|player| !player.online);
    players
}

/// Puts a player on a list or takes them off it by editing the list's file.
///
/// New entries get the account's ID from Mojang if `online_mode` is set, and an ID made from the
/// name otherwise.
///
/// # Errors
///
/// Returns an error if a list file is damaged or cannot be written, or the account cannot be looked
/// up.
pub fn set(server_dir: &Path, released: &str, list: List, name: &str, listed: bool, online_mode: bool) -> Result<()> {
    if uses_text(released) {
        let path = server_dir.join(list.text_name());
        let mut lines: Vec<String> = fs::read_to_string(&path).unwrap_or_default().lines().map(String::from).collect();
        lines.retain(|line| text_name(line).is_none_or(|existing| !existing.eq_ignore_ascii_case(name)));
        if listed {
            lines.push(name.to_lowercase());
        }
        return write_file(&path, &(lines.join("\n") + "\n"));
    }

    let path = server_dir.join(list.json_name());
    let mut entries = read_json(&path)?;
    let is_player = |entry: &Value| entry_name(entry).is_some_and(|existing| existing.eq_ignore_ascii_case(name));
    if listed == entries.iter().any(is_player) {
        return Ok(());
    }
    if listed {
        let (uuid, name) = if online_mode { look_up(name)? } else { (offline_uuid(name), name.to_string()) };
        entries.push(match list {
            List::Whitelist => json!({ "uuid": uuid, "name": name }),
            List::Operators => json!({ "uuid": uuid, "name": name, "level": 4, "bypassesPlayerLimit": false }),
            List::Bans => json!({
                "uuid": uuid, "name": name, "source": "Server", "expires": "forever",
                "created": jiff::Timestamp::now().strftime("%Y-%m-%d %H:%M:%S +0000").to_string(),
                "reason": "Banned by an operator.",
            }),
        });
    } else {
        entries.retain(|entry| !is_player(entry));
    }
    write_file(&path, &serde_json::to_string_pretty(&entries)?)
}

/// Returns the names on a list, or nothing if its file is missing or damaged.
fn names(server_dir: &Path, released: &str, list: List) -> Vec<String> {
    if uses_text(released) {
        let text = fs::read_to_string(server_dir.join(list.text_name())).unwrap_or_default();
        text.lines().filter_map(text_name).map(String::from).collect()
    } else {
        let entries = read_json(&server_dir.join(list.json_name())).unwrap_or_default();
        entries.iter().filter_map(entry_name).map(String::from).collect()
    }
}

/// Returns whether a version with this release date keeps its lists in text files.
fn uses_text(released: &str) -> bool {
    released < "2014-04-01"
}

/// Returns the player name at the start of a line in a text file, or `None` for comments.
///
/// A line in the list of bans continues with `|date|source|expires|reason`.
fn text_name(line: &str) -> Option<&str> {
    let name = line.split(['|', ' ']).next()?.trim();
    (!name.is_empty() && !name.starts_with('#')).then_some(name)
}

/// Returns the valid player name in an entry of a JSON list.
fn entry_name(entry: &Value) -> Option<&str> {
    entry["name"].as_str().filter(|name| is_valid_name(name))
}

/// Reads a JSON list. A missing or empty file counts as an empty list.
///
/// # Errors
///
/// Returns an error if the file cannot be read or is not a JSON list.
fn read_json(path: &Path) -> Result<Vec<Value>> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(vec![]),
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is damaged", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Asks Mojang for an account's ID and the exact spelling of its name.
///
/// # Errors
///
/// Returns an error if Mojang cannot be reached, sends an unexpected reply, or knows no account
/// with this name.
pub fn look_up(name: &str) -> Result<(String, String)> {
    let url = format!("https://api.mojang.com/users/profiles/minecraft/{name}");
    let response = http::client()?.get(url).send().context("could not reach Mojang to look up the player")?;
    if matches!(response.status().as_u16(), 204 | 404) {
        bail!("there is no Minecraft account named \"{name}\"");
    }
    let account: Value = response.error_for_status()?.json()?;
    let (id, name) = (account["id"].as_str(), account["name"].as_str());
    let (id, name) = id.zip(name).filter(|(id, _)| id.len() == 32 && id.is_ascii()).context("unexpected reply from Mojang")?;
    Ok((dashed(id), name.into()))
}

/// Returns the ID that a server without account checks gives to a player name.
fn offline_uuid(name: &str) -> String {
    let mut bytes: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}")).into();
    bytes[6] = bytes[6] & 0x0f | 0x30;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    dashed(&bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

/// Inserts the dashes into an ID of 32 hexadecimal digits.
///
/// # Panics
///
/// Panics if the ID is shorter than 20 characters.
fn dashed(id: &str) -> String {
    format!("{}-{}-{}-{}-{}", &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..])
}

/// Finds a player joining or leaving in a log line.
///
/// Returns the player's name and whether they are online now.
pub fn presence(line: &str) -> Option<(&str, bool)> {
    let (_, message) = line.split_once("INFO]: ").or_else(|| line.split_once("[INFO] "))?;
    if let Some((name, rest)) = message.split_once("[/")
        && rest.contains("] logged in with entity id ")
        && is_valid_name(name.trim_end())
    {
        return Some((name.trim_end(), true));
    }
    let name = message.split(' ').next()?;
    let rest = &message[name.len()..];
    (is_valid_name(name) && (rest.starts_with(" lost connection: ") || rest == " left the game")).then_some((name, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "2012-03-29";
    const NEW: &str = "2026-12-17";

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mcserv-players-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lists_can_be_changed_in_both_formats() {
        for released in [OLD, NEW] {
            let dir = dir(released);
            set(&dir, released, List::Whitelist, "Notch", true, false).unwrap();
            set(&dir, released, List::Whitelist, "notch", true, false).unwrap();
            set(&dir, released, List::Bans, "Herobrine", true, false).unwrap();
            let players = read(&dir, released, &["Notch".into()]);
            assert_eq!(players.len(), 2, "{players:?}");
            assert!(players[0].online && players[0].whitelisted && !players[0].banned);
            assert!(players[1].banned);
            set(&dir, released, List::Whitelist, "NOTCH", false, false).unwrap();
            assert!(!read(&dir, released, &["Notch".into()])[0].whitelisted);
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn damaged_lists_are_never_overwritten() {
        let dir = dir("damaged");
        fs::write(dir.join("ops.json"), "[{\"name\": \"Not").unwrap();
        assert!(set(&dir, NEW, List::Operators, "Notch", true, false).is_err());
        assert_eq!(fs::read_to_string(dir.join("ops.json")).unwrap(), "[{\"name\": \"Not");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_ban_lines_have_columns() {
        assert_eq!(text_name("notch|2013-01-01 00:00:00 +0000|CONSOLE|Forever|Banned"), Some("notch"));
        assert_eq!(text_name("dinnerbone griefing a lot"), Some("dinnerbone"));
        assert_eq!(text_name("# victim name | ban date"), None);
    }

    #[test]
    fn offline_ids_match_what_minecraft_makes() {
        assert_eq!(offline_uuid("Notch"), "b50ad385-829d-3141-a216-7e7d7539ba7f");
    }

    #[test]
    fn notices_players_coming_and_going() {
        let joined = "[12:00:00] [Server thread/INFO]: Notch[/127.0.0.1:5000] logged in with entity id 7 at (0, 0, 0)";
        assert_eq!(presence(joined), Some(("Notch", true)));
        assert_eq!(presence("2012-04-01 12:00:00 [INFO] Notch [/127.0.0.1:5000] logged in with entity id 7 at (0)"), Some(("Notch", true)));
        assert_eq!(presence("[12:00:00 INFO]: Notch lost connection: Disconnected"), Some(("Notch", false)));
        assert_eq!(presence("[12:00:00 INFO]: Notch left the game"), Some(("Notch", false)));
        assert_eq!(presence("[12:00:00 INFO]: <Notch> jeb_ left the game"), None);
        assert_eq!(presence("[12:00:00 INFO]: [Not Secure] <Notch> jeb_ lost connection: x"), None);
    }
}
