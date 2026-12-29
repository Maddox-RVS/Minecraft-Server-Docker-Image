//! Runs in the background for as long as the container does. It owns the Minecraft server, does
//! everything the TUI asks for, and takes care of backups, crashes and shutdowns by itself.

mod commands;
mod jobs;
mod monitor;
mod transfer;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::protocol::{Activity, Job, Phase, Request, Response, Review, Snapshot, Tone};
use crate::provisioner::cfgmaker::{self, Config, JarType};
use crate::provisioner::jarfinder::JarVersion;
use crate::provisioner::{self, Version};
use crate::server::log::{LogBuffer, LogFollower};
use crate::server::{backups_dir, server_dir, session, socket_path, staging_dir, state_dir, worlds_dir, write_file};
use crate::worlds::{archive, backups, import};

const KEPT_ACTIVITY: usize = 200;
/// The container is given three minutes to stop, see docker-compose.yaml.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(165);
const VERSIONS_MAX_AGE: Duration = Duration::from_secs(600);

pub struct Service {
    state: Mutex<State>,
    log: Mutex<LogBuffer>,
    versions: Mutex<VersionCache>,
    stopping: AtomicBool,
}

#[derive(Default)]
struct VersionCache {
    mojang: Vec<JarVersion>,
    lists: HashMap<JarType, (Instant, Vec<Version>)>,
}

#[derive(Default)]
struct State {
    config: Option<Config>,
    config_error: Option<String>,
    main_job: Option<Job>,
    side_job: Option<Job>,
    /// Asks the start that's going on to give up.
    cancel_start: bool,
    activity: VecDeque<Activity>,
    next_activity: u64,

    follower: Option<LogFollower>,
    was_running: bool,
    ready: bool,
    quitting: bool,
    online: Vec<String>,
    crashes: VecDeque<Instant>,
    crash: Option<String>,
    restart_at: Option<Instant>,
    /// Something other than the version changed since the server was started.
    changed: bool,
    /// How often the container had run out of memory when the server was started.
    memory_kills: u64,
    /// Where the output of the current run begins in the log.
    run_start: u64,
    /// Paper noticed that it hangs, and shuts itself down in an orderly way.
    hung: bool,

    checked: Option<Checked>,
    review: Option<Review>,
    uploads: HashMap<String, transfer::Seen>,
    downloads_clear_at: Option<Instant>,

    speed_wanted_until: Option<Instant>,
    speed_asked: Option<Instant>,
    /// The parts of the snapshot that are measured once a second.
    snapshot: Snapshot,
}

/// An upload that's ready to import.
enum Checked {
    World(import::Checked, PathBuf),
    Addon(PathBuf),
}

pub fn run() -> Result<()> {
    let signals = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(signal, signals.clone())?;
    }
    for dir in [server_dir()?, state_dir()?, worlds_dir()?, backups_dir()?] {
        fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    fs::remove_dir_all(staging_dir()?).ok();
    backups::clean_unfinished();

    let service = Arc::new(Service::new());
    service.load_config();
    monitor::load_last_log(&service);
    monitor::refresh(&service);

    let socket = socket_path()?;
    fs::remove_file(&socket).ok();
    let listener = UnixListener::bind(&socket).context("could not open the service's socket")?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;

    monitor::spawn(&service);
    let clients = service.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let service = clients.clone();
            thread::spawn(move || service.serve(stream).ok());
        }
    });

    println!("mcserv is ready");
    service.resume();
    while !signals.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(100));
    }
    service.shut_down();
    fs::remove_file(&socket).ok();
    Ok(())
}

impl Service {
    fn new() -> Self {
        Self {
            state: Mutex::default(),
            log: Mutex::default(),
            versions: Mutex::default(),
            stopping: AtomicBool::new(false),
        }
    }

