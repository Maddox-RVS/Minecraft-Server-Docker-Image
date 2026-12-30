//! The items in each tab, and what they do.

use std::time::{Duration, Instant};

use super::app::App;
use super::browser::Browser;
use super::packs::{self, PacksPopup};
use super::popup::{
    Choice, Confirm, Entry, Input, InputKind, Menu, NewWorldForm, Popup, UploadPopup, VersionPicker, confirm_switch, printable,
};
use super::time_picker::{Daily, TimePicker};
use crate::addons;
use crate::modrinth::split_link;
use crate::protocol::{Command, Phase, Tone, UploadKind};
use crate::provisioner::cfgmaker::JarType;
use crate::schedule::ClockTime;
use crate::server::icon;
use crate::server::pack::Link;
use crate::server::players::List;
use crate::server::properties;
use crate::worlds::archive::size_text;
use crate::worlds::backups::Backup;
use crate::worlds::WorldState;

/// A page of the TUI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    /// The state of the server, and its version.
    Server,
    /// The server's output and a line for commands.
    Console,
    /// The players and the lists they are on.
    Players,
    /// The worlds.
    Worlds,
    /// The backups of the active world.
    Backups,
    /// The plugins or mods.
    Addons,
    /// The options in `server.properties`.
    Settings,
    /// The measurements of the machine.
    Diagnostics,
}

impl Tab {
    /// Every tab, in the order they are shown.
    pub const ALL: [Tab; 8] = [
        Tab::Server,
        Tab::Console,
        Tab::Players,
        Tab::Worlds,
        Tab::Backups,
        Tab::Addons,
        Tab::Settings,
        Tab::Diagnostics,
    ];

    /// Returns the tabs that a jar type has. Vanilla has no [`Tab::Addons`].
    pub fn shown(jar_type: JarType) -> Vec<Tab> {
        Self::ALL.into_iter().filter(|tab| *tab != Tab::Addons || addons::folder(jar_type).is_some()).collect()
    }

    /// Returns the tab that is `step` places further among those of a jar type, wrapping around at
    /// the ends.
    pub fn next(self, step: isize, jar_type: JarType) -> Tab {
        let shown = Self::shown(jar_type);
        let index = shown.iter().position(|tab| *tab == self).unwrap_or(0);
        shown[(index as isize + step).rem_euclid(shown.len() as isize) as usize]
    }

    /// Returns the name to show, which depends on the jar type for [`Tab::Addons`].
    pub fn label(self, jar_type: JarType) -> &'static str {
        match self {
            Tab::Server => "Server",
            Tab::Console => "Console",
            Tab::Players => "Players",
            Tab::Worlds => "Worlds",
            Tab::Backups => "Backups",
            Tab::Addons if jar_type == JarType::Fabric => "Mods",
            Tab::Addons => "Plugins",
            Tab::Settings => "Settings",
            Tab::Diagnostics => "Diagnostics",
        }
    }
}

/// An item that can be focused or clicked.
#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    /// The button that starts, cancels or stops the server.
    Power,
    /// The button that restarts the server.
    Restart,
    /// The choice of the jar type.
    JarType,
    /// The choice of the version.
    Version,
    /// The whitelist switch.
    Whitelist,
    /// The button that adds a player.
    AddPlayer,
    /// The player with this name.
    Player(String),
    /// The switch of a player for one list.
    TogglePlayer(String, List),
    /// The button that creates a world.
    NewWorld,
    /// The button that uploads a world.
    UploadWorld,
    /// The world with this name.
    World(String),
    /// The button that makes a backup.
    BackUp,
    /// The times of day for automatic backups.
    BackupTimes,
    /// The number of backups to keep.
    BackupKeep,
    /// The backup with this file name.
    Backup(String),
    /// The button that searches for plugins or mods.
    BrowseAddons,
    /// The button that updates plugins or mods.
    UpdateAddons,
    /// The button that uploads a plugin or mod.
    UploadAddon,
    /// The plugin or mod with this file name.
    Addon(String),
    /// The times of day for restarts.
    RestartTimes,
    /// The server's icon.
    Icon,
    /// The option with this name in `server.properties`.
    Property(String),
    /// The line that shows or hides the advanced settings.
    Advanced,
}

