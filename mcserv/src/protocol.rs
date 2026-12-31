//! The messages between the TUI and the background service.
//!
//! Each message is one line of JSON. The TUI sends a [`Request`], and the service answers it with
//! one [`Response`].

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::addons::Addon;
use crate::modrinth::{Origin, Page, Plan};
use crate::provisioner::Version;
use crate::provisioner::cfgmaker::{Config, JarType, ServerConfig};
use crate::schedule::ClockTime;
use crate::server::ping::Players;
use crate::server::players::{List, Player};
use crate::stats::Stats;
use crate::worlds::backups::Backup;
use crate::worlds::{NewWorld, World};

/// A message from the TUI to the service.
#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    /// Asks for the current [`Snapshot`].
    ///
    /// The service measures the game speed only while snapshots with `diagnostics` are requested.
    Snapshot {
        /// Whether the snapshot is for the Diagnostics tab.
        diagnostics: bool,
    },
    /// Asks for the lines of the console output.
    Log {
        /// The number of the first line to return.
        since: u64,
    },
    /// Asks for the versions that a jar type offers.
    Versions {
        /// The jar type to list versions for.
        jar_type: JarType,
    },
    /// Asks the Minecraft server how a console command is used.
    Usage {
        /// The start of the command, or an empty string for a list of all commands.
        command: String,
    },
    /// Searches Modrinth for plugins, mods or data packs that work on the server.
    SearchAddons {
        /// The world to find data packs for, or `None` for plugins or mods.
        world: Option<String>,
        /// The text to search for, or an empty string for the most popular ones.
        query: String,
        /// Where the results start.
        offset: usize,
    },
    /// Searches Modrinth for resource packs that work with the server's version.
    SearchResourcePacks {
        /// The text to search for, or an empty string for the most popular ones.
        query: String,
        /// Where the results start.
        offset: usize,
    },
    /// Asks what has to be installed for a choice of plugins, mods or data packs.
    PlanAddons {
        /// The world to add data packs to, or `None` for plugins or mods.
        world: Option<String>,
        /// The identifiers of the projects on Modrinth.
        projects: Vec<String>,
    },
    /// Asks which installed plugins, mods or data packs come from Modrinth.
    AddonOrigins {
        /// The world with the data packs, or `None` for plugins or mods.
        world: Option<String>,
    },
    /// Asks the service to carry out a command.
    Do(Command),
}

/// How a console command can be continued, in the notation of Minecraft's `help` command.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// The possible continuations, such as `add <time>` for the command `time`.
    pub lines: Vec<String>,
    /// Whether the server can also describe the parts of a command.
    pub nested: bool,
}

/// The service's answer to a [`Request`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    /// The answer to [`Request::Snapshot`].
    Snapshot(Box<Snapshot>),
    /// The answer to [`Request::Log`].
    Log {
        /// The requested lines, oldest first.
        lines: Vec<String>,
        /// The number that the next line will get.
        next: u64,
    },
    /// The answer to [`Request::Versions`].
    Versions(Vec<Version>),
    /// The answer to [`Request::Usage`].
    Usage(Usage),
    /// The answer to [`Request::SearchAddons`] and [`Request::SearchResourcePacks`].
    Addons(Page),
    /// The answer to [`Request::PlanAddons`].
    AddonPlan(Plan),
    /// The answer to [`Request::AddonOrigins`], by the name of the file.
    AddonOrigins(HashMap<String, Origin>),
    /// The command was accepted.
    ///
    /// Work that takes longer continues in the background and is reported through
    /// [`Snapshot::activity`].
    Done,
    /// The reason a request failed.
    Error(String),
}

