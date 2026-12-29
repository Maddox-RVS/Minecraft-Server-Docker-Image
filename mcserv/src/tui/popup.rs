//! Everything that opens on top of a tab.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier};

use super::app::{App, Target, capitalized};
use super::theme::*;
use super::widgets::*;
use crate::protocol::{Command, Review, UploadKind};
use crate::provisioner::Version;
use crate::provisioner::cfgmaker::JarType;
use crate::server::players::List;
use crate::worlds::archive::size_text;
use crate::worlds::{self, NewWorld, WorldKind};

/// Whether a popup is done.
pub enum Step {
    Stay,
    Close,
}

/// What an answer leads to.
#[derive(Clone)]
pub enum Choice {
    Send(Command),
    Open(Box<Popup>),
}

impl Choice {
    fn take(self, app: &mut App) -> Step {
        match self {
            Choice::Send(command) => app.send(command),
            Choice::Open(popup) => app.popups.push(*popup),
        }
        Step::Close
    }
}

#[derive(Clone)]
pub enum Popup {
    Menu(Menu),
    Confirm(Confirm),
    Input(Input),
    Versions(VersionPicker),
    NewWorld(NewWorldForm),
    Upload(UploadPopup),
}

// Which part of a popup a click landed on, above any row number
const NO: usize = 10_000;
const YES: usize = 10_001;
const SWITCH: usize = 10_002;

impl Popup {
    pub fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        match self {
            Popup::Menu(menu) => menu.on_key(app, key),
            Popup::Confirm(confirm) => confirm.on_key(app, key),
            Popup::Input(input) => input.on_key(app, key),
            Popup::Versions(picker) => picker.on_key(app, key),
            Popup::NewWorld(form) => form.on_key(app, key),
            Popup::Upload(upload) => upload.on_key(app, key),
        }
    }

    /// Whether there's something to type in. Elsewhere, pasted letters would count as answers.
    pub fn takes_text(&self) -> bool {
        match self {
            Popup::Menu(_) | Popup::Confirm(_) => false,
            Popup::Input(_) | Popup::Versions(_) => true,
            Popup::NewWorld(form) => form.focus < 2,
            Popup::Upload(upload) => upload.kind == UploadKind::World && upload.review.is_some() && !upload.leaving,
        }
    }

    pub fn on_scroll(&mut self, app: &mut App, key: KeyCode) -> Step {
        match self {
            Popup::Menu(_) | Popup::Versions(_) => self.on_key(app, key),
            _ => Step::Stay,
        }
    }

    pub fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match self {
            Popup::Menu(menu) => {
                menu.selected = index;
                menu.on_key(app, KeyCode::Enter)
            }
            Popup::Confirm(confirm) => confirm.answer(app, index == YES),
            Popup::Input(input) if index == YES => input.on_key(app, KeyCode::Enter),
            Popup::Input(_) => Step::Close,
            Popup::Versions(picker) if index == SWITCH => picker.on_key(app, KeyCode::Tab),
            Popup::Versions(picker) => {
                picker.selected = index;
                picker.on_key(app, KeyCode::Enter)
            }
            Popup::NewWorld(form) => form.on_click(app, index),
            Popup::Upload(upload) => upload.on_click(app, index),
        }
    }

    pub fn on_update(&mut self, app: &mut App) -> Step {
        match self {
            Popup::Upload(upload) => upload.on_update(app),
            _ => Step::Stay,
        }
    }

    pub fn on_versions(&mut self, app: &mut App) -> Step {
        if let Popup::Versions(picker) = self
            && picker.search.is_empty()
        {
            picker.select_current(app);
        }
        Step::Stay
    }

    pub fn on_done(&mut self, app: &mut App, command: &Command, result: &Result<(), String>) -> Step {
        match self {
            Popup::Input(input) if input.sent.as_ref() == Some(command) => {
                input.sent = None;
                finish(app, &mut input.error, result)
            }
            Popup::NewWorld(form) if form.waiting && matches!(command, Command::CreateWorld(_)) => {
                form.waiting = false;
                finish(app, &mut form.error, result)
            }
            Popup::Upload(upload) => upload.on_done(app, command, result),
            _ => Step::Stay,
        }
    }

    /// What the keys do, for the line at the bottom.
    pub fn keys(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Popup::Menu(_) => &[("▲ ▼", "move"), ("Enter", "choose"), ("Esc", "back")],
            Popup::Confirm(_) => &[("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "back")],
            Popup::Input(_) => &[("Type", "text"), ("Enter", "save"), ("Esc", "back")],
            Popup::Versions(_) => &[("Type", "search"), ("▲ ▼", "move"), ("Tab", "snapshots"), ("Enter", "choose"), ("Esc", "back")],
            Popup::NewWorld(_) => &[("▲ ▼", "move"), ("◀ ▶", "change"), ("Enter", "next"), ("Esc", "back")],
            Popup::Upload(upload) if upload.leaving => &[("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "back")],
            Popup::Upload(_) => &[("▲ ▼", "move"), ("Enter", "choose"), ("Esc", "back")],
        }
    }

    pub fn draw(&self, app: &mut App, buffer: &mut Buffer, area: Rect) {
        app.targets.clear();
        for position in buffer.area.positions() {
            let cell = &mut buffer[position];
            cell.fg = dimmed(cell.fg);
            cell.bg = dimmed(cell.bg);
            cell.modifier.remove(Modifier::BOLD);
        }
        let targets = match self {
            Popup::Menu(menu) => menu.draw(buffer, area),
            Popup::Confirm(confirm) => confirm.draw(buffer, area),
            Popup::Input(input) => input.draw(buffer, area),
            Popup::Versions(picker) => picker.draw(app, buffer, area),
            Popup::NewWorld(form) => form.draw(app, buffer, area),
            Popup::Upload(upload) => upload.draw(app, buffer, area),
        };
        app.targets.extend(targets.into_iter().map(|(area, index)| (area, Target::Popup(index))));
    }
}

/// Errors are shown in the popup itself, so nothing has to be typed again.
fn finish(app: &mut App, shown: &mut Option<String>, result: &Result<(), String>) -> Step {
    match result {
        Ok(()) => Step::Close,
        Err(error) => {
            app.toast = None;
            *shown = Some(capitalized(error));
            Step::Stay
        }
    }
}

fn dimmed(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => Color::Rgb(r / 5 * 2, g / 5 * 2, b / 5 * 2),
        other => other,
    }
}

type Targets = Vec<(Rect, usize)>;

fn window(buffer: &mut Buffer, area: Rect, width: u16, height: u16, title: &str) -> Rect {
    panel(buffer, area.centered(Constraint::Length(width), Constraint::Length(height)), title)
}

fn buttons(buffer: &mut Buffer, inner: Rect, no: &str, yes: &str, surface: Surface, yes_focused: Option<bool>) -> Targets {
    let row = Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 3);
    let [no_area, yes_area] = Layout::horizontal([Constraint::Fill(1); 2]).spacing(2).areas(row);
    button(buffer, no_area, no, STONE_SURFACE, yes_focused == Some(false));
    button(buffer, yes_area, yes, surface, yes_focused == Some(true));
    vec![(no_area, NO), (yes_area, YES)]
}