/// The common settings: the name of the option, its label and a hint.
pub const COMMON: [(&str, &str, &str); 15] = [
    ("motd", "Server description", "Shown in the server list"),
    ("difficulty", "Difficulty", ""),
    ("gamemode", "Gamemode", "For new players"),
    ("force-gamemode", "Force gamemode", "Resets it when joining"),
    ("max-players", "Max players", ""),
    ("pvp", "PvP", "Players can hurt each other"),
    ("view-distance", "View distance", "Lower is faster"),
    ("simulation-distance", "Simulation distance", "Lower is faster"),
    ("spawn-protection", "Spawn protection", "Blocks around spawn"),
    ("allow-nether", "Nether", ""),
    ("allow-flight", "Allow flight", "For mods that fly"),
    ("enable-command-block", "Command blocks", ""),
    ("online-mode", "Check accounts", "Keep this on"),
    ("resource-pack", "Resource pack", ""),
    ("require-resource-pack", "Require the pack", "Kicks who declines it"),
];

/// How long the buttons for starting and stopping ignore another press.
const DOUBLE_PRESS: Duration = Duration::from_millis(800);

/// The control that changes a setting.
#[derive(Debug, PartialEq)]
pub enum Control {
    /// A switch that is on or off.
    Switch(bool),
    /// A list of values, with the position of the current one.
    Choice(&'static [&'static str], usize),
    /// A whole number.
    Number(i64),
    /// Free text.
    Text,
}

/// Returns the control that fits an option and its current value.
pub fn control(key: &str, value: &str) -> Control {
    if let Some(choices) = properties::choices(key) {
        let name = properties::native_value(key, value, "9999");
        return Control::Choice(choices, choices.iter().position(|choice| *choice == name).unwrap_or(0));
    }
    match value {
        _ if properties::is_text(key) => Control::Text,
        "true" => Control::Switch(true),
        "false" => Control::Switch(false),
        _ => value.parse().map_or(Control::Text, Control::Number),
    }
}

/// Returns the common settings in the order of [`COMMON`], and the other settings sorted by name.
pub fn settings(app: &App) -> (Vec<&(String, String)>, Vec<&(String, String)>) {
    let all = &app.snapshot.properties;
    let common = COMMON.iter().filter_map(|(key, ..)| all.iter().find(|(name, _)| name == key)).collect();
    let mut advanced: Vec<_> = all.iter().filter(|(name, _)| !COMMON.iter().any(|(key, ..)| name == key)).collect();
    advanced.sort();
    (common, advanced)
}

/// Returns the normal backups of the active world, and its safety copies.
pub fn backups(app: &App) -> (Vec<&Backup>, Vec<&Backup>) {
    app.snapshot.backups.iter().partition(|backup| backup.reason.is_none())
}

/// Returns the selected jar type.
pub fn jar_type(app: &App) -> JarType {
    app.snapshot.config.as_ref().map(|config| config.server.jar_type).unwrap_or_default()
}

