//! Everything the TUI can ask for.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use super::Service;
use super::jobs::{Needs, mark_played};
use crate::addons;
use crate::protocol::{Command, Phase, Tone};
use crate::provisioner::cfgmaker::JarType;
use crate::provisioner::jarinstaller;
use crate::server::players::{self, List};
use crate::server::{properties, server_dir, session, state_dir};
use crate::worlds::{self, backups};

/// Managed elsewhere in the TUI, or fixed by the container.
pub const HIDDEN_PROPERTIES: [&str; 9] = [
    "server-port",
    "server-ip",
    "level-name",
    "level-seed",
    "level-type",
    "generate-structures",
    "generator-settings",
    "hardcore",
    "white-list",
];

/// What to show before the server has written its own list.
pub const FIRST_PROPERTIES: [(&str, &str); 8] = [
    ("motd", "A Minecraft Server"),
    ("difficulty", "easy"),
    ("gamemode", "survival"),
    ("force-gamemode", "false"),
    ("max-players", "20"),
    ("view-distance", "10"),
    ("spawn-protection", "16"),
    ("online-mode", "true"),
];

impl Service {
    pub fn execute(self: &Arc<Self>, command: Command) -> Result<()> {
        match command {
            Command::Start { accept_risk } => self.begin_start(accept_risk, false),
            Command::Stop => self.begin_stop(),
            Command::Kill => self.kill(),
            Command::Restart { accept_risk } => self.begin_restart(accept_risk),
            Command::SetJarType(jar_type) => self.set_jar_type(jar_type),
            Command::SetVersion(version) => {
                // Someone else can have picked another jar type in the meantime
                let jar_type = self.jar_type()?;
                ensure!(
                    self.versions(jar_type)?.iter().any(|offered| offered.id == version),
                    "{jar_type} has no version {version}"
                );
                self.change_config(|config| config.server.version = version)
            }
            Command::ShowSnapshots { jar_type, shown } => {
                self.change_config(|config| config.snapshots.set(jar_type, shown))
            }
            Command::SetBackups { every, keep } => {
                ensure!((1..=100).contains(&keep) && every <= 60 * 24 * 365, "that isn't a valid backup setting");
                let before = self.state().config.as_ref().map(|config| config.backups.every);
                self.change_config(|config| {
                    config.backups.every = every;
                    config.backups.keep = keep;
                })?;
                // A new timer counts from now
                if before != Some(every) { self.note_backup_time() } else { Ok(()) }
            }
            Command::Console(command) => self.type_command(&command),
            Command::SetWhitelist(on) => self.set_whitelist(on),
            Command::SetPlayer { name, list, listed } => self.set_player(&name, list, listed),
            Command::Kick(name) => {
                ensure!(self.state().online.contains(&name), "{name} isn't online anymore");
                session::send(&format!("kick {name}"))
            }
            Command::CreateWorld(world) => {
                let _job = self.claim("Creating a world", Needs::Side)?;
                worlds::create(&world)
            }
            Command::SelectWorld { name, restart } => self.select_world(&name, restart),
            Command::RenameWorld { from, to } => self.rename_world(&from, &to),
            Command::DeleteWorld(name) => self.delete_world(&name),
            Command::DeleteBackups(name) => {
                let _job = self.claim("Deleting backups", Needs::Side)?;
                backups::delete_all(&name)
            }
            Command::DownloadWorld(name) => self.begin_download_world(name),
            Command::BackUp => self.begin_backup(),
            Command::LoadBackup(file) => self.begin_load_backup(file),
            Command::DeleteBackup(file) => {
                let _job = self.claim("Deleting a backup", Needs::Side)?;
                backups::delete(&self.active_world()?, &file)
            }
            Command::DownloadBackup(file) => self.begin_download_backup(file),
            Command::CheckUpload { kind, name } => self.begin_check(kind, name),
            Command::Import(name) => self.import(&name),
            Command::CancelImport => {
                self.drop_checked();
                Ok(())
            }
            Command::DeleteUpload(name) => {
                self.drop_checked();
                super::transfer::remove(&self.upload_path(&name)?)
            }
            Command::DeleteAddon(file) => {
                addons::delete(self.jar_type()?, &file)?;
                self.note_change();
                Ok(())
            }
            Command::SetProperty { key, value } => self.set_property(&key, value),
        }
    }

    /// Keeps the version if the new jar type has it too, and takes its newest one otherwise.
    fn set_jar_type(&self, jar_type: JarType) -> Result<()> {
        let versions = self.versions(jar_type)?;
        let current = self.state().config.as_ref().context("the config isn't available yet")?.server.version.clone();
        let same = versions.iter().find(|version| version.id == current);
        let newest = || versions.iter().find(|version| !version.preview);
        let version = same.or_else(newest).or(versions.first()).context("there are no versions to choose from")?.clone();
        self.change_config(|config| {
            config.server.jar_type = jar_type;
            config.server.version = version.id.clone();
        })?;
        if jar_type == JarType::Paper && matches!(version.note.as_str(), "alpha" | "beta") {
            let text = format!("Paper only has {} builds of {} so far, they can have more bugs", version.note, version.id);
            self.say(Tone::Bad, text);
        }
        Ok(())
    }

    fn type_command(&self, command: &str) -> Result<()> {
        // Slashes are for the chat, old versions don't know what to do with them here
        let command = command.trim().trim_start_matches('/');
        if command.is_empty() {
            return Ok(());
        }
        ensure!(command.len() <= 1000, "the command is too long");
        ensure!(session::is_running(), "the server isn't running");
        self.log().push(format!("> {command}"));
        mark_played(&self.active_world()?);
        session::send(command)
    }