fn paragraph(buffer: &mut Buffer, inner: Rect, y: u16, value: &str, color: Color) -> u16 {
    let lines = wrap(value, inner.width.into());
    for (row, line) in lines.iter().enumerate() {
        text(buffer, inner.x, y + row as u16, inner.width, line, color, false);
    }
    y + lines.len() as u16
}

/// A box to type in. Long text scrolls, so the end is always visible.
fn field(buffer: &mut Buffer, area: Rect, value: &str, focused: bool) {
    fill(buffer, area, PANEL_DARK);
    let room = usize::from(area.width).saturating_sub(3);
    let hidden = value.chars().count().saturating_sub(room);
    let mut shown: String = value.chars().skip(hidden).collect();
    if focused {
        shown.push('█');
    }
    text(buffer, area.x + 1, area.y, area.width.saturating_sub(1), &shown, if focused { TEXT } else { MUTED }, false);
}

fn row(buffer: &mut Buffer, line: Rect, focused: bool) {
    if focused {
        fill(buffer, line, ROW_SELECTED);
        text(buffer, line.x, line.y, 1, "▌", GRASS_LIGHT, false);
    }
}

// ---- Menu ----

#[derive(Clone)]
pub struct Entry {
    label: String,
    danger: bool,
    choice: Option<Choice>,
}

impl Entry {
    pub fn new(label: &str, choice: Choice) -> Self {
        Self { label: label.into(), danger: false, choice: Some(choice) }
    }

    pub fn danger(label: &str, choice: Choice) -> Self {
        Self { danger: true, ..Self::new(label, choice) }
    }

    pub fn disabled(label: &str) -> Self {
        Self { label: label.into(), danger: false, choice: None }
    }
}