/// Returns the items of the open tab, in the order that the arrow keys move through them.
pub fn items(app: &App) -> Vec<Act> {
    let snapshot = &app.snapshot;
    match app.tab {
        Tab::Server => {
            let mut items = vec![Act::Power];
            if snapshot.phase == Phase::Running {
                items.push(Act::Restart);
            }
            items.extend([Act::JarType, Act::Version]);
            items
        }
        Tab::Console | Tab::Diagnostics => vec![],
        Tab::Players => {
            let players = snapshot.player_list.iter().map(|player| Act::Player(player.name.clone()));
            [Act::Whitelist, Act::AddPlayer].into_iter().chain(players).collect()
        }
        Tab::Worlds => {
            let worlds = snapshot.worlds.iter().map(|world| Act::World(world.name.clone()));
            [Act::NewWorld, Act::UploadWorld].into_iter().chain(worlds).collect()
        }
        Tab::Backups => {
            let (normal, copies) = backups(app);
            let backups = normal.into_iter().chain(copies).map(|backup| Act::Backup(backup.file.clone()));
            [Act::BackUp, Act::BackupTimes, Act::BackupKeep].into_iter().chain(backups).collect()
        }
        Tab::Addons if addons::folder(jar_type(app)).is_none() => vec![],
        Tab::Addons => {
            let addons = snapshot.addons.iter().map(|addon| Act::Addon(addon.file.clone()));
            let update = (!app.updates(None).is_empty()).then_some(Act::UpdateAddons);
            [Act::BrowseAddons, Act::UploadAddon].into_iter().chain(update).chain(addons).collect()
        }
        Tab::Settings => {
            let (common, advanced) = settings(app);
            let property = |(key, _): &(String, String)| Act::Property(key.clone());
            let mut items: Vec<Act> = [Act::RestartTimes, Act::Icon].into_iter().chain(common.into_iter().map(property)).collect();
            if !advanced.is_empty() {
                items.push(Act::Advanced);
            }
            if app.advanced_open {
                items.extend(advanced.into_iter().map(property));
            }
            items
        }
    }
}

/// Uses an item.
///
/// A `step` of -1 or 1 changes the item to its previous or next value. A `step` of 0 means that it
/// was pressed.
pub fn act(app: &mut App, act: Act, step: isize) {
    if app.snapshot.config.is_none() && !matches!(act, Act::Power | Act::Advanced) {
        let reason = app.snapshot.config_error.clone();
        return app.show(Tone::Bad, reason.unwrap_or_else(|| "Still loading, one moment".into()));
    }
    let adjustable = matches!(act, Act::BackupKeep | Act::Property(_));
    if step != 0 && !adjustable {
        return;
    }
    // The second press of a double click would undo the first one, such as cancel a start. Every
    // ignored press counts, so holding the key down does nothing either.
    if matches!(act, Act::Power | Act::Restart) && app.power_used.is_some_and(|used| used.elapsed() < DOUBLE_PRESS) {
        app.power_used = Some(Instant::now());
        return;
    }
    match act {
        Act::Power => power(app),
        Act::Restart => {
            let command = Command::Restart { accept_risk: app.snapshot.risk.is_some() };
            confirm_start(app, "Restart server", "Restart", command);
        }
        Act::JarType => {
            let current = jar_type(app);
            let about = |jar_type| match jar_type {
                JarType::Vanilla => "Vanilla  the original from Mojang",
                JarType::Paper => "Paper    faster, runs plugins",
                JarType::Fabric => "Fabric   runs mods",
            };
            let entries = JarType::ALL
                .iter()
                .map(|jar_type| {
                    let clears = app.snapshot.addon_count > 0 && *jar_type != current;
                    if clears && app.snapshot.phase != Phase::Stopped {
                        return Entry::disabled(about(*jar_type));
                    }
                    let command = Command::SetJarType { jar_type: *jar_type, clear_addons: clears };
                    let choice = if clears {
                        Choice::Open(Box::new(confirm_switch(app, &jar_type.to_string(), command)))
                    } else {
                        Choice::Send(command)
                    };
                    Entry::new(about(*jar_type), choice)
                })
                .collect();
            let selected = JarType::ALL.iter().position(|jar_type| *jar_type == current).unwrap_or(0);
            let mut lines = vec![];
            if app.snapshot.addon_count > 0 && app.snapshot.phase != Phase::Stopped {
                lines.push("Stop the server first. Switching deletes the plugins and mods.".into());
            }
            app.popups.push(Popup::Menu(Menu { title: "Jar type".into(), lines, entries, selected }));
        }
        Act::Version => {
            app.fetch_versions(jar_type(app));
            let picker = VersionPicker::new(app);
            app.popups.push(Popup::Versions(picker));
        }

        Act::Whitelist => {
            let on = app.snapshot.whitelist != Some(true);
            app.send(Command::SetWhitelist(on));
        }
        Act::AddPlayer => app.popups.push(Input::popup("Add a player", "Minecraft name", "", InputKind::AddPlayer)),
        Act::Player(name) => player_menu(app, &name),
        Act::TogglePlayer(name, list) => toggle_player(app, &name, list),

        Act::NewWorld => app.popups.push(Popup::NewWorld(NewWorldForm::new(app))),
        Act::UploadWorld => app.popups.push(Popup::Upload(UploadPopup::new(UploadKind::World))),
        Act::World(name) => world_menu(app, &name),

        Act::BackUp => app.send(Command::BackUp),
        Act::BackupTimes => times_menu(app, Daily::Backup),
        Act::RestartTimes => times_menu(app, Daily::Restart),
        Act::Icon => icon_menu(app),
        Act::BackupKeep => change_keep(app, step),
        Act::Backup(file) => backup_menu(app, &file),

        Act::BrowseAddons | Act::UpdateAddons | Act::UploadAddon if app.snapshot.phase != Phase::Stopped => {
            let what = if jar_type(app) == JarType::Fabric { "mods" } else { "plugins" };
            app.show(Tone::Bad, format!("Stop the server first to change its {what}"));
        }
        Act::BrowseAddons => app.popups.push(Popup::Browse(Browser::new(None))),
        Act::UpdateAddons => app.popups.push(Popup::Browse(Browser::for_updates(None, app.updates(None)))),
        Act::UploadAddon => app.popups.push(Popup::Upload(UploadPopup::new(UploadKind::Addon))),
        Act::Addon(file) => {
            addon_menu(app, &file);
        }

        Act::Property(key) => change_property(app, &key, step),
        Act::Advanced => app.advanced_open = !app.advanced_open,
    }
}

