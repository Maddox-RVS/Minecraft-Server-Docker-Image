//! The threads that watch the server and update the snapshot.

use std::fs;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use jiff::tz::TimeZone;

use super::commands::{FIRST_PROPERTIES, is_hidden};
use super::jobs::{Needs, container_memory, java_memory, mark_played, pack_port, was_played};
use super::{Service, State};
use super::restarts::{next_restart, restart_if_due};
use crate::addons;
use crate::protocol::{Phase, Tone};
use crate::provisioner::cfgmaker::JarType;
use crate::provisioner::jarinstaller;
use crate::schedule::{self, ClockTime};
use crate::server::icon;
use crate::server::log::{self, LogFollower};
use crate::server::{backups_dir, ping, players, properties, server_dir, session, state_dir, worlds_dir};
use crate::stats::Sampler;
use crate::worlds::{self, archive, backups};

/// The period in which crashes count toward giving up.
const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
/// The number of crashes after which the server stays off.
const MAX_CRASHES: usize = 3;
/// The minimum time between two questions about the game speed.
const SPEED_INTERVAL: Duration = Duration::from_secs(10);

/// Starts the threads that watch the server, the machine and the timers.
pub fn spawn(service: &Arc<Service>) {
    let every = |interval: Duration, work: fn(&Arc<Service>)| {
        let service = service.clone();
        thread::spawn(move || {
            loop {
                work(&service);
                thread::sleep(interval);
            }
        });
    };
    every(Duration::from_millis(100), read_log);
    every(Duration::from_secs(1), |service| {
        watch_server(service);
        ping_server(service);
        ask_for_speed(service);
        refresh(service);
        restart_if_due(service);
        back_up_if_due(service);
    });
    every(Duration::from_secs(30), measure_sizes);

    let sampled = service.clone();
    thread::spawn(move || {
        let mut sampler = Sampler::default();
        loop {
            let mut stats = sampled.state().snapshot.stats.clone();
            sampler.sample(&mut stats, session::pid());
            if let Ok(disk) = server_dir().map_err(|_| ()).and_then(|dir| rustix::fs::statvfs(&dir).map_err(|_| ())) {
                stats.disk_total = disk.f_blocks * disk.f_frsize;
                stats.disk_free = disk.f_bavail * disk.f_frsize;
            }
            let mut state = sampled.state();
            let current = &state.snapshot.stats;
            // Other threads can have updated these since the copy was made
            stats.worlds_size = current.worlds_size;
            stats.backups_size = current.backups_size;
            stats.tick_time = current.tick_time;
            stats.ticks_per_second = current.ticks_per_second;
            state.snapshot.stats = stats;
            drop(state);
            thread::sleep(Duration::from_secs(2));
        }
    });

    // This creates the config on the first start, and loads the release dates of all versions
    let fetched = service.clone();
    thread::spawn(move || {
        loop {
            match fetched.versions(JarType::Vanilla) {
                Ok(versions) => {
                    if fetched.state().config_error.is_none()
                        && let Err(error) = fetched.create_config(&versions)
                    {
                        fetched.say(Tone::Bad, format!("{error:#}"));
                    }
                    return;
                }
                Err(_) => thread::sleep(Duration::from_secs(15)),
            }
        }
    });
}

// ---- The log ----

/// Loads the log of the previous run into the console output.
pub fn load_last_log(service: &Service) {
    let Ok(dir) = server_dir() else { return };
    let Some(jar) = jarinstaller::installed_jar(&dir) else { return };
    let mut follower = LogFollower::from_start(log::path(&dir, &jar.released));
    let mut log = service.log();
    follower.new_lines().into_iter().for_each(|line| log.push(line));
}

/// Reads new log lines and adds them to the console output.
fn read_log(service: &Arc<Service>) {
    let lines = service.state().follower.as_mut().map(LogFollower::new_lines).unwrap_or_default();
    for line in lines {
        let hidden = handle_line(&mut service.state(), &line);
        if let Some((_, true)) = players::presence(&line)
            && let Ok(world) = service.active_world()
        {
            mark_played(&world);
        }
        if !hidden {
            service.log().push(line);
        }
    }
}