#[derive(Clone)]
pub struct Menu {
    pub title: String,
    pub lines: Vec<String>,
    pub entries: Vec<Entry>,
    pub selected: usize,
}

impl Menu {
    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        let count = self.entries.len().max(1);
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.selected = (self.selected + count - 1) % count,
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.selected = (self.selected + 1) % count,
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(choice) = self.entries.get(self.selected).and_then(|entry| entry.choice.clone()) {
                    return choice.take(app);
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => return Step::Close,
            _ => {}
        }
        Step::Stay
    }

    fn draw(&self, buffer: &mut Buffer, area: Rect) -> Targets {
        let notes: Vec<String> = self.lines.iter().flat_map(|line| wrap(line, 42)).collect();
        let gap = u16::from(!notes.is_empty());
        let height = (notes.len() + self.entries.len()) as u16 + gap + 4;
        let inner = window(buffer, area, 48, height, &self.title);
        for (index, line) in notes.iter().enumerate() {
            text(buffer, inner.x, inner.y + 1 + index as u16, inner.width, line, MUTED, false);
        }
        let first = inner.y + 1 + notes.len() as u16 + gap;
        let mut targets = vec![];
        for (index, entry) in self.entries.iter().enumerate() {
            let line = Rect::new(inner.x - 2, first + index as u16, inner.width + 4, 1);
            let focused = index == self.selected;
            row(buffer, line, focused);
            let color = match entry {
                Entry { choice: None, .. } => FAINT,
                Entry { danger: true, .. } => BAD,
                _ if focused => TEXT,
                _ => MUTED,
            };
            text(buffer, line.x + 2, line.y, line.width - 3, &entry.label, color, focused);
            targets.push((line, index));
        }
        targets
    }
}

// ---- Confirm ----

#[derive(Clone)]
pub struct Confirm {
    title: String,
    text: String,
    yes: String,
    yes_focused: bool,
    choice: Choice,
}

impl Confirm {
    /// Starts on "Cancel", as these are the things worth a second look.
    pub fn new(title: &str, text: impl Into<String>, yes: &str, choice: Choice) -> Self {
        Self { title: title.into(), text: text.into(), yes: yes.into(), yes_focused: false, choice }
    }

    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        match key {
            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('h' | 'l') => {
                self.yes_focused = !self.yes_focused;
                Step::Stay
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.answer(app, self.yes_focused),
            KeyCode::Char('y') => self.answer(app, true),
            KeyCode::Char('n' | 'q') | KeyCode::Esc => Step::Close,
            _ => Step::Stay,
        }
    }

    fn answer(&self, app: &mut App, yes: bool) -> Step {
        if yes { self.choice.clone().take(app) } else { Step::Close }
    }

    fn draw(&self, buffer: &mut Buffer, area: Rect) -> Targets {
        let lines = wrap(&self.text, 48);
        let inner = window(buffer, area, 54, lines.len() as u16 + 7, &self.title);
        for (index, line) in lines.iter().enumerate() {
            text_centered(buffer, inner, inner.y + 1 + index as u16, line, TEXT, false);
        }
        buttons(buffer, inner, "Cancel", &self.yes, RED_SURFACE, Some(self.yes_focused))
    }
}

// ---- Text input ----

#[derive(Clone)]
pub enum InputKind {
    AddPlayer,
    RenameWorld(String),
    BackupKeep,
    Property(String),
}

#[derive(Clone)]
pub struct Input {
    title: String,
    hint: String,
    value: String,
    kind: InputKind,
    error: Option<String>,
    sent: Option<Command>,
}

