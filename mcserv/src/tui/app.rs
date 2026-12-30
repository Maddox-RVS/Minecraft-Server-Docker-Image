//! The state of the TUI, its input and its connection to the service.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::completion::{self, Suggestions, Usages};
use super::field::TextField;
use super::popup::{Popup, Step};
use super::tabs::{self, Act, Tab};
use crate::client::Client;
use crate::modrinth::{Origin, Page, Plan};
use crate::protocol::{Command, Phase, Request, Response, Snapshot, Tone, Usage};
use crate::provisioner::Version;
use crate::provisioner::cfgmaker::JarType;

/// The time between two requests for the current state.
const REFRESH: Duration = Duration::from_millis(400);
/// How long a notification stays on screen.
const TOAST_TIME: Duration = Duration::from_secs(6);
/// How long to wait before asking for the same usage again.
const USAGE_RETRY: Duration = Duration::from_secs(8);
/// How long to wait before asking again where add-ons come from, after a failure.
const ORIGINS_RETRY: Duration = Duration::from_secs(60);
/// The maximum number of console lines that are kept.
const KEPT_LINES: usize = 3000;

/// A report from one of the threads that talk to the service.
pub enum Message {
    /// The current state of the service.
    Snapshot(Box<Snapshot>),
    /// New console lines.
    Log {
        /// The lines, oldest first.
        lines: Vec<String>,
        /// The number that the request started at, which is 0 for the first request of a
        /// connection.
        next: u64,
    },
    /// The service could not be reached, and why.
    Lost(String),
    /// The versions of a jar type, or why they are not available.
    Versions(JarType, Result<Vec<Version>, String>),
    /// How a console command is used, or `None` if the server did not tell.
    Usage(String, Option<Usage>),
    /// Search results for plugins or mods.
    Addons {
        /// The text that was searched for.
        query: String,
        /// Where the results start.
        offset: usize,
        /// The results, or why there are none.
        page: Result<Page, String>,
    },
    /// What has to be installed for a choice of plugins or mods.
    AddonPlan {
        /// The chosen projects.
        projects: Vec<String>,
        /// The plan, or why there is none.
        plan: Result<Plan, String>,
    },
    /// Where the installed plugins or mods come from, or the data packs of a world, by file name.
    Origins(Option<String>, Result<HashMap<String, Origin>, String>),
    /// A command that was answered, with its outcome.
    Done(Command, Result<(), String>),
}

/// What a request about the origins of files is for.
#[derive(PartialEq)]
struct OriginsKey {
    /// The world for data packs.
    world: Option<String>,
    /// The selected jar type.
    jar_type: JarType,
    /// The selected Minecraft version.
    version: String,
    /// The names and sizes of the files.
    files: Vec<(String, u64)>,
}

/// Where files come from.
#[derive(Default)]
pub struct Origins {
    /// The origins by file name.
    found: HashMap<String, Origin>,
    /// What was requested last, and when to repeat it if it failed.
    asked: Option<(OriginsKey, Option<Instant>)>,
}

impl Origins {
    /// Returns the origin of a file, if it is known.
    pub fn get(&self, file: &str) -> Option<&Origin> {
        self.found.get(file)
    }
}

/// What the connection thread asks the service for.
#[derive(Default)]
struct Interest {
    /// Whether the Diagnostics tab is open.
    diagnostics: bool,
    /// The number of the next console line to ask for.
    log_next: u64,
}

/// The state of the Console tab.
#[derive(Default)]
pub struct Console {
    /// The server's output, oldest line first.
    pub lines: Vec<String>,
    /// The command that is being typed.
    pub input: TextField,
    /// The suggestion that was inserted last, while Tab or the arrow keys go through them.
    pub completion: Option<Completion>,
    /// How the commands of the running server are used.
    usages: Usages,
    /// The command whose usage was requested last, and when.
    asked: Option<(String, Instant)>,
    /// The number of lines that the view is scrolled up from the end.
    pub scroll: usize,
    /// The commands that were sent, oldest first.
    history: Vec<String>,
    /// The position in the history of the command that was brought back, if there is one.
    recalled: Option<usize>,
    /// The text that was being typed when the first command was brought back.
    draft: String,
}