/// Updates the state from a log line, and returns whether to hide the line from the console.
fn handle_line(state: &mut State, line: &str) -> bool {
    let message = line.split_once("INFO]: ").or_else(|| line.split_once("[INFO] ")).map(|(_, message)| message);
    if let Some(message) = message {
        if message.starts_with("Done (") {
            state.ready = true;
        } else if message.starts_with("Stopping server") || message.starts_with("Stopping the server") {
            state.quitting = true;
        }
    }
    if let Some((source, message)) = line.split_once("]: ")
        && source.ends_with("Watchdog Thread/ERROR")
        && message.starts_with("The server has stopped responding")
    {
        state.hung = true;
    }
    if let Some((name, online)) = players::presence(line) {
        state.online.retain(|other| other != name);
        if online {
            state.online.push(name.into());
        }
    }
    if let Some(answer) = &mut state.answer
        && answer.take(message.unwrap_or(line))
    {
        return true;
    }
    let speed = parse_speed(message.unwrap_or(line));
    if let Some(speed) = &speed {
        match speed {
            Speed::Ticks(ticks) => state.snapshot.stats.ticks_per_second = Some(*ticks),
            Speed::TickTime(time) => {
                state.snapshot.stats.tick_time = Some(*time);
                state.snapshot.stats.ticks_per_second = Some((1000.0 / time.max(0.001)).min(20.0));
            }
            Speed::Other => {}
        }
    }
    // Answers to a command that a user typed stay visible
    speed.is_some() && state.speed_asked.is_some_and(|asked| asked.elapsed() < Duration::from_secs(3))
}

/// An answer about the game speed.
enum Speed {
    /// The number of ticks per second.
    Ticks(f32),
    /// The average time of a tick, in milliseconds.
    TickTime(f32),
    /// A part of an answer without a usable value.
    Other,
}

/// Reads a line of the answer to `tps` on Paper or `tick query` on other servers.
fn parse_speed(message: &str) -> Option<Speed> {
    let message = message.strip_prefix("System chat: ").unwrap_or(message);
    let number = |text: &str| {
        let text = text.trim_start_matches([' ', '*']);
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
        text[..end].parse().ok()
    };
    if let Some((_, values)) = message.split_once("TPS from last 1m, 5m, 15m:") {
        return Some(number(values).map_or(Speed::Other, Speed::Ticks));
    }
    if let Some(time) = message.strip_prefix("Average time per tick:") {
        return Some(number(time).map_or(Speed::Other, Speed::TickTime));
    }
    ["The game is running", "Target tick rate:", "Percentiles: P50:"]
        .iter()
        .any(|start| message.starts_with(start))
        .then_some(Speed::Other)
}

/// Asks the server for its game speed while a TUI shows it, if the version supports that.
fn ask_for_speed(service: &Arc<Service>) {
    let Some(jar) = server_dir().ok().and_then(|dir| jarinstaller::installed_jar(&dir)) else { return };
    let command = match jar.jar_type {
        JarType::Paper => "tps",
        _ if jar.released.as_str() >= "2023-12-05" => "tick query", // 1.20.3
        _ => return,
    };
    {
        let mut state = service.state();
        let now = Instant::now();
        let wanted = state.speed_wanted_until.is_some_and(|until| now < until);
        let recent = state.speed_asked.is_some_and(|asked| asked.elapsed() < SPEED_INTERVAL);
        if state.phase() != Phase::Running || state.main_job.is_some() || !wanted || recent {
            return;
        }
        state.speed_asked = Some(now);
    }
    session::send(command).ok();
}

// ---- The server ----

/// Updates the player count.
fn ping_server(service: &Service) {
    let port = 25565;
    let players = session::is_running().then(|| ping::players("127.0.0.1", port, &service.installed_released()).ok());
    let mut state = service.state();
    state.snapshot.players = players.flatten();
    if state.snapshot.players.is_none_or(|players| players.online == 0) && state.phase() == Phase::Stopped {
        state.online.clear();
    }
}

