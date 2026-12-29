use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use super::popup::{Popup, Step};
use super::tabs::{self, Act, Tab};
use crate::client::Client;
use crate::protocol::{Command, Phase, Request, Response, Snapshot, Tone};
use crate::provisioner::Version;
use crate::provisioner::cfgmaker::JarType;

const REFRESH: Duration = Duration::from_millis(400);
const TOAST_TIME: Duration = Duration::from_secs(6);
const KEPT_LINES: usize = 3000;

pub enum Message {
    Snapshot(Box<Snapshot>),
    Log { lines: Vec<String>, next: u64 },
    Lost(String),
    Versions(JarType, Result<Vec<Version>, String>),
    /// A command finished, along with what it was.
    Done(Command, Result<(), String>),
}

/// What the connection needs to know about the screen.
#[derive(Default)]
struct Interest {
    diagnostics: bool,
    log_next: u64,
}

#[derive(Default)]
pub struct Console {
    pub lines: Vec<String>,
    pub input: String,
    /// How many lines the view is scrolled up from the end.
    pub scroll: usize,
    history: Vec<String>,
    recalled: Option<usize>,
}

/// Something on screen that reacts to a click.
#[derive(Clone, Debug)]
pub enum Target {
    Tab(Tab),
    Item(usize),
    /// A switch or button inside a row, which works without selecting the row first.
    Act(Act),
    Popup(usize),
}

pub struct App {
    pub quit: bool,
    pub tab: Tab,
    pub focus: [usize; Tab::ALL.len()],
    /// The first visible row of each tab's list.
    pub scroll: [usize; Tab::ALL.len()],
    pub snapshot: Snapshot,
    pub loaded: bool,
    pub lost: Option<String>,
    pub popups: Vec<Popup>,
    pub versions: Option<(JarType, Result<Vec<Version>, String>)>,
    pub console: Console,
    pub advanced_open: bool,
    pub toast: Option<(Tone, String, Instant)>,
    pub working: usize,
    pub targets: Vec<(Rect, Target)>,
    pub tick: usize,
    seen_activity: Option<u64>,
    /// Whose versions were asked for last, as an answer about another jar type can still be on its way.
    versions_wanted: Option<JarType>,
    commands: Sender<Command>,
    interest: Arc<Mutex<Interest>>,
    sender: Sender<Message>,
    messages: Receiver<Message>,
    #[cfg(test)]
    pub last_sent: Option<Command>,
}

impl App {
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
            console: Console::default(),
            advanced_open: false,
            toast: None,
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

    /// Keeps the screen up to date from now on.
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

    /// Asks the service for something, without making the screen wait for it.
    pub fn send(&mut self, command: Command) {
        self.working += 1;
        #[cfg(test)]
        self.last_sent.replace(command.clone());
        self.commands.send(command).ok();
    }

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

    pub fn receive_messages(&mut self) {
        self.tick += 1;
        self.interest.lock().unwrap_or_else(PoisonError::into_inner).diagnostics = self.tab == Tab::Diagnostics;
        while let Ok(message) = self.messages.try_recv() {
            self.on_message(message);
        }
        if self.toast.as_ref().is_some_and(|(_, _, shown)| shown.elapsed() > TOAST_TIME) {
            self.toast = None;
        }
    }