/// The suggestions that Tab and the arrow keys go through.
pub struct Completion {
    /// The suggestions for the text as it was before the first one was inserted.
    pub suggestions: Suggestions,
    /// The position of the inserted suggestion.
    pub selected: usize,
}

/// A part of the screen that reacts to a click.
#[derive(Clone, Debug)]
pub enum Target {
    /// A tab in the sidebar.
    Tab(Tab),
    /// An item of the open tab, by its position in [`tabs::items`].
    Item(usize),
    /// A switch or button inside a row, which is used without focusing the row.
    Act(Act),
    /// A part of the topmost popup, by a number that the popup chose.
    Popup(usize),
}

/// The state of the TUI.
pub struct App {
    /// Whether to end the program.
    pub quit: bool,
    /// The open tab.
    pub tab: Tab,
    /// The focused item of each tab.
    pub focus: [usize; Tab::ALL.len()],
    /// The first visible line of each tab's list.
    pub scroll: [usize; Tab::ALL.len()],
    /// The last known state of the service.
    pub snapshot: Snapshot,
    /// Whether a snapshot has arrived.
    pub loaded: bool,
    /// Why the service cannot be reached, while that lasts.
    pub lost: Option<String>,
    /// The open popups, with the topmost one last.
    pub popups: Vec<Popup>,
    /// The versions that were requested last, once they arrive.
    pub versions: Option<(JarType, Result<Vec<Version>, String>)>,
    /// Where the installed plugins or mods come from.
    pub origins: Origins,
    /// Where the data packs of the last opened world come from.
    pub pack_origins: Origins,
    /// The state of the Console tab.
    pub console: Console,
    /// Whether the advanced settings are shown.
    pub advanced_open: bool,
    /// The notification on screen, with the time it appeared.
    pub toast: Option<(Tone, String, Instant)>,
    /// When the server was last started or stopped here, or its button was pressed too soon after.
    pub power_used: Option<Instant>,
    /// The number of commands that have no answer yet.
    pub working: usize,
    /// The clickable areas of the last drawn frame. Later ones lie on top of earlier ones.
    pub targets: Vec<(Rect, Target)>,
    /// The number of frames so far, which drives animations.
    pub tick: usize,
    /// The number of the next activity entry that can cause a notification.
    seen_activity: Option<u64>,
    /// The jar type whose versions were requested last. Answers about other jar types are ignored.
    versions_wanted: Option<JarType>,
    /// Passes commands to the thread that sends them.
    commands: Sender<Command>,
    /// Tells the connection thread what to ask for.
    interest: Arc<Mutex<Interest>>,
    /// Cloned for every thread that reports back.
    sender: Sender<Message>,
    /// Receives the reports of all threads.
    messages: Receiver<Message>,
    /// The last command that was sent.
    #[cfg(test)]
    pub last_sent: Option<Command>,
}

impl App {
    /// Creates the state for a new login and starts the thread that sends commands.
    pub fn new() -> Self {
        let (sender, messages) = channel();
        let (commands, queue) = channel();
        spawn_command_worker(queue, sender.clone());
        Self {
            quit: false,
            tab: Tab::Server,
            focus: Default::default(),
            scroll: Default::default(),
            snapshot: Snapshot::default(),
            loaded: false,
            lost: None,
            popups: vec![],
            versions: None,
            origins: Origins::default(),
            pack_origins: Origins::default(),
            console: Console::default(),
            advanced_open: false,
            toast: None,
            power_used: None,
            working: 0,
            targets: vec![],
            tick: 0,
            seen_activity: None,
            versions_wanted: None,
            commands,
            interest: Arc::default(),
            sender,
            messages,
            #[cfg(test)]
            last_sent: None,
        }
    }

