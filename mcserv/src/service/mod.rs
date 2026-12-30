//! The background service, which runs as long as the container.
//!
//! It owns the Minecraft server, carries out the commands of the TUI, and handles automatic
//! backups, crashes and shutdowns.

mod commands;
mod jobs;
mod monitor;
mod restarts;
mod transfer;
mod usage;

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

use anyhow::{Context, Result, ensure};

use crate::addons;
use crate::modrinth::{Catalog, Content, Installed, Origin, Plan, Target};
use crate::protocol::{Activity, Job, Phase, Request, Response, Review, Snapshot, Tone, Usage};
use crate::provisioner::cfgmaker::{self, Config, JarType};
use crate::provisioner::jarfinder::JarVersion;
use crate::provisioner::{self, Version};
use crate::server::icon::Icon;
use crate::server::log::{LogBuffer, LogFollower};
use crate::server::{backups_dir, pack, server_dir, session, socket_path, staging_dir, state_dir, worlds_dir, write_file};
use crate::worlds::{archive, backups, import, packs};

/// The number of activity entries that are kept.
const KEPT_ACTIVITY: usize = 200;
/// How long the server can take to stop when the container stops.
///
/// This stays below the grace period of three minutes in `docker-compose.yaml`.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(165);
/// How long a version list is used before it is requested again.
const VERSIONS_MAX_AGE: Duration = Duration::from_secs(600);

/// The background service that owns the Minecraft server and all work on it.
pub struct Service {
    /// Everything that changes while the service runs.
    state: Mutex<State>,
    /// The server's console output.
    log: Mutex<LogBuffer>,
    /// The version lists that were downloaded.
    versions: Mutex<VersionCache>,
    /// The connection to Modrinth.
    catalog: Catalog,
    /// Whether the container is stopping.
    stopping: AtomicBool,
}

/// Downloaded version lists.
#[derive(Default)]
struct VersionCache {
    /// Every version in Mojang's list.
    mojang: Vec<JarVersion>,
    /// The versions of each jar type, with the time they were downloaded.
    lists: HashMap<JarType, (Instant, Vec<Version>)>,
}

/// The changing state of the service.
#[derive(Default)]
struct State {
    /// The settings, or `None` until they are created.
    config: Option<Config>,
    /// Why the settings file could not be read.
    config_error: Option<String>,
    /// The job that the server has to wait for.
    main_job: Option<Job>,
    /// The job that can go on beside the server.
    side_job: Option<Job>,
    /// Whether the start in progress has to stop.
    cancel_start: bool,
    /// The most recent events, oldest first.
    activity: VecDeque<Activity>,
    /// The number of the next activity entry.
    next_activity: u64,

    /// Reads the log of the current run.
    follower: Option<LogFollower>,
    /// Whether the server was running when it was last checked.
    was_running: bool,
    /// Whether the server reported that it is ready.
    ready: bool,
    /// Whether the server reported that it is stopping.
    quitting: bool,
    /// The names of the players online.
    online: Vec<String>,
    /// The times of recent crashes, oldest first.
    crashes: VecDeque<Instant>,
    /// The message about the last crash.
    crash: Option<String>,
    /// When to start the server again after a crash.
    restart_at: Option<Instant>,
    /// Whether the countdown to a daily restart is in progress.
    counting_down: bool,
    /// Whether something other than the version changed since the server was started.
    changed: bool,
    /// The result of `memory_kills` when the server was started.
    memory_kills: u64,
    /// The number of the first log line of the current run.
    run_start: u64,
    /// Whether Paper's watchdog reported that the server hangs.
    hung: bool,

    /// How commands are used, as the running server described them.
    usages: HashMap<String, Usage>,
    /// The server's answer to the question about a command that was asked last.
    answer: Option<usage::Answer>,

    /// The upload that passed the last check.
    checked: Option<Checked>,
    /// The outcome of the last check.
    review: Option<Review>,
    /// The last known state of each upload, by name.
    uploads: HashMap<String, transfer::Seen>,
    /// When to empty the download folder.
    downloads_clear_at: Option<Instant>,

    /// Until when the game speed is measured.
    speed_wanted_until: Option<Instant>,
    /// When the server was last asked for its game speed.
    speed_asked: Option<Instant>,
    /// The values that are measured once a second.
    snapshot: Snapshot,
}

/// An upload that passed its check and can be imported.
enum Checked {
    /// A world with its unpacked files, and the path of the upload.
    World(import::Checked, PathBuf),
    /// Plugins or mods, and the path of the upload.
    Addons(addons::Bundle, PathBuf),
    /// A resource pack.
    ResourcePack {
        /// The zip file.
        file: PathBuf,
        /// The holding folder with the zip file, if it was made from a folder.
        staging: Option<PathBuf>,
        /// The path of the upload.
        upload: PathBuf,
    },
    /// An icon, and the path of the upload.
    Icon(Icon, PathBuf),
    /// A data pack.
    DataPack {
        /// The zip file.
        file: PathBuf,
        /// The name for the file in the world.
        name: String,
        /// The holding folder with the zip file, if it was made from a folder.
        staging: Option<PathBuf>,
        /// The path of the upload.
        upload: PathBuf,
    },
}

