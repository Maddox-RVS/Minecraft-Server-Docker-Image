use std::fmt::Display;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use crate::provisioner::cfgmaker::{self, Config, Difficulty, Gamemode, JarType};
use crate::provisioner::get_jar_versions;
use crate::provisioner::jarfinder::JarVersion;
use crate::server::start::Progress;
use crate::server::status::{Phase, Status};
use crate::server::{session, start, status};

const MAX_ACTIVITY: usize = 200;

pub enum Message {
    Status(Status),
    Versions(Result<Vec<JarVersion>, String>),
    Progress(Progress),
    JobDone(Result<(), String>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Power,
    Version,
    JarType,
    Difficulty,
    Gamemode,
    ForceGamemode,
    Hardcore,
}

impl Item {
    pub const ALL: [Item; 7] = [
        Item::Power,
        Item::Version,
        Item::JarType,
        Item::Difficulty,
        Item::Gamemode,
        Item::ForceGamemode,
        Item::Hardcore,
    ];
    pub const SETTINGS: &'static [Item] = Self::ALL.split_at(1).1;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Job {
    Starting,
    Stopping,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Log,
    Good,
    Bad,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Stop,
    Quit,
    SetVersion(String),
}

pub struct Confirm {
    pub title: &'static str,
    pub text: String,
    pub yes: &'static str,
    pub yes_focused: bool,
    pub action: Action,
}

#[derive(Default)]
pub struct Picker {
    pub search: String,
    pub snapshots: bool,
    pub selected: usize,
}

/// Something on screen that reacts to a click.
#[derive(Clone, Copy)]
pub enum Target {
    Item(Item),
    PickerRow(usize),
    Confirm(bool),
}

pub struct App {
    pub quit: bool,
    pub focus: Item,
    pub config: Option<Config>,
    pub status: Status,
    pub versions: Option<Result<Vec<JarVersion>, String>>,
    pub job: Option<Job>,
    pub launched: bool,
    pub progress: Option<f64>,
    pub download: Option<(u64, u64)>,
    pub activity: Vec<(Tone, String)>,
    pub picker: Option<Picker>,
    pub confirm: Option<Confirm>,
    pub targets: Vec<(Rect, Target)>,
    pub tick: usize,
    pub config_broken: bool,
    sender: Sender<Message>,
    messages: Receiver<Message>,
}

impl App {
    pub fn new() -> Self {
        let (sender, messages) = channel();
        Self {
            quit: false,
            focus: Item::Power,
            config: None,
            status: Status::default(),
            versions: None,
            job: None,
            launched: false,
            progress: None,
            download: None,
            activity: vec![],
            picker: None,
            confirm: None,
            targets: vec![],
            tick: 0,
            config_broken: false,
            sender,
            messages,
        }
    }