impl Input {
    pub fn popup(title: &str, hint: &str, value: &str, kind: InputKind) -> Popup {
        let (title, hint, value) = (title.into(), hint.into(), value.into());
        Popup::Input(Self { title, hint, value, kind, error: None, sent: None })
    }

    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        match key {
            KeyCode::Esc => return Step::Close,
            _ if self.sent.is_some() => {}
            KeyCode::Char(character) => {
                self.value.push(character);
                self.error = None;
            }
            KeyCode::Backspace => {
                self.value.pop();
                self.error = None;
            }
            KeyCode::Enter => match self.command(app) {
                Ok(command) => {
                    self.sent = Some(command.clone());
                    app.send(command);
                }
                Err(error) => self.error = Some(error),
            },
            _ => {}
        }
        Step::Stay
    }

    fn command(&self, app: &App) -> Result<Command, String> {
        let value = self.value.trim();
        Ok(match &self.kind {
            // Being let in is the usual reason to add someone, the rest is one click away in the list
            InputKind::AddPlayer => {
                if !crate::server::players::is_valid_name(value) {
                    return Err("Names have up to 16 letters, numbers and underscores".into());
                }
                Command::SetPlayer { name: value.into(), list: List::Whitelist, listed: true }
            }
            InputKind::RenameWorld(from) => {
                worlds::check_name(value).map_err(|error| capitalized(&error.to_string()))?;
                Command::RenameWorld { from: from.clone(), to: value.into() }
            }
            InputKind::BackupKeep => {
                let keep = value.parse().ok().filter(|keep| (1..=100).contains(keep)).ok_or("Enter a number from 1 to 100")?;
                let every = app.snapshot.config.as_ref().map_or(0, |config| config.backups.every);
                Command::SetBackups { every, keep }
            }
            InputKind::Property(key) => Command::SetProperty { key: key.clone(), value: self.value.clone() },
        })
    }

    fn draw(&self, buffer: &mut Buffer, area: Rect) -> Targets {
        let note = match (&self.error, &self.sent) {
            (Some(error), _) => (error.as_str(), BAD),
            (_, Some(_)) => ("One moment...", GOLD),
            _ => (self.hint.as_str(), FAINT),
        };
        let lines = wrap(note.0, 48).len().max(1) as u16;
        let inner = window(buffer, area, 54, 9 + lines, &self.title);
        field(buffer, Rect::new(inner.x, inner.y + 1, inner.width, 1), &self.value, true);
        paragraph(buffer, inner, inner.y + 3, note.0, note.1);
        buttons(buffer, inner, "Cancel", "Save", GREEN_SURFACE, None)
    }
}

// ---- Version picker ----

#[derive(Clone)]
pub struct VersionPicker {
    jar_type: JarType,
    search: String,
    snapshots: bool,
    selected: usize,
}

impl VersionPicker {
    pub fn new(app: &App) -> Self {
        let config = app.snapshot.config.as_ref();
        let jar_type = config.map(|config| config.server.jar_type).unwrap_or_default();
        let snapshots = config.is_some_and(|config| config.snapshots.get(jar_type));
        let mut picker = Self { jar_type, search: String::new(), snapshots, selected: 0 };
        picker.select_current(app);
        picker
    }

    fn current(app: &App) -> Option<&str> {
        app.snapshot.config.as_ref().map(|config| config.server.version.as_str())
    }

    fn select_current(&mut self, app: &App) {
        let current = Self::current(app);
        self.selected = self.matching(app).iter().position(|version| Some(version.id.as_str()) == current).unwrap_or(0);
    }