/// An action the service carries out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// Starts the server.
    Start {
        /// Whether to start despite the warning in [`Snapshot::risk`].
        accept_risk: bool,
    },
    /// Stops the server, or cancels a start that is in progress.
    Stop,
    /// Ends the server's process without letting it save.
    Kill,
    /// Stops the server and starts it again.
    Restart {
        /// Whether to restart despite the warning in [`Snapshot::risk`].
        accept_risk: bool,
    },
    /// Selects the server software.
    SetJarType {
        /// The new jar type.
        jar_type: JarType,
        /// Whether to delete all plugins and mods. If there are any, the change is refused without
        /// this, and while the server is on.
        clear_addons: bool,
    },
    /// Selects the Minecraft version.
    SetVersion {
        /// The new version.
        version: String,
        /// Whether to delete all plugins and mods. If there are any, the change is refused without
        /// this, and while the server is on.
        clear_addons: bool,
    },
    /// Sets whether the version picker shows previews of a jar type.
    ShowSnapshots {
        /// The jar type that the setting is for.
        jar_type: JarType,
        /// Whether previews are shown.
        shown: bool,
    },
    /// Types a command into the server's console.
    Console(String),
    /// Turns the whitelist on or off.
    SetWhitelist(bool),
    /// Puts a player on a list, or takes them off it.
    SetPlayer {
        /// The name of the player.
        name: String,
        /// The list to change.
        list: List,
        /// Whether the player is on the list afterwards.
        listed: bool,
    },
    /// Disconnects a player from the server.
    Kick(String),
    /// Adds a world, which is generated the first time the server starts with it.
    CreateWorld(NewWorld),
    /// Makes a world the active one.
    SelectWorld {
        /// The name of the world.
        name: String,
        /// Whether to restart a running server, so that the change takes effect right away.
        restart: bool,
    },
    /// Renames a world together with its backups.
    RenameWorld {
        /// The current name.
        from: String,
        /// The new name.
        to: String,
    },
    /// Deletes a world and keeps its backups.
    DeleteWorld(String),
    /// Deletes every backup of a world.
    DeleteBackups(String),
    /// Prepares a world as a zip file in the download folder.
    DownloadWorld(String),
    /// Backs up the active world.
    BackUp,
    /// Adds a time of day at which the active world is backed up.
    AddBackupTime(ClockTime),
    /// Removes a time of day for backups.
    RemoveBackupTime(ClockTime),
    /// Adds a time of day at which the server restarts if it is running.
    AddRestartTime(ClockTime),
    /// Removes a time of day for restarts.
    RemoveRestartTime(ClockTime),
    /// Changes the number of backups to keep per world.
    SetBackupKeep(usize),
    /// Replaces the active world with one of its backups.
    LoadBackup(String),
    /// Deletes a backup of the active world.
    DeleteBackup(String),
    /// Copies a backup of the active world to the download folder.
    DownloadBackup(String),
    /// Checks an upload and publishes the outcome in [`Snapshot::review`].
    CheckUpload {
        /// What the upload is supposed to contain.
        kind: UploadKind,
        /// The name of the file or folder in the upload folder.
        name: String,
    },
    /// Imports the checked upload.
    ///
    /// The text is the name for an imported world, or the address from which players download a
    /// resource pack, or the world for a data pack. It is ignored for anything else.
    Import(String),
    /// Checks and imports every finished upload, without a review.
    ///
    /// Uploads that cannot be imported are skipped and stay in the upload folder.
    ImportAll {
        /// The world that the uploads are data packs for, or `None` if they are plugins or mods.
        world: Option<String>,
    },
    /// Changes the address in the link to the uploaded resource pack.
    SetPackAddress(String),
    /// Lets players download the resource pack with this project identifier from Modrinth.
    UseResourcePack(String),
    /// Makes the server's icon from the picture that this link leads to.
    UseIcon(String),
    /// Removes the server's icon.
    RemoveIcon,
    /// Discards the outcome of the last check and keeps the upload.
    CancelImport,
    /// Deletes an upload.
    DeleteUpload(String),
    /// Installs plugins, mods or data packs from Modrinth.
    ///
    /// Plugins and mods need the server to be off. A server that uses the world reloads its data
    /// packs.
    InstallAddons {
        /// The world to add data packs to, or `None` for plugins or mods.
        world: Option<String>,
        /// The identifiers of the versions.
        releases: Vec<String>,
    },
    /// Enables or disables a data pack of a world. A server that uses the world reloads them.
    SetPackEnabled {
        /// The name of the world.
        world: String,
        /// The name of the zip file or folder.
        file: String,
        /// Whether the world uses it.
        enabled: bool,
    },
    /// Deletes a data pack of a world. A server that uses the world reloads them.
    DeletePack {
        /// The name of the world.
        world: String,
        /// The name of the zip file or folder.
        file: String,
    },
    /// Deletes an installed plugin or mod by its file name while the server is off.
    DeleteAddon(String),
    /// Enables or disables a plugin or mod while the server is off.
    SetAddonEnabled {
        /// The name of the jar file.
        file: String,
        /// Whether the server loads it.
        enabled: bool,
    },
    /// Changes an option in `server.properties`.
    SetProperty {
        /// The name of the option.
        key: String,
        /// The new value.
        value: String,
    },
}

/// What an upload is supposed to contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UploadKind {
    /// A world, as a zip file or a folder.
    World,
    /// A plugin or a mod, as a jar file.
    Addon,
    /// A resource pack, as a zip file or a folder.
    ResourcePack,
    /// A data pack, as a zip file or a folder.
    DataPack,
    /// A picture for the server's icon.
    Icon,
}