    /// Starts the thread that requests the state and the console output at regular intervals.
    pub fn connect(&self) {
        let (sender, interest) = (self.sender.clone(), self.interest.clone());
        thread::spawn(move || {
            let mut client = Client::default();
            loop {
                let (diagnostics, since) = {
                    let interest = interest.lock().unwrap_or_else(PoisonError::into_inner);
                    (interest.diagnostics, interest.log_next)
                };
                let messages = [Request::Snapshot { diagnostics }, Request::Log { since }].map(|request| {
                    match client.request(&request) {
                        Ok(Response::Snapshot(snapshot)) => Message::Snapshot(snapshot),
                        Ok(Response::Log { lines, next }) => {
                            interest.lock().unwrap_or_else(PoisonError::into_inner).log_next = next;
                            Message::Log { lines, next: since }
                        }
                        reply => {
                            // The service numbers its lines from zero again after a restart
                            interest.lock().unwrap_or_else(PoisonError::into_inner).log_next = 0;
                            Message::Lost(reply.map_or_else(|error| format!("{error:#}"), |_| "unexpected reply".into()))
                        }
                    }
                });
                for message in messages {
                    if sender.send(message).is_err() {
                        return;
                    }
                }
                thread::sleep(REFRESH);
            }
        });
    }

    /// Sends a command to the service in the background.
    pub fn send(&mut self, command: Command) {
        self.working += 1;
        if matches!(command, Command::Start { .. } | Command::Stop | Command::Restart { .. }) {
            self.power_used = Some(Instant::now());
        }
        #[cfg(test)]
        self.last_sent.replace(command.clone());
        self.commands.send(command).ok();
    }

    /// Sends a request to the service in the background. `report` turns the answer into a message.
    pub fn ask(&self, request: Request, report: impl FnOnce(Result<Response, String>) -> Message + Send + 'static) {
        // Tests have no service and report the answers themselves
        if cfg!(test) {
            return;
        }
        let sender = self.sender.clone();
        thread::spawn(move || {
            let reply = match Client::patient().request(&request) {
                Ok(Response::Error(error)) => Err(error),
                reply => reply.map_err(|error| format!("{error:#}")),
            };
            sender.send(report(reply)).ok();
        });
    }

    /// Requests where the plugins, mods or data packs on screen come from, if they changed since the
    /// last time.
    fn fetch_origins(&mut self) {
        if self.tab == Tab::Addons {
            self.fetch_origins_of(None);
        }
        let world = self.popups.iter().find_map(|popup| match popup {
            Popup::Packs(packs) => Some(packs.world.clone()),
            _ => None,
        });
        if world.is_some() {
            self.fetch_origins_of(world);
        }
    }

    /// Requests where the plugins or mods come from, or the data packs of a `world`, if they changed
    /// since the last time.
    fn fetch_origins_of(&mut self, world: Option<String>) {
        let Some(server) = self.snapshot.config.as_ref().map(|config| config.server.clone()) else { return };
        let files: Vec<(String, u64)> =
            self.installed(world.as_deref()).into_iter().map(|(file, size, _)| (file.to_string(), size)).collect();
        let is_empty = files.is_empty();
        let key = OriginsKey { world: world.clone(), jar_type: server.jar_type, version: server.version, files };
        let origins = if world.is_some() { &mut self.pack_origins } else { &mut self.origins };
        if let Some((asked, retry)) = &origins.asked {
            if *asked == key && retry.is_none_or(|retry| Instant::now() < retry) {
                return;
            }
            if asked.world != world {
                origins.found.clear();
            }
        }
        origins.asked = Some((key, None));
        if !is_empty {
            self.ask(Request::AddonOrigins { world: world.clone() }, |reply| {
                let origins = reply.and_then(|response| match response {
                    Response::AddonOrigins(origins) => Ok(origins),
                    _ => Err("unexpected reply".into()),
                });
                Message::Origins(world, origins)
            });
        }
    }