    /// The versions that fit the search and the switch, newest first.
    fn matching<'a>(&self, app: &'a App) -> Vec<&'a Version> {
        let versions = match &app.versions {
            Some((jar_type, Ok(versions))) if *jar_type == self.jar_type => versions,
            _ => return vec![],
        };
        let search = self.search.to_lowercase();
        // The one in use is always there, or the list would open on another one
        let current = Self::current(app);
        versions
            .iter()
            .filter(|version| self.snapshots || !version.preview || Some(version.id.as_str()) == current)
            .filter(|version| version.id.to_lowercase().contains(&search))
            .collect()
    }

    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        let last = self.matching(app).len().saturating_sub(1);
        match key {
            KeyCode::Esc => return Step::Close,
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(10),
            KeyCode::PageDown => self.selected = (self.selected + 10).min(last),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = last,
            KeyCode::Tab => {
                self.snapshots = !self.snapshots;
                self.select_current(app);
                app.send(Command::ShowSnapshots { jar_type: self.jar_type, shown: self.snapshots });
            }
            KeyCode::Backspace => {
                self.search.pop();
                self.selected = 0;
            }
            KeyCode::Char(character) => {
                self.search.push(character);
                self.selected = 0;
            }
            KeyCode::Enter => {
                if let Some(version) = self.matching(app).get(self.selected).map(|version| version.id.clone()) {
                    if let Some(config) = &mut app.snapshot.config {
                        config.server.version = version.clone();
                    }
                    app.send(Command::SetVersion(version));
                    return Step::Close;
                }
            }
            _ => {}
        }
        Step::Stay
    }

    fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let inner = window(buffer, area, 50, area.height.min(24), &format!("{} version", self.jar_type));
        let switch = Rect::new(inner.x, inner.y, inner.width, 1);
        text(buffer, switch.x, switch.y, 20, "Show snapshots", MUTED, false);
        toggle(buffer, switch.x + 16, switch.y, self.snapshots);
        text_right(buffer, switch.right(), switch.y, "Tab", FAINT, false);
        let mut targets = vec![(switch, SWITCH)];

        let search = Rect::new(inner.x, inner.y + 2, inner.width, 1);
        field(buffer, search, &self.search, true);
        if self.search.is_empty() {
            text(buffer, search.x + 3, search.y, search.width, "Search", FAINT, false);
        }

        let list = Rect::new(inner.x, inner.y + 4, inner.width, inner.height.saturating_sub(4));
        let middle = list.y + list.height / 2;
        match &app.versions {
            Some((_, Err(error))) => {
                let lines = wrap(&capitalized(error), list.width.into());
                for (row, line) in lines.iter().take(list.height.into()).enumerate() {
                    text_centered(buffer, list, list.y + row as u16, line, BAD, false);
                }
                return targets;
            }
            Some((jar_type, Ok(_))) if *jar_type == self.jar_type => {}
            _ => {
                text_centered(buffer, list, middle, &format!("{} Loading versions", spinner(app.tick)), GOLD, false);
                return targets;
            }
        }
        let versions = self.matching(app);
        if versions.is_empty() {
            text_centered(buffer, list, middle, "No matching versions", MUTED, false);
            return targets;
        }
        let height = usize::from(list.height).max(1);
        let first = self.selected.saturating_sub(height / 2).min(versions.len().saturating_sub(height));
        for (row, (index, version)) in versions.iter().enumerate().skip(first).take(height).enumerate() {
            let line = Rect::new(list.x, list.y + row as u16, list.width - 1, 1);
            let focused = index == self.selected;
            if focused {
                fill(buffer, line, GRASS_DARK);
            }
            let is_current = Some(version.id.as_str()) == Self::current(app);
            let color = if focused { TEXT } else if is_current { DIAMOND } else { MUTED };
            text(buffer, line.x + 1, line.y, 24, &version.id, color, focused || is_current);
            let note = if is_current { "selected" } else { &version.note };
            text_right(buffer, line.right() - 1, line.y, note, if focused { TEXT } else { FAINT }, false);
            targets.push((line, index));
        }
        scrollbar(buffer, list, first, versions.len());
        targets
    }
}

// ---- New world ----

#[derive(Clone)]
pub struct NewWorldForm {
    world: NewWorld,
    kinds: Vec<WorldKind>,
    focus: usize,
    error: Option<String>,
    waiting: bool,
}

const FORM_ROWS: usize = 5;