    pub fn spawn_workers(&mut self) {
        match cfgmaker::load_config() {
            Ok(config) => self.config = config,
            Err(error) => {
                self.config_broken = true;
                self.say(Tone::Bad, format!("{error:#}"));
            }
        }
        match status::read() {
            Ok(status) => self.status = status,
            Err(error) => self.say(Tone::Bad, format!("{error:#}")),
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(1));
                if let Ok(status) = status::read()
                    && sender.send(Message::Status(status)).is_err()
                {
                    return;
                }
            }
        });
        self.fetch_versions();
    }

    fn fetch_versions(&mut self) {
        self.versions = None;
        let sender = self.sender.clone();
        thread::spawn(move || {
            let versions = get_jar_versions().map_err(|error| format!("{error:#}"));
            sender.send(Message::Versions(versions)).ok();
        });
    }

    pub fn receive_messages(&mut self) {
        self.tick += 1;
        while let Ok(message) = self.messages.try_recv() {
            self.on_message(message);
        }
    }

    pub fn on_message(&mut self, message: Message) {
        match message {
            Message::Status(status) => self.status = status,
            Message::Versions(versions) => {
                match &versions {
                    Ok(versions) if self.config.is_none() && !self.config_broken && self.job.is_none() => {
                        match cfgmaker::generate_config(versions) {
                            Ok(config) => self.config = Some(config),
                            Err(error) => self.say(Tone::Bad, format!("{error:#}")),
                        }
                    }
                    Err(error) => self.say(Tone::Bad, format!("Couldn't load the version list: {error}")),
                    _ => {}
                }
                self.versions = Some(versions);
            }
            Message::Progress(progress) => self.on_progress(progress),
            Message::JobDone(result) => {
                match (&result, self.job) {
                    (Ok(()), Some(Job::Stopping)) => self.say(Tone::Good, "Server stopped, the world is saved".into()),
                    (Ok(()), _) if self.status.whitelist == Some(true) => {
                        self.say(Tone::Good, "Server is ready, only whitelisted players can join".into());
                    }
                    (Ok(()), _) => self.say(Tone::Good, "Server is ready, anyone can join".into()),
                    (Err(error), _) => self.say(Tone::Bad, error.clone()),
                }
                self.job = None;
                self.progress = None;
                self.download = None;
            }
        }
    }

    fn on_progress(&mut self, progress: Progress) {
        match progress {
            Progress::ConfigCreated(config) => self.config = Some(config),
            Progress::Message(message) => {
                self.download = None;
                self.progress = None;
                self.say(Tone::Info, message);
            }
            Progress::Download { done, total } => {
                self.download = Some((done, total));
                self.progress = Some(done as f64 / total.max(1) as f64);
            }
            Progress::Launched => {
                self.launched = true;
                self.download = None;
                self.progress = None;
            }
            Progress::Log(line) => {
                if let Some(percent) = percent(&line) {
                    self.progress = Some(percent / 100.0);
                }
                self.say(Tone::Log, line);
            }
        }
    }

    pub fn say(&mut self, tone: Tone, text: String) {
        self.activity.push((tone, text));
        if self.activity.len() > MAX_ACTIVITY {
            self.activity.remove(0);
        }
    }

    /// What the server is doing, including a start or stop that's only just begun.
    pub fn phase(&self) -> Phase {
        match self.job {
            Some(Job::Starting) => Phase::Starting,
            Some(Job::Stopping) => Phase::Stopping,
            None => self.status.phase,
        }
    }

    pub fn is_animating(&self) -> bool {
        matches!(self.phase(), Phase::Starting | Phase::Stopping) || self.versions.is_none()
    }

    /// Whether the running server still uses older settings than the ones shown.
    pub fn restart_needed(&self) -> bool {
        self.status.phase == Phase::Running
            && self.job.is_none()
            && self.status.launched.is_some()
            && self.status.launched != self.config
    }

    // ---- Input ----

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code == KeyCode::Char('c') {
                self.request_quit();
            }
            return;
        }
        if self.confirm.is_some() {
            self.on_confirm_key(key.code);
        } else if self.picker.is_some() {
            self.on_picker_key(key.code);
        } else {
            self.on_main_key(key.code);
        }
    }

    fn on_main_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char('q') | KeyCode::Esc => self.request_quit(),
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => self.move_focus(-1),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.move_focus(1),
            KeyCode::Left | KeyCode::Char('h') => self.change(self.focus, -1),
            KeyCode::Right | KeyCode::Char('l') => self.change(self.focus, 1),
            KeyCode::Enter | KeyCode::Char(' ') => self.activate(self.focus),
            KeyCode::Char('s') => {
                self.focus = Item::Power;
                self.toggle_power();
            }
            _ => {}
        }
    }

    fn on_confirm_key(&mut self, key: KeyCode) {
        let Some(confirm) = &mut self.confirm else { return };
        match key {
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('h' | 'l') => {
                confirm.yes_focused = !confirm.yes_focused;
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let yes = confirm.yes_focused;
                self.answer(yes);
            }
            KeyCode::Char('y') => self.answer(true),
            KeyCode::Char('n' | 'q') | KeyCode::Esc => self.answer(false),
            _ => {}
        }
    }

    fn on_picker_key(&mut self, key: KeyCode) {
        let count = self.picker_versions().len();
        let Some(picker) = &mut self.picker else { return };
        let last = count.saturating_sub(1);
        match key {
            KeyCode::Esc => self.picker = None,
            KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down => picker.selected = (picker.selected + 1).min(last),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(10),
            KeyCode::PageDown => picker.selected = (picker.selected + 10).min(last),
            KeyCode::Home => picker.selected = 0,
            KeyCode::End => picker.selected = last,
            KeyCode::Tab => {
                picker.snapshots = !picker.snapshots;
                picker.selected = 0;
            }
            KeyCode::Backspace => {
                picker.search.pop();
                picker.selected = 0;
            }
            KeyCode::Char(character) => {
                picker.search.push(character);
                picker.selected = 0;
            }
            KeyCode::Enter => self.choose_version(),
            _ => {}
        }
    }

    pub fn on_mouse(&mut self, mouse: MouseEvent) {
        let scroll = match mouse.kind {
            MouseEventKind::ScrollUp => KeyCode::Up,
            MouseEventKind::ScrollDown => KeyCode::Down,
            MouseEventKind::Down(MouseButton::Left) => {
                let position = Position::new(mouse.column, mouse.row);
                let hit = self.targets.iter().rev().find(|(area, _)| area.contains(position));
                if let Some((_, target)) = hit {
                    self.on_click(*target);
                }
                return;
            }
            _ => return,
        };
        if self.confirm.is_none() && self.picker.is_some() {
            self.on_picker_key(scroll);
        }
    }

    fn on_click(&mut self, target: Target) {
        match target {
            Target::Item(item) => {
                self.focus = item;
                self.activate(item);
            }
            Target::PickerRow(row) => {
                if let Some(picker) = &mut self.picker {
                    picker.selected = row;
                    self.choose_version();
                }
            }
            Target::Confirm(yes) => self.answer(yes),
        }
    }

    // ---- Actions ----

    fn move_focus(&mut self, step: isize) {
        self.focus = cycled(&Item::ALL, self.focus, step);
    }

    fn activate(&mut self, item: Item) {
        match item {
            Item::Power => self.toggle_power(),
            Item::Version => self.open_picker(),
            _ => self.change(item, 1),
        }
    }

    fn change(&mut self, item: Item, step: isize) {
        let Some(mut config) = self.config.clone() else { return };
        match item {
            Item::Power => return,
            Item::Version => return self.open_picker(),
            Item::JarType => config.server.jar_type = cycled(JarType::ALL, config.server.jar_type, step),
            Item::Difficulty => {
                config.gameplay.difficulty = cycled(Difficulty::ALL, config.gameplay.difficulty, step);
            }
            Item::Gamemode => config.gameplay.gamemode = cycled(Gamemode::ALL, config.gameplay.gamemode, step),
            Item::ForceGamemode => config.gameplay.force_gamemode = !config.gameplay.force_gamemode,
            Item::Hardcore => config.gameplay.hardcore = !config.gameplay.hardcore,
        }
        self.save(config);
    }

    fn save(&mut self, config: Config) {
        if self.config.as_ref() == Some(&config) {
            return;
        }
        match cfgmaker::save_config(&config) {
            Ok(()) => self.config = Some(config),
            Err(error) => self.say(Tone::Bad, format!("{error:#}")),
        }
    }

    fn open_picker(&mut self) {
        if self.config.is_none() && self.config_broken {
            return;
        }
        if matches!(self.versions, Some(Err(_))) {
            self.fetch_versions();
        }
        let current = self.config.as_ref().map(|config| config.server.version.clone());
        // Start with snapshots shown only if one is in use
        let snapshots = match &self.versions {
            Some(Ok(versions)) => versions
                .iter()
                .any(|version| Some(&version.version_id) == current.as_ref() && version.version_type != "release"),
            _ => false,
        };
        self.picker = Some(Picker { snapshots, ..Default::default() });
        let selected = self.picker_versions().iter().position(|version| Some(&version.version_id) == current.as_ref());
        if let Some(picker) = &mut self.picker {
            picker.selected = selected.unwrap_or(0);
        }
    }

    /// The versions matching the picker's search and filter, newest first.
    pub fn picker_versions(&self) -> Vec<&JarVersion> {
        let (Some(picker), Some(Ok(versions))) = (&self.picker, &self.versions) else { return vec![] };
        versions
            .iter()
            .filter(|version| picker.snapshots || version.version_type == "release")
            .filter(|version| version.version_id.contains(&picker.search))
            .collect()
    }

    fn choose_version(&mut self) {
        let Some(picker) = &self.picker else { return };
        let Some(version) = self.picker_versions().get(picker.selected).map(|version| version.version_id.clone())
        else {
            return;
        };
        self.picker = None;
        match &self.status.installed_version {
            Some(installed) if self.status.world_exists && self.is_older(&version, installed) => {
                self.confirm = Some(Confirm {
                    title: "Older version",
                    text: format!(
                        "Your world was last used with {installed}. Opening it in {version} can permanently damage it."
                    ),
                    yes: "Use anyway",
                    yes_focused: false,
                    action: Action::SetVersion(version),
                });
            }
            _ => self.set_version(version),
        }
    }

    fn is_older(&self, version: &str, than: &str) -> bool {
        let Some(Ok(versions)) = &self.versions else { return false };
        let position = |id: &str| versions.iter().position(|version| version.version_id == id);
        matches!((position(version), position(than)), (Some(a), Some(b)) if a > b)
    }

    fn set_version(&mut self, version: String) {
        if let Some(mut config) = self.config.clone() {
            config.server.version = version;
            self.save(config);
        }
    }

    fn toggle_power(&mut self) {
        if self.job.is_some() {
            return;
        }
        match self.status.phase {
            Phase::Stopping => {}
            Phase::Stopped => self.run_job(Job::Starting),
            Phase::Starting | Phase::Running => match self.status.players {
                Some(players) if players.online > 0 => {
                    let plural = if players.online == 1 { "player is" } else { "players are" };
                    self.confirm = Some(Confirm {
                        title: "Stop server",
                        text: format!("{} {plural} online and will be disconnected.", players.online),
                        yes: "Stop server",
                        yes_focused: false,
                        action: Action::Stop,
                    });
                }
                _ => self.run_job(Job::Stopping),
            },
        }
    }

    fn run_job(&mut self, job: Job) {
        self.job = Some(job);
        self.launched = false;
        self.activity.clear();
        self.say(Tone::Info, if job == Job::Starting { "Preparing the server" } else { "Saving and stopping" }.into());
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = match job {
                Job::Starting => start::start(|progress| {
                    sender.send(Message::Progress(progress)).ok();
                }),
                Job::Stopping => session::stop(),
            };
            // Refresh the status first, so the screen never flashes back to the old state
            if let Ok(status) = status::read() {
                sender.send(Message::Status(status)).ok();
            }
            sender.send(Message::JobDone(result.map_err(|error| format!("{error:#}")))).ok();
        });
    }

    fn request_quit(&mut self) {
        if self.job == Some(Job::Starting) && !self.launched {
            self.confirm = Some(Confirm {
                title: "Still preparing",
                text: "The server hasn't launched yet. Leaving now cancels the start.".into(),
                yes: "Leave",
                yes_focused: false,
                action: Action::Quit,
            });
        } else {
            self.quit = true;
        }
    }

    fn answer(&mut self, yes: bool) {
        let Some(confirm) = self.confirm.take() else { return };
        if !yes {
            return;
        }
        match confirm.action {
            Action::Stop if self.job.is_none() => self.run_job(Job::Stopping),
            Action::Stop => {}
            Action::Quit => self.quit = true,
            Action::SetVersion(version) => self.set_version(version),
        }
    }
}