    /// Returns the file name and size of the installed plugins or mods, or of the data packs of a
    /// `world`, and whether they are enabled.
    fn installed(&self, world: Option<&str>) -> Vec<(&str, u64, bool)> {
        match world {
            Some(name) => {
                let world = self.snapshot.worlds.iter().find(|world| world.name == name);
                world.into_iter().flat_map(|world| &world.packs).map(|pack| (pack.file.as_str(), pack.size, pack.enabled)).collect()
            }
            None => self.snapshot.addons.iter().map(|addon| (addon.file.as_str(), addon.size, addon.enabled)).collect(),
        }
    }

    /// Returns the origins of the installed plugins or mods, or of the data packs of a `world`, and
    /// whether they are enabled.
    fn installed_origins(&self, world: Option<&str>) -> Vec<(&Origin, bool)> {
        let origins = if world.is_some() { &self.pack_origins } else { &self.origins };
        self.installed(world).into_iter().filter_map(|(file, _, enabled)| Some((origins.get(file)?, enabled))).collect()
    }

    /// Returns the projects of the enabled plugins or mods, or data packs of a `world`, that have an
    /// update.
    pub fn updates(&self, world: Option<&str>) -> Vec<String> {
        let origins = self.installed_origins(world).into_iter();
        let mut projects: Vec<String> = origins
            .filter(|(origin, enabled)| *enabled && origin.update.is_some())
            .map(|(origin, _)| origin.project.clone())
            .collect();
        projects.sort();
        projects.dedup();
        projects
    }

    /// Returns the update for a project, or `Some(None)` if its newest version is installed.
    ///
    /// Returns `None` if the project is not installed, or not in the `world` for a data pack.
    pub fn addon_update(&self, project: &str, world: Option<&str>) -> Option<Option<String>> {
        let origins = self.installed_origins(world);
        origins.iter().find(|(origin, _)| origin.project == project).map(|(origin, _)| origin.update.clone())
    }