    fn set_whitelist(&self, on: bool) -> Result<()> {
        if self.accepts_commands()? {
            session::send(if on { "whitelist on" } else { "whitelist off" })?;
            thread::sleep(Duration::from_millis(400)); // for the server to update its files
            return Ok(());
        }
        self.set_properties(BTreeMap::from([("white-list".into(), on.to_string())]))
    }

    fn set_player(&self, name: &str, list: List, listed: bool) -> Result<()> {
        ensure!(players::is_valid_name(name), "player names have up to 16 letters, numbers and underscores");
        let dir = server_dir()?;
        let online_mode = properties::get(&properties::read(&dir)?, "online-mode") != Some("false");
        let released = self.installed_released();
        if !self.accepts_commands()? {
            return players::set(&dir, &released, list, name, listed, online_mode);
        }
        let known = self.state().snapshot.player_list.iter().any(|player| player.name.eq_ignore_ascii_case(name));
        let name = if listed && !known && online_mode { players::look_up(name)?.1 } else { name.to_string() };
        session::send(&list.command(&name, listed))?;
        thread::sleep(Duration::from_millis(400));
        Ok(())
    }

    /// Whether to go through the console. While starting or stopping, neither way is safe.
    fn accepts_commands(&self) -> Result<bool> {
        let state = self.state();
        match state.phase() {
            Phase::Running => Ok(true),
            Phase::Stopped if state.main_job.is_none() => Ok(false),
            _ => bail!("wait until the server is done starting or stopping"),
        }
    }

    /// The version whose files are in the server folder, which isn't always the selected one.
    pub fn installed_released(&self) -> String {
        let installed = server_dir().ok().and_then(|dir| jarinstaller::installed_jar(&dir));
        installed.map_or_else(|| self.state().snapshot.released.clone(), |jar| jar.released)
    }

    fn select_world(self: &Arc<Self>, name: &str, restart: bool) -> Result<()> {
        ensure!(worlds::exists(name)? || self.state().snapshot.worlds.iter().any(|world| world.name == name), "there is no such world");
        {
            let _job = self.claim("Switching worlds", Needs::Both)?;
            let change = BTreeMap::from([("level-name".to_string(), name.to_string())]);
            if !session::is_running() {
                properties::write(&server_dir()?, &change)?;
                return Ok(());
            }
            Self::change_pending(|pending| {
                pending.extend(change);
                Ok(())
            })?;
            self.note_change();
        }
        if !restart {
            return Ok(());
        }
        super::monitor::refresh(self); // the risk is about the new world now
        self.begin_restart(false)
    }

    /// Makes sure nothing is using a world. Returns whether it's the active one.
    fn ensure_unused(&self, name: &str) -> Result<bool> {
        let active = self.active_world()? == name;
        ensure!(!(active && session::is_running()), "stop the server first, it's using this world");
        ensure!(self.state().snapshot.worlds.iter().any(|world| world.name == name), "there is no such world");
        Ok(active)
    }

    fn rename_world(&self, from: &str, to: &str) -> Result<()> {
        let _job = self.claim("Renaming a world", Needs::Both)?;
        let active = self.ensure_unused(from)?;
        if from == to {
            return Ok(());
        }
        worlds::rename(from, to)?;
        let played = state_dir()?.join("played");
        fs::rename(played.join(from), played.join(to)).ok();
        if active {
            properties::write(&server_dir()?, &BTreeMap::from([("level-name".into(), to.into())]))?;
        }
        self.change_pending_world(from, Some(to))
    }

    fn delete_world(&self, name: &str) -> Result<()> {
        let _job = self.claim("Deleting a world", Needs::Both)?;
        let active = self.ensure_unused(name)?;
        worlds::delete(name, active)?;
        fs::remove_file(state_dir()?.join("played").join(name)).ok();
        self.change_pending_world(name, None)?;
        self.say(Tone::Info, format!("Deleted the world \"{name}\""));
        Ok(())
    }

    /// Keeps a switch that's waiting for a restart from pointing to a world that's gone.
    fn change_pending_world(&self, from: &str, to: Option<&str>) -> Result<()> {
        Self::change_pending(|pending| {
            if pending.get("level-name").is_some_and(|name| name == from) {
                match to {
                    Some(to) => pending.insert("level-name".into(), to.into()),
                    None => pending.remove("level-name"),
                };
            }
            Ok(())
        })
    }

    fn set_property(&self, key: &str, value: String) -> Result<()> {
        let known = self.state().snapshot.properties.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
        let current = known.filter(|_| !HIDDEN_PROPERTIES.contains(&key)).context("this version has no such setting")?;
        ensure!(!value.chars().any(char::is_control) && value.len() <= 4000, "that text can't be used");
        if let Some(choices) = properties::choices(key) {
            ensure!(choices.contains(&value.as_str()), "that isn't one of the choices");
        } else if properties::is_text(key) {
            // anything goes
        } else if matches!(current.as_str(), "true" | "false") {
            ensure!(matches!(value.as_str(), "true" | "false"), "this setting is either on or off");
        } else if current.parse::<i64>().is_ok() {
            ensure!(value.parse::<i64>().is_ok(), "this setting has to be a whole number");
        }
        self.set_properties(BTreeMap::from([(key.into(), value)]))
    }
}