    /// A panic in one job shouldn't take everything else down with it.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn log(&self) -> MutexGuard<'_, LogBuffer> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    fn say(&self, tone: Tone, text: impl Into<String>) {
        let text = text.into();
        if tone != Tone::Log {
            println!("{text}"); // also shows up in "docker compose logs"
        }
        let mut state = self.state();
        let number = state.next_activity;
        state.next_activity += 1;
        state.activity.push_back(Activity { number, tone, text });
        if state.activity.len() > KEPT_ACTIVITY {
            state.activity.pop_front();
        }
    }

    fn load_config(&self) {
        match cfgmaker::load_config() {
            Ok(config) => self.state().config = config,
            Err(error) => {
                let error = format!("{error:#}");
                self.say(Tone::Bad, error.clone());
                self.state().config_error = Some(error);
            }
        }
    }

    fn change_config(&self, change: impl FnOnce(&mut Config)) -> Result<()> {
        let mut state = self.state();
        let mut config = state.config.clone().context("the config isn't available yet")?;
        change(&mut config);
        cfgmaker::save_config(&config)?;
        state.config = Some(config);
        Ok(())
    }

    /// Lists what a jar type offers, asking again once the answer gets old.
    fn versions(&self, jar_type: JarType) -> Result<Vec<Version>> {
        let cached = {
            let cache = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
            cache.lists.get(&jar_type).cloned()
        };
        if let Some((fetched, versions)) = &cached
            && fetched.elapsed() < VERSIONS_MAX_AGE
        {
            return Ok(versions.clone());
        }
        let fetch = || -> Result<Vec<Version>> {
            let mojang = provisioner::get_jar_versions().context("could not get the version list from Mojang")?;
            let versions = provisioner::versions(jar_type, &mojang)?;
            let mut cache = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
            cache.mojang = mojang;
            cache.lists.insert(jar_type, (Instant::now(), versions.clone()));
            Ok(versions)
        };
        // An old list beats none
        fetch().or_else(|error| cached.map(|(_, versions)| versions).ok_or(error))
    }

    /// When a Minecraft version came out, if it's known.
    fn released(&self, version: &str) -> Option<String> {
        let cache = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
        let found = cache.mojang.iter().find(|candidate| candidate.version_id == version);
        found.map(|version| version.released.clone())
    }

    fn serve(self: &Arc<Self>, stream: UnixStream) -> Result<()> {
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut writer = stream.try_clone()?;
        for line in BufReader::new(stream).lines() {
            let response = match serde_json::from_str(&line?) {
                Ok(request) => self.answer(request),
                Err(error) => Response::Error(format!("unknown request: {error}")),
            };
            let mut text = serde_json::to_string(&response)?;
            text.push('\n');
            writer.write_all(text.as_bytes())?;
        }
        Ok(())
    }

    fn answer(self: &Arc<Self>, request: Request) -> Response {
        match request {
            Request::Snapshot { diagnostics } => {
                let mut state = self.state();
                if diagnostics {
                    state.speed_wanted_until = Some(Instant::now() + Duration::from_secs(5));
                }
                Response::Snapshot(Box::new(state.current_snapshot()))
            }
            Request::Log { since } => {
                let log = self.log();
                Response::Log { lines: log.since(since), next: log.next() }
            }
            Request::Versions { jar_type } => match self.versions(jar_type) {
                Ok(versions) => Response::Versions(versions),
                Err(error) => Response::Error(format!("{error:#}")),
            },
            Request::Do(_) if self.is_stopping() => Response::Error("the container is stopping".into()),
            Request::Do(command) => {
                let result = self.execute(command);
                // So the next snapshot already shows the change
                monitor::refresh(self);
                match result {
                    Ok(()) => Response::Done,
                    Err(error) => Response::Error(format!("{error:#}")),
                }
            }
        }
    }

    /// Starts Minecraft again if it was running when the container stopped.
    fn resume(self: &Arc<Self>) {
        if self.is_wanted() {
            self.say(Tone::Info, "The server was running before, starting it again");
            if let Err(error) = self.begin_start(false, true) {
                self.say(Tone::Bad, format!("{error:#}"));
            }
        }
    }

    fn shut_down(&self) {
        println!("Stopping");
        self.stopping.store(true, Ordering::Relaxed);
        archive::CANCELLED.store(true, Ordering::Relaxed);
        self.state().cancel_start = true;
        // A start that's just about to launch gets to see that first
        let waiting = Instant::now();
        while !session::is_running() && self.state().main_job.is_some() && waiting.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(50));
        }
        if session::is_running() {
            // Still wanted, so it comes back together with the container
            match session::stop(SHUTDOWN_TIMEOUT) {
                Ok(()) => println!("Minecraft saved and stopped"),
                Err(error) => println!("{error:#}"),
            }
        }
    }

    /// Whether the server should be running, which has to survive a reboot.
    fn is_wanted(&self) -> bool {
        state_dir().is_ok_and(|dir| dir.join("wanted").exists())
    }

    fn set_wanted(&self, wanted: bool) -> Result<()> {
        let path = state_dir()?.join("wanted");
        if wanted {
            return write_file(&path, "The server was running, so it starts again with the container\n");
        }
        match fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Changes made while the server runs. It would overwrite them in server.properties, so they're
    /// kept apart until the next start.
    fn pending_properties() -> BTreeMap<String, String> {
        let read = || toml::from_str(&fs::read_to_string(state_dir().ok()?.join("pending.toml")).ok()?).ok();
        read().unwrap_or_default()
    }

    /// Changes what's waiting for the next start. Everything that does goes through here, so
    /// changes made at the same time can't undo each other.
    fn change_pending<T>(change: impl FnOnce(&mut BTreeMap<String, String>) -> Result<T>) -> Result<T> {
        static CHANGING: Mutex<()> = Mutex::new(());
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let before = Self::pending_properties();
        let mut pending = before.clone();
        let result = change(&mut pending)?;
        if pending != before {
            write_file(&state_dir()?.join("pending.toml"), &toml::to_string(&pending)?)?;
        }
        Ok(result)
    }
}

impl State {
    fn phase(&self) -> Phase {
        match () {
            _ if !self.was_running => Phase::Stopped,
            _ if self.quitting => Phase::Stopping,
            _ if self.ready => Phase::Running,
            _ => Phase::Starting,
        }
    }

    fn current_snapshot(&self) -> Snapshot {
        let seconds = |at: Option<Instant>| at.map(|at| at.saturating_duration_since(Instant::now()).as_secs());
        Snapshot {
            config: self.config.clone(),
            config_error: self.config_error.clone(),
            crash: self.crash.clone(),
            main_job: self.main_job.clone(),
            side_job: self.side_job.clone(),
            activity: self.activity.iter().cloned().collect(),
            review: self.review.clone(),
            downloads_cleared_in: seconds(self.downloads_clear_at),
            ..self.snapshot.clone()
        }
    }
}
