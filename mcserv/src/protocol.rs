//! What the TUI and the background service say to each other: one line of JSON per message.
//! The service does all the work, so every login sees the same thing and nobody gets in each
//! other's way, and nothing is lost when a connection drops.

use serde::{Deserialize, Serialize};

use crate::addons::Addon;
use crate::provisioner::Version;
use crate::provisioner::cfgmaker::{Config, JarType, ServerConfig};
use crate::server::ping::Players;
use crate::server::players::{List, Player};
use crate::stats::Stats;
use crate::worlds::backups::Backup;
use crate::worlds::{NewWorld, World};

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    /// Measuring game speed takes a console command, so it's only done while someone's looking.
    Snapshot { diagnostics: bool },
    /// Console lines from this number on.
    Log { since: u64 },
    Versions { jar_type: JarType },
    Do(Command),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Snapshot(Box<Snapshot>),
    Log { lines: Vec<String>, next: u64 },
    Versions(Vec<Version>),
    Done,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    Start { accept_risk: bool },
    Stop,
    /// For a server that doesn't respond anymore, whatever wasn't saved is lost.
    Kill,
    Restart { accept_risk: bool },
    SetJarType(JarType),
    SetVersion(String),
    ShowSnapshots { jar_type: JarType, shown: bool },
    Console(String),
    SetWhitelist(bool),
    SetPlayer { name: String, list: List, listed: bool },
    Kick(String),
    CreateWorld(NewWorld),
    SelectWorld { name: String, restart: bool },
    RenameWorld { from: String, to: String },
    DeleteWorld(String),
    DeleteBackups(String),
    DownloadWorld(String),
    BackUp,
    SetBackups { every: u64, keep: usize },
    LoadBackup(String),
    DeleteBackup(String),
    DownloadBackup(String),
    CheckUpload { kind: UploadKind, name: String },
    /// Imports the checked upload, under this name if it's a world.
    Import(String),
    CancelImport,
    DeleteUpload(String),
    DeleteAddon(String),
    SetProperty { key: String, value: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UploadKind {
    World,
    Addon,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    Info,
    Log,
    Good,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub number: u64,
    pub tone: Tone,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub title: String,
    /// Between 0 and 1, if it's known.
    pub progress: Option<f64>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Upload {
    pub name: String,
    pub size: u64,
    pub complete: bool,
}

/// The outcome of checking an upload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    pub kind: UploadKind,
    pub upload: String,
    /// The suggested name for a world, or a plugin's name and version.
    pub name: String,
    pub notes: Vec<String>,
    /// Why it can't be imported.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub phase: Phase,
    pub players: Option<Players>,
    pub whitelist: Option<bool>,
    pub uptime: u64,
    pub minecraft_port: String,
    pub ssh_port: String,
    /// What the whole container can use and Java's share of that, in bytes.
    pub memory_limit: u64,
    pub java_memory: u64,

    pub config: Option<Config>,
    pub config_error: Option<String>,
    /// What the running server was started with.
    pub launched: Option<ServerConfig>,
    /// When the selected version came out, which decides what it supports.
    pub released: String,
    pub restart_needed: bool,
    /// Why starting with the selected version could harm the active world.
    pub risk: Option<String>,
    pub crash: Option<String>,

    /// Work that the server has to wait for, and work it can run alongside.
    pub main_job: Option<Job>,
    pub side_job: Option<Job>,
    pub activity: Vec<Activity>,

    pub player_list: Vec<Player>,
    pub worlds: Vec<World>,
    pub active_world: String,
    pub backups: Vec<Backup>,
    /// Seconds until the next automatic backup.
    pub next_backup: Option<u64>,
    pub addons: Vec<Addon>,
    pub uploads: Vec<Upload>,
    pub review: Option<Review>,
    pub downloads: Vec<(String, u64)>,
    /// Seconds until the download folder is emptied.
    pub downloads_cleared_in: Option<u64>,
    pub properties: Vec<(String, String)>,
    pub stats: Stats,
}