/// Handles a server that ended by itself, and starts it again when a restart is due.
fn watch_server(service: &Arc<Service>) {
    if session::is_running() {
        return;
    }
    {
        let state = service.state();
        if state.main_job.is_some() || service.is_stopping() {
            return; // the job that starts or stops the server handles its end
        }
        if !state.was_running {
            let due = state.restart_at.is_some_and(|at| Instant::now() >= at);
            drop(state);
            if due {
                service.state().restart_at = None;
                service.begin_start(false, true).ok();
            }
            return;
        }
    }
    // Blocks a new start until this end is handled
    let Ok(job) = service.claim("Checking why the server stopped", Needs::Main) else { return };
    session::wait_for_exit();
    thread::sleep(Duration::from_millis(500)); // time to read its last lines
    let (run_start, hung) = {
        let state = service.state();
        (state.run_start, state.hung)
    };
    let log = service.log().since(run_start);
    service.server_ended();
    if !hung && !crashed(session::exit_code(), &log) {
        if asked_to_restart(&log) {
            drop(job);
            service.say(Tone::Info, "Restarting the server, because of a command");
            service.begin_start(false, true).ok();
            return;
        }
        service.set_wanted(false).ok();
        service.say(Tone::Info, "The server was stopped with a command");
        return;
    }
    service.record_crash(&service.stop_reason());
}

/// Returns whether a server ended because someone used Paper's `restart` command.
///
/// Paper leaves the start to a script, and only stops if there is none.
fn asked_to_restart(log: &[String]) -> bool {
    log.iter().filter_map(|line| line.split_once("INFO]: ")).any(|(_, message)| {
        // Newer versions add where the message comes from. Chat messages start with a name instead.
        let message = message.trim_start_matches("[STDOUT] ").trim_start_matches("[org.spigotmc.RestartCommand] ");
        message.starts_with("Startup script '") && message.ends_with("does not exist! Stopping server.")
    })
}

/// Returns whether a server that ended has crashed, judging by its exit code and last output.
fn crashed(exit_code: Option<i32>, log: &[String]) -> bool {
    let signs = ["Encountered an unexpected exception", "This crash report has been saved to", "Failed to start the minecraft server"];
    exit_code != Some(0) || log.iter().rev().take(300).any(|line| signs.iter().any(|sign| line.contains(sign)))
}

impl Service {
    /// Records a crash and plans a restart.
    ///
    /// After [`MAX_CRASHES`] crashes within [`CRASH_WINDOW`] the server stays off instead. Nothing
    /// happens if the server is not wanted.
    pub fn record_crash(&self, reason: &str) {
        if self.is_stopping() || !self.is_wanted() {
            return; // it was cancelled or stopped in the meantime
        }
        let (count, gave_up) = {
            let mut state = self.state();
            state.crashes.push_back(Instant::now());
            state.crashes.retain(|crash| crash.elapsed() < CRASH_WINDOW);
            let count = state.crashes.len();
            let gave_up = count >= MAX_CRASHES;
            state.restart_at = (!gave_up).then(|| Instant::now() + Duration::from_secs(5 * count as u64));
            state.crash = Some(match gave_up {
                true => format!("The server crashed {count} times in a row, so it stays off: {reason}"),
                false => format!("The server crashed: {reason}"),
            });
            (count, gave_up)
        };
        if gave_up {
            self.set_wanted(false).ok();
            self.say(Tone::Bad, format!("The server crashed {count} times, giving up: {reason}"));
        } else {
            self.say(Tone::Bad, format!("The server crashed, restarting it ({count} of {MAX_CRASHES}): {reason}"));
        }
    }
}

// ---- Backups ----

/// Returns the seconds until the next automatic backup, or `None` if there are no times for it.
///
/// The result is 0 from the moment that a backup is due until one is made, so a time that passes
/// while the container is off or a job is in progress is not lost.
pub fn next_backup(times: &[ClockTime]) -> Option<u64> {
    let now = jiff::Timestamp::now();
    let next = schedule::next_moment(times, last_backup().unwrap_or(now), &TimeZone::system())?;
    Some(next.as_second().saturating_sub(now.as_second()).max(0) as u64)
}

/// Returns when a backup was last made or skipped, according to the time that
/// [`Service::note_backup_time`] recorded.
///
/// Returns `None` if nothing is recorded, or the recorded time is in the future because the clock
/// was set back.
fn last_backup() -> Option<jiff::Timestamp> {
    let text = fs::read_to_string(state_dir().ok()?.join("last-backup")).ok()?;
    let last = jiff::Timestamp::from_second(text.trim().parse().ok()?).ok()?;
    (last <= jiff::Timestamp::now()).then_some(last)
}