impl NewWorldForm {
    pub fn new(app: &App) -> Self {
        let kinds = WorldKind::available(&app.snapshot.released);
        Self { world: NewWorld::named(""), kinds, focus: 0, error: None, waiting: false }
    }

    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        if key == KeyCode::Esc {
            return Step::Close;
        }
        if self.waiting {
            return Step::Stay;
        }
        let typed = match self.focus {
            0 => Some(&mut self.world.name),
            1 => Some(&mut self.world.seed),
            _ => None,
        };
        match (key, typed) {
            (KeyCode::Up | KeyCode::BackTab, _) => self.focus = (self.focus + FORM_ROWS) % (FORM_ROWS + 1),
            (KeyCode::Down | KeyCode::Tab, _) => self.focus = (self.focus + 1) % (FORM_ROWS + 1),
            (KeyCode::Char(character), Some(value)) if value.chars().count() < 100 => {
                value.push(character);
                self.error = None;
            }
            (KeyCode::Backspace, Some(value)) => {
                value.pop();
                self.error = None;
            }
            (KeyCode::Enter, _) if self.focus == FORM_ROWS => return self.create(app),
            (KeyCode::Enter, Some(_)) => self.focus += 1,
            (KeyCode::Left, None) => self.change(-1),
            (KeyCode::Right | KeyCode::Enter | KeyCode::Char(' '), None) => self.change(1),
            _ => {}
        }
        Step::Stay
    }

    fn change(&mut self, step: isize) {
        match self.focus {
            2 => {
                let index = self.kinds.iter().position(|kind| *kind == self.world.kind).unwrap_or(0) as isize;
                self.world.kind = self.kinds[(index + step).rem_euclid(self.kinds.len() as isize) as usize];
            }
            3 => self.world.structures = !self.world.structures,
            4 => self.world.hardcore = !self.world.hardcore,
            _ => {}
        }
    }

    fn create(&mut self, app: &mut App) -> Step {
        self.world.name = self.world.name.trim().into();
        self.world.seed = self.world.seed.trim().into();
        match worlds::check_name(&self.world.name) {
            Ok(()) => {
                self.waiting = true;
                app.send(Command::CreateWorld(self.world.clone()));
            }
            Err(error) => {
                self.error = Some(capitalized(&error.to_string()));
                self.focus = 0;
            }
        }
        Step::Stay
    }

    fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match index {
            NO => return Step::Close,
            YES => return self.create(app),
            _ => {
                self.focus = index;
                self.change(1);
            }
        }
        Step::Stay
    }

    fn draw(&self, _app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let note = self.error.as_deref().unwrap_or("It's generated the first time you start the server with it.");
        let inner = window(buffer, area, 58, 14 + wrap(note, 52).len() as u16, "Create world");
        let mut targets = vec![];
        for (index, label) in ["Name", "Seed", "World type", "Structures", "Hardcore"].iter().enumerate() {
            let line = Rect::new(inner.x - 2, inner.y + 1 + index as u16, inner.width + 4, 1);
            let focused = index == self.focus;
            row(buffer, line, focused);
            text(buffer, line.x + 2, line.y, 14, label, if focused { TEXT } else { MUTED }, focused);
            let x = line.x + 16;
            let box_area = Rect::new(x, line.y, line.right().saturating_sub(x + 2), 1);
            match index {
                0 => field(buffer, box_area, &self.world.name, focused),
                1 => {
                    field(buffer, box_area, &self.world.seed, focused);
                    if self.world.seed.is_empty() {
                        text(buffer, box_area.x + 3, line.y, 20, "Random", FAINT, false);
                    }
                }
                2 => chooser(buffer, x, line.y, self.world.kind.label(), focused),
                3 => toggle(buffer, x, line.y, self.world.structures),
                _ => toggle(buffer, x, line.y, self.world.hardcore),
            }
            targets.push((line, index));
        }
        paragraph(buffer, inner, inner.y + 7, note, if self.error.is_some() { BAD } else { FAINT });
        let focus = (self.focus == FORM_ROWS).then_some(true);
        targets.extend(buttons(buffer, inner, "Cancel", "Create", GREEN_SURFACE, focus));
        targets
    }
}

// ---- Upload ----

/// Waits for a file to arrive over SFTP, then shows what it is before anything is imported.
#[derive(Clone)]
pub struct UploadPopup {
    kind: UploadKind,
    selected: usize,
    /// The upload being checked or reviewed.
    current: Option<String>,
    /// The check was accepted, so its outcome will show up in a snapshot.
    checking: bool,
    /// How many snapshots in a row knew nothing about it. The first ones can still be older.
    missing: usize,
    review: Option<Review>,
    name: String,
    error: Option<String>,
    importing: bool,
    /// Asking whether to keep the file, which is what's chosen at first.
    leaving: bool,
    delete_focused: bool,
}

impl UploadPopup {
    pub fn new(kind: UploadKind) -> Self {
        Self {
            kind,
            selected: 0,
            current: None,
            checking: false,
            missing: 0,
            review: None,
            name: String::new(),
            error: None,
            importing: false,
            leaving: false,
            delete_focused: false,
        }
    }

    fn on_update(&mut self, app: &mut App) -> Step {
        self.selected = self.selected.min(app.snapshot.uploads.len().saturating_sub(1));
        if self.checking && self.review.is_none() {
            let review = app.snapshot.review.as_ref().filter(|review| Some(&review.upload) == self.current.as_ref());
            match review {
                Some(review) => {
                    self.name = review.name.clone();
                    self.review = Some(review.clone());
                }
                // The check ended without an outcome, for example because the container restarted
                None if app.snapshot.side_job.is_none() => {
                    self.missing += 1;
                    if self.missing > 3 {
                        self.reset();
                    }
                }
                None => self.missing = 0,
            }
        }
        Step::Stay
    }

    fn reset(&mut self) {
        *self = Self::new(self.kind);
    }