/// Starts, cancels, stops or kills the server, depending on its state.
fn power(app: &mut App) {
    let online = app.snapshot.players.map_or(0, |players| players.online);
    let busy = app.snapshot.main_job.is_some();
    match app.snapshot.phase {
        Phase::Stopped if busy => app.send(Command::Stop), // cancels a start that is still preparing
        Phase::Stopped => {
            let command = Command::Start { accept_risk: app.snapshot.risk.is_some() };
            confirm_start(app, "Start server", "Start", command);
        }
        Phase::Starting => app.send(Command::Stop),
        Phase::Running if online > 0 => {
            app.popups.push(Popup::Confirm(Confirm::new(
                "Stop server",
                format!("{} online and will be disconnected.", player_count(online)),
                "Stop server",
                Choice::Send(Command::Stop),
            )));
        }
        Phase::Running => app.send(Command::Stop),
        Phase::Stopping if busy => {}
        Phase::Stopping => app.popups.push(Popup::Confirm(Confirm::new(
            "Force stop",
            "The server is taking long to stop. It may still be saving, and forcing it loses whatever isn't saved yet.",
            "Force stop",
            Choice::Send(Command::Kill),
        ))),
    }
}

/// Returns the start of a sentence about a number of players.
fn player_count(count: u64) -> String {
    if count == 1 { "1 player is".into() } else { format!("{count} players are") }
}

/// Sends a command that starts the server, after a confirmation if there is something to warn
/// about.
fn confirm_start(app: &mut App, title: &str, yes: &str, command: Command) {
    let mut warnings = vec![];
    if let Some(risk) = &app.snapshot.risk {
        warnings.push(format!("{risk} A backup is made first."));
    }
    let online = app.snapshot.players.map_or(0, |players| players.online);
    if online > 0 {
        warnings.push(format!("{} online and will be disconnected.", player_count(online)));
    }
    if warnings.is_empty() {
        return app.send(command);
    }
    app.popups.push(Popup::Confirm(Confirm::new(title, warnings.join("\n\n"), yes, Choice::Send(command))));
}