/// Starts an automatic backup when it is due and nothing else is in progress.
///
/// An unchanged world is skipped.
fn back_up_if_due(service: &Arc<Service>) {
    if last_backup().is_none() {
        service.note_backup_time().ok(); // the times count from now
        return;
    }
    let times = service.state().config.as_ref().map(|config| config.backups.times.clone()).unwrap_or_default();
    if next_backup(&times) != Some(0) || service.is_stopping() {
        return;
    }
    {
        let state = service.state();
        let settled = matches!(state.phase(), Phase::Stopped | Phase::Running);
        // A restart at the same time goes first, as it has been announced
        if !settled || state.counting_down || state.main_job.is_some() || state.side_job.is_some() {
            return;
        }
    }
    let Ok(world) = service.active_world() else { return };
    let exists = worlds::exists(&world).unwrap_or(false);
    if exists && was_played(&world) {
        if let Err(error) = service.begin_backup() {
            service.say(Tone::Bad, format!("The automatic backup couldn't start: {error:#}"));
            service.note_backup_time().ok();
        }
    } else {
        service.note_backup_time().ok();
        if exists {
            service.say(Tone::Info, "Skipped the daily backup, nobody played since the last one");
        }
    }
}

// ---- The snapshot ----

/// Updates the total sizes of the worlds and the backups.
fn measure_sizes(service: &Arc<Service>) {
    let size = |dir: anyhow::Result<std::path::PathBuf>| dir.map_or(0, |dir| archive::folder_size(&dir));
    let (worlds, backups) = (size(worlds_dir()), size(backups_dir()));
    let mut state = service.state();
    state.snapshot.stats.worlds_size = worlds;
    state.snapshot.stats.backups_size = backups;
}