/// The state of the Minecraft server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// The server is not running.
    #[default]
    Stopped,
    /// The server is running but does not accept players yet.
    Starting,
    /// The server is ready for players.
    Running,
    /// The server is saving and shutting down.
    Stopping,
}

/// The kind of an [`Activity`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    /// A step that the service started.
    Info,
    /// A line of the server's own output.
    Log,
    /// Something finished successfully.
    Good,
    /// Something failed.
    Bad,
}

/// An entry in the activity list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    /// The position in the list, counted from the start of the service.
    pub number: u64,
    /// The kind of entry.
    pub tone: Tone,
    /// The message to show.
    pub text: String,
}

/// Work that is in progress.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// What the job does, such as `Starting the server`.
    pub title: String,
    /// The completed share of the work, between 0 and 1, or `None` if it is not known.
    pub progress: Option<f64>,
    /// The current step or amount of work done, or an empty string.
    pub detail: String,
}

/// A file or folder in the upload folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Upload {
    /// The name of the file or folder.
    pub name: String,
    /// The size in bytes, including everything inside a folder.
    pub size: u64,
    /// Whether the transfer is finished.
    pub complete: bool,
}

/// The outcome of checking an upload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Review {
    /// What the upload was checked as.
    pub kind: UploadKind,
    /// The name of the upload.
    pub upload: String,
    /// The suggested name for a world, the name and version of an add-on or the number of
    /// them, the suggested address for a resource pack, or the name of any other file.
    pub name: String,
    /// Remarks to show before the import.
    pub notes: Vec<String>,
    /// Why the upload cannot be imported, or `None` if it can.
    pub error: Option<String>,
}

/// Everything the TUI shows, at one moment.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    /// The state of the server.
    pub phase: Phase,
    /// The player count, or `None` if the server does not report it.
    pub players: Option<Players>,
    /// Whether the whitelist is on, or `None` if that is not set.
    pub whitelist: Option<bool>,
    /// How long the server has been running, in seconds.
    pub uptime: u64,
    /// The port on the host that leads to the Minecraft server.
    pub minecraft_port: String,
    /// The port on the host that leads to SSH and SFTP.
    pub ssh_port: String,
    /// The port on the host from which players download an uploaded resource pack.
    pub pack_port: String,
    /// The memory that the whole container can use, in bytes.
    pub memory_limit: u64,
    /// The maximum heap size of Java, in bytes.
    pub java_memory: u64,

    /// The selected settings, or `None` until they are created.
    pub config: Option<Config>,
    /// Why the settings file could not be read.
    pub config_error: Option<String>,
    /// The software that the running server was started with.
    pub launched: Option<ServerConfig>,
    /// The release date of the selected version.
    pub released: String,
    /// Whether the running server uses different settings than the selected ones.
    pub restart_needed: bool,
    /// Why the active world could be damaged by a start with the selected version.
    pub risk: Option<String>,
    /// The message about the last crash, until the server is started by hand.
    pub crash: Option<String>,

    /// Work that the server has to wait for.
    pub main_job: Option<Job>,
    /// Work that can go on while the server starts, stops or runs.
    pub side_job: Option<Job>,
    /// The most recent events, oldest first.
    pub activity: Vec<Activity>,

    /// Every known player, with those online first.
    pub player_list: Vec<Player>,
    /// Every world, with the active one first.
    pub worlds: Vec<World>,
    /// The name of the active world.
    pub active_world: String,
    /// The backups of the active world, newest first.
    pub backups: Vec<Backup>,
    /// The seconds until the next automatic backup, or `None` if there are no times for it.
    pub next_backup: Option<u64>,
    /// The seconds until the next daily restart, or `None` if there are no times for it.
    pub next_restart: Option<u64>,
    /// The current time and time zone of the service, which the times of day refer to.
    pub clock: String,
    /// Whether the server has an icon.
    pub has_icon: bool,
    /// The installed plugins or mods.
    pub addons: Vec<Addon>,
    /// The number of installed plugins and mods, including those of other jar types.
    pub addon_count: usize,
    /// The contents of the upload folder.
    pub uploads: Vec<Upload>,
    /// The outcome of the last check of an upload.
    pub review: Option<Review>,
    /// The names and sizes in bytes of the files in the download folder.
    pub downloads: Vec<(String, u64)>,
    /// The seconds until the download folder is emptied, or `None` if no countdown is active.
    pub downloads_cleared_in: Option<u64>,
    /// The options in `server.properties` that can be changed, as names and values.
    pub properties: Vec<(String, String)>,
    /// The measurements of the machine.
    pub stats: Stats,
}