/// Puts a player on a list or takes them off it. A ban has to be confirmed.
fn toggle_player(app: &mut App, name: &str, list: List) {
    let Some(player) = app.snapshot.player_list.iter().find(|player| player.name == name) else { return };
    let listed = match list {
        List::Whitelist => player.whitelisted,
        List::Operators => player.operator,
        List::Bans => player.banned,
    };
    let command = Command::SetPlayer { name: name.into(), list, listed: !listed };
    if list == List::Bans && !listed {
        let text = format!("Ban {name} from the server?");
        return app.popups.push(Popup::Confirm(Confirm::new("Ban player", text, "Ban", Choice::Send(command))));
    }
    app.send(command);
}

/// Opens the menu of a player.
fn player_menu(app: &mut App, name: &str) {
    let Some(player) = app.snapshot.player_list.iter().find(|player| player.name == name).cloned() else { return };
    let set = |list, listed| Choice::Send(Command::SetPlayer { name: name.into(), list, listed });
    let mut entries = vec![
        if player.whitelisted {
            Entry::new("Remove from whitelist", set(List::Whitelist, false))
        } else {
            Entry::new("Add to whitelist", set(List::Whitelist, true))
        },
        if player.operator {
            Entry::new("Take operator rights away", set(List::Operators, false))
        } else {
            Entry::new("Make operator", set(List::Operators, true))
        },
    ];
    if player.online {
        entries.push(Entry::danger("Kick", Choice::Send(Command::Kick(name.into()))));
    }
    entries.push(if player.banned {
        Entry::new("Unban", set(List::Bans, false))
    } else {
        Entry::danger("Ban", set(List::Bans, true))
    });
    app.popups.push(Popup::Menu(Menu { title: name.into(), lines: vec![], entries, selected: 0 }));
}

/// Opens the menu of a world.
fn world_menu(app: &mut App, name: &str) {
    let Some(world) = app.snapshot.worlds.iter().find(|world| world.name == name).cloned() else { return };
    let stopped = app.snapshot.phase == Phase::Stopped;
    let in_use = world.active && !stopped;
    let mut lines = vec![];
    if in_use {
        lines.push("The server is using this world. Stop it first to rename or delete the world.".to_string());
    }
    let mut entries = vec![];
    if world.state == WorldState::OnlyBackups {
        lines.push("This world was deleted. To get it back, use this world and load one of its backups in the Backups tab.".into());
    }
    if !world.active {
        let select = |restart| Choice::Send(Command::SelectWorld { name: name.into(), restart });
        if stopped {
            entries.push(Entry::new("Use this world", select(false)));
        } else {
            entries.push(Entry::new("Use this world and restart now", select(true)));
            entries.push(Entry::new("Use this world after the next restart", select(false)));
        }
    }
    if world.state != WorldState::OnlyBackups {
        entries.push(if packs::supported(app) {
            let label = format!("Data packs ({})", world.packs.len());
            Entry::new(&label, Choice::Open(Box::new(Popup::Packs(PacksPopup::new(name)))))
        } else {
            Entry::disabled("Data packs (need Minecraft 1.13 or newer)")
        });
    }
    if world.state == WorldState::Ready {
        entries.push(Entry::new("Download", Choice::Send(Command::DownloadWorld(name.into()))));
    }
    if !in_use && world.state != WorldState::OnlyBackups {
        let rename = Input::popup("Rename world", "New name", name, InputKind::RenameWorld(name.into()));
        entries.push(Entry::new("Rename", Choice::Open(Box::new(rename))));
        let kept = match world.backups {
            0 => "It has no backups, so it will be gone for good.".to_string(),
            1 => "Its backup is kept.".into(),
            count => format!("Its {count} backups are kept."),
        };
        let next = app.snapshot.worlds.iter().find(|other| other.name != name && other.state != WorldState::OnlyBackups);
        let after = match next {
            _ if !world.active => String::new(),
            Some(next) => format!(" \"{}\" becomes the active world.", next.name),
            None => " It's the last one, so the next start makes a new world.".into(),
        };
        let delete = Confirm::new(
            "Delete world",
            format!("Delete \"{name}\"? {kept}{after}"),
            "Delete",
            Choice::Send(Command::DeleteWorld(name.into())),
        );
        entries.push(Entry::danger("Delete", Choice::Open(Box::new(Popup::Confirm(delete)))));
    }
    if world.state == WorldState::OnlyBackups {
        let delete = Confirm::new(
            "Delete backups",
            format!("Delete every backup of \"{name}\"? Nothing of this world will be left."),
            "Delete",
            Choice::Send(Command::DeleteBackups(name.into())),
        );
        entries.push(Entry::danger("Delete its backups", Choice::Open(Box::new(Popup::Confirm(delete)))));
    }
    app.popups.push(Popup::Menu(Menu { title: name.into(), lines, entries, selected: 0 }));
}

