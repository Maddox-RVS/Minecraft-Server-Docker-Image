//! Work that takes a while, such as starting the server or making a backup.
//!
//! There are two slots for jobs: one for work that the server has to wait for, and one for work
//! that can go on beside it. A job that needs an occupied slot is refused.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::json;

use super::{Checked, Service, monitor};
use crate::addons;
use crate::modrinth;
use crate::protocol::{Job, Phase, Review, Tone, UploadKind};
use crate::provisioner::cfgmaker::{self, Config, JarType, ServerConfig};
use crate::provisioner::jarinstaller::{self, InstalledJar};
use crate::provisioner::{find_download, paper};
use crate::server::icon::{self, Icon};
use crate::server::log::{self, LogFollower};
use crate::server::pack::{self, Link, PackKind};
use crate::server::{copy_file, java, log4shell, properties, server_dir, session, state_dir, transfer_dir, write_file};
use crate::worlds::{self, LastUsed, archive, backups, import, packs};

/// How long the server can take to stop.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the server can take to save its world for a backup.
const SAVE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a backup waits for the server to stop writing to the world.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(15);

/// The end of a message about data packs that a reload does not apply completely.
pub const RESTART_HINT: &str = ". Restart the server to apply all of it.";

/// The slots that a job takes up.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// Takes up the slot for work that involves the running server.
    Main,
    /// Takes up the slot for work that can go on while the server starts, stops or runs.
    Side,
    /// Takes up both slots.
    Both,
}

/// A job in progress, which frees its slots when it is dropped.
pub struct Running<'a> {
    /// The service that the job runs on.
    service: &'a Service,
    /// The slots that the job still holds.
    needs: Cell<Needs>,
}

impl Running<'_> {
    /// Changes the job's entry in the slot it holds.
    fn update(&self, change: impl Fn(&mut Job)) {
        let mut state = self.service.state();
        let slot = if self.needs.get() == Needs::Side { &mut state.side_job } else { &mut state.main_job };
        slot.iter_mut().for_each(change);
    }

    /// Shows the start of a step with unknown progress.
    fn step(&self, detail: impl Into<String>) {
        let detail = detail.into();
        self.update(|job| {
            job.detail = detail.clone();
            job.progress = None;
        });
    }

    /// Shows the progress in bytes. A `total` of 0 means that it is not known.
    fn progress(&self, done: u64, total: u64) {
        let detail = match total {
            0 => archive::size_text(done),
            _ => format!("{} / {}", archive::size_text(done), archive::size_text(total)),
        };
        let progress = (total > 0).then(|| (done as f64 / total as f64).min(1.0));
        self.update(|job| {
            job.detail = detail.clone();
            job.progress = progress;
        });
    }

    /// Frees the main slot of a job that holds both slots.
    fn free_server(&self) {
        if self.needs.get() == Needs::Both {
            self.service.state().main_job = None;
            self.needs.set(Needs::Side);
        }
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut state = self.service.state();
        if self.needs.get() != Needs::Side {
            state.main_job = None;
        }
        if self.needs.get() != Needs::Main {
            state.side_job = None;
        }
    }
}