fn cycled<T: Copy + PartialEq>(options: &[T], current: T, step: isize) -> T {
    let index = options.iter().position(|option| *option == current).unwrap_or(0) as isize;
    options[(index + step).rem_euclid(options.len() as isize) as usize]
}

/// Finds a percentage in a log line such as `Preparing spawn area: 45%`.
fn percent(line: &str) -> Option<f64> {
    let before = &line[..line.find('%')?];
    let digits = before.rsplit(|character: char| !character.is_ascii_digit()).next()?;
    digits.parse().ok().filter(|percent| *percent <= 100.0)
}

/// Shows an option as `Survival` rather than `survival`.
pub fn capitalized(value: impl Display) -> String {
    let value = value.to_string();
    let mut characters = value.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ping::Players;

    fn version(id: &str, kind: &str) -> JarVersion {
        JarVersion { version_id: id.into(), version_type: kind.into(), released: String::new(), jar_info_url: String::new() }
    }

    fn app() -> App {
        let mut app = App::new();
        app.versions = Some(Ok(vec![
            version("26.4.1", "release"),
            version("26.4.1-rc-4", "snapshot"),
            version("1.21.11", "release"),
            version("1.12.2", "release"),
        ]));
        app.config = Some(toml::from_str("[server]\nversion = \"1.21.11\"").unwrap());
        app
    }

    fn press(app: &mut App, code: KeyCode) {
        app.on_key(KeyEvent::from(code));
    }

    #[test]
    fn focus_wraps_around() {
        let mut app = app();
        press(&mut app, KeyCode::Up);
        assert_eq!(app.focus, Item::Hardcore);
        press(&mut app, KeyCode::Down);
        assert_eq!(app.focus, Item::Power);
    }

    #[test]
    fn picker_filters_and_starts_at_the_current_version() {
        let mut app = app();
        app.open_picker();
        assert_eq!(app.picker.as_ref().unwrap().selected, 1);
        assert_eq!(app.picker_versions().len(), 3);
        press(&mut app, KeyCode::Tab);
        assert_eq!(app.picker_versions().len(), 4);
        "26.4".chars().for_each(|character| press(&mut app, KeyCode::Char(character)));
        assert_eq!(app.picker_versions().len(), 2);
    }

    #[test]
    fn older_versions_need_confirmation_only_with_a_world() {
        let mut app = app();
        app.status.installed_version = Some("1.21.11".into());
        app.status.world_exists = true;
        app.open_picker();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.confirm.as_ref().unwrap().action, Action::SetVersion("1.12.2".into()));
        press(&mut app, KeyCode::Enter); // "no" is focused
        assert!(app.confirm.is_none());
        assert_eq!(app.config.unwrap().server.version, "1.21.11");
    }

    #[test]
    fn stopping_asks_first_when_players_are_online() {
        let mut app = app();
        app.status.phase = Phase::Running;
        app.status.players = Some(Players { online: 2, max: 20 });
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.confirm.as_ref().unwrap().action, Action::Stop);
        assert!(app.job.is_none());
    }

    #[test]
    fn quitting_asks_only_before_the_launch() {
        let mut app = app();
        app.job = Some(Job::Starting);
        press(&mut app, KeyCode::Char('q'));
        assert!(!app.quit && app.confirm.is_some());
        press(&mut app, KeyCode::Esc);
        app.on_message(Message::Progress(Progress::Launched));
        press(&mut app, KeyCode::Char('q'));
        assert!(app.quit);
    }

    #[test]
    fn reads_percentages() {
        assert_eq!(percent("[x] [Server thread/INFO]: Preparing spawn area: 45%"), Some(45.0));
        assert_eq!(percent("no percentage"), None);
        assert_eq!(percent("%"), None);
    }
}