/// Opens the menu of a plugin or mod.
fn addon_menu(app: &mut App, file: &str) {
    let Some(addon) = app.snapshot.addons.iter().find(|addon| addon.file == file).cloned() else { return };
    let mut lines = vec![format!("{file} ({})", size_text(addon.size))];
    if !addon.enabled {
        lines.push("It's disabled, so the server doesn't load it.".into());
    }
    let label = if addon.enabled { "Disable" } else { "Enable" };
    let mut entries = vec![];
    // An update would enable the add-on
    if addon.enabled
        && let Some((project, version)) = app.origins.get(file).and_then(|origin| Some((origin.project.clone(), origin.update.as_ref()?)))
    {
        let label = format!("Update to {}", printable(version));
        entries.push(if app.snapshot.phase == Phase::Stopped {
            Entry::new(&label, Choice::Open(Box::new(Popup::Browse(Browser::for_updates(None, vec![project])))))
        } else {
            Entry::disabled(&label)
        });
    }
    if app.snapshot.phase == Phase::Stopped {
        let command = Command::SetAddonEnabled { file: file.into(), enabled: !addon.enabled };
        entries.push(Entry::new(label, Choice::Send(command)));
    } else {
        lines.push("Stop the server first to change it.".into());
        entries.extend([Entry::disabled(label), Entry::disabled("Delete")]);
        app.popups.push(Popup::Menu(Menu { title: addon.name, lines, entries, selected: 0 }));
        return;
    }
    let delete = Confirm::new(
        "Delete",
        format!("Delete {} ({file})? Its settings are kept.", addon.name),
        "Delete",
        Choice::Send(Command::DeleteAddon(file.into())),
    );
    entries.push(Entry::danger("Delete", Choice::Open(Box::new(Popup::Confirm(delete)))));
    app.popups.push(Popup::Menu(Menu { title: addon.name, lines, entries, selected: 0 }));
}

/// Opens the menu of a backup.
fn backup_menu(app: &mut App, file: &str) {
    let Some(backup) = app.snapshot.backups.iter().find(|backup| backup.file == file).cloned() else { return };
    let world = app.snapshot.active_world.clone();
    let mut lines = vec![format!("{} ({})", backup.time, size_text(backup.size))];
    lines.extend(backup.reason.iter().map(|reason| format!("Saved automatically {reason}, so you can undo it.")));
    let mut entries = vec![];
    if app.snapshot.phase == Phase::Stopped {
        let load = Confirm::new(
            "Load backup",
            format!("Replace \"{world}\" with this backup? The current world is saved first and becomes the new safety copy."),
            "Load",
            Choice::Send(Command::LoadBackup(file.into())),
        );
        entries.push(Entry::new("Load backup", Choice::Open(Box::new(Popup::Confirm(load)))));
    } else {
        lines.push("Stop the server first to load a backup.".into());
        entries.push(Entry::disabled("Load backup"));
    }
    entries.push(Entry::new("Download", Choice::Send(Command::DownloadBackup(file.into()))));
    let delete = Confirm::new(
        "Delete backup",
        format!("Delete the backup from {}?", backup.time),
        "Delete",
        Choice::Send(Command::DeleteBackup(file.into())),
    );
    entries.push(Entry::danger("Delete", Choice::Open(Box::new(Popup::Confirm(delete)))));
    app.popups.push(Popup::Menu(Menu { title: if backup.reason.is_some() { "Safety copy" } else { "Backup" }.into(), lines, entries, selected: 0 }));
}