    pub fn on_message(&mut self, message: Message) {
        match message {
            Message::Snapshot(snapshot) => {
                let focused = self.focused();
                let shown = std::mem::replace(&mut self.snapshot, *snapshot);
                if self.working > 0 && shown.config.is_some() {
                    // Already shows what's still being sent, which this may not have yet
                    self.snapshot.config = shown.config;
                    self.snapshot.properties = shown.properties;
                }
                self.loaded = true;
                self.lost = None;
                self.notice_news();
                // What's focused can move when something above it appears or goes away
                if let Some(index) = focused.and_then(|act| tabs::items(self).iter().position(|item| *item == act)) {
                    self.focus[self.tab as usize] = index;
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
                // Someone reading older lines shouldn't have them move away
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
            Message::Done(command, result) => {
                self.working = self.working.saturating_sub(1);
                if let Err(error) = &result {
                    self.show(Tone::Bad, capitalized(error));
                }
                popup_step(self, |popup, app| popup.on_done(app, &command, &result));
            }
        }
    }

    /// Shows how jobs ended, whichever tab is open.
    fn notice_news(&mut self) {
        let Some(newest) = self.snapshot.activity.last().map(|entry| entry.number) else {
            self.seen_activity.get_or_insert(0);
            return;
        };
        // Nothing from before this login, and start over if the service did
        let seen = self.seen_activity.filter(|seen| *seen <= newest + 1).unwrap_or(newest + 1);
        let news = self.snapshot.activity.iter().rev().find(|entry| {
            entry.number >= seen && matches!(entry.tone, Tone::Good | Tone::Bad)
        });
        if let Some(entry) = news.cloned() {
            self.show(entry.tone, entry.text);
        }
        self.seen_activity = Some(newest + 1);
    }

    pub fn show(&mut self, tone: Tone, text: String) {
        self.toast = Some((tone, text, Instant::now()));
    }

    pub fn is_animating(&self) -> bool {
        matches!(self.snapshot.phase, Phase::Starting | Phase::Stopping)
            || self.snapshot.main_job.is_some()
            || self.snapshot.side_job.is_some()
            || !self.loaded
            || self.working > 0
            || !self.popups.is_empty()
    }

    fn clamp_focus(&mut self) {
        let last = tabs::items(self).len().saturating_sub(1);
        let focus = &mut self.focus[self.tab as usize];
        *focus = (*focus).min(last);
    }

    pub fn focused(&self) -> Option<Act> {
        tabs::items(self).get(self.focus[self.tab as usize]).cloned()
    }

    // ---- Input ----

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => self.quit = true,
                KeyCode::Char('u') if self.popups.is_empty() && self.tab == Tab::Console => self.console.input.clear(),
                _ => {}
            }
            return;
        }
        if !self.popups.is_empty() {
            return popup_step(self, |popup, app| popup.on_key(app, key.code));
        }
        match key.code {
            KeyCode::Tab => self.open_tab(self.tab.next(1)),
            KeyCode::BackTab => self.open_tab(self.tab.next(-1)),
            code if self.tab == Tab::Console => self.on_console_key(code),
            KeyCode::Char(digit @ '1'..='8') => self.open_tab(Tab::ALL[digit as usize - '1' as usize]),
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

    fn on_console_key(&mut self, key: KeyCode) {
        let console = &mut self.console;
        let recall = |console: &mut Console, index: Option<usize>| {
            console.recalled = index;
            console.input = index.and_then(|index| console.history.get(index)).cloned().unwrap_or_default();
        };
        match key {
            KeyCode::Char(character) if console.input.chars().count() < 500 => console.input.push(character),
            KeyCode::Backspace => {
                console.input.pop();
            }
            KeyCode::Esc => {
                console.input.clear();
                console.scroll = 0;
            }
            KeyCode::Up if !console.history.is_empty() => {
                let index = console.recalled.map_or(console.history.len() - 1, |index| index.saturating_sub(1));
                recall(console, Some(index));
            }
            KeyCode::Down => {
                let index = console.recalled.map(|index| index + 1).filter(|index| *index < console.history.len());
                recall(console, index);
            }
            KeyCode::PageUp => console.scroll = (console.scroll + 10).min(console.lines.len()),
            KeyCode::PageDown => console.scroll = console.scroll.saturating_sub(10),
            KeyCode::Home => console.scroll = console.lines.len(),
            KeyCode::End => console.scroll = 0,
            KeyCode::Enter if !console.input.trim().is_empty() => {
                let command = std::mem::take(&mut console.input);
                if console.history.last() != Some(&command) {
                    console.history.push(command.clone());
                }
                console.recalled = None;
                console.scroll = 0;
                self.send(Command::Console(command));
            }
            _ => {}
        }
    }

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

    fn open_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.clamp_focus();
    }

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

    /// Uses the focused item. The step tells which way to change it, zero means it was pressed.
    fn act(&mut self, step: isize) {
        if let Some(act) = self.focused() {
            tabs::act(self, act, step);
        }
    }
}

/// Sends commands one after the other, so quick changes arrive in the order they were made.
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
            // Show the outcome at once instead of at the next refresh
            if let Ok(Response::Snapshot(snapshot)) = client.request(&Request::Snapshot { diagnostics: false }) {
                sender.send(Message::Snapshot(snapshot)).ok();
            }
            if sender.send(Message::Done(command, result)).is_err() {
                return;
            }
        }
    });
}

/// Lets the topmost popup react, then keeps, closes or replaces it.
fn popup_step(app: &mut App, react: impl FnOnce(&mut Popup, &mut App) -> Step) {
    let Some(mut popup) = app.popups.pop() else { return };
    let depth = app.popups.len();
    match react(&mut popup, app) {
        // Anything it opened belongs on top of it
        Step::Stay => app.popups.insert(depth, popup),
        Step::Close => {}
    }
}

pub fn capitalized(text: &str) -> String {
    let mut characters = text.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}