impl Checked {
    /// Deletes the unpacked files.
    fn clean_up(&self) {
        let staging = match self {
            Checked::World(world, _) => Some(&world.staging),
            Checked::Addons(bundle, _) => bundle.staging.as_ref(),
            Checked::Icon(..) => None,
            Checked::ResourcePack { staging, .. } | Checked::DataPack { staging, .. } => staging.as_ref(),
        };
        if let Some(staging) = staging {
            fs::remove_dir_all(staging).ok();
        }
    }
}

/// Runs the service until the container stops.
///
/// # Errors
///
/// Returns an error if a folder, the socket or a signal handler cannot be set up.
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
    if let Err(error) = pack::serve() {
        service.say(Tone::Bad, format!("{error:#}"));
    }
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
    /// Creates a service without any state.
    fn new() -> Self {
        Self {
            state: Mutex::default(),
            log: Mutex::default(),
            versions: Mutex::default(),
            catalog: Catalog::default(),
            stopping: AtomicBool::new(false),
        }
    }

    /// Locks the state.
    ///
    /// A panic in another thread that held the lock is ignored.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Locks the console output.
    fn log(&self) -> MutexGuard<'_, LogBuffer> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns whether the container is stopping.
    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    /// Adds an entry to the activity list, and prints it unless it is a line of the server's log.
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

    /// Loads the settings file, or stores why that failed.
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

    /// Returns what add-ons have to work with, or data packs if a `world` is given.
    ///
    /// # Errors
    ///
    /// Returns an error if the config is not available, or the version has no data packs.
    fn target(&self, world: Option<&str>) -> Result<Target> {
        let state = self.state();
        let server = &state.config.as_ref().context("the config isn't available yet")?.server;
        let released = &state.snapshot.released;
        let has_packs = released.is_empty() || released.as_str() >= packs::FIRST_RELEASE;
        ensure!(world.is_none() || has_packs, "data packs need Minecraft 1.13 or newer");
        let content = if world.is_some() { Content::DataPacks } else { Content::Addons(server.jar_type) };
        Ok(Target { content, version: server.version.clone() })
    }

    /// Returns what resource packs have to work with.
    ///
    /// # Errors
    ///
    /// Returns an error if the config is not available.
    fn resource_pack_target(&self) -> Result<Target> {
        let version = self.state().config.as_ref().context("the config isn't available yet")?.server.version.clone();
        Ok(Target { content: Content::ResourcePacks, version })
    }

    /// Returns the paths of the installed add-ons, or of the data packs of a `world`, with whether
    /// they are enabled.
    ///
    /// # Errors
    ///
    /// Returns an error if the config is not available, or for add-ons of Vanilla.
    fn installed_files(&self, world: Option<&str>) -> Result<Vec<(PathBuf, bool)>> {
        if let Some(world) = world {
            return packs::list(world).iter().map(|pack| Ok((packs::path(world, pack)?, pack.enabled))).collect();
        }
        let jar_type = self.jar_type()?;
        let folder = addons::directory(jar_type)?;
        Ok(addons::list(jar_type).iter().map(|addon| (folder.join(&addon.file), addon.enabled)).collect())
    }

    /// Returns where the installed add-ons or the data packs of a `world` come from, by file name.
    /// Those that Modrinth does not know are left out.
    ///
    /// # Errors
    ///
    /// Returns an error for add-ons of Vanilla, or if a request fails.
    fn origins(&self, world: Option<&str>) -> Result<HashMap<String, Origin>> {
        let files = self.installed_files(world)?.into_iter().map(|(path, _)| path).filter(|path| path.is_file());
        let origins = self.catalog.origins(&self.target(world)?, &files.collect::<Vec<_>>())?;
        let named = |(path, origin): (PathBuf, Origin)| Some((path.file_name()?.to_str()?.to_string(), origin));
        Ok(origins.into_iter().filter_map(named).collect())
    }

    /// Works out what to install for a choice of projects on Modrinth.
    ///
    /// # Errors
    ///
    /// Returns an error for add-ons of Vanilla, or if a request fails.
    fn plan(&self, world: Option<&str>, projects: &[String]) -> Result<Plan> {
        let origins = self.origins(world)?;
        let installed: Vec<Installed> = self
            .installed_files(world)?
            .into_iter()
            .filter_map(|(path, enabled)| {
                Some(Installed { project: origins.get(path.file_name()?.to_str()?)?.project.clone(), enabled })
            })
            .collect();
        self.catalog.plan(&self.target(world)?, projects, &installed)
    }

    /// Changes the settings and saves them.
    ///
    /// # Errors
    ///
    /// Returns an error if the config is not available or cannot be saved.
    fn change_config(&self, change: impl FnOnce(&mut Config)) -> Result<()> {
        let mut state = self.state();
        let mut config = state.config.clone().context("the config isn't available yet")?;
        change(&mut config);
        cfgmaker::save_config(&config)?;
        state.config = Some(config);
        Ok(())
    }

    /// Returns the versions that a jar type offers.
    ///
    /// The answer is reused for [`VERSIONS_MAX_AGE`].
    ///
    /// If a new request fails, the previous answer is returned.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails and there is no previous answer.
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
        // An outdated list is still usable
        fetch().or_else(|error| cached.map(|(_, versions)| versions).ok_or(error))
    }

    /// Returns the release date of a Minecraft version, if it is known.
    fn released(&self, version: &str) -> Option<String> {
        let cache = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
        let found = cache.mojang.iter().find(|candidate| candidate.version_id == version);
        found.map(|version| version.released.clone())
    }

    /// Answers the requests of one connection until it closes.
    ///
    /// # Errors
    ///
    /// Returns an error if reading or writing fails.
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

    /// Answers one request.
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
            Request::Usage { command } => match self.usage(&command) {
                Ok(usage) => Response::Usage(usage),
                Err(error) => Response::Error(format!("{error:#}")),
            },
            Request::SearchAddons { world, query, offset } => {
                match self.target(world.as_deref()).and_then(|target| self.catalog.search(&target, &query, offset)) {
                    Ok(page) => Response::Addons(page),
                    Err(error) => Response::Error(format!("{error:#}")),
                }
            }
            Request::SearchResourcePacks { query, offset } => {
                match self.resource_pack_target().and_then(|target| self.catalog.search(&target, &query, offset)) {
                    Ok(page) => Response::Addons(page),
                    Err(error) => Response::Error(format!("{error:#}")),
                }
            }
            Request::PlanAddons { world, projects } => match self.plan(world.as_deref(), &projects) {
                Ok(plan) => Response::AddonPlan(plan),
                Err(error) => Response::Error(format!("{error:#}")),
            },
            Request::AddonOrigins { world } => match self.origins(world.as_deref()) {
                Ok(origins) => Response::AddonOrigins(origins),
                Err(error) => Response::Error(format!("{error:#}")),
            },
            Request::Do(_) if self.is_stopping() => Response::Error("the container is stopping".into()),
            Request::Do(command) => {
                let result = self.execute(command);
                // The next snapshot has to show the change
                monitor::refresh(self);
                match result {
                    Ok(()) => Response::Done,
                    Err(error) => Response::Error(format!("{error:#}")),
                }
            }
        }
    }

    /// Starts the server if it was running when the container stopped.
    fn resume(self: &Arc<Self>) {
        if self.is_wanted() {
            self.say(Tone::Info, "The server was running before, starting it again");
            if let Err(error) = self.begin_start(false, true) {
                self.say(Tone::Bad, format!("{error:#}"));
            }
        }
    }

    /// Cancels all work and stops the server. The server stays marked as wanted.
    fn shut_down(&self) {
        println!("Stopping");
        self.stopping.store(true, Ordering::Relaxed);
        archive::CANCELLED.store(true, Ordering::Relaxed);
        self.state().cancel_start = true;
        // A start that is about to launch the server can still notice the cancellation
        let waiting = Instant::now();
        while !session::is_running() && self.state().main_job.is_some() && waiting.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(50));
        }
        if session::is_running() {
            // The server stays marked as wanted, so it starts again with the container
            match session::stop(SHUTDOWN_TIMEOUT) {
                Ok(()) => println!("Minecraft saved and stopped"),
                Err(error) => println!("{error:#}"),
            }
        }
    }

    /// Returns whether the server should be running, which is recorded in a file.
    fn is_wanted(&self) -> bool {
        state_dir().is_ok_and(|dir| dir.join("wanted").exists())
    }

    /// Records whether the server should be running.
    ///
    /// # Errors
    ///
    /// Returns an error if the marker file cannot be written or removed.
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

    /// Returns the options in `server.properties` that change with the next start.
    ///
    /// A running server overwrites that file, so these changes are stored separately.
    fn pending_properties() -> BTreeMap<String, String> {
        let read = || toml::from_str(&fs::read_to_string(state_dir().ok()?.join("pending.toml")).ok()?).ok();
        read().unwrap_or_default()
    }

    /// Changes the options that wait for the next start.
    ///
    /// Calls run one after another, so simultaneous changes are all kept.
    ///
    /// # Errors
    ///
    /// Returns an error if `change` fails or the result cannot be saved.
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
    /// Returns the server's state as derived from its process and log.
    fn phase(&self) -> Phase {
        match () {
            _ if !self.was_running => Phase::Stopped,
            _ if self.quitting => Phase::Stopping,
            _ if self.ready => Phase::Running,
            _ => Phase::Starting,
        }
    }

    /// Returns the last measured snapshot, updated with the current state.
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