/// Opens the list of times for something that happens daily, or the time picker if there are none.
fn times_menu(app: &mut App, daily: Daily) {
    let add = Popup::Time(TimePicker::new(daily));
    let times = app.snapshot.config.as_ref().map(|config| match daily {
        Daily::Backup => config.backups.times.clone(),
        Daily::Restart => config.restarts.times.clone(),
    });
    let times = times.unwrap_or_default();
    if times.is_empty() {
        return app.popups.push(add);
    }
    let remove = |time: ClockTime| {
        let command = if daily == Daily::Backup { Command::RemoveBackupTime(time) } else { Command::RemoveRestartTime(time) };
        Entry::new(&format!("Remove {time}"), Choice::Send(command))
    };
    let mut entries = vec![Entry::new("Add a time", Choice::Open(Box::new(add)))];
    entries.extend(times.into_iter().map(remove));
    let lines = vec![format!("It is now {}.", app.snapshot.clock)];
    let title = if daily == Daily::Backup { "Daily backups" } else { "Daily restarts" };
    app.popups.push(Popup::Menu(Menu { title: title.into(), lines, entries, selected: 0 }));
}

/// Changes the number of backups to keep, or opens a popup for it if `step` is 0.
fn change_keep(app: &mut App, step: isize) {
    let Some(config) = &mut app.snapshot.config else { return };
    let keep = &mut config.backups.keep;
    if step == 0 {
        let value = keep.to_string();
        return app.popups.push(Input::popup("Backups to keep", "A number from 1 to 100", &value, InputKind::BackupKeep));
    }
    *keep = keep.saturating_add_signed(step).clamp(1, 100);
    let command = Command::SetBackupKeep(*keep);
    app.send(command);
}

/// Returns whether the selected version shows server icons.
pub fn has_icons(app: &App) -> bool {
    app.snapshot.released.is_empty() || app.snapshot.released.as_str() >= icon::FIRST_RELEASE
}

/// Opens the menu of the server's icon.
fn icon_menu(app: &mut App) {
    if !has_icons(app) {
        return app.show(Tone::Bad, "Server icons need Minecraft 1.7 or newer".into());
    }
    let upload = Popup::Upload(UploadPopup::new(UploadKind::Icon));
    let enter = Input::popup("Server icon", "The link to a picture on the internet", "", InputKind::IconLink);
    let mut entries = vec![
        Entry::new("Upload a picture", Choice::Open(Box::new(upload))),
        Entry::new("Use a link", Choice::Open(Box::new(enter))),
    ];
    if app.snapshot.has_icon {
        entries.push(Entry::danger("Remove the icon", Choice::Send(Command::RemoveIcon)));
    }
    let lines = vec!["The picture next to your server in the multiplayer list. Any size works.".into()];
    app.popups.push(Popup::Menu(Menu { title: "Server icon".into(), lines, entries, selected: 0 }));
}

