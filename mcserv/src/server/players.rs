//! The whitelist, operators and bans. While the server runs they're changed through its console,
//! and while it's stopped by editing the same files it reads. Those are JSON since 1.7.6 and plain
//! text before that.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::write_file;
use crate::provisioner::http;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum List {
    Whitelist,
    Operators,
    Bans,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Player {
    pub name: String,
    pub online: bool,
    pub whitelisted: bool,
    pub operator: bool,
    pub banned: bool,
}

impl List {
    const ALL: [List; 3] = [List::Whitelist, List::Operators, List::Bans];

    fn json_name(self) -> &'static str {
        match self {
            List::Whitelist => "whitelist.json",
            List::Operators => "ops.json",
            List::Bans => "banned-players.json",
        }
    }

    fn text_name(self) -> &'static str {
        match self {
            List::Whitelist => "white-list.txt",
            List::Operators => "ops.txt",
            List::Bans => "banned-players.txt",
        }
    }

    /// The console command that puts a player on or off this list.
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

pub fn is_valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Everyone who is online, on a list, or has played before, with those online first.
pub fn read(server_dir: &Path, released: &str, online: &[String]) -> Vec<Player> {
    let mut players: BTreeMap<String, Player> = BTreeMap::new();
    let mut entry = |name: &str, change: &dyn Fn(&mut Player)| {
        // Old versions store names in lowercase, prefer the real spelling if it's known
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

/// Puts a player on or off a list while the server is stopped.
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

fn names(server_dir: &Path, released: &str, list: List) -> Vec<String> {
    if uses_text(released) {
        let text = fs::read_to_string(server_dir.join(list.text_name())).unwrap_or_default();
        text.lines().filter_map(text_name).map(String::from).collect()
    } else {
        let entries = read_json(&server_dir.join(list.json_name())).unwrap_or_default();
        entries.iter().filter_map(entry_name).map(String::from).collect()
    }
}

/// 1.7.6 brought account IDs, and the new files with them.
fn uses_text(released: &str) -> bool {
    released < "2014-04-01"
}

/// Bans have more columns after the name: `name|date|source|expires|reason`.
fn text_name(line: &str) -> Option<&str> {
    let name = line.split(['|', ' ']).next()?.trim();
    (!name.is_empty() && !name.starts_with('#')).then_some(name)
}

fn entry_name(entry: &Value) -> Option<&str> {
    entry["name"].as_str().filter(|name| is_valid_name(name))
}

fn read_json(path: &Path) -> Result<Vec<Value>> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(vec![]),
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is damaged", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Asks Mojang for an account's ID and the exact spelling of its name.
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

/// Servers that don't check accounts make up an ID from the name.
fn offline_uuid(name: &str) -> String {
    let mut bytes: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}")).into();
    bytes[6] = bytes[6] & 0x0f | 0x30;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    dashed(&bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

fn dashed(id: &str) -> String {
    format!("{}-{}-{}-{}-{}", &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..])
}

/// Notices players coming and going in a log line, whichever version wrote it.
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
