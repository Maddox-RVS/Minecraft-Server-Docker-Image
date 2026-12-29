//! What's in each tab, and what happens when it's used.

use super::app::App;
use super::popup::{Choice, Confirm, Entry, Input, InputKind, Menu, NewWorldForm, Popup, UploadPopup, VersionPicker};
use crate::addons;
use crate::protocol::{Command, Phase, Tone, UploadKind};
use crate::provisioner::cfgmaker::JarType;
use crate::server::players::List;
use crate::server::properties;
use crate::worlds::archive::size_text;
use crate::worlds::WorldState;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Server,
    Console,
    Players,
    Worlds,
    Backups,
    Addons,
    Settings,
    Diagnostics,
}

impl Tab {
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

    pub fn next(self, step: isize) -> Tab {
        Self::ALL[(self as isize + step).rem_euclid(Self::ALL.len() as isize) as usize]
    }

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

/// Something that can be focused or clicked.
#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    Power,
    Restart,
    JarType,
    Version,
    Whitelist,
    AddPlayer,
    Player(String),
    TogglePlayer(String, List),
    NewWorld,
    UploadWorld,
    World(String),
    BackUp,
    BackupTimer,
    BackupKeep,
    Backup(String),
    UploadAddon,
    Addon(String),
    Property(String),
    Advanced,
}

/// The choices for the backup timer, in minutes.
pub const TIMERS: [(u64, &str); 9] = [
    (0, "Off"),
    (30, "Every 30 minutes"),
    (60, "Every hour"),
    (120, "Every 2 hours"),
    (360, "Every 6 hours"),
    (720, "Every 12 hours"),
    (1440, "Every day"),
    (4320, "Every 3 days"),
    (10080, "Every week"),
];

/// The settings most people look for, with what they do.
pub const COMMON: [(&str, &str, &str); 14] = [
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
    ("resource-pack", "Resource pack", "Link to a pack"),
];

/// How a setting is changed, which follows from its value.
#[derive(Debug, PartialEq)]
pub enum Control {
    Switch(bool),
    Choice(&'static [&'static str], usize),
    Number(i64),
    Text,
}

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

/// The settings in the order they're shown: the common ones, then the rest by name.
pub fn settings(app: &App) -> (Vec<&(String, String)>, Vec<&(String, String)>) {
    let all = &app.snapshot.properties;
    let common = COMMON.iter().filter_map(|(key, ..)| all.iter().find(|(name, _)| name == key)).collect();
    let mut advanced: Vec<_> = all.iter().filter(|(name, _)| !COMMON.iter().any(|(key, ..)| name == key)).collect();
    advanced.sort();
    (common, advanced)
}

pub fn jar_type(app: &App) -> JarType {
    app.snapshot.config.as_ref().map(|config| config.server.jar_type).unwrap_or_default()
}