    fn on_done(&mut self, app: &mut App, command: &Command, result: &Result<(), String>) -> Step {
        match (command, result) {
            (Command::CheckUpload { .. }, Ok(())) if self.current.is_some() => {
                self.checking = true;
                self.on_update(app)
            }
            (Command::CheckUpload { .. }, Err(_)) => {
                self.reset();
                Step::Stay
            }
            (Command::Import(_), _) if self.importing => {
                self.importing = false;
                finish(app, &mut self.error, result)
            }
            _ => Step::Stay,
        }
    }

    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        let Some(review) = &self.review else {
            return self.on_waiting_key(app, key);
        };
        if review.error.is_some() {
            if matches!(key, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ' | 'q')) {
                app.send(Command::DeleteUpload(review.upload.clone()));
                self.reset();
            }
            return Step::Stay;
        }
        if self.importing {
            return Step::Stay;
        }
        if self.leaving {
            match key {
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => self.delete_focused = !self.delete_focused,
                KeyCode::Enter | KeyCode::Char(' ') => return self.leave(app, !self.delete_focused),
                KeyCode::Esc => self.leaving = false,
                _ => {}
            }
            return Step::Stay;
        }
        match key {
            KeyCode::Esc => (self.leaving, self.delete_focused) = (true, false),
            KeyCode::Enter => {
                let name = self.name.trim().to_string();
                if self.kind == UploadKind::World
                    && let Err(error) = worlds::check_name(&name)
                {
                    self.error = Some(capitalized(&error.to_string()));
                    return Step::Stay;
                }
                self.importing = true;
                self.error = None;
                app.send(Command::Import(name));
            }
            KeyCode::Char(character) if self.kind == UploadKind::World => {
                self.name.push(character);
                self.error = None;
            }
            KeyCode::Backspace if self.kind == UploadKind::World => {
                self.name.pop();
                self.error = None;
            }
            _ => {}
        }
        Step::Stay
    }

    fn on_waiting_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        let count = app.snapshot.uploads.len().max(1);
        match key {
            // A check that's still going on finishes by itself, and is cleaned up with the next one
            KeyCode::Esc | KeyCode::Char('q') => return Step::Close,
            _ if self.current.is_some() => {}
            KeyCode::Up => self.selected = (self.selected + count - 1) % count,
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1) % count,
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(upload) = app.snapshot.uploads.get(self.selected).filter(|upload| upload.complete) {
                    let name = upload.name.clone();
                    self.current = Some(name.clone());
                    app.send(Command::CheckUpload { kind: self.kind, name });
                }
            }
            KeyCode::Delete => {
                if let Some(name) = app.snapshot.uploads.get(self.selected).map(|upload| upload.name.clone()) {
                    let text = format!("Delete {} from the upload folder?", printable(&name));
                    let choice = Choice::Send(Command::DeleteUpload(name));
                    app.popups.push(Popup::Confirm(Confirm::new("Delete upload", text, "Delete", choice)));
                }
            }
            _ => {}
        }
        Step::Stay
    }

    fn leave(&mut self, app: &mut App, keep: bool) -> Step {
        match &self.review {
            Some(review) if !keep => app.send(Command::DeleteUpload(review.upload.clone())),
            _ => app.send(Command::CancelImport),
        }
        Step::Close
    }

    fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match (index, self.leaving) {
            (NO, true) => self.leave(app, true),
            (YES, true) => self.leave(app, false),
            (NO, false) => self.on_key(app, KeyCode::Esc),
            (YES, false) => self.on_key(app, KeyCode::Enter),
            _ if self.review.is_none() => {
                self.selected = index;
                self.on_key(app, KeyCode::Enter)
            }
            _ => Step::Stay,
        }
    }

    fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let title = match self.kind {
            UploadKind::World => "Upload a world",
            UploadKind::Addon if app.snapshot.config.as_ref().is_some_and(|config| config.server.jar_type == JarType::Fabric) => "Upload a mod",
            UploadKind::Addon => "Upload a plugin",
        };
        match &self.review {
            None => self.draw_waiting(app, buffer, area, title),
            Some(review) => self.draw_review(app, buffer, area, title, review),
        }
    }

    fn draw_waiting(&self, app: &App, buffer: &mut Buffer, area: Rect, title: &str) -> Targets {
        const ROWS: usize = 5;
        let what = match self.kind {
            UploadKind::World => "Put a .zip or world folder in the upload folder. Connect with a file manager or SFTP app, using the same key as for SSH:",
            UploadKind::Addon => "Put the .jar file in the upload folder. Connect with a file manager or SFTP app, using the same key as for SSH:",
        };
        let inner = window(buffer, area, 62, 18, title);
        let y = paragraph(buffer, inner, inner.y + 1, what, MUTED);
        text(buffer, inner.x + 2, y + 1, inner.width, &sftp_address(app), DIAMOND, true);
        text(buffer, inner.x + 2, y + 2, inner.width, "On another computer, use the server's address", FAINT, false);
        let first_row = y + 4;
        let uploads = &app.snapshot.uploads;
        if uploads.is_empty() {
            text(buffer, inner.x, first_row, inner.width, &format!("{} Waiting for a file", spinner(app.tick)), GOLD, false);
        }
        let mut targets = vec![];
        let first = self.selected.saturating_sub(ROWS - 1);
        for (index, upload) in uploads.iter().enumerate().skip(first).take(ROWS) {
            let line = Rect::new(inner.x - 2, first_row + (index - first) as u16, inner.width + 4, 1);
            let focused = index == self.selected;
            row(buffer, line, focused);
            let (state, color) = match () {
                _ if self.current.as_ref() == Some(&upload.name) => {
                    let percent = app.snapshot.side_job.as_ref().and_then(|job| job.progress);
                    let percent = percent.map(|progress| format!(" {:.0}%", progress * 100.0)).unwrap_or_default();
                    (format!("{} Checking{percent}", spinner(app.tick)), GOLD)
                }
                _ if upload.complete => ("Enter to import".into(), GOOD),
                _ => (format!("{} Uploading", spinner(app.tick)), GOLD),
            };
            let details = format!("{}  {state}", size_text(upload.size));
            let room = line.width.saturating_sub(details.chars().count() as u16 + 5);
            text(buffer, line.x + 2, line.y, room, &printable(&upload.name), if focused { TEXT } else { MUTED }, focused);
            text_right(buffer, line.right() - 2, line.y, &details, color, false);
            targets.push((line, index));
        }
        text(buffer, inner.x, inner.bottom() - 1, inner.width, "Del removes a file, Esc closes this", FAINT, false);
        targets
    }

    fn draw_review(&self, app: &App, buffer: &mut Buffer, area: Rect, title: &str, review: &Review) -> Targets {
        if let Some(error) = &review.error {
            let text_lines = wrap(&capitalized(error), 52);
            let inner = window(buffer, area, 58, text_lines.len() as u16 + 9, "Can't be imported");
            text(buffer, inner.x, inner.y + 1, inner.width, &printable(&review.upload), MUTED, false);
            let y = paragraph(buffer, inner, inner.y + 3, &capitalized(error), BAD);
            text(buffer, inner.x, y, inner.width, "The upload is deleted when you close this.", FAINT, false);
            let ok = Rect::new(inner.x, inner.bottom() - 3, inner.width, 3);
            button(buffer, ok, "Close", STONE_SURFACE, true);
            return vec![(ok, YES)];
        }
        if self.leaving {
            let inner = window(buffer, area, 54, 8, "Not importing");
            text_centered(buffer, inner, inner.y + 1, "Keep the file in the upload folder?", TEXT, false);
            return buttons(buffer, inner, "Keep", "Delete", RED_SURFACE, Some(self.delete_focused));
        }
        let notes: Vec<String> = review.notes.iter().flat_map(|note| wrap(&format!("• {note}"), 52)).collect();
        let error = self.error.as_deref().map(|error| wrap(error, 52)).unwrap_or_default();
        let inner = window(buffer, area, 58, (notes.len() + error.len()) as u16 + 9, title);
        if self.kind == UploadKind::World {
            text(buffer, inner.x, inner.y + 1, 6, "Name", MUTED, false);
            field(buffer, Rect::new(inner.x + 6, inner.y + 1, inner.width - 6, 1), &self.name, !self.importing);
        } else {
            text(buffer, inner.x, inner.y + 1, inner.width, &printable(&review.name), DIAMOND, true);
        }
        for (index, note) in notes.iter().enumerate() {
            text(buffer, inner.x, inner.y + 3 + index as u16, inner.width, note, MUTED, false);
        }
        for (index, line) in error.iter().enumerate() {
            text(buffer, inner.x, inner.y + 3 + (notes.len() + index) as u16, inner.width, line, BAD, false);
        }
        let label = if self.importing { format!("{} Importing", spinner(app.tick)) } else { "Import".into() };
        buttons(buffer, inner, "Cancel", &label, GREEN_SURFACE, Some(true))
    }
}

/// How to reach the file transfer login.
pub fn sftp_address(app: &App) -> String {
    format!("sftp://files@localhost:{}", app.snapshot.ssh_port)
}

/// File names can contain anything, including characters that would mess up the screen.
pub fn printable(name: &str) -> String {
    name.chars().map(|character| if character.is_control() { '?' } else { character }).collect()
}