impl Service {
    /// Takes the slots that a job needs.
    ///
    /// # Errors
    ///
    /// Returns an error if another job holds one of the slots.
    pub fn claim(&self, title: &str, needs: Needs) -> Result<Running<'_>> {
        let mut state = self.state();
        let main = state.main_job.as_ref().filter(|_| needs != Needs::Side);
        let side = state.side_job.as_ref().filter(|_| needs != Needs::Main);
        if let Some(job) = main.or(side) {
            bail!("wait until this is done first: {}", job.title);
        }
        let job = Job { title: title.into(), ..Default::default() };
        if needs != Needs::Side {
            state.cancel_start = false;
            state.main_job = Some(job.clone());
        }
        if needs != Needs::Main {
            state.side_job = Some(job);
        }
        Ok(Running { service: self, needs: Cell::new(needs) })
    }

    /// Runs a job on its own thread, and shows its message or error as activity when it ends.
    ///
    /// # Errors
    ///
    /// Returns an error if another job holds one of the slots. Errors of the work itself are shown
    /// as activity.
    fn spawn(
        self: &Arc<Self>,
        title: &str,
        needs: Needs,
        work: impl FnOnce(&Service, &Running) -> Result<String> + Send + 'static,
    ) -> Result<()> {
        // Claiming the slots here returns a conflict to the caller. The thread frees them.
        std::mem::forget(self.claim(title, needs)?);
        let service = self.clone();
        thread::spawn(move || {
            let job = Running { service: &service, needs: Cell::new(needs) };
            let result = catch_unwind(AssertUnwindSafe(|| work(&service, &job)))
                .unwrap_or_else(|_| Err(anyhow!("something unexpected went wrong, see \"docker compose logs\"")));
            monitor::refresh(&service);
            match result {
                Ok(message) if message.is_empty() => {}
                Ok(message) => service.say(Tone::Good, message),
                Err(error) => service.say(Tone::Bad, format!("{error:#}")),
            }
            drop(job);
        });
        Ok(())
    }

    // ---- Starting and stopping ----

    /// Starts the server in the background.
    ///
    /// `automatic` marks a start after a crash or a restart of the container. Such a start keeps
    /// the crash history and the last launched version, and counts as a crash if it fails.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is already running or another job holds the main slot.
    pub fn begin_start(self: &Arc<Self>, accept_risk: bool, automatic: bool) -> Result<()> {
        ensure!(!session::is_running(), "the server is already running");
        self.spawn("Starting the server", Needs::Main, move |service, job| {
            if !automatic {
                service.forget_crashes();
            }
            let result = service.start(job, accept_risk, automatic);
            match &result {
                Err(error) if automatic && !error.is::<Unconfirmed>() => service.record_crash(&format!("{error:#}")),
                Err(_) if !service.is_stopping() && !session::is_running() => service.set_wanted(false)?,
                _ => {}
            }
            result
        })
    }

    /// Stops the server in the background, or cancels a start or restart that is in progress.
    ///
    /// # Errors
    ///
    /// Returns an error if another job holds the main slot.
    pub fn begin_stop(self: &Arc<Self>) -> Result<()> {
        {
            let mut state = self.state();
            state.restart_at = None;
            if state.main_job.as_ref().is_some_and(|job| ["Starting the server", "Restarting the server"].contains(&job.title.as_str())) {
                state.cancel_start = true;
                return Ok(());
            }
        }
        self.spawn("Stopping the server", Needs::Main, |service, _| {
            service.set_wanted(false)?;
            service.stop_server()?;
            Ok("Server stopped, the world is saved".into())
        })
    }

    /// Restarts the server in the background, or starts it if it is not running.
    ///
    /// If another jar is selected, its download is looked up before the server stops.
    ///
    /// # Errors
    ///
    /// Returns an error if there is a risk that is not accepted, or another job holds the main
    /// slot.
    pub fn begin_restart(self: &Arc<Self>, accept_risk: bool) -> Result<()> {
        if let Some(risk) = self.state().snapshot.risk.clone().filter(|_| !accept_risk) {
            bail!("{risk} Restart from the Server tab to confirm.");
        }
        self.spawn("Restarting the server", Needs::Main, move |service, job| {
            service.forget_crashes();
            // A version that cannot be installed is reported while the server still runs
            let wanted = service.config_or_default()?.server;
            if !jarinstaller::installed_jar(&server_dir()?).is_some_and(|jar| is_for(&jar, &wanted)) {
                job.step("Looking for the download");
                let (download, _) = find_download(wanted.jar_type, &wanted.version)?;
                java::find_java(download.java_version)?;
            }
            if session::is_running() {
                job.step("Saving and stopping");
                service.stop_server()?;
            }
            let result = service.start(job, accept_risk, false);
            if result.is_err() && !service.is_stopping() && !session::is_running() {
                service.set_wanted(false)?;
            }
            result
        })
    }

    /// Stops the server and waits until it is gone.
    ///
    /// # Errors
    ///
    /// Returns an error if the server does not stop within [`STOP_TIMEOUT`].
    fn stop_server(&self) -> Result<()> {
        session::stop(STOP_TIMEOUT)?;
        self.server_ended();
        Ok(())
    }

    /// Resets what is known about the run after an expected end of the server.
    pub fn server_ended(&self) {
        let mut state = self.state();
        state.was_running = false;
        state.ready = false;
        state.quitting = false;
        state.changed = false;
        state.online.clear();
        state.snapshot.players = None;
    }

    /// Ends the server's process without letting it save, and marks the server as not wanted.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is not running or the signal cannot be sent.
    pub fn kill(&self) -> Result<()> {
        self.set_wanted(false)?;
        let pid = session::pid().context("the server isn't running")?;
        let pid = rustix::process::Pid::from_raw(pid as i32).context("the server isn't running")?;
        rustix::process::kill_process(pid, rustix::process::Signal::KILL)?;
        while session::is_running() {
            thread::sleep(Duration::from_millis(50));
        }
        self.server_ended();
        self.say(Tone::Bad, "Forced the server to stop");
        Ok(())
    }

    /// Clears the crash history and cancels a planned restart.
    fn forget_crashes(&self) {
        let mut state = self.state();
        state.crashes.clear();
        state.crash = None;
        state.restart_at = None;
    }

    /// Installs the selected jar if needed, prepares the active world, launches the server and
    /// waits until it is ready.
    ///
    /// Returns the message to show afterwards.
    ///
    /// # Errors
    ///
    /// Returns an error if a step fails, the start is cancelled, a risk is not accepted, or the
    /// server stops before it is ready.
    fn start(&self, job: &Running, accept_risk: bool, automatic: bool) -> Result<String> {
        let dir = server_dir()?;
        let mut server = self.config_or_default()?.server;
        if automatic && let Some(launched) = launched() {
            server = launched; // a newly selected version waits for a start by hand
        }
        let jar = self.jar(job, &dir, &server)?;
        let (java_version, java) = java::find_java(jar.java_version)?;

        let current = properties::read(&dir)?;
        let world = Self::pending_properties().get("level-name").cloned().unwrap_or_else(|| worlds::active_name(&current));

        self.protect_world(job, &world, &jar, accept_risk)?;
        worlds::link_for_old_versions(&dir, &world, &jar.released)?;
        let prepared = worlds::prepare(&world, jar.jar_type, &jar.released)?;
        // Includes the changes made while the server was running or this start was preparing
        Self::change_pending(|changes| {
            for (key, value) in prepared {
                changes.insert(key.into(), value);
            }
            for key in ["difficulty", "gamemode"] {
                if let Some(value) = changes.get(key).map(String::as_str).or(properties::get(&current, key)) {
                    changes.insert(key.into(), properties::native_value(key, value, &jar.released));
                }
            }
            // Docker maps this fixed port to the one set in .env
            changes.insert("server-port".into(), "25565".into());
            changes.insert("server-ip".into(), String::new());
            // The Settings tab hides these, and they can keep the server from starting
            for key in ["management-server-enabled", "enable-rcon"] {
                if properties::get(&current, key) == Some("true") {
                    changes.insert(key.into(), "false".into());
                }
            }
            changes.insert("level-name".into(), world.clone());
            // The port and the version can have changed since the pack was uploaded
            let url = changes.get("resource-pack").map(String::as_str).or(properties::get(&current, "resource-pack"));
            let link = url.and_then(Link::parse);
            if let Some(link) = &link {
                changes.insert("resource-pack".into(), Link { port: pack_port(), ..link.clone() }.to_string());
                changes.insert(pack::checksum_option(&jar.released).into(), link.checksum.clone());
            }
            pack::clean(link.as_ref().map(|link| link.checksum.as_str()));
            properties::write(&dir, changes)?;
            changes.clear();
            Ok(())
        })?;
        // Without this file Minecraft exits on its first start
        write_file(&dir.join("eula.txt"), "# Accepted through mcserv: https://aka.ms/MinecraftEULA\neula=true\n")?;

        let existed = worlds::exists(&world)?;
        let action = if existed { "Loading" } else { "Creating" };
        self.say(Tone::Info, format!("{action} world \"{world}\" with Java {java_version}"));
        job.step(format!("{action} the world"));

        let follower = LogFollower::new(log::path(&dir, &jar.released));
        let since = self.log().next();
        let memory = java_memory(container_memory());
        let options = format!("-Xmx{}M {}", memory / 1024 / 1024, log4shell::protect(&dir, jar.jar_type, &jar.released)?);
        self.ensure_not_cancelled()?;
        {
            let mut state = self.state();
            state.follower = Some(follower);
            state.ready = false;
            state.quitting = false;
            state.online.clear();
            state.changed = !Self::pending_properties().is_empty();
            state.run_start = since;
            state.hung = false;
            state.usages.clear();
            state.memory_kills = memory_kills();
        }
        session::launch(&dir, &java, &options)?;
        self.state().was_running = true;
        self.set_wanted(true)?;
        write_file(&state_dir()?.join("launched.toml"), &toml::to_string(&server)?)?;
        let used = LastUsed { version: jar.version.clone(), released: jar.released.clone(), jar_type: jar.jar_type };
        worlds::set_last_used(&world, &used)?;
        if !existed {
            mark_played(&world);
        }

        if let Err(error) = self.wait_until_ready(job, since) {
            if !automatic && !self.is_stopping() {
                self.set_wanted(false)?;
            }
            return Err(error);
        }
        let whitelist = properties::get(&properties::read(&dir)?, "white-list") == Some("true");
        Ok(format!("Server is ready, {} can join", if whitelist { "only whitelisted players" } else { "anyone" }))
    }

    /// Checks whether the current start can go on.
    ///
    /// # Errors
    ///
    /// Returns an error if the start was cancelled or the container is stopping.
    fn ensure_not_cancelled(&self) -> Result<()> {
        ensure!(!self.is_stopping() && !self.state().cancel_start, "the start was cancelled");
        Ok(())
    }

    /// Returns the config, and creates the default one if there is none.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings file is invalid, or the default config cannot be created.
    fn config_or_default(&self) -> Result<Config> {
        if let Some(error) = &self.state().config_error {
            bail!("{error}");
        }
        if let Some(config) = &self.state().config {
            return Ok(config.clone());
        }
        let versions = self.versions(JarType::Vanilla)?;
        self.create_config(&versions)
    }

    /// Returns the config, and creates the default one from `versions` if there is none.
    ///
    /// # Errors
    ///
    /// Returns an error if `versions` contains no release, or the config cannot be saved.
    pub fn create_config(&self, versions: &[crate::provisioner::Version]) -> Result<Config> {
        let mut state = self.state();
        if let Some(config) = &state.config {
            return Ok(config.clone());
        }
        let config = cfgmaker::generate_config(versions)?;
        state.config = Some(config.clone());
        Ok(config)
    }

    /// Returns the selected jar, and downloads it if it is not installed.
    ///
    /// An installed Paper jar is replaced when a newer build of its version exists. If that
    /// download fails, the installed jar is used.
    ///
    /// # Errors
    ///
    /// Returns an error if the jar cannot be downloaded or no installed Java version can run it, or
    /// the start is cancelled.
    fn jar(&self, job: &Running, dir: &Path, wanted: &ServerConfig) -> Result<InstalledJar> {
        let installed = jarinstaller::installed_jar(dir)
            .filter(|jar| is_for(jar, wanted));
        if let Some(jar) = &installed {
            // Paper publishes new builds of released versions. A failed check keeps the current one.
            let newer = jar.jar_type == JarType::Paper
                && paper::download(&jar.version).is_ok_and(|newest| newest.build != jar.build);
            if !newer {
                return Ok(jar.clone());
            }
        }
        let name = match wanted.jar_type {
            JarType::Vanilla => "Minecraft".into(),
            other => other.to_string(),
        };
        self.say(Tone::Info, format!("Downloading {name} {}", wanted.version));
        let download = || -> Result<InstalledJar> {
            let (download, released) = find_download(wanted.jar_type, &wanted.version)?;
            java::find_java(download.java_version)?; // fails before the download if no Java version fits
            archive::ensure_space(dir, download.size)?;
            let jar = InstalledJar {
                version: wanted.version.clone(),
                jar_type: wanted.jar_type,
                java_version: download.java_version,
                released,
                build: download.build.clone(),
            };
            jarinstaller::install_jar(dir, &download, &jar, |done, total| {
                job.progress(done, total);
                self.ensure_not_cancelled()
            })?;
            Ok(jar)
        };
        match (download(), installed) {
            (Err(error), Some(jar)) if self.ensure_not_cancelled().is_ok() && jarinstaller::installed_jar(dir).as_ref() == Some(&jar) => {
                self.say(Tone::Info, format!("Using the current build, the update failed: {error:#}"));
                Ok(jar)
            }
            (result, _) => result,
        }
    }

    /// Backs up a world before different software opens it for the first time.
    ///
    /// Nothing happens if the world is unchanged since its last copy of this kind, or if this
    /// version was started before but did not get to save the world.
    ///
    /// # Errors
    ///
    /// Returns an error if there is a risk that is not accepted, or the backup fails.
    fn protect_world(&self, job: &Running, world: &str, jar: &InstalledJar, accept_risk: bool) -> Result<()> {
        if !worlds::exists(world)? {
            return Ok(());
        }
        let Some(change) = self.world_change(world, &jar.version, &jar.released, jar.jar_type) else { return Ok(()) };
        if let Some(risk) = change.risk
            && !accept_risk
        {
            bail!(Unconfirmed(format!("{risk} Start the server yourself to confirm.")));
        }
        const REASON: &str = "before version change";
        // Another copy after a failed start would replace the one from before the change. Copies
        // from loading a backup do not count, because they hold the world that the backup replaced.
        let retried = worlds::last_used(world).is_some_and(|last| last.version == jar.version && last.jar_type == jar.jar_type);
        let changed = worlds::folders(world)?.iter().filter_map(|folder| archive::last_change(folder)).max();
        if backups::last_copy(world, REASON).is_some_and(|copied| retried || changed.is_some_and(|changed| changed < copied)) {
            return Ok(());
        }
        self.say(Tone::Info, format!("Backing up \"{world}\" first, as it's opened with {} now", change.what));
        self.pack_backup(job, world, None, Some(REASON))?;
        Ok(())
    }

    /// Compares the software that last used a world with the software that is about to open it.
    ///
    /// Returns `None` if they are the same, or if nothing is known about the world.
    pub fn world_change(&self, world: &str, version: &str, released: &str, jar_type: JarType) -> Option<WorldChange> {
        let last = worlds::last_used(world);
        let written = crate::server::level::read(&crate::server::worlds_dir().ok()?.join(world)).ok()?.version;
        let old_version = written.clone().or(last.as_ref().map(|last| last.version.clone()))?;
        // Imports and loaded backups have no record, but the folders that Paper creates identify it
        let guess = || worlds::looks_like_paper(world).then_some(JarType::Paper);
        let old_type = last.as_ref().map(|last| last.jar_type).or_else(guess).filter(|old| *old != jar_type);
        let old_released = match &last {
            Some(last) if last.version == old_version => Some(last.released.clone()),
            _ => self.released(&old_version),
        };
        let older = old_version != version && old_released.is_some_and(|old| released < old.as_str());
        if old_version == version && old_type.is_none() {
            return None;
        }
        let risk = if older {
            Some(format!("\"{world}\" was last used with {old_version}. Opening it in {version} can permanently damage it."))
        } else {
            old_type.map(|old| {
                format!("\"{world}\" was last used with {old}. Anything that only {old} or its add-ons know can get lost in {jar_type}.")
            })
        };
        Some(WorldChange { risk, what: format!("{jar_type} {version}") })
    }

    /// Follows the server's log from the line numbered `since` until the server is ready.
    ///
    /// # Errors
    ///
    /// Returns an error if the server stops first or the start is cancelled.
    fn wait_until_ready(&self, job: &Running, mut since: u64) -> Result<()> {
        let mut last_look = false;
        loop {
            // Checking this before reading the log includes the last lines of a crashed server
            let running = session::is_running();
            let (lines, next) = {
                let log = self.log();
                (log.since(since), log.next())
            };
            since = next;
            for line in lines {
                if let Some(percent) = percent(&line) {
                    job.update(|job| job.progress = Some(percent / 100.0));
                }
                self.say(Tone::Log, line);
            }
            let (ready, cancelled) = {
                let state = self.state();
                (state.ready, state.cancel_start)
            };
            if ready && running {
                return Ok(());
            }
            if cancelled && running && !self.is_stopping() {
                job.step("Cancelling");
                self.set_wanted(false)?;
                if self.stop_server().is_err() {
                    self.kill()?;
                }
                bail!("the start was cancelled");
            }
            if !running {
                if last_look {
                    self.server_ended();
                    bail!("the server stopped while starting: {}", self.stop_reason());
                }
                last_look = true;
                thread::sleep(Duration::from_millis(500));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    // ---- Backups and downloads ----

    /// Backs up the active world in the background, and announces that in the game's chat.
    ///
    /// # Errors
    ///
    /// Returns an error if the world does not exist yet or another job is in progress.
    pub fn begin_backup(self: &Arc<Self>) -> Result<()> {
        let world = self.active_world()?;
        ensure!(self.can_pack(&world)?, "the world doesn't exist yet, start the server first");
        self.spawn("Backing up the world", Needs::Both, move |service, job| {
            service.note_backup_time()?;
            let live = session::is_running();
            if live {
                service.announce("Saving a backup of the world. You can keep playing.", "yellow")?;
            }
            let result = service.pack_backup(job, &world, None, None);
            if live && session::is_running() {
                let (message, color) = match &result {
                    Ok(_) => ("Backup finished!", "green"),
                    Err(_) => ("The backup failed.", "red"),
                };
                service.announce(message, color).ok();
            }
            let size = result.context("the backup failed")?;
            Ok(format!("Backed up \"{world}\" ({})", archive::size_text(size)))
        })
    }

    /// Shows the players online a message about a backup in the game's chat.
    ///
    /// # Errors
    ///
    /// Returns an error if the server's console cannot be reached.
    fn announce(&self, message: &str, color: &str) -> Result<()> {
        self.tell("Backup", &[(message.into(), color)])
    }

    /// Shows the players online a message in the game's chat, as texts with their colors.
    ///
    /// `label` is shown in brackets before it. Versions before 1.7 show the message without colors.
    ///
    /// # Errors
    ///
    /// Returns an error if the server's console cannot be reached.
    pub fn tell(&self, label: &str, message: &[(String, &str)]) -> Result<()> {
        if self.state().online.is_empty() {
            return Ok(()); // "tellraw" complains if there is nobody to tell
        }
        if self.installed_released().as_str() < "2013-10-22" {
            let text: String = message.iter().map(|(text, _)| text.as_str()).collect();
            return session::send(&format!("say {text}"));
        }
        let mut parts = vec![
            json!({ "text": "[", "color": "dark_gray" }),
            json!({ "text": label, "color": "gold", "bold": true }),
            json!({ "text": "] ", "color": "dark_gray" }),
        ];
        parts.extend(message.iter().map(|(text, color)| json!({ "text": text, "color": color })));
        session::send(&format!("tellraw @a {}", json!({ "text": "", "extra": parts })))
    }

    /// Returns whether a world can be packed.
    ///
    /// Some versions write `level.dat` when they save for the first time. A world without one can
    /// be packed while the server uses it, because a backup saves it.
    ///
    /// # Errors
    ///
    /// Returns an error if a folder or the options file cannot be read.
    fn can_pack(&self, world: &str) -> Result<bool> {
        Ok(worlds::exists(world)? || self.state().ready && session::is_running() && self.active_world()? == world)
    }

    /// Packs a world in its current state, and returns the size of the zip file in bytes.
    ///
    /// If the server uses the world, a copy is packed, and saving is only paused while that copy is
    /// made.
    ///
    /// The zip file goes to `target`, or to a new backup if that is `None`. `reason` marks a backup
    /// as a safety copy.
    ///
    /// # Errors
    ///
    /// Returns an error if there is too little disk space, the server does not save in time, or a
    /// file cannot be read or written.
    fn pack_backup(&self, job: &Running, world: &str, target: Option<PathBuf>, reason: Option<&str>) -> Result<u64> {
        let folders = worlds::folders(world)?;
        let size = folders.iter().map(|folder| archive::folder_size(folder)).sum();
        let live = session::is_running() && self.active_world()? == world;
        backups::ensure_space(size, live)?;
        let is_backup = target.is_none();
        let target = match target {
            Some(target) => {
                archive::ensure_space(target.parent().unwrap_or(&target), size)?;
                target
            }
            None => backups::new_path(world, reason)?,
        };
        let name = |folder: &Path| folder.file_name().and_then(|name| name.to_str()).unwrap_or("world").to_string();

        let mut staging = None;
        let folders: Vec<(PathBuf, String)> = if live {
            let copy = archive::new_staging("copy")?;
            let result = self.copy_live(job, &folders, &copy, size);
            staging = Some(copy.clone());
            if let Err(error) = result {
                fs::remove_dir_all(&copy).ok();
                return Err(error);
            }
            job.free_server();
            folders.iter().map(|folder| (copy.join(name(folder)), name(folder))).collect()
        } else {
            folders.iter().map(|folder| (folder.clone(), name(folder))).collect()
        };
        if is_backup && reason.is_none() {
            clear_played(world);
            if live && !self.state().online.is_empty() {
                mark_played(world);
            }
        }
        let split = !is_backup && folders.first().is_some_and(|(main, _)| worlds::has_split_settings(main));
        let folders = if is_backup { folders } else { joined(folders) };
        let rename = |name: &str| if split { worlds::shared_name(name, world) } else { Some(name.into()) };
        let result = archive::pack(&folders, &target, rename, |done, total| job.progress(done, total));
        if let Some(staging) = staging {
            fs::remove_dir_all(staging).ok();
        }
        if let Err(error) = result {
            if is_backup {
                mark_played(world); // keeps the next automatic backup from being skipped
            }
            return Err(error);
        }
        if is_backup {
            let keep = self.state().config.as_ref().map_or(2, |config| config.backups.keep);
            backups::prune(world, keep)?;
        }
        Ok(fs::metadata(&target).map_or(0, |metadata| metadata.len()))
    }

    /// Copies a world while the server uses it, with saving paused.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is not ready, stops, or does not save within
    /// [`SAVE_TIMEOUT`], or a file cannot be copied.
    fn copy_live(&self, job: &Running, folders: &[PathBuf], target: &Path, total: u64) -> Result<()> {
        struct ResumeSaving;
        impl Drop for ResumeSaving {
            fn drop(&mut self) {
                if session::is_running() {
                    session::send("save-on").ok();
                }
            }
        }
        job.step("Saving the world");
        ensure!(self.state().ready, "the server is still starting, try again in a moment");
        let _resume = ResumeSaving;
        session::send("save-off")?;
        let since = self.log().next();
        // Paper 1.8 to 1.9 hangs on "flush" until its watchdog ends it
        let flush = !self.state().snapshot.launched.as_ref().is_some_and(|server| server.jar_type == JarType::Paper)
            || self.installed_released().as_str() >= "2016-06-08";
        session::send(if flush { "save-all flush" } else { "save-all" })?;
        let started = Instant::now();
        while !self.log().since(since).iter().any(|line| is_saved(line)) {
            ensure!(session::is_running(), "the server stopped during the backup");
            ensure!(started.elapsed() < SAVE_TIMEOUT, "the server didn't finish saving in time");
            ensure!(!self.is_stopping(), "the container is stopping");
            thread::sleep(Duration::from_millis(100));
        }
        // Chunks that players left are still written after the save. Players who keep exploring
        // can prolong that, so the wait is limited and `copy_folder` repeats changed files.
        let settled = || folders.iter().filter_map(|folder| archive::last_change(folder)).all(|change| {
            change.elapsed().is_ok_and(|passed| passed > Duration::from_secs(2))
        });
        let waiting = Instant::now();
        while !settled() && waiting.elapsed() < SETTLE_TIMEOUT {
            ensure!(session::is_running(), "the server stopped during the backup");
            ensure!(!self.is_stopping(), "the container is stopping");
            thread::sleep(Duration::from_millis(200));
        }
        let mut done = 0;
        for folder in folders {
            archive::copy_folder(folder, &target.join(folder.file_name().unwrap_or_default()), |size| {
                done += size;
                job.progress(done.min(total), total);
            })?;
        }
        Ok(())
    }

    /// Replaces the active world with one of its backups, in the background.
    ///
    /// The current world is kept as a safety copy.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is running, the backup does not exist, or another job is in
    /// progress.
    pub fn begin_load_backup(self: &Arc<Self>, file: String) -> Result<()> {
        ensure!(!session::is_running(), "stop the server first");
        let world = self.active_world()?;
        backups::path(&world, &file)?;
        self.spawn("Loading the backup", Needs::Both, move |service, job| {
            ensure!(!session::is_running(), "stop the server first");
            let checked = backups::unpack(&world, &file, |done, total| job.progress(done, total))?;
            let result = (|| {
                if worlds::exists(&world)? {
                    job.step("Keeping a copy of the current world");
                    // This can delete the oldest copy, even the one being loaded, which is unpacked already
                    service.pack_backup(job, &world, None, Some("before loading a backup"))?;
                }
                worlds::install(&checked.layout, &world)
            })();
            fs::remove_dir_all(&checked.staging).ok();
            result?;
            mark_played(&world);
            Ok(format!("Loaded the backup into \"{world}\""))
        })
    }

    /// Packs a world into the download folder, in the background.
    ///
    /// # Errors
    ///
    /// Returns an error if the world does not exist yet or another job is in progress.
    pub fn begin_download_world(self: &Arc<Self>, world: String) -> Result<()> {
        ensure!(self.can_pack(&world)?, "the world hasn't been created yet");
        self.spawn("Preparing the download", Needs::Both, move |service, job| {
            let file = format!("{world}.zip");
            service.hold_downloads();
            let result = service.pack_backup(job, &world, Some(transfer_dir().join("download").join(&file)), None);
            service.start_download_timer();
            result?;
            Ok(format!("{file} is ready in the download folder"))
        })
    }

    /// Copies a backup of the active world to the download folder, in the background.
    ///
    /// # Errors
    ///
    /// Returns an error if the backup does not exist or another job holds the side slot.
    pub fn begin_download_backup(self: &Arc<Self>, file: String) -> Result<()> {
        let world = self.active_world()?;
        let source = backups::path(&world, &file)?;
        self.spawn("Preparing the download", Needs::Side, move |service, _| {
            let folder = transfer_dir().join("download");
            let name = format!("{world}_{file}");
            archive::ensure_space(&folder, fs::metadata(&source)?.len())?;
            service.hold_downloads();
            let part = folder.join(format!("{name}.part"));
            fs::remove_file(&part).ok();
            let result = copy_file(&source, &part).and_then(|_| fs::rename(&part, folder.join(&name)));
            service.start_download_timer();
            result.context("could not copy the backup")?;
            Ok(format!("{name} is ready in the download folder"))
        })
    }

    // ---- Uploads ----

    /// Checks an upload in the background, and stores the outcome as the current [`Review`].
    ///
    /// The outcome of the previous check is discarded.
    ///
    /// # Errors
    ///
    /// Returns an error if the upload does not exist, the config is not available, or another job
    /// holds the side slot.
    pub fn begin_check(self: &Arc<Self>, kind: UploadKind, name: String) -> Result<()> {
        let path = self.upload_path(&name)?;
        let jar_type = self.jar_type()?;
        {
            // Dropping the previous outcome first keeps it from being shown for this upload
            let _job = self.claim("Checking the upload", Needs::Side)?;
            self.drop_checked();
        }
        self.spawn("Checking the upload", Needs::Side, move |service, job| {
            let result = match kind {
                UploadKind::Addon => addons::open(&path, jar_type, |done, total| job.progress(done, total)).map(|bundle| {
                    let (name, notes) = describe_bundle(&bundle, &path, jar_type);
                    (name, notes, Checked::Addons(bundle, path))
                }),
                UploadKind::DataPack => pack::open(&path, PackKind::Data, |done, total| job.progress(done, total)).map(|(file, staging)| {
                    let name = pack_name(&path, staging.is_some());
                    let label = name.trim_end_matches(".zip").to_string();
                    (label, vec![], Checked::DataPack { file, name, staging, upload: path })
                }),
                UploadKind::Icon => Icon::open(&path).map(|icon| {
                    let (width, height) = icon.original;
                    let mut notes = vec!["It appears next to your server in the multiplayer list.".to_string()];
                    if icon.original != (64, 64) {
                        notes.push(format!("It's resized from {width}x{height} to 64x64, which Minecraft needs."));
                    }
                    if width != height {
                        notes.push("It isn't square, so it gets transparent edges.".into());
                    }
                    (name.clone(), notes, Checked::Icon(icon, path))
                }),
                UploadKind::ResourcePack => pack::open(&path, PackKind::Resource, |done, total| job.progress(done, total)).map(|(file, staging)| {
                    let properties = service.state().snapshot.properties.clone();
                    let link = properties::get(&properties, "resource-pack").and_then(Link::parse);
                    let port = pack_port();
                    let notes = vec![
                        format!("Players download the pack from this machine, on port {port}. They need to reach that port, just like the one for Minecraft."),
                        "Use the address that players join with. With localhost, it only works on this machine.".into(),
                    ];
                    (link.map(|link| link.address).unwrap_or_default(), notes, Checked::ResourcePack { file, staging, upload: path })
                }),
                UploadKind::World => import::check(&path, |done, total| job.progress(done, total))
                    .map(|checked| service.review_world(checked, path)),
            };
            let mut state = service.state();
            let review = Review { kind, upload: name, name: String::new(), notes: vec![], error: None };
            state.review = Some(match result {
                Ok((name, notes, checked)) => {
                    state.checked = Some(checked);
                    Review { name, notes, ..review }
                }
                Err(error) => Review { error: Some(format!("{error:#}")), ..review },
            });
            Ok(String::new())
        })
    }

    /// Collects remarks about a checked world and suggests a free name for it.
    fn review_world(&self, checked: import::Checked, upload: PathBuf) -> (String, Vec<String>, Checked) {
        let mut notes = vec![];
        if let Some(version) = &checked.level.version {
            notes.push(format!("Last used with Minecraft {version}"));
            let selected = self.state().snapshot.released.clone();
            if !selected.is_empty() && self.released(version).is_some_and(|released| released > selected) {
                notes.push("That's newer than your server, choose that version or a newer one before using it".into());
            }
        }
        if checked.level.hardcore {
            notes.push("This is a hardcore world".into());
        }
        if !checked.has_chunks {
            notes.push("It has no terrain in it, only settings. The terrain will be generated again.".into());
        }
        // An upload can have any name, so characters that are not allowed are removed
        let mut name: String = checked.name.chars().filter(|c| c.is_ascii_alphanumeric() || " _-".contains(*c)).take(28).collect();
        name = name.trim_matches([' ', '-']).to_string();
        if worlds::check_name(&name).is_err() {
            name = "imported".into();
        }
        (worlds::free_name(&name), notes, Checked::World(checked, upload))
    }

    /// Imports the checked upload and removes it from the upload folder.
    ///
    /// `name` is the name for a world, the address for a resource pack or the world for a data pack,
    /// and is ignored for anything else. The checked upload stays available after a failure.
    ///
    /// # Errors
    ///
    /// Returns an error if nothing is checked, another job holds the side slot, the name is not
    /// allowed or taken, the version has no icons, or a file cannot be moved. Add-ons are also
    /// refused while the server is not off, and data packs while it starts or stops.
    pub fn import(&self, name: &str) -> Result<()> {
        let job = self.claim("Importing", Needs::Side)?;
        let checked = self.state().checked.take().context("there's nothing to import")?;
        let result = match &checked {
            Checked::World(world, upload) => (|| {
                worlds::check_name(name)?;
                ensure!(worlds::is_free(name)?, "there already is a world named \"{name}\", or backups of one");
                worlds::install(&world.layout, name)?;
                mark_played(name);
                self.use_only_world()?;
                Ok((format!("Imported \"{name}\""), upload))
            })(),
            Checked::Addons(bundle, upload) => (|| {
                // Keeps the server from starting while its add-ons change
                let _main_job = self.claim("Importing", Needs::Main)?;
                ensure!(!session::is_running(), "stop the server first");
                let jar_type = self.jar_type()?;
                for (index, found) in bundle.found.iter().enumerate() {
                    let error = || format!("{} couldn't be installed, after {index} others were", found.addon.name);
                    addons::install(&found.path, jar_type, bundle.staging.is_some()).with_context(error)?;
                }
                let what = match &bundle.found[..] {
                    [only] => only.addon.name.clone(),
                    all => addon_count(all.len(), jar_type),
                };
                Ok((format!("Installed {what}"), upload))
            })(),
            Checked::DataPack { file, name: pack, staging, upload } => (|| {
                // Keeps the server from starting or stopping while its world changes
                let _main_job = self.claim("Importing", Needs::Main)?;
                let partly = packs::install(file, pack, name, staging.is_some())?;
                let restart = self.reload_packs(name, "Added", std::slice::from_ref(pack), partly)?;
                let end = if restart { RESTART_HINT } else { "" };
                Ok((format!("Added {} to \"{name}\"{end}", packs::label(pack)), upload))
            })(),
            Checked::Icon(icon, upload) => self.use_icon(icon).map(|()| ("Changed the server icon".into(), upload)),
            Checked::ResourcePack { file, upload, .. } => pack::check_address(name)
                .and_then(|()| pack::install(file))
                .and_then(|checksum| self.use_pack(name, &checksum))
                .map(|()| ("Installed the resource pack".into(), upload)),
        };
        match result {
            Ok((message, upload)) => {
                // The upload is the only copy until the import is in place
                super::transfer::remove(upload).ok();
                checked.clean_up();
                self.state().review = None;
                drop(job);
                self.say(Tone::Good, message);
                Ok(())
            }
            Err(error) => {
                // Allows another attempt, for example with another name
                self.state().checked = Some(checked);
                Err(error)
            }
        }
    }

    /// Checks and imports every finished upload in the background, as data packs for a `world` or as
    /// add-ons.
    ///
    /// # Errors
    ///
    /// Returns an error if no upload is finished, another job is in progress, or the server is
    /// running and `world` is `None`.
    pub fn begin_import_all(self: &Arc<Self>, world: Option<String>) -> Result<()> {
        ensure!(world.is_some() || !session::is_running(), "stop the server first");
        let jar_type = self.jar_type()?;
        let uploads: Vec<String> = self.scan_uploads().into_iter().filter(|upload| upload.complete).map(|upload| upload.name).collect();
        ensure!(!uploads.is_empty(), "there's nothing to import");
        {
            // The outcome of an earlier check can be about one of these uploads
            let _job = self.claim("Importing", Needs::Side)?;
            self.drop_checked();
        }
        self.spawn("Importing", Needs::Both, move |service, job| {
            let (mut files, mut partly, mut count, mut skipped) = (vec![], false, 0, vec![]);
            for (index, name) in uploads.iter().enumerate() {
                if service.is_stopping() {
                    break;
                }
                job.step(format!("{} of {}", index + 1, uploads.len()));
                let result = service.upload_path(name).and_then(|path| {
                    match &world {
                        Some(world) => partly |= import_pack(&path, world, &mut files)?,
                        None => count += import_addons(&path, jar_type)?,
                    }
                    // The upload is the only copy until the import is in place
                    super::transfer::remove(&path).ok();
                    Ok(())
                });
                if let Err(error) = result {
                    skipped.push((name, error));
                }
            }
            let added = match &world {
                Some(world) if !files.is_empty() => {
                    let end = if service.reload_packs(world, "Added", &files, partly)? { RESTART_HINT } else { "" };
                    let what = if files.len() == 1 { "data pack" } else { "data packs" };
                    format!("Added {} {what} to \"{world}\"{end}", files.len())
                }
                None if count > 0 => format!("Installed {}", addon_count(count, jar_type)),
                _ => String::new(),
            };
            if skipped.is_empty() {
                return Ok(added);
            }
            if !added.is_empty() {
                service.say(Tone::Good, added);
            }
            for (name, error) in &skipped {
                service.say(Tone::Bad, format!("Skipped {name}: {error:#}"));
            }
            match skipped.len() {
                1 => Ok(String::new()),
                count => bail!("{count} uploads couldn't be imported, see Activity in the Server tab"),
            }
        })
    }

    /// Makes a running server use the changed data packs of a world, and tells the players.
    ///
    /// `change` is what happened to the files, such as `Added`. `partly` tells that a reload does not
    /// apply everything in them. Returns whether the server has to restart, which is never the case
    /// if it is not using the world.
    ///
    /// # Errors
    ///
    /// Returns an error if the active world is not known or the server's console cannot be reached.
    pub fn reload_packs(&self, world: &str, change: &str, files: &[String], partly: bool) -> Result<bool> {
        if !session::is_running() || self.active_world()? != world {
            return Ok(false);
        }
        // The files are for the selected version, which the running server may not have yet
        let selected = self.state().config.as_ref().map(|config| config.server.clone());
        if launched() != selected {
            self.note_change();
            return Ok(true);
        }
        // A long list would flood the chat
        let names = match files {
            [_, _, _, _, ..] => files.len().to_string(),
            _ => files.iter().map(|file| packs::label(file)).collect::<Vec<_>>().join(", "),
        };
        let (color, end) = match change {
            "Removed" => ("red", "from the server, reloading..."),
            "Disabled" => ("red", "on the server, reloading..."),
            _ => ("green", "on the server, reloading..."),
        };
        let what = if files.len() == 1 { "datapack" } else { "datapacks" };
        let parts = [(format!("{change} "), color), (names, "aqua"), (format!(" {what} {end}"), "gray")];
        self.tell("Datapacks", &parts)?;
        // Paper's own "reload" also restarts plugins, which many of them don't survive
        let is_paper = selected.is_some_and(|server| server.jar_type == JarType::Paper);
        session::send(if is_paper { "minecraft:reload" } else { "reload" })?;
        if partly {
            self.note_change();
        }
        Ok(partly)
    }

    /// Installs versions of add-ons, or of data packs for a `world`, from Modrinth in the background.
    ///
    /// # Errors
    ///
    /// Returns an error if another job is in progress, or the server is running and `world` is
    /// `None`.
    pub fn begin_install(self: &Arc<Self>, world: Option<String>, releases: Vec<String>) -> Result<()> {
        ensure!(world.is_some() || !session::is_running(), "stop the server first");
        self.spawn("Installing", Needs::Both, move |service, job| {
            let staging = archive::new_staging("modrinth")?;
            let result = service.install_releases(job, world.as_deref(), &releases, &staging);
            fs::remove_dir_all(&staging).ok();
            result
        })
    }

    /// Downloads versions of add-ons or data packs to a holding folder and installs them.
    ///
    /// Nothing is installed unless every download is intact and works on the server. Installed
    /// files of the same projects are replaced. Returns the message for the user.
    ///
    /// # Errors
    ///
    /// Returns an error if a download or check fails, the container is stopping, or a file cannot
    /// be installed.
    fn install_releases(&self, job: &Running, world: Option<&str>, releases: &[String], staging: &Path) -> Result<String> {
        let target = self.target(world)?;
        let jar_type = self.jar_type()?;
        job.step("Asking Modrinth");
        let old = self.origins(world)?;
        let space = |total| archive::ensure_space(staging, total);
        let downloads = modrinth::download(&target, releases, staging, space, |done, total| {
            ensure!(!self.is_stopping(), "the container is stopping");
            job.progress(done, total);
            Ok(())
        })?;
        for download in &downloads {
            let file = download.path.file_name().unwrap_or_default().to_string_lossy();
            let checked = match world {
                Some(_) => pack::check(&download.path, PackKind::Data),
                None => addons::check(&download.path, jar_type).map(|_| ()),
            };
            checked.with_context(|| format!("{file} can't be installed"))?;
        }
        let (mut names, mut files, mut partly) = (vec![], vec![], false);
        for download in &downloads {
            let error = || format!("only {} of {} could be installed", names.len(), downloads.len());
            let file = download.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let name = match world {
                Some(world) => {
                    partly |= packs::install(&download.path, &file, world, true).with_context(error)?;
                    files.push(file.clone());
                    packs::label(&file).to_string()
                }
                None => addons::install(&download.path, jar_type, true).with_context(error)?.name,
            };
            // A new version can have another name, which the installation does not recognize
            for (old_file, _) in old.iter().filter(|(old_file, origin)| origin.project == download.project && **old_file != file) {
                match world {
                    Some(world) if packs::list(world).iter().any(|pack| pack.file == *old_file) => {
                        partly |= packs::delete(world, old_file)?.unwrap_or(false);
                    }
                    None if addons::list(jar_type).iter().any(|addon| addon.file == *old_file) => addons::delete(jar_type, old_file)?,
                    _ => {}
                }
            }
            names.push(name);
        }
        let mut end = "";
        if let Some(world) = world {
            let updates = downloads.iter().all(|download| old.values().any(|origin| origin.project == download.project));
            if self.reload_packs(world, if updates { "Updated" } else { "Added" }, &files, partly)? {
                end = RESTART_HINT;
            }
        }
        Ok(match &names[..] {
            [only] => format!("Installed {only}{end}"),
            all if world.is_some() => format!("Installed {} data packs{end}", all.len()),
            all => format!("Installed {}", addon_count(all.len(), jar_type)),
        })
    }

    /// Sets the server's icon.
    ///
    /// # Errors
    ///
    /// Returns an error if the version has no icons or the file cannot be written.
    pub fn use_icon(&self, icon: &Icon) -> Result<()> {
        let released = self.state().snapshot.released.clone();
        ensure!(released.is_empty() || released.as_str() >= icon::FIRST_RELEASE, "server icons need Minecraft 1.7 or newer");
        icon.install()?;
        self.note_change();
        Ok(())
    }

    /// Lets players download the pack with this checksum from an address.
    ///
    /// # Errors
    ///
    /// Returns an error if the address is not valid or the options cannot be changed.
    pub fn use_pack(&self, address: &str, checksum: &str) -> Result<()> {
        pack::check_address(address)?;
        let link = Link { address: address.into(), port: pack_port(), checksum: checksum.into() };
        let mut changes = self.pack_checksum(checksum);
        changes.insert("resource-pack".into(), link.to_string());
        self.set_properties(changes)
    }

    /// Returns the changes that set the checksum of the resource pack.
    pub fn pack_checksum(&self, checksum: &str) -> BTreeMap<String, String> {
        let option = pack::checksum_option(&self.installed_released());
        let known = self.state().snapshot.properties.clone();
        // An option of another version stays in the file, so it has to change as well
        let options = ["resource-pack-sha1", "resource-pack-hash"].into_iter();
        let used = options.filter(|name| *name == option || properties::get(&known, name).is_some());
        used.map(|name| (name.into(), checksum.into())).collect()
    }

    /// Discards the outcome of the last check, along with its unpacked files.
    pub fn drop_checked(&self) {
        let (checked, _) = {
            let mut state = self.state();
            (state.checked.take(), state.review.take())
        };
        if let Some(checked) = checked {
            checked.clean_up();
        }
    }

    // ---- Shared ----

    /// Returns why the server stopped during the current run.
    pub fn stop_reason(&self) -> String {
        let (run_start, kills, hung) = {
            let state = self.state();
            (state.run_start, state.memory_kills, state.hung)
        };
        if hung {
            return "it froze for more than a minute".into();
        }
        let log = self.log().since(run_start);
        stop_reason(&log, memory_kills() > kills)
    }

    /// Returns the name of the world that the server uses, or will use next if it is not running.
    ///
    /// # Errors
    ///
    /// Returns an error if the options file cannot be read.
    pub fn active_world(&self) -> Result<String> {
        let pending = Self::pending_properties().remove("level-name").filter(|_| !session::is_running());
        Ok(match pending {
            Some(name) => name,
            None => worlds::active_name(&properties::read(&server_dir()?)?),
        })
    }

    /// Returns the selected jar type.
    ///
    /// # Errors
    ///
    /// Returns an error if the config is not available.
    pub fn jar_type(&self) -> Result<JarType> {
        Ok(self.state().config.as_ref().context("the config isn't available yet")?.server.jar_type)
    }

    /// Records that the running server does not use the newest settings yet.
    pub fn note_change(&self) {
        let mut state = self.state();
        state.changed |= state.phase() != Phase::Stopped;
    }

    /// Records the current time as that of the last backup, so that earlier backup times are done.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be written.
    pub fn note_backup_time(&self) -> Result<()> {
        write_file(&state_dir()?.join("last-backup"), &format!("{}\n", jiff::Timestamp::now().as_second()))
    }

    /// Changes options in `server.properties`.
    ///
    /// While the server runs or another job involves it, the changes wait for the next start.
    ///
    /// # Errors
    ///
    /// Returns an error if a file cannot be read or written.
    pub fn set_properties(&self, changes: BTreeMap<String, String>) -> Result<()> {
        if !session::is_running() && self.state().main_job.is_none() {
            return properties::write(&server_dir()?, &changes);
        }
        Self::change_pending(|pending| {
            pending.extend(changes);
            Ok(())
        })?;
        self.note_change();
        Ok(())
    }
}

/// The error of a start with a risk that was not accepted.
#[derive(Debug)]
struct Unconfirmed(String);

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Unconfirmed {}

/// Returns the software that the server was last started with.
pub fn launched() -> Option<ServerConfig> {
    toml::from_str(&fs::read_to_string(state_dir().ok()?.join("launched.toml")).ok()?).ok()
}

/// Returns whether a jar is the wanted software in the wanted version.
fn is_for(jar: &InstalledJar, wanted: &ServerConfig) -> bool {
    jar.version == wanted.version && jar.jar_type == wanted.jar_type
}

/// The difference between the software that last used a world and the software about to open it.
pub struct WorldChange {
    /// The possible damage to the world, if there is any.
    pub risk: Option<String>,
    /// The software that is about to open the world.
    what: String,
}

/// Moves separate dimensions into the world's folder, where single player looks for them.
///
/// This changes only the names in the archive, not the files.
fn joined(folders: Vec<(PathBuf, String)>) -> Vec<(PathBuf, String)> {
    let Some((main, name)) = folders.first().cloned() else { return folders };
    let place = |(path, part): (PathBuf, String)| {
        let dimension = if part.ends_with("_nether") { "DIM-1" } else { "DIM1" };
        if path != main && path.join(dimension).is_dir() && !main.join(dimension).exists() {
            (path.join(dimension), format!("{name}/{dimension}"))
        } else {
            (path, part)
        }
    };
    folders.into_iter().map(place).collect()
}

/// Marks a world as changed since its last backup.
pub fn mark_played(world: &str) {
    if let Ok(dir) = state_dir() {
        write_file(&dir.join("played").join(world), "").ok();
    }
}

/// Marks a world as unchanged since its last backup.
fn clear_played(world: &str) {
    if let Ok(dir) = state_dir() {
        fs::remove_file(dir.join("played").join(world)).ok();
    }
}

/// Returns whether a world changed since its last backup, or has no backups.
pub fn was_played(world: &str) -> bool {
    state_dir().is_ok_and(|dir| dir.join("played").join(world).exists()) || backups::list(world).is_empty()
}

/// Returns the container's memory limit in bytes, or the machine's memory without a limit.
pub fn container_memory() -> u64 {
    let machine = || {
        let info = fs::read_to_string("/proc/meminfo").ok()?;
        let kilobytes: u64 = info.lines().next()?.split_whitespace().nth(1)?.parse().ok()?;
        Some(kilobytes * 1024)
    };
    let machine = machine().unwrap_or(2 << 30);
    // The second path is the one of cgroup v1, which hosts with an older kernel or setup use
    let limit = ["/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"]
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse().ok());
    limit.unwrap_or(u64::MAX).min(machine)
}

/// Returns the port on the host from which players download the resource pack.
pub fn pack_port() -> String {
    std::env::var("PACK_PORT").unwrap_or_else(|_| "25566".into())
}

/// Returns the maximum heap size for a memory limit, in bytes.
///
/// This is three quarters of the limit and leaves at least 1 GiB free, but is never below half of
/// the limit or 512 MiB. On a 32-bit processor it is at most 2 GiB.
pub fn java_memory(limit: u64) -> u64 {
    const GIGABYTE: u64 = 1 << 30;
    // 32-bit Java cannot address more than about 3 GiB, including what it uses outside the heap
    let most = if cfg!(target_pointer_width = "32") { 2 * GIGABYTE } else { u64::MAX };
    let share = (limit / 4 * 3).min(limit.saturating_sub(GIGABYTE));
    share.max(limit / 2).max(GIGABYTE / 2).min(most)
}

/// Returns whether a log line reports a finished save.
fn is_saved(line: &str) -> bool {
    let message = line.split_once("INFO]: ").or_else(|| line.split_once("[INFO] ")).map_or(line, |(_, message)| message);
    !message.starts_with(['<', '[', '*'])
        && ["Saved the game", "Saved the world", "Save complete"].iter().any(|text| message.contains(text))
}

/// Returns how many processes in the container were killed because it ran out of memory.
fn memory_kills() -> u64 {
    let events = ["/sys/fs/cgroup/memory.events", "/sys/fs/cgroup/memory/memory.oom_control"]
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .unwrap_or_default();
    let count = events.lines().find_map(|line| line.strip_prefix("oom_kill "));
    count.and_then(|count| count.trim().parse().ok()).unwrap_or(0)
}

/// Explains why a server stopped, based on its exit code and last output.
fn stop_reason(log: &[String], out_of_memory: bool) -> String {
    let errors = server_dir().and_then(|dir| Ok(fs::read(dir.join(session::ERROR_LOG))?)).unwrap_or_default();
    let errors = String::from_utf8_lossy(&errors);
    let recent = || log.iter().rev().take(300).map(String::as_str).chain(errors.lines());
    let find = |text: &str| recent().any(|line| line.contains(text));
    if session::exit_code() == Some(137) {
        return match out_of_memory {
            true => "it ran out of the memory the container can use, raise RAM in .env".into(),
            false => "something forced it to stop".into(),
        };
    }
    if find("java.lang.OutOfMemoryError") {
        return "Minecraft ran out of memory, raise RAM in .env".into();
    }
    if find("Incompatible mods found") || find("requires any version of") {
        return "a mod doesn't fit this version, or needs another mod. See the Console tab".into();
    }
    if find("A single server tick took") {
        return "it froze for more than a minute".into();
    }
    let exception = recent().find(|line| {
        let start = line.split_whitespace().next().unwrap_or("").trim_end_matches(':');
        start.contains('.') && (start.ends_with("Exception") || start.ends_with("Error"))
    });
    match exception {
        Some(line) => line.trim().chars().take(200).collect(),
        None => "see the Console tab for details".into(),
    }
}

/// Returns the percentage in a log line such as `Preparing spawn area: 45%`.
fn percent(line: &str) -> Option<f64> {
    let before = &line[..line.find('%')?];
    let digits = before.rsplit(|character: char| !character.is_ascii_digit()).next()?;
    digits.parse().ok().filter(|percent| *percent <= 100.0)
}

/// Returns the name under which an uploaded data pack is installed.
///
/// `zipped` tells that the upload was a folder, or a zip file that had to be packed again.
fn pack_name(upload: &Path, zipped: bool) -> String {
    let name = upload.file_name().unwrap_or_default().to_string_lossy();
    if zipped { format!("{name}.zip") } else { name.into_owned() }
}

/// Adds an uploaded data pack to a world, and its name to the `files` of the same import.
///
/// Returns whether a reload does not apply everything in it.
///
/// # Errors
///
/// Returns an error if the upload is not a usable data pack, one of `files` has the same name, or
/// it cannot be installed.
fn import_pack(upload: &Path, world: &str, files: &mut Vec<String>) -> Result<bool> {
    let (file, staging) = pack::open(upload, PackKind::Data, |_, _| {})?;
    let name = pack_name(upload, staging.is_some());
    let result = if files.contains(&name) {
        Err(anyhow!("another upload has the same name"))
    } else {
        packs::install(&file, &name, world, staging.is_some())
    };
    if let Some(staging) = staging {
        fs::remove_dir_all(staging).ok();
    }
    files.extend(result.is_ok().then_some(name));
    result
}

/// Installs the plugins or mods in an upload, and returns their number.
///
/// # Errors
///
/// Returns an error if the upload has none that work, or one cannot be installed.
fn import_addons(upload: &Path, jar_type: JarType) -> Result<usize> {
    let bundle = addons::open(upload, jar_type, |_, _| {})?;
    let result = bundle.found.iter().try_for_each(|found| {
        let installed = addons::install(&found.path, jar_type, bundle.staging.is_some());
        installed.map(|_| ()).with_context(|| format!("{} couldn't be installed", found.addon.name))
    });
    if let Some(staging) = &bundle.staging {
        fs::remove_dir_all(staging).ok();
    }
    result.map(|()| bundle.found.len())
}

/// Returns the title and the remarks for the review of uploaded plugins or mods.
fn describe_bundle(bundle: &addons::Bundle, upload: &Path, jar_type: JarType) -> (String, Vec<String>) {
    let label = |found: &addons::Found| format!("{} {}", found.addon.name, found.addon.version).trim().to_string();
    if let [only] = &bundle.found[..]
        && only.path == upload
    {
        return (label(only), only.replaced.iter().map(|file| format!("Replaces {file}")).collect());
    }
    let skipped = bundle.skipped.iter().map(|(file, reason)| format!("Skips {file}: {reason}"));
    let found = bundle.found.iter().map(|found| match &found.replaced[..] {
        [] => label(found),
        replaced => format!("{}, replaces {}", label(found), replaced.join(" and ")),
    });
    (addon_count(bundle.found.len(), jar_type), skipped.chain(found).collect())
}

/// Returns a number of plugins or mods in words.
fn addon_count(count: usize, jar_type: JarType) -> String {
    let what = if jar_type == JarType::Fabric { "mod" } else { "plugin" };
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_gets_its_share_of_the_container() {
        let gigabytes = |limit: f64| java_memory((limit * (1u64 << 30) as f64) as u64) as f64 / (1u64 << 30) as f64;
        assert_eq!([4.0, 6.0, 8.0].map(gigabytes), [3.0, 4.5, 6.0]);
        assert_eq!([1.0, 2.0, 3.0].map(gigabytes), [0.5, 1.0, 2.0]);
    }

    #[test]
    fn recognizes_a_finished_save() {
        for line in [
            "[20:55:13] [Server thread/INFO]: System chat: Saved the game",
            "[20:56:37] [Server thread/INFO]: Saved the world",
            "2026-12-29 20:57:33 [INFO] CONSOLE: Save complete.",
        ] {
            assert!(is_saved(line), "{line}");
        }
        assert!(!is_saved("[20:55:13] [Server thread/INFO]: <Notch> Saved the game"));
        assert!(!is_saved("[20:55:13] [Server thread/INFO]: Saving the game"));
    }

    #[test]
    fn reads_percentages() {
        assert_eq!(percent("[x] [Server thread/INFO]: Preparing spawn area: 45%"), Some(45.0));
        assert_eq!(percent("no percentage"), None);
        assert_eq!(percent("%"), None);
    }
}