    /// Requests the versions of a jar type in the background.
    ///
    /// A list of the same jar type stays visible until the new one arrives.
    pub fn fetch_versions(&mut self, jar_type: JarType) {
        if !matches!(&self.versions, Some((current, Ok(_))) if *current == jar_type) {
            self.versions = None;
        }
        self.versions_wanted = Some(jar_type);
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = match Client::default().request(&Request::Versions { jar_type }) {
                Ok(Response::Versions(versions)) => Ok(versions),
                Ok(Response::Error(error)) => Err(error),
                Ok(_) => Err("unexpected reply".into()),
                Err(error) => Err(format!("{error:#}")),
            };
            sender.send(Message::Versions(jar_type, result)).ok();
        });
    }

    /// Returns the suggestions for the command that is being typed.
    pub fn suggestions(&self) -> Suggestions {
        if self.console.input.is_empty() || self.snapshot.phase != Phase::Running {
            return Suggestions::default();
        }
        let players: Vec<String> = self.snapshot.player_list.iter().map(|player| player.name.clone()).collect();
        completion::suggest(self.console.input.before_cursor(), &self.console.usages, &players)
    }

    /// Returns whether the up and down keys choose a suggestion instead of an earlier command.
    ///
    /// They do for text that starts with a slash, and while a suggestion is selected. A command that
    /// was brought back from the history has to be edited first, so that the keys can move past it.
    pub fn arrows_choose(&self) -> bool {
        let console = &self.console;
        let typed_slash = || console.input.value().starts_with('/') && !self.suggestions().words.is_empty();
        console.recalled.is_none() && (console.completion.is_some() || typed_slash())
    }

    /// Requests the usage that is missing for suggestions, in the background.
    fn fetch_usage(&mut self) {
        if self.snapshot.phase != Phase::Running {
            self.console.usages.clear();
            self.console.asked = None;
            return;
        }
        if self.tab != Tab::Console {
            return;
        }
        let Some(command) = self.suggestions().missing else { return };
        // A failed question is repeated after a while
        let waits = |(asked, at): &(String, Instant)| *asked == command && at.elapsed() < USAGE_RETRY;
        if self.console.asked.as_ref().is_some_and(waits) {
            return;
        }
        self.console.asked = Some((command.clone(), Instant::now()));
        let sender = self.sender.clone();
        thread::spawn(move || {
            let usage = match Client::default().request(&Request::Usage { command: command.clone() }) {
                Ok(Response::Usage(usage)) => Some(usage),
                _ => None,
            };
            sender.send(Message::Usage(command, usage)).ok();
        });
    }

    /// Handles everything the threads reported since the last frame.
    pub fn receive_messages(&mut self) {
        self.tick += 1;
        self.fetch_usage();
        self.fetch_origins();
        popup_step(self, |popup, app| popup.on_tick(app));
        self.interest.lock().unwrap_or_else(PoisonError::into_inner).diagnostics = self.tab == Tab::Diagnostics;
        while let Ok(message) = self.messages.try_recv() {
            self.on_message(message);
        }
        if self.toast.as_ref().is_some_and(|(_, _, shown)| shown.elapsed() > TOAST_TIME) {
            self.toast = None;
        }
    }

    /// Handles one report.
    pub fn on_message(&mut self, message: Message) {
        match message {
            Message::Snapshot(snapshot) => {
                let focused = self.focused();
                let shown = std::mem::replace(&mut self.snapshot, *snapshot);
                if self.working > 0 && shown.config.is_some() {
                    // The shown settings include changes that the service has not answered yet
                    self.snapshot.config = shown.config;
                    self.snapshot.properties = shown.properties;
                }
                self.loaded = true;
                self.lost = None;
                self.notice_news();
                // The focused item changes its position when items above it appear or disappear
                if let Some(index) = focused.and_then(|act| tabs::items(self).iter().position(|item| *item == act)) {
                    self.focus[self.tab as usize] = index;
                }
                // Someone else can switch to Vanilla in the meantime
                if !Tab::shown(tabs::jar_type(self)).contains(&self.tab) {
                    self.tab = Tab::Server;
                }
                self.clamp_focus();
                popup_step(self, |popup, app| popup.on_update(app));
            }
            Message::Log { lines, next: since } => {
                let new = lines.len();
                if since == 0 {
                    self.console.lines.clear();
                }
                self.console.lines.extend(lines);
                let extra = self.console.lines.len().saturating_sub(KEPT_LINES);
                self.console.lines.drain(..extra);
                // Keeps the same lines in view while the console is scrolled up
                if self.console.scroll > 0 {
                    self.console.scroll = (self.console.scroll + new).min(self.console.lines.len());
                }
            }
            Message::Lost(error) => {
                self.lost = Some(error);
            }
            Message::Versions(jar_type, _) if self.versions_wanted.is_some_and(|wanted| wanted != jar_type) => {}
            Message::Versions(jar_type, versions) => {
                self.versions = Some((jar_type, versions));
                popup_step(self, |popup, app| popup.on_versions(app));
            }
            Message::Addons { query, offset, page } => {
                if let Some(Popup::Browse(browser)) = self.popups.last_mut() {
                    browser.on_results(&query, offset, page);
                }
            }
            Message::AddonPlan { projects, plan } => {
                if let Some(Popup::Browse(browser)) = self.popups.last_mut() {
                    browser.on_plan(&projects, plan);
                }
            }
            Message::Origins(Some(world), result) => {
                // The answer can be about a world that was opened earlier
                if let Some((asked, retry)) = &mut self.pack_origins.asked
                    && asked.world == Some(world)
                {
                    match result {
                        Ok(origins) => self.pack_origins.found = origins,
                        Err(_) => *retry = Some(Instant::now() + ORIGINS_RETRY),
                    }
                }
            }
            Message::Origins(None, Ok(origins)) => {
                let focused = self.focused();
                self.origins.found = origins;
                // The update button changes the positions of the items below it
                if let Some(index) = focused.and_then(|act| tabs::items(self).iter().position(|item| *item == act)) {
                    self.focus[self.tab as usize] = index;
                }
            }
            Message::Origins(None, Err(_)) => {
                if let Some((_, retry)) = &mut self.origins.asked {
                    *retry = Some(Instant::now() + ORIGINS_RETRY);
                }
            }
            Message::Usage(command, usage) => {
                if let Some(usage) = usage {
                    self.console.usages.insert(command, usage);
                }
            }
            Message::Done(command, result) => {
                self.working = self.working.saturating_sub(1);
                if let Err(error) = &result {
                    self.show(Tone::Bad, capitalized(error));
                }
                popup_step(self, |popup, app| popup.on_done(app, &command, &result));
            }
        }
    }

    /// Shows the newest success or failure among the new activity as a notification.
    fn notice_news(&mut self) {
        let Some(newest) = self.snapshot.activity.last().map(|entry| entry.number) else {
            self.seen_activity.get_or_insert(0);
            return;
        };
        // Skips entries from before this login. Lower numbers mean that the service restarted.
        let seen = self.seen_activity.filter(|seen| *seen <= newest + 1).unwrap_or(newest + 1);
        let news = self.snapshot.activity.iter().rev().find(|entry| {
            entry.number >= seen && matches!(entry.tone, Tone::Good | Tone::Bad)
        });
        if let Some(entry) = news.cloned() {
            self.show(entry.tone, entry.text);
        }
        self.seen_activity = Some(newest + 1);
    }

    /// Shows a notification.
    pub fn show(&mut self, tone: Tone, text: String) {
        self.toast = Some((tone, text, Instant::now()));
    }

    /// Returns whether something on screen moves without any input.
    pub fn is_animating(&self) -> bool {
        matches!(self.snapshot.phase, Phase::Starting | Phase::Stopping)
            || self.snapshot.main_job.is_some()
            || self.snapshot.side_job.is_some()
            || !self.loaded
            || self.working > 0
            || !self.popups.is_empty()
    }

    /// Moves the focus back to the last item if it is beyond that.
    fn clamp_focus(&mut self) {
        let last = tabs::items(self).len().saturating_sub(1);
        let focus = &mut self.focus[self.tab as usize];
        *focus = (*focus).min(last);
    }

    /// Returns the focused item of the open tab.
    pub fn focused(&self) -> Option<Act> {
        tabs::items(self).get(self.focus[self.tab as usize]).cloned()
    }

    // ---- Input ----

    /// Handles a key press.
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => self.quit = true,
                KeyCode::Char('u') if self.popups.is_empty() && self.tab == Tab::Console => {
                    self.console.input = TextField::default();
                    self.console.completion = None;
                    self.console.recalled = None;
                }
                _ => {}
            }
            return;
        }
        if !self.popups.is_empty() {
            return popup_step(self, |popup, app| popup.on_key(app, key.code));
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab if self.tab == Tab::Console && !self.console.input.is_empty() => {
                self.complete(if key.code == KeyCode::Tab { 1 } else { -1 });
            }
            KeyCode::Tab => self.open_tab(self.tab.next(1, tabs::jar_type(self))),
            KeyCode::BackTab => self.open_tab(self.tab.next(-1, tabs::jar_type(self))),
            code if self.tab == Tab::Console => self.on_console_key(code),
            KeyCode::Char(digit @ '1'..='8') => {
                if let Some(tab) = Tab::shown(tabs::jar_type(self)).get(digit as usize - '1' as usize) {
                    self.open_tab(*tab);
                }
            }
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.move_focus(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_focus(1),
            KeyCode::PageUp => self.move_focus(-10),
            KeyCode::PageDown => self.move_focus(10),
            KeyCode::Home => self.move_focus(isize::MIN / 2),
            KeyCode::End => self.move_focus(isize::MAX / 2),
            KeyCode::Left | KeyCode::Char('h') => self.act(-1),
            KeyCode::Right | KeyCode::Char('l') => self.act(1),
            KeyCode::Enter | KeyCode::Char(' ') => self.act(0),
            _ => {}
        }
    }

    /// Types the first line of pasted text into the open popup or the console.
    pub fn on_paste(&mut self, text: &str) {
        let text: String = text.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
        for character in text.chars() {
            if let Some(popup) = self.popups.last() {
                if !popup.takes_text() {
                    return;
                }
                popup_step(self, |popup, app| popup.on_key(app, KeyCode::Char(character)));
            } else if self.tab == Tab::Console {
                self.on_console_key(KeyCode::Char(character));
            }
        }
    }

    /// Inserts a suggestion for the word at the cursor, or replaces it with the one `step` places
    /// further.
    fn complete(&mut self, step: isize) {
        let (word, new, only) = match &mut self.console.completion {
            Some(completion) => {
                let words = &completion.suggestions.words;
                let old = completion.selected;
                completion.selected = (old as isize + step).rem_euclid(words.len() as isize) as usize;
                (words[old].word.clone(), words[completion.selected].word.clone(), false)
            }
            None => {
                let suggestions = self.suggestions();
                let count = suggestions.words.len();
                if count == 0 {
                    return;
                }
                let selected = if step < 0 { count - 1 } else { 0 };
                let word = completion::current_word(self.console.input.before_cursor());
                let word = if self.console.input.before_cursor() == word { word.trim_start_matches('/') } else { word };
                let (word, new) = (word.to_string(), suggestions.words[selected].word.clone());
                self.console.completion = (count > 1).then_some(Completion { suggestions, selected });
                (word, new, count == 1)
            }
        };
        self.console.recalled = None;
        self.console.input.replace_before_cursor(word.chars().count(), &new);
        // The next word can follow right away if there is nothing else to choose from
        if only && self.console.input.before_cursor() == self.console.input.value() {
            self.console.input.on_key(KeyCode::Char(' '));
        }
    }

    /// Handles a key press in the Console tab.
    fn on_console_key(&mut self, key: KeyCode) {
        if matches!(key, KeyCode::Up | KeyCode::Down) && self.arrows_choose() {
            return self.complete(if key == KeyCode::Down { 1 } else { -1 });
        }
        let console = &mut self.console;
        if !matches!(key, KeyCode::PageUp | KeyCode::PageDown) {
            console.completion = None;
        }
        let recall = |console: &mut Console, index: Option<usize>| {
            console.recalled = index;
            let command = index.and_then(|index| console.history.get(index)).cloned();
            console.input = TextField::new(command.unwrap_or_else(|| std::mem::take(&mut console.draft)));
        };
        match key {
            KeyCode::Char(_) if console.input.len() >= 500 => {}
            KeyCode::Esc => {
                console.input = TextField::default();
                console.recalled = None;
                console.scroll = 0;
            }
            KeyCode::Up if !console.history.is_empty() => {
                if console.recalled.is_none() {
                    console.draft = console.input.value().into();
                }
                let index = console.recalled.map_or(console.history.len() - 1, |index| index.saturating_sub(1));
                recall(console, Some(index));
            }
            KeyCode::Down => {
                if let Some(index) = console.recalled {
                    recall(console, Some(index + 1).filter(|index| *index < console.history.len()));
                }
            }
            KeyCode::PageUp => console.scroll = (console.scroll + 10).min(console.lines.len()),
            KeyCode::PageDown => console.scroll = console.scroll.saturating_sub(10),
            KeyCode::Home if console.input.is_empty() => console.scroll = console.lines.len(),
            KeyCode::End => {
                console.scroll = 0;
                console.input.on_key(key);
            }
            KeyCode::Enter if !console.input.value().trim().is_empty() => {
                let command = std::mem::take(&mut console.input).value().to_string();
                if console.history.last() != Some(&command) {
                    console.history.push(command.clone());
                }
                console.recalled = None;
                console.scroll = 0;
                self.send(Command::Console(command));
            }
            _ => {
                if console.input.on_key(key) {
                    console.recalled = None;
                }
            }
        }
    }

    /// Handles a click or a turn of the mouse wheel.
    pub fn on_mouse(&mut self, mouse: MouseEvent) {
        let scroll = match mouse.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            MouseEventKind::Down(MouseButton::Left) => {
                let position = Position::new(mouse.column, mouse.row);
                let hit = self.targets.iter().rev().find(|(area, _)| area.contains(position));
                if let Some((_, target)) = hit {
                    self.on_click(target.clone());
                }
                return;
            }
            _ => return,
        };
        if !self.popups.is_empty() {
            let key = if scroll < 0 { KeyCode::Up } else { KeyCode::Down };
            popup_step(self, |popup, app| popup.on_scroll(app, key));
        } else if self.tab == Tab::Console {
            let console = &mut self.console;
            console.scroll = console.scroll.saturating_add_signed(-scroll * 3).min(console.lines.len());
        } else {
            self.move_focus(scroll);
        }
    }

    /// Handles a click on a part of the screen.
    fn on_click(&mut self, target: Target) {
        match target {
            Target::Tab(tab) => self.open_tab(tab),
            Target::Item(index) => {
                self.focus[self.tab as usize] = index;
                self.act(0);
            }
            Target::Act(act) => tabs::act(self, act, 0),
            Target::Popup(index) => popup_step(self, |popup, app| popup.on_click(app, index)),
        }
    }

    /// Opens a tab.
    fn open_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.clamp_focus();
    }

    /// Moves the focus by a number of items.
    fn move_focus(&mut self, step: isize) {
        let count = tabs::items(self).len();
        if count == 0 {
            return;
        }
        let focus = &mut self.focus[self.tab as usize];
        *focus = match step {
            // Single steps wrap around, bigger ones stop at the ends
            -1 if *focus == 0 => count - 1,
            1 if *focus == count - 1 => 0,
            _ => focus.saturating_add_signed(step).min(count - 1),
        };
    }

    /// Uses the focused item. See [`tabs::act`] for `step`.
    fn act(&mut self, step: isize) {
        if let Some(act) = self.focused() {
            tabs::act(self, act, step);
        }
    }
}