/// Opens the menu of the resource pack.
fn pack_menu(app: &mut App, url: &str) {
    let link = Link::parse(url);
    let upload = Popup::Upload(UploadPopup::new(UploadKind::ResourcePack));
    let typed = if link.is_some() { "" } else { url };
    let enter = Input::popup("Resource pack", "The link to a .zip file on the internet", typed, InputKind::Property("resource-pack".into()));
    let find = Popup::Browse(Browser::for_resource_pack());
    let mut entries = vec![
        Entry::new("Find on Modrinth", Choice::Open(Box::new(find))),
        Entry::new("Upload a pack", Choice::Open(Box::new(upload))),
    ];
    let mut lines = vec![];
    if let Some(link) = &link {
        lines.push(format!("Players download the uploaded pack from {}, port {}.", link.address, link.port));
        let hint = "The address that players join with, such as 192.168.1.20 or play.example.com";
        let address = Input::popup("Address for the pack", hint, &link.address, InputKind::PackAddress);
        entries.push(Entry::new("Change the address", Choice::Open(Box::new(address))));
    } else if let Some((_, file)) = split_link(url) {
        lines.push(format!("Players download {} from Modrinth.", crate::server::log::clean(&file)));
    } else if url.is_empty() {
        lines.push("Everyone who joins is asked to download the pack.".into());
    } else {
        lines.push(format!("Players download the pack from {url}"));
    }
    entries.push(Entry::new("Use a link", Choice::Open(Box::new(enter))));
    if !url.is_empty() {
        let command = Command::SetProperty { key: "resource-pack".into(), value: String::new() };
        entries.push(Entry::danger("Remove the pack", Choice::Send(command)));
    }
    app.popups.push(Popup::Menu(Menu { title: "Resource pack".into(), lines, entries, selected: 0 }));
}

/// Changes an option by one step, or opens a popup if its value has to be typed.
fn change_property(app: &mut App, key: &str, step: isize) {
    let Some((_, value)) = app.snapshot.properties.iter_mut().find(|(name, _)| name == key) else { return };
    if key == "online-mode" && value == "true" {
        let text = "Stop checking accounts? Anyone can then join under any name, including those of your operators. \
                    Players also get new, empty inventories.";
        let command = Command::SetProperty { key: key.into(), value: "false".into() };
        return app.popups.push(Popup::Confirm(Confirm::new("Check accounts", text, "Turn off", Choice::Send(command))));
    }
    if key == "resource-pack" {
        let url = value.clone();
        return if step == 0 { pack_menu(app, &url) };
    }
    let new = match control(key, value) {
        Control::Switch(on) => (!on).to_string(),
        Control::Choice(choices, index) => {
            let step = if step == 0 { 1 } else { step };
            choices[(index as isize + step).rem_euclid(choices.len() as isize) as usize].into()
        }
        // Steps do not go below 0, but a negative number can be typed
        Control::Number(number) if step != 0 => number.saturating_add(step as i64).max(number.min(0)).to_string(),
        Control::Text if step != 0 => return,
        _ => {
            let label = COMMON.iter().find(|(name, ..)| *name == key).map_or(key, |(_, label, _)| label);
            let input = Input::popup(label, "", &value.clone(), InputKind::Property(key.into()));
            return app.popups.push(input);
        }
    };
    *value = new.clone(); // shows the change before the service confirms it
    app.send(Command::SetProperty { key: key.into(), value: new });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_follow_the_value() {
        assert_eq!(control("pvp", "true"), Control::Switch(true));
        assert_eq!(control("max-players", "20"), Control::Number(20));
        assert_eq!(control("motd", "A Minecraft Server"), Control::Text);
        assert!(matches!(control("difficulty", "3"), Control::Choice(_, 3)));
        assert!(matches!(control("gamemode", "creative"), Control::Choice(_, 1)));
    }

    #[test]
    fn a_double_press_does_not_undo_a_start() {
        let mut app = App::new();
        app.snapshot.phase = Phase::Stopped;
        act(&mut app, Act::Power, 0);
        assert!(matches!(app.last_sent.take(), Some(Command::Start { .. })));
        app.snapshot.phase = Phase::Starting;
        act(&mut app, Act::Power, 0);
        assert!(app.last_sent.is_none());
        app.power_used = Instant::now().checked_sub(DOUBLE_PRESS);
        act(&mut app, Act::Power, 0);
        assert!(matches!(app.last_sent, Some(Command::Stop)));
    }
}