/// Everything in the open tab that the arrow keys go through.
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
            let backups = snapshot.backups.iter().map(|backup| Act::Backup(backup.file.clone()));
            [Act::BackUp, Act::BackupTimer, Act::BackupKeep].into_iter().chain(backups).collect()
        }
        Tab::Addons if addons::folder(jar_type(app)).is_none() => vec![],
        Tab::Addons => {
            let addons = snapshot.addons.iter().map(|addon| Act::Addon(addon.file.clone()));
            std::iter::once(Act::UploadAddon).chain(addons).collect()
        }
        Tab::Settings => {
            let (common, advanced) = settings(app);
            let property = |(key, _): &(String, String)| Act::Property(key.clone());
            let mut items: Vec<Act> = common.into_iter().map(property).collect();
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

/// Uses an item. A step of -1 or 1 changes it to the previous or next value, 0 means it was pressed.
pub fn act(app: &mut App, act: Act, step: isize) {
    if app.snapshot.config.is_none() && !matches!(act, Act::Power | Act::Advanced) {
        let reason = app.snapshot.config_error.clone();
        return app.show(Tone::Bad, reason.unwrap_or_else(|| "Still loading, one moment".into()));
    }
    let adjustable = matches!(act, Act::BackupTimer | Act::BackupKeep | Act::Property(_));
    if step != 0 && !adjustable {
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
                .map(|jar_type| Entry::new(about(*jar_type), Choice::Send(Command::SetJarType(*jar_type))))
                .collect();
            let selected = JarType::ALL.iter().position(|jar_type| *jar_type == current).unwrap_or(0);
            app.popups.push(Popup::Menu(Menu { title: "Jar type".into(), lines: vec![], entries, selected }));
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
        Act::BackupTimer | Act::BackupKeep => change_backups(app, act == Act::BackupTimer, step),
        Act::Backup(file) => backup_menu(app, &file),

        Act::UploadAddon => app.popups.push(Popup::Upload(UploadPopup::new(UploadKind::Addon))),
        Act::Addon(file) => {
            let Some(addon) = app.snapshot.addons.iter().find(|addon| addon.file == file).cloned() else { return };
            app.popups.push(Popup::Confirm(Confirm::new(
                "Delete",
                format!("Delete {} ({file})? Its settings are kept.", addon.name),
                "Delete",
                Choice::Send(Command::DeleteAddon(file)),
            )));
        }

        Act::Property(key) => change_property(app, &key, step),
        Act::Advanced => app.advanced_open = !app.advanced_open,
    }
}

fn power(app: &mut App) {
    let online = app.snapshot.players.map_or(0, |players| players.online);
    let busy = app.snapshot.main_job.is_some();
    match app.snapshot.phase {
        Phase::Stopped if busy => app.send(Command::Stop), // cancels a start that's still preparing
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

fn player_count(count: u64) -> String {
    if count == 1 { "1 player is".into() } else { format!("{count} players are") }
}

/// Starts or restarts right away, unless there's something to warn about.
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
        lines.push("This world was deleted. Make it active to load one of its backups.".into());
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
        let delete = Confirm::new(
            "Delete world",
            format!("Delete \"{name}\"? {kept}"),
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

fn backup_menu(app: &mut App, file: &str) {
    let Some(backup) = app.snapshot.backups.iter().find(|backup| backup.file == file).cloned() else { return };
    let world = app.snapshot.active_world.clone();
    let mut lines = vec![format!("{} ({})", backup.time, size_text(backup.size))];
    let mut entries = vec![];
    if app.snapshot.phase == Phase::Stopped {
        let load = Confirm::new(
            "Load backup",
            format!("Replace \"{world}\" with this backup? A copy of the current world is kept in the list."),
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
    app.popups.push(Popup::Menu(Menu { title: "Backup".into(), lines, entries, selected: 0 }));
}

fn change_backups(app: &mut App, timer: bool, step: isize) {
    let Some(config) = &mut app.snapshot.config else { return };
    let backups = &mut config.backups;
    if timer && step == 0 {
        let keep = backups.keep;
        let selected = TIMERS.iter().position(|(every, _)| *every == backups.every).unwrap_or(0);
        let entries = TIMERS
            .iter()
            .map(|(every, label)| Entry::new(label, Choice::Send(Command::SetBackups { every: *every, keep })))
            .collect();
        return app.popups.push(Popup::Menu(Menu { title: "Automatic backups".into(), lines: vec![], entries, selected }));
    }
    if timer {
        let index = TIMERS.iter().position(|(every, _)| *every == backups.every).unwrap_or(0);
        backups.every = TIMERS[(index as isize + step).clamp(0, TIMERS.len() as isize - 1) as usize].0;
    } else if step == 0 {
        let value = backups.keep.to_string();
        return app.popups.push(Input::popup("Backups to keep", "A number from 1 to 100", &value, InputKind::BackupKeep));
    } else {
        backups.keep = backups.keep.saturating_add_signed(step).clamp(1, 100);
    }
    let command = Command::SetBackups { every: backups.every, keep: backups.keep };
    app.send(command);
}

fn change_property(app: &mut App, key: &str, step: isize) {
    let Some((_, value)) = app.snapshot.properties.iter_mut().find(|(name, _)| name == key) else { return };
    if key == "online-mode" && value == "true" {
        let text = "Stop checking accounts? Anyone can then join under any name, including those of your operators. \
                    Players also get new, empty inventories.";
        let command = Command::SetProperty { key: key.into(), value: "false".into() };
        return app.popups.push(Popup::Confirm(Confirm::new("Check accounts", text, "Turn off", Choice::Send(command))));
    }
    let new = match control(key, value) {
        Control::Switch(on) => (!on).to_string(),
        Control::Choice(choices, index) => {
            let step = if step == 0 { 1 } else { step };
            choices[(index as isize + step).rem_euclid(choices.len() as isize) as usize].into()
        }
        // Where a negative number means something, it can be typed
        Control::Number(number) if step != 0 => number.saturating_add(step as i64).max(number.min(0)).to_string(),
        Control::Text if step != 0 => return,
        _ => {
            let label = COMMON.iter().find(|(name, ..)| *name == key).map_or(key, |(_, label, _)| label);
            let input = Input::popup(label, "", &value.clone(), InputKind::Property(key.into()));
            return app.popups.push(input);
        }
    };
    *value = new.clone(); // shown right away, the service confirms it a moment later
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
}