/// Updates the snapshot from the server's files, its process and the state.
pub fn refresh(service: &Service) {
    static REFRESHING: Mutex<()> = Mutex::new(());
    let _refreshing = REFRESHING.lock().unwrap_or_else(PoisonError::into_inner);
    let Ok(dir) = server_dir() else { return };

    let (config, online) = {
        let state = service.state();
        (state.config.clone(), state.online.clone())
    };
    let server = config.as_ref().map(|config| config.server.clone());
    let installed = jarinstaller::installed_jar(&dir);
    let released = server.as_ref().map_or_else(String::new, |server| {
        let same = installed.as_ref().filter(|jar| jar.version == server.version).map(|jar| jar.released.clone());
        same.or_else(|| service.released(&server.version)).unwrap_or_else(|| "9999".into())
    });
    let installed_released = installed.as_ref().map_or(released.clone(), |jar| jar.released.clone());

    let running = session::is_running();
    let written = properties::read(&dir).unwrap_or_default();
    let mut merged = written.clone();
    for (key, value) in Service::pending_properties() {
        match merged.iter_mut().find(|(name, _)| *name == key) {
            Some(entry) => entry.1 = value,
            None => merged.push((key, value)),
        }
    }
    let shown = |list: &[(String, String)]| -> Vec<(String, String)> {
        list.iter().filter(|(key, _)| !is_hidden(key)).cloned().collect()
    };
    let mut settings = shown(&merged);
    // Until the server has written its own list, the file only has the options set by mcserv
    if written.len() < 15 {
        for (key, value) in FIRST_PROPERTIES {
            // 1.7 introduced resource packs
            let known = key != "resource-pack" || released.as_str() >= "2013-10-22";
            if known && properties::get(&settings, key).is_none() {
                settings.push((key.into(), value.into()));
            }
        }
    }
    let whitelist = properties::get(if running { &written } else { &merged }, "white-list").map(|value| value == "true");
    let active = service.active_world().unwrap_or_else(|_| worlds::DEFAULT_WORLD.into());
    // The risk applies to the world that the next start opens
    let next_world = properties::get(&merged, "level-name").filter(|name| !name.is_empty()).unwrap_or(&active).to_string();
    let risk = server.as_ref().and_then(|server| {
        service.world_change(&next_world, &server.version, &released, server.jar_type)?.risk
    });
    let launched = super::jobs::launched();
    let memory_limit = container_memory();
    let port = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());

    let player_list = players::read(&dir, &installed_released, &online);
    let worlds = worlds::list(&active, running).unwrap_or_default();
    let backups = backups::list(&active);
    let addons = server.as_ref().map(|server| addons::list(server.jar_type)).unwrap_or_default();
    let addon_count = addons::count();
    let uploads = service.scan_uploads();
    let downloads = service.watch_downloads();
    let next_backup = next_backup(config.as_ref().map_or(&[], |config| &config.backups.times));
    let next_restart = next_restart(config.as_ref().map_or(&[], |config| &config.restarts.times));

    let mut state = service.state();
    let phase = state.phase();
    let changed = state.changed;
    let snapshot = &mut state.snapshot;
    snapshot.phase = phase;
    snapshot.restart_needed = phase == Phase::Running && (changed || launched.is_some() && launched != server);
    snapshot.launched = launched;
    snapshot.released = released;
    snapshot.risk = risk;
    snapshot.whitelist = whitelist;
    snapshot.uptime = session::uptime().unwrap_or_default().as_secs();
    snapshot.minecraft_port = port("MINECRAFT_PORT", "25565");
    snapshot.ssh_port = port("SSH_PORT", "2200");
    snapshot.pack_port = pack_port();
    snapshot.memory_limit = memory_limit;
    snapshot.java_memory = java_memory(memory_limit);
    snapshot.player_list = player_list;
    snapshot.worlds = worlds;
    snapshot.active_world = active;
    snapshot.backups = backups;
    snapshot.next_backup = next_backup;
    snapshot.next_restart = next_restart;
    snapshot.has_icon = icon::exists();
    snapshot.clock = schedule::clock();
    snapshot.addons = addons;
    snapshot.addon_count = addon_count;
    snapshot.uploads = uploads;
    snapshot.downloads = downloads;
    snapshot.properties = settings;
    if phase != Phase::Running {
        snapshot.stats.tick_time = None;
        snapshot.stats.ticks_per_second = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_command_is_recognized() {
        let asked = |line: &str| asked_to_restart(&[line.into(), "[20:26:04] [Server thread/INFO]: Stopping server".into()]);
        let message = "Startup script './start.sh' does not exist! Stopping server.";
        assert!(asked(&format!("[20:26:04] [Server thread/INFO]: [STDOUT] [org.spigotmc.RestartCommand] {message}")));
        assert!(asked(&format!("[20:26:04] [Server thread/INFO]: {message}")));
        assert!(!asked(&format!("[20:26:04] [Async Chat Thread - #0/INFO]: <Steve> {message}")));
        assert!(!asked("> stop"));
    }

    #[test]
    fn learns_from_the_log() {
        let mut state = State { was_running: true, ..Default::default() };
        assert_eq!(state.phase(), Phase::Starting);
        handle_line(&mut state, "[20:55:12] [Server thread/INFO]: <Notch> Done (x)! Stopping server");
        assert_eq!(state.phase(), Phase::Starting);
        handle_line(&mut state, "2026-12-29 20:57:29 [INFO] Done (2.070s)! For help, type \"help\" or \"?\"");
        handle_line(&mut state, "[20:55:12 INFO]: Notch[/127.0.0.1:5000] logged in with entity id 7 at ([castle]0, 0, 0)");
        assert_eq!((state.phase(), state.online.len()), (Phase::Running, 1));
        handle_line(&mut state, "[20:55:12 INFO]: Notch left the game");
        assert!(state.online.is_empty());
        handle_line(&mut state, "[20:55:19] [Server thread/INFO]: Stopping server");
        assert_eq!(state.phase(), Phase::Stopping);
    }

    #[test]
    fn reads_the_game_speed() {
        let mut state = State::default();
        assert!(!handle_line(&mut state, "[20:55:27 INFO]: TPS from last 1m, 5m, 15m: *19.5, 20.0, 20.0"));
        assert_eq!(state.snapshot.stats.ticks_per_second, Some(19.5));
        state.speed_asked = Some(Instant::now());
        assert!(handle_line(&mut state, "Average time per tick: 100.0ms (Target: 50.0ms)"));
        assert_eq!(state.snapshot.stats.ticks_per_second, Some(10.0));
        assert!(handle_line(&mut state, "[20:55:15] [Server thread/INFO]: System chat: The game is running normally"));
        assert!(!handle_line(&mut state, "[20:55:15] [Server thread/INFO]: <Notch> The game is running normally"));
    }

    #[test]
    fn tells_a_crash_from_a_stop() {
        let log = |text: &str| vec![text.to_string()];
        assert!(!crashed(Some(0), &log("[20:55:19] [Server thread/INFO]: Stopping server")));
        assert!(crashed(Some(137), &[]));
        assert!(crashed(None, &[]));
        assert!(crashed(Some(0), &log("[20:55:19] [Server thread/ERROR]: Encountered an unexpected exception")));
    }
}
