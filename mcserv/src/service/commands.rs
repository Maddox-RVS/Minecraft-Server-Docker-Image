//! The commands that the service accepts from the TUI.

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use super::Service;
use super::jobs::{Needs, RESTART_HINT, mark_played};
use super::monitor::next_backup;
use crate::addons;
use crate::protocol::{Command, Phase, Tone};
use crate::provisioner::cfgmaker::JarType;
use crate::provisioner::jarinstaller;
use crate::schedule::ClockTime;
use crate::server::icon::{self, Icon};
use crate::server::pack::Link;
use crate::server::players::{self, List};
use crate::server::{properties, server_dir, session, state_dir};
use crate::worlds::{self, World, WorldState, backups, packs};

/// The options that the Settings tab does not show.
///
/// The service sets them itself or changes them through other commands.
const HIDDEN_PROPERTIES: [&str; 9] = [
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

/// Returns whether the Settings tab leaves an option out.
///
/// That includes everything about RCON, queries and the management server. The container does not
/// open their ports, and a management server without a certificate keeps Minecraft from starting.
pub fn is_hidden(key: &str) -> bool {
    HIDDEN_PROPERTIES.contains(&key) || key.contains("rcon") || key.contains("query") || key.starts_with("management-server-")
}

/// The options to show until the server has written its own list, with their default values.
pub const FIRST_PROPERTIES: [(&str, &str); 9] = [
    ("motd", "A Minecraft Server"),
    ("difficulty", "easy"),
    ("gamemode", "survival"),
    ("force-gamemode", "false"),
    ("max-players", "20"),
    ("view-distance", "10"),
    ("spawn-protection", "16"),
    ("online-mode", "true"),
    ("resource-pack", ""),
];

/// The maximum number of times of day on a list.
const MAX_TIMES: usize = 24;

/// Checks that a time of day can be added to a list.
///
/// # Errors
///
/// Returns an error if the time is already on the list, or the list is full.
fn check_new_time(times: &[ClockTime], added: ClockTime) -> Result<()> {
    ensure!(!times.contains(&added), "{added} is already on the list");
    ensure!(times.len() < MAX_TIMES, "there can't be more than {MAX_TIMES} times");
    Ok(())
}

impl Service {
    /// Carries out a command.
    ///
    /// Longer work is started in the background. In that case the method returns as soon as the
    /// work is accepted.
    ///
    /// # Errors
    ///
    /// Returns an error if the command is invalid, conflicts with work in progress, or fails.
    pub fn execute(self: &Arc<Self>, command: Command) -> Result<()> {
        match command {
            Command::Start { accept_risk } => self.begin_start(accept_risk, false),
            Command::Stop => self.begin_stop(),
            Command::Kill => {
                {
                    // The question can still be open after the server stopped, or started again
                    let state = self.state();
                    ensure!(state.phase() == Phase::Stopping && state.main_job.is_none(), "the server isn't stuck anymore");
                }
                self.kill()
            }
            Command::Restart { accept_risk } => self.begin_restart(accept_risk),
            Command::SetJarType { jar_type, clear_addons } => self.set_jar_type(jar_type, clear_addons),
            Command::SetVersion { version, clear_addons } => {
                // Another login can have selected another jar type in the meantime
                let jar_type = self.jar_type()?;
                ensure!(
                    self.versions(jar_type)?.iter().any(|offered| offered.id == version),
                    "{jar_type} has no version {version}"
                );
                self.switch(jar_type, version, clear_addons)
            }
            Command::ShowSnapshots { jar_type, shown } => {
                self.change_config(|config| config.snapshots.set(jar_type, shown))
            }
            Command::AddBackupTime(time) => self.add_backup_time(time),
            Command::RemoveBackupTime(time) => {
                self.change_config(|config| config.backups.times.retain(|kept| *kept != time))
            }
            Command::AddRestartTime(time) => {
                let current = self.state().config.as_ref().map(|config| config.restarts.times.clone()).unwrap_or_default();
                check_new_time(&current, time)?;
                self.change_config(|config| {
                    config.restarts.times.push(time);
                    config.restarts.times.sort();
                })
            }
            Command::RemoveRestartTime(time) => {
                self.change_config(|config| config.restarts.times.retain(|kept| *kept != time))
            }
            Command::SetBackupKeep(keep) => {
                ensure!((1..=100).contains(&keep), "that isn't a valid number of backups");
                self.change_config(|config| config.backups.keep = keep)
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
                worlds::create(&world)?;
                self.use_only_world()
            }
            Command::SelectWorld { name, restart } => self.select_world(&name, restart),
            Command::RenameWorld { from, to } => self.rename_world(&from, &to),
            Command::DeleteWorld(name) => self.delete_world(&name),
            Command::DeleteBackups(name) => {
                let active = self.active_world()? == name;
                let _job = self.claim("Deleting backups", if active { Needs::Both } else { Needs::Side })?;
                backups::delete_all(&name)?;
                if active { self.replace_missing_world(true) } else { Ok(()) }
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
            Command::ImportAll { world } => self.begin_import_all(world),
            Command::SetPackAddress(address) => {
                let properties = self.state().snapshot.properties.clone();
                let link = properties::get(&properties, "resource-pack").and_then(Link::parse);
                self.use_pack(&address, &link.context("there is no uploaded resource pack")?.checksum)
            }
            Command::UseIcon(link) => {
                self.use_icon(&Icon::download(&link)?)?;
                self.say(Tone::Good, "Changed the server icon");
                Ok(())
            }
            Command::RemoveIcon => {
                icon::remove()?;
                self.note_change();
                Ok(())
            }
            Command::UseResourcePack(project) => self.use_modrinth_pack(&project),
            Command::CancelImport => {
                self.drop_checked();
                Ok(())
            }
            Command::DeleteUpload(name) => {
                self.drop_checked();
                super::transfer::remove(&self.upload_path(&name)?)
            }
            Command::SetAddonEnabled { file, enabled } => {
                let _job = self.claim("Changing an add-on", Needs::Both)?;
                ensure!(!session::is_running(), "stop the server first");
                addons::set_enabled(self.jar_type()?, &file, enabled)
            }
            Command::InstallAddons { world, releases } => self.begin_install(world, releases),
            Command::SetPackEnabled { world, file, enabled } => {
                let _job = self.claim("Changing a data pack", Needs::Both)?;
                let partly = packs::set_enabled(&world, &file, enabled)?;
                self.finish_pack_change(&world, if enabled { "Enabled" } else { "Disabled" }, file, partly)
            }
            Command::DeletePack { world, file } => {
                let _job = self.claim("Deleting a data pack", Needs::Both)?;
                match packs::delete(&world, &file)? {
                    Some(partly) => self.finish_pack_change(&world, "Removed", file, partly),
                    None => Ok(()), // the server was not using it
                }
            }
            Command::DeleteAddon(file) => {
                let _job = self.claim("Deleting an add-on", Needs::Both)?;
                ensure!(!session::is_running(), "stop the server first");
                addons::delete(self.jar_type()?, &file)
            }
            Command::SetProperty { key, value } => self.set_property(&key, value),
        }
    }

    /// Applies a change to a data pack to the running server, and tells the user if that needs a
    /// restart.
    ///
    /// # Errors
    ///
    /// Returns an error in the same cases as [`Self::reload_packs`].
    fn finish_pack_change(&self, world: &str, change: &str, file: String, partly: bool) -> Result<()> {
        let name = packs::label(&file).to_string();
        if self.reload_packs(world, change, &[file], partly)? {
            self.say(Tone::Good, format!("{change} {name}{RESTART_HINT}"));
        }
        Ok(())
    }

    /// Lets players download a resource pack from Modrinth.
    ///
    /// # Errors
    ///
    /// Returns an error if the version has no resource packs, the pack has no fitting version, a
    /// request fails, or the options cannot be changed.
    fn use_modrinth_pack(&self, project: &str) -> Result<()> {
        let link = self.catalog.pack_link(&self.resource_pack_target()?, project)?;
        let known = properties::get(&self.state().snapshot.properties, "resource-pack").is_some();
        ensure!(known, "this version has no such setting");
        let mut changes = self.pack_checksum(&link.sha1);
        changes.insert("resource-pack".into(), link.url);
        self.set_properties(changes)?;
        if !link.needs.is_empty() {
            self.say(Tone::Info, format!("{} only works fully for players who also have {}", link.title, link.needs.join(", ")));
        }
        Ok(())
    }

    /// Adds a time of day for automatic backups.
    ///
    /// # Errors
    ///
    /// Returns an error if the time is already on the list, there would be more than
    /// [`MAX_TIMES`], or the settings cannot be saved.
    fn add_backup_time(&self, added: ClockTime) -> Result<()> {
        let current = self.state().config.as_ref().map(|config| config.backups.times.clone()).unwrap_or_default();
        check_new_time(&current, added)?;
        // A new time that already passed today starts tomorrow. A backup that is due stays due.
        if next_backup(&current) != Some(0) {
            self.note_backup_time()?;
        }
        self.change_config(|config| {
            let times = &mut config.backups.times;
            times.push(added);
            times.sort();
            times.dedup();
        })
    }

    /// Selects a jar type, and a version that it offers.
    ///
    /// The current version is kept if the jar type offers it. Otherwise the newest version that is
    /// not a preview is selected.
    ///
    /// # Errors
    ///
    /// Returns an error if the version list is not available or empty, or [`Self::switch`] fails.
    fn set_jar_type(&self, jar_type: JarType, clear_addons: bool) -> Result<()> {
        let versions = self.versions(jar_type)?;
        let current = self.state().config.as_ref().context("the config isn't available yet")?.server.version.clone();
        let same = versions.iter().find(|version| version.id == current);
        let newest = || versions.iter().find(|version| !version.preview);
        let version = same.or_else(newest).or(versions.first()).context("there are no versions to choose from")?.clone();
        self.switch(jar_type, version.id.clone(), clear_addons)?;
        if jar_type == JarType::Paper && matches!(version.note.as_str(), "alpha" | "beta") {
            let text = format!("Paper only has {} builds of {} so far, they can have more bugs", version.note, version.id);
            self.say(Tone::Bad, text);
        }
        Ok(())
    }

    /// Selects a jar type and version, and deletes all add-ons if that is a change.
    ///
    /// # Errors
    ///
    /// Returns an error if there are add-ons and `clear_addons` is not set or the server is not
    /// off, another job holds the side slot, the config cannot be saved, or an add-on cannot be
    /// deleted.
    fn switch(&self, jar_type: JarType, version: String, clear_addons: bool) -> Result<()> {
        let current = self.state().config.as_ref().context("the config isn't available yet")?.server.clone();
        if current.jar_type == jar_type && current.version == version {
            return Ok(());
        }
        // Keeps add-ons for the old version from being installed in the meantime
        let _job = self.claim("Switching the version", Needs::Side)?;
        // Keeps the server from starting while its add-ons are deleted
        let _main_job = if addons::count() > 0 {
            ensure!(clear_addons, "this deletes all plugins and mods, so it has to be confirmed first");
            let job = self.claim("Switching the version", Needs::Main)?;
            ensure!(!session::is_running(), "stop the server first, because this deletes all plugins and mods");
            Some(job)
        } else {
            None
        };
        let name = format!("{jar_type} {version}");
        self.change_config(|config| {
            config.server.jar_type = jar_type;
            config.server.version = version;
        })?;
        let count = addons::clear().context("the version was changed, but not all plugins and mods could be deleted")?;
        if count > 0 {
            self.say(Tone::Good, format!("Switched to {name} and deleted the old plugins and mods ({count})"));
        }
        Ok(())
    }

    /// Sends a command to the server's console and adds it to the log.
    ///
    /// Slashes at the start are removed.
    ///
    /// # Errors
    ///
    /// Returns an error if the command is longer than 1000 bytes, or the server is not running or
    /// cannot be reached.
    fn type_command(&self, command: &str) -> Result<()> {
        // Old versions do not accept a slash before a command in the console
        let command = command.trim().trim_start_matches('/');
        if command.is_empty() {
            return Ok(());
        }
        ensure!(command.len() <= 1000, "the command is too long");
        ensure!(session::is_running(), "the server isn't running");
        self.log().push(format!("> {command}"));
        mark_played(&self.active_world()?);
        self.state().answer = None; // from here on, the output belongs to this command
        session::send(command)
    }

    /// Turns the whitelist on or off, through the console if the server is running.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is starting or stopping, or the change cannot be made.
    fn set_whitelist(&self, on: bool) -> Result<()> {
        if self.accepts_commands()? {
            session::send(if on { "whitelist on" } else { "whitelist off" })?;
            thread::sleep(Duration::from_millis(400)); // the next snapshot reads the files that the server updates now
            return Ok(());
        }
        self.set_properties(BTreeMap::from([("white-list".into(), on.to_string())]))
    }

    /// Puts a player on a list or takes them off it, through the console if the server is running.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is invalid, the account does not exist, the server is starting
    /// or stopping, or the change cannot be made.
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

    /// Returns whether changes go through the console, rather than straight into the server's
    /// files.
    ///
    /// # Errors
    ///
    /// Returns an error while the server is starting or stopping, or other work involves it.
    fn accepts_commands(&self) -> Result<bool> {
        let state = self.state();
        match state.phase() {
            Phase::Running => Ok(true),
            Phase::Stopped if state.main_job.is_none() => Ok(false),
            _ => bail!("wait until the server is done starting or stopping"),
        }
    }

    /// Returns the release date of the installed version.
    ///
    /// If no jar is installed, this is the release date of the selected version.
    pub fn installed_released(&self) -> String {
        let installed = server_dir().ok().and_then(|dir| jarinstaller::installed_jar(&dir));
        installed.map_or_else(|| self.state().snapshot.released.clone(), |jar| jar.released)
    }

    /// Makes a world the active one.
    ///
    /// While the server is running, the change waits for the next start. With `restart`, the server
    /// restarts right away.
    ///
    /// # Errors
    ///
    /// Returns an error if the world does not exist, other work is in progress, the change cannot
    /// be saved, or the restart is refused.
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
        super::monitor::refresh(self); // `begin_restart` reads the risk from the snapshot, which still describes the old world
        self.begin_restart(false)
    }

    /// Checks that a world exists and is not in use, and returns whether it is the active one.
    ///
    /// # Errors
    ///
    /// Returns an error if the running server uses the world, or the world does not exist.
    fn ensure_unused(&self, name: &str) -> Result<bool> {
        let active = self.active_world()? == name;
        ensure!(!(active && session::is_running()), "stop the server first, it's using this world");
        ensure!(self.state().snapshot.worlds.iter().any(|world| world.name == name), "there is no such world");
        Ok(active)
    }

    /// Renames a world, along with everything that refers to it.
    ///
    /// # Errors
    ///
    /// Returns an error if the world is in use, the new name is not allowed or taken, other work is
    /// in progress, or a file cannot be renamed.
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

    /// Selects another world if the active one is missing.
    ///
    /// This is the first one in the list. If there is none, it is a name for the default world, which
    /// the next start generates. A deleted world that still has backups counts as missing, unless
    /// `keep_deleted` is set. Nothing happens while the server is running.
    ///
    /// # Errors
    ///
    /// Returns an error if the change cannot be saved.
    fn replace_missing_world(&self, keep_deleted: bool) -> Result<()> {
        if session::is_running() {
            return Ok(());
        }
        let active = self.active_world()?;
        let worlds = worlds::list(&active, false)?;
        let usable = |world: &&World| world.state != WorldState::OnlyBackups;
        if worlds.iter().any(|world| world.active && (keep_deleted || usable(&world))) {
            return Ok(());
        }
        let next = worlds.iter().find(usable).map(|world| world.name.clone());
        let name = next.unwrap_or_else(|| worlds::free_name(worlds::DEFAULT_WORLD));
        Self::change_pending(|pending| {
            pending.remove("level-name");
            Ok(())
        })?;
        properties::write(&server_dir()?, &BTreeMap::from([("level-name".into(), name)]))
    }

    /// Makes a world that was just added the active one if there was none.
    ///
    /// Nothing happens while a start is being prepared, because it has chosen its world already.
    ///
    /// # Errors
    ///
    /// Returns an error if the change cannot be saved.
    pub fn use_only_world(&self) -> Result<()> {
        if self.state().main_job.is_some() { Ok(()) } else { self.replace_missing_world(true) }
    }

    /// Deletes a world and what is recorded about it. Its backups are kept.
    ///
    /// If it was the active world, another one takes its place.
    ///
    /// # Errors
    ///
    /// Returns an error if the world is in use or does not exist, other work is in progress, or a
    /// file cannot be removed.
    fn delete_world(&self, name: &str) -> Result<()> {
        let _job = self.claim("Deleting a world", Needs::Both)?;
        let active = self.ensure_unused(name)?;
        worlds::delete(name)?;
        fs::remove_file(state_dir()?.join("played").join(name)).ok();
        self.change_pending_world(name, None)?;
        if active {
            self.replace_missing_world(false)?;
        }
        self.say(Tone::Info, format!("Deleted the world \"{name}\""));
        Ok(())
    }

    /// Updates a pending switch to the world `from`, after that world was renamed to `to` or
    /// deleted.
    ///
    /// # Errors
    ///
    /// Returns an error if the pending changes cannot be saved.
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

    /// Changes an option in `server.properties` after checking that the value fits it.
    ///
    /// # Errors
    ///
    /// Returns an error if the option is unknown or hidden, the value does not fit, or the change
    /// cannot be saved.
    fn set_property(&self, key: &str, value: String) -> Result<()> {
        let known = self.state().snapshot.properties.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
        let current = known.filter(|_| !is_hidden(key)).context("this version has no such setting")?;
        ensure!(!value.chars().any(char::is_control) && value.len() <= 4000, "that text can't be used");
        if let Some(choices) = properties::choices(key) {
            ensure!(choices.contains(&value.as_str()), "that isn't one of the choices");
        } else if properties::is_text(key) {
            // every text is valid
        } else if matches!(current.as_str(), "true" | "false") {
            ensure!(matches!(value.as_str(), "true" | "false"), "this setting is either on or off");
        } else if current.parse::<i64>().is_ok() {
            let number = value.parse().ok().context("this setting has to be a whole number")?;
            properties::check_number(key, number)?;
        }
        let mut changes = BTreeMap::from([(key.to_string(), value)]);
        if key == "resource-pack" {
            // The checksum belongs to the previous pack, and players refuse a pack that differs
            changes.extend(self.pack_checksum(""));
        }
        self.set_properties(changes)
    }
}