/// Starts the thread that sends commands one after another, in the order they were made.
fn spawn_command_worker(queue: Receiver<Command>, sender: Sender<Message>) {
    thread::spawn(move || {
        let mut client = Client::default();
        for command in queue {
            let result = match client.request(&Request::Do(command.clone())) {
                Ok(Response::Done) => Ok(()),
                Ok(Response::Error(error)) => Err(error),
                Ok(_) => Err("unexpected reply".into()),
                Err(error) => Err(format!("{error:#}")),
            };
            // A fresh snapshot shows the outcome without waiting for the next refresh
            if let Ok(Response::Snapshot(snapshot)) = client.request(&Request::Snapshot { diagnostics: false }) {
                sender.send(Message::Snapshot(snapshot)).ok();
            }
            if sender.send(Message::Done(command, result)).is_err() {
                return;
            }
        }
    });
}

/// Lets the topmost popup react, and closes it if its answer is [`Step::Close`].
fn popup_step(app: &mut App, react: impl FnOnce(&mut Popup, &mut App) -> Step) {
    let Some(mut popup) = app.popups.pop() else { return };
    let depth = app.popups.len();
    match react(&mut popup, app) {
        // A popup that was opened by this one stays on top of it
        Step::Stay => app.popups.insert(depth, popup),
        Step::Close => {}
    }
}

/// Returns the text with its first letter in uppercase.
pub fn capitalized(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}
