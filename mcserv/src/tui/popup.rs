//! The windows that open on top of a tab.

use std::cell::Cell;

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier};

use super::app::{App, Target, capitalized};
use super::browser::Browser;
use super::packs::{self, PacksPopup};
use super::field::TextField;
use super::theme::*;
use super::time_picker::TimePicker;
use super::widgets::*;
use crate::protocol::{Command, Phase, Review, Tone, UploadKind};
use crate::provisioner::Version;
use crate::provisioner::cfgmaker::JarType;
use crate::server::icon;
use crate::server::pack;
use crate::server::players::List;
use crate::worlds::archive::size_text;
use crate::worlds::{self, NewWorld, WorldKind};

/// Whether a popup stays open after it handled something.
pub enum Step {
    /// The popup stays open.
    Stay,
    /// The popup closes.
    Close,
}

/// What happens after a choice.
#[derive(Clone)]
pub enum Choice {
    /// Sends a command to the service.
    Send(Command),
    /// Opens another popup.
    Open(Box<Popup>),
}

impl Choice {
    /// Carries out the choice and closes the popup it was made in.
    fn take(self, app: &mut App) -> Step {
        match self {
            Choice::Send(command) => app.send(command),
            Choice::Open(popup) => app.popups.push(*popup),
        }
        Step::Close
    }
}

/// A window on top of the open tab.
#[derive(Clone)]
pub enum Popup {
    /// A list of choices.
    Menu(Menu),
    /// A question with two answers.
    Confirm(Confirm),
    /// A single line of text to enter.
    Input(Input),
    /// The picker for a time of day.
    Time(TimePicker),
    /// The version picker.
    Versions(VersionPicker),
    /// The form for a new world.
    NewWorld(NewWorldForm),
    /// The import of an upload.
    Upload(UploadPopup),
    /// The search for plugins or mods.
    Browse(Browser),
    /// The data packs of a world.
    Packs(PacksPopup),
}

// The numbers of parts that are not rows, which are higher than the number of any row

/// The button that cancels.
pub const NO: usize = 10_000;
/// The button that goes ahead.
pub const YES: usize = 10_001;
/// The switch in the version picker.
const SWITCH: usize = 10_002;
/// The text field.
pub const FIELD: usize = 10_003;
/// The part number of the line that imports every upload.
const ALL: usize = 10_004;

/// The focused part of a popup with buttons.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The text field.
    Field,
    /// The button that goes ahead.
    Yes,
    /// The button that cancels.
    No,
}

impl Focus {
    /// Moves the focus with an arrow key or Tab. Other keys leave it where it is.
    ///
    /// Left and right only move between the buttons, as the field uses them for its cursor.
    pub fn moved(self, key: KeyCode, has_field: bool) -> Self {
        let next = match (self, key) {
            (Focus::Field, KeyCode::Down | KeyCode::Up | KeyCode::Tab) => Focus::Yes,
            (Focus::Field, KeyCode::BackTab) => Focus::No,
            (Focus::Yes, KeyCode::Left | KeyCode::Right | KeyCode::Tab) => Focus::No,
            (Focus::No, KeyCode::Left | KeyCode::Right | KeyCode::BackTab) => Focus::Yes,
            (Focus::Yes | Focus::No, KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab) => Focus::Field,
            _ => return self,
        };
        match (next, self) {
            (Focus::Field, Focus::Yes) if !has_field => Focus::No,
            (Focus::Field, _) if !has_field => Focus::Yes,
            _ => next,
        }
    }

    /// Returns which button is focused, as [`buttons`] expects it.
    pub fn button(self) -> Option<bool> {
        match self {
            Focus::Field => None,
            Focus::Yes => Some(true),
            Focus::No => Some(false),
        }
    }
}

impl Popup {
    /// Handles a key press.
    pub fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        match self {
            Popup::Menu(menu) => menu.on_key(app, key),
            Popup::Confirm(confirm) => confirm.on_key(app, key),
            Popup::Input(input) => input.on_key(app, key),
            Popup::Time(picker) => picker.on_key(app, key),
            Popup::Versions(picker) => picker.on_key(app, key),
            Popup::NewWorld(form) => form.on_key(app, key),
            Popup::Upload(upload) => upload.on_key(app, key),
            Popup::Browse(browser) => browser.on_key(app, key),
            Popup::Packs(packs) => packs.on_key(app, key),
        }
    }

    /// Returns whether the focused part accepts text.
    pub fn takes_text(&self) -> bool {
        match self {
            Popup::Menu(_) | Popup::Confirm(_) | Popup::Time(_) | Popup::Packs(_) => false,
            Popup::Input(input) => input.focus == Focus::Field,
            Popup::Versions(_) => true,
            Popup::Browse(browser) => browser.takes_text(),
            Popup::NewWorld(form) => form.focus < 2,
            Popup::Upload(upload) => {
                upload.has_field() && upload.review.is_some() && !upload.leaving && upload.focus == Focus::Field
            }
        }
    }

    /// Handles a turn of the mouse wheel, given as an arrow key.
    pub fn on_scroll(&mut self, app: &mut App, key: KeyCode) -> Step {
        match self {
            Popup::Menu(_) | Popup::Versions(_) | Popup::Packs(_) => self.on_key(app, key),
            Popup::Time(picker) => picker.on_scroll(app, key),
            Popup::Browse(browser) => browser.on_scroll(app, key),
            Popup::Upload(upload) if upload.scrolls() => upload.on_key(app, key),
            _ => Step::Stay,
        }
    }

    /// Handles a click on the part with this number.
    pub fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match self {
            Popup::Menu(menu) => {
                menu.selected = index;
                menu.on_key(app, KeyCode::Enter)
            }
            Popup::Confirm(confirm) => confirm.answer(app, index == YES),
            Popup::Input(input) => match index {
                YES => input.save(app),
                NO => Step::Close,
                _ => {
                    input.focus = Focus::Field;
                    Step::Stay
                }
            },
            Popup::Time(picker) => picker.on_click(app, index),
            Popup::Versions(picker) if index == SWITCH => picker.on_key(app, KeyCode::Tab),
            Popup::Versions(picker) => {
                picker.selected = index;
                picker.on_key(app, KeyCode::Enter)
            }
            Popup::NewWorld(form) => form.on_click(app, index),
            Popup::Upload(upload) => upload.on_click(app, index),
            Popup::Browse(browser) => browser.on_click(app, index),
            Popup::Packs(packs) => packs.on_click(app, index),
        }
    }

    /// Handles a new snapshot.
    pub fn on_update(&mut self, app: &mut App) -> Step {
        match self {
            Popup::Upload(upload) => upload.on_update(app),
            _ => Step::Stay,
        }
    }

    /// Handles the passing of time.
    pub fn on_tick(&mut self, app: &App) -> Step {
        match self {
            Popup::Browse(browser) => browser.on_tick(app),
            Popup::Packs(packs) => packs.on_tick(app),
            _ => {}
        }
        Step::Stay
    }

    /// Handles the arrival of a version list.
    pub fn on_versions(&mut self, app: &mut App) -> Step {
        if let Popup::Versions(picker) = self
            && picker.search.is_empty()
        {
            picker.select_current(app);
        }
        Step::Stay
    }

    /// Handles the outcome of a command.
    pub fn on_done(&mut self, app: &mut App, command: &Command, result: &Result<(), String>) -> Step {
        match self {
            Popup::Input(input) if input.sent.as_ref() == Some(command) => {
                input.sent = None;
                input.focus = Focus::Field;
                finish(app, &mut input.error, result)
            }
            Popup::Time(picker) if picker.sent.as_ref() == Some(command) => {
                picker.sent = None;
                finish(app, &mut picker.error, result)
            }
            Popup::NewWorld(form) if form.waiting && matches!(command, Command::CreateWorld(_)) => {
                form.waiting = false;
                if result.is_ok() && form.add_packs {
                    app.popups.push(Popup::Packs(PacksPopup::new(&form.world.name)));
                }
                finish(app, &mut form.error, result)
            }
            Popup::Upload(upload) => upload.on_done(app, command, result),
            Popup::Browse(browser) if browser.sent.as_ref() == Some(command) => {
                browser.sent = None;
                finish(app, &mut browser.error, result)
            }
            _ => Step::Stay,
        }
    }

    /// Returns the keys that the popup uses, with what they do.
    pub fn keys(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Popup::Menu(_) | Popup::Packs(_) => &[("▲ ▼", "move"), ("Enter", "choose"), ("Esc", "back")],
            Popup::Confirm(_) => &[("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "cancel")],
            Popup::Input(input) if input.focus == Focus::Field => FIELD_KEYS,
            Popup::Input(_) => BUTTON_KEYS,
            Popup::Time(picker) if picker.in_columns() => {
                &[("▲ ▼", "change"), ("◀ ▶", "move"), ("Tab", "next"), ("Enter", "add"), ("Esc", "cancel")]
            }
            Popup::Time(_) => BUTTON_KEYS,
            Popup::Versions(_) => &[("Type", "search"), ("▲ ▼", "move"), ("Tab", "snapshots"), ("Enter", "choose"), ("Esc", "back")],
            Popup::NewWorld(form) if form.focus < 2 => &[("▲ ▼", "move"), ("◀ ▶", "cursor"), ("Enter", "next"), ("Esc", "cancel")],
            Popup::NewWorld(form) if form.focus < FORM_ROWS => &[("▲ ▼", "move"), ("◀ ▶", "change"), ("Esc", "cancel")],
            Popup::NewWorld(_) => BUTTON_KEYS,
            Popup::Browse(browser) => browser.keys(),
            Popup::Upload(upload) if upload.leaving => &[("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "back")],
            Popup::Upload(upload) => match &upload.review {
                None if upload.takes_many() => {
                    &[("▲ ▼", "move"), ("Enter", "import"), ("A", "import all"), ("Del", "delete"), ("Esc", "close")]
                }
                None => &[("▲ ▼", "move"), ("Enter", "import"), ("Del", "delete"), ("Esc", "close")],
                Some(review) if review.error.is_some() => &[("Enter", "close"), ("Esc", "close")],
                Some(_) if upload.scrolls() => &[("▲ ▼", "scroll"), ("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "cancel")],
                Some(_) if upload.focus == Focus::Field => &[("◀ ▶", "cursor"), ("Tab", "buttons"), ("Enter", "import"), ("Esc", "cancel")],
                Some(_) => BUTTON_KEYS,
            },
        }
    }

    /// Draws the popup over a darkened screen, and makes only the popup clickable.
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
            Popup::Time(picker) => picker.draw(app, buffer, area),
            Popup::Versions(picker) => picker.draw(app, buffer, area),
            Popup::NewWorld(form) => form.draw(app, buffer, area),
            Popup::Upload(upload) => upload.draw(app, buffer, area),
            Popup::Browse(browser) => browser.draw(app, buffer, area),
            Popup::Packs(packs) => packs.draw(app, buffer, area),
        };
        app.targets.extend(targets.into_iter().map(|(area, index)| (area, Target::Popup(index))));
    }
}

/// The keys of a text field above a pair of buttons.
const FIELD_KEYS: &[(&str, &str)] = &[("◀ ▶", "cursor"), ("Tab", "buttons"), ("Enter", "save"), ("Esc", "cancel")];
/// The keys of a pair of buttons below other parts.
const BUTTON_KEYS: &[(&str, &str)] = &[("◀ ▶", "choose"), ("▲", "up"), ("Enter", "confirm"), ("Esc", "cancel")];

/// Closes a popup after a success, or shows the error inside it and keeps it open.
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

/// Returns a darker version of a color.
fn dimmed(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => Color::Rgb(r / 5 * 2, g / 5 * 2, b / 5 * 2),
        other => other,
    }
}

/// The clickable areas of a popup, with the number of each part.
pub type Targets = Vec<(Rect, usize)>;

/// Draws an empty window in the center of an area, and returns the space inside it.
pub fn window(buffer: &mut Buffer, area: Rect, width: u16, height: u16, title: &str) -> Rect {
    panel(buffer, area.centered(Constraint::Length(width), Constraint::Length(height)), title)
}

/// Draws a pair of buttons at the bottom of a window.
///
/// `yes_focused` tells which one is focused, if either is.
pub fn buttons(buffer: &mut Buffer, inner: Rect, no: &str, yes: &str, surface: Surface, yes_focused: Option<bool>) -> Targets {
    let row = Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 3);
    let [no_area, yes_area] = Layout::horizontal([Constraint::Fill(1); 2]).spacing(2).areas(row);
    button(buffer, no_area, no, STONE_SURFACE, yes_focused == Some(false));
    button(buffer, yes_area, yes, surface, yes_focused == Some(true));
    vec![(no_area, NO), (yes_area, YES)]
}

/// Writes wrapped text, and returns the row below it.
fn paragraph(buffer: &mut Buffer, inner: Rect, y: u16, value: &str, color: Color) -> u16 {
    let lines = wrap(value, inner.width.into());
    for (row, line) in lines.iter().enumerate() {
        text(buffer, inner.x, y + row as u16, inner.width, line, color, false);
    }
    y + lines.len() as u16
}

/// Highlights a row if it is focused.
pub fn row(buffer: &mut Buffer, line: Rect, focused: bool) {
    if focused {
        fill(buffer, line, ROW_SELECTED);
        text(buffer, line.x, line.y, 1, "▌", GRASS_LIGHT, false);
    }
}

// ---- Menu ----

/// A choice in a [`Menu`].
#[derive(Clone)]
pub struct Entry {
    /// The text to show.
    label: String,
    /// Whether the choice is destructive, which makes it red.
    danger: bool,
    /// What the entry leads to, or `None` if it is not available.
    choice: Option<Choice>,
}

impl Entry {
    /// Creates an ordinary entry.
    pub fn new(label: &str, choice: Choice) -> Self {
        Self { label: label.into(), danger: false, choice: Some(choice) }
    }

    /// Creates an entry for a destructive choice.
    pub fn danger(label: &str, choice: Choice) -> Self {
        Self { danger: true, ..Self::new(label, choice) }
    }

    /// Creates an entry that cannot be chosen.
    pub fn disabled(label: &str) -> Self {
        Self { label: label.into(), danger: false, choice: None }
    }
}

/// A popup with a list of choices.
#[derive(Clone)]
pub struct Menu {
    /// The title of the window.
    pub title: String,
    /// The notes above the choices.
    pub lines: Vec<String>,
    /// The choices.
    pub entries: Vec<Entry>,
    /// The position of the selected choice.
    pub selected: usize,
}

impl Menu {
    /// Handles a key press.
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

    /// Draws the menu.
    fn draw(&self, buffer: &mut Buffer, area: Rect) -> Targets {
        let notes: Vec<String> = self.lines.iter().flat_map(|line| wrap(line, 42)).collect();
        let gap = u16::from(!notes.is_empty());
        let fixed = notes.len() as u16 + gap + 4;
        let rows = (self.entries.len() as u16).min(area.height.saturating_sub(fixed)).max(1);
        let height = rows + fixed;
        let inner = window(buffer, area, 48, height, &self.title);
        for (index, line) in notes.iter().enumerate() {
            text(buffer, inner.x, inner.y + 1 + index as u16, inner.width, line, MUTED, false);
        }
        let first = inner.y + 1 + notes.len() as u16 + gap;
        let mut targets = vec![];
        let hidden = (self.selected + 1).saturating_sub(rows.into());
        for (index, entry) in self.entries.iter().enumerate().skip(hidden).take(rows.into()) {
            let line = Rect::new(inner.x - 2, first + (index - hidden) as u16, inner.width + 4, 1);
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
        scrollbar(buffer, Rect::new(inner.x, first, inner.width + 2, rows), hidden, self.entries.len());
        targets
    }
}

// ---- Confirm ----

/// A popup that asks for confirmation.
#[derive(Clone)]
pub struct Confirm {
    /// The title of the window.
    title: String,
    /// The question.
    text: String,
    /// The label of the button that goes ahead.
    yes: String,
    /// Whether that button is focused.
    yes_focused: bool,
    /// What happens after confirming.
    choice: Choice,
}

impl Confirm {
    /// Creates the popup with the "Cancel" button focused.
    pub fn new(title: &str, text: impl Into<String>, yes: &str, choice: Choice) -> Self {
        Self { title: title.into(), text: text.into(), yes: yes.into(), yes_focused: false, choice }
    }

    /// Handles a key press.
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

    /// Carries out the choice if the answer is yes, and closes the popup.
    fn answer(&self, app: &mut App, yes: bool) -> Step {
        if yes { self.choice.clone().take(app) } else { Step::Close }
    }

    /// Draws the question and its buttons.
    fn draw(&self, buffer: &mut Buffer, area: Rect) -> Targets {
        let lines = wrap(&self.text, 48);
        let inner = window(buffer, area, 54, lines.len() as u16 + 7, &self.title);
        for (index, line) in lines.iter().enumerate() {
            text_centered(buffer, inner, inner.y + 1 + index as u16, line, TEXT, false);
        }
        buttons(buffer, inner, "Cancel", &self.yes, RED_SURFACE, Some(self.yes_focused))
    }
}

/// Creates the warning that switching to another jar type or version deletes the add-ons.
pub fn confirm_switch(app: &App, name: &str, command: Command) -> Popup {
    let count = app.snapshot.addon_count;
    let (what, they) = if count == 1 { ("the installed plugin or mod".to_string(), "it") } else { (format!("all {count} plugins and mods"), "they") };
    let text = format!("Switch to {name}? This deletes {what}, because {they} may not work with it. Settings are kept.");
    Popup::Confirm(Confirm::new("Switch version", text, "Delete and switch", Choice::Send(command)))
}

// ---- Text input ----

/// What an [`Input`] is for.
#[derive(Clone)]
pub enum InputKind {
    /// The name of a player to put on the whitelist.
    AddPlayer,
    /// The new name for the world with this name.
    RenameWorld(String),
    /// The number of backups to keep.
    BackupKeep,
    /// The value of this option in `server.properties`.
    Property(String),
    /// The address from which players download the uploaded resource pack.
    PackAddress,
    /// The link to a picture for the server's icon.
    IconLink,
}

/// A popup with a text field.
#[derive(Clone)]
pub struct Input {
    /// The title of the window.
    title: String,
    /// The explanation below the field.
    hint: String,
    /// The field.
    field: TextField,
    /// The focused part.
    focus: Focus,
    /// What the text is for.
    kind: InputKind,
    /// Why the text was refused.
    error: Option<String>,
    /// The command that was sent and has no answer yet.
    sent: Option<Command>,
}

impl Input {
    /// Creates the popup with `value` as its initial text.
    pub fn popup(title: &str, hint: &str, value: &str, kind: InputKind) -> Popup {
        let (title, hint, field) = (title.into(), hint.into(), TextField::new(value));
        Popup::Input(Self { title, hint, field, focus: Focus::Field, kind, error: None, sent: None })
    }

    /// Handles a key press.
    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        match key {
            KeyCode::Esc => return Step::Close,
            _ if self.sent.is_some() => {}
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == Focus::No => return Step::Close,
            KeyCode::Enter => return self.save(app),
            KeyCode::Char(' ') if self.focus == Focus::Yes => return self.save(app),
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => self.focus = self.focus.moved(key, true),
            _ if self.focus != Focus::Field => self.focus = self.focus.moved(key, true),
            _ => {
                if self.field.on_key(key) {
                    self.error = None;
                }
            }
        }
        Step::Stay
    }

    /// Sends the text to the service, or shows why it is not valid.
    fn save(&mut self, app: &mut App) -> Step {
        if self.sent.is_some() {
            return Step::Stay;
        }
        match self.command() {
            Ok(command) => {
                self.sent = Some(command.clone());
                app.send(command);
            }
            Err(error) => {
                self.error = Some(error);
                self.focus = Focus::Field;
            }
        }
        Step::Stay
    }

    /// Converts the text to a command.
    ///
    /// # Errors
    ///
    /// Returns the message to show if the text is not valid.
    fn command(&self) -> Result<Command, String> {
        let value = self.field.value().trim();
        Ok(match &self.kind {
            // A new player only gets on the whitelist. The list has switches for the rest.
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
                Command::SetBackupKeep(keep)
            }
            InputKind::Property(key) => Command::SetProperty { key: key.clone(), value: self.field.value().into() },
            InputKind::IconLink => {
                icon::check_link(value).map_err(|error| capitalized(&error.to_string()))?;
                Command::UseIcon(value.into())
            }
            InputKind::PackAddress => {
                pack::check_address(value).map_err(|error| capitalized(&error.to_string()))?;
                Command::SetPackAddress(value.into())
            }
        })
    }

    /// Draws the field, its explanation and the buttons.
    fn draw(&self, buffer: &mut Buffer, area: Rect) -> Targets {
        let note = match (&self.error, &self.sent) {
            (Some(error), _) => (error.as_str(), BAD),
            (_, Some(_)) => ("One moment...", GOLD),
            _ => (self.hint.as_str(), FAINT),
        };
        let lines = wrap(note.0, 48).len().max(1) as u16;
        let inner = window(buffer, area, 54, 9 + lines, &self.title);
        let area = Rect::new(inner.x, inner.y + 1, inner.width, 1);
        self.field.draw(buffer, area, self.focus == Focus::Field);
        paragraph(buffer, inner, inner.y + 3, note.0, note.1);
        let mut targets = buttons(buffer, inner, "Cancel", "Save", GREEN_SURFACE, self.focus.button());
        targets.push((area, FIELD));
        targets
    }
}

// ---- Version picker ----

/// A popup that lists the versions of a jar type.
#[derive(Clone)]
pub struct VersionPicker {
    /// The jar type whose versions are listed.
    jar_type: JarType,
    /// The text that the listed versions must contain.
    search: TextField,
    /// Whether previews are listed.
    snapshots: bool,
    /// The position of the selected version among the listed ones.
    selected: usize,
}

impl VersionPicker {
    /// Creates the picker for the selected jar type.
    pub fn new(app: &App) -> Self {
        let config = app.snapshot.config.as_ref();
        let jar_type = config.map(|config| config.server.jar_type).unwrap_or_default();
        let snapshots = config.is_some_and(|config| config.snapshots.get(jar_type));
        let mut picker = Self { jar_type, search: TextField::default(), snapshots, selected: 0 };
        picker.select_current(app);
        picker
    }

    /// Returns the version that is currently configured.
    fn current(app: &App) -> Option<&str> {
        app.snapshot.config.as_ref().map(|config| config.server.version.as_str())
    }

    /// Selects the configured version, or the first one if that is not listed.
    fn select_current(&mut self, app: &App) {
        let current = Self::current(app);
        self.selected = self.matching(app).iter().position(|version| Some(version.id.as_str()) == current).unwrap_or(0);
    }

    /// Returns the versions that match the search and the switch, newest first.
    fn matching<'a>(&self, app: &'a App) -> Vec<&'a Version> {
        let versions = match &app.versions {
            Some((jar_type, Ok(versions))) if *jar_type == self.jar_type => versions,
            _ => return vec![],
        };
        let search = self.search.value().to_lowercase();
        // The configured version is listed even if it is a preview, so that it can be selected
        let current = Self::current(app);
        versions
            .iter()
            .filter(|version| self.snapshots || !version.preview || Some(version.id.as_str()) == current)
            .filter(|version| version.id.to_lowercase().contains(&search))
            .collect()
    }

    /// Handles a key press.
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
            KeyCode::Enter => {
                if let Some(version) = self.matching(app).get(self.selected).map(|version| version.id.clone()) {
                    let command = Command::SetVersion { version: version.clone(), clear_addons: app.snapshot.addon_count > 0 };
                    if app.snapshot.addon_count > 0 && Self::current(app) != Some(version.as_str()) {
                        if app.snapshot.phase != Phase::Stopped {
                            app.show(Tone::Bad, "Stop the server first. Switching deletes the plugins and mods.".into());
                            return Step::Stay;
                        }
                        app.popups.push(confirm_switch(app, &format!("{} {version}", self.jar_type), command));
                        return Step::Close;
                    }
                    if let Some(config) = &mut app.snapshot.config {
                        config.server.version = version;
                    }
                    app.send(command);
                    return Step::Close;
                }
            }
            _ => {
                if self.search.on_key(key) {
                    self.selected = 0;
                }
            }
        }
        Step::Stay
    }

    /// Draws the search field and the list of versions.
    fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let inner = window(buffer, area, 50, area.height.min(24), &format!("{} version", self.jar_type));
        let switch = Rect::new(inner.x, inner.y, inner.width, 1);
        text(buffer, switch.x, switch.y, 20, "Show snapshots", MUTED, false);
        toggle(buffer, switch.x + 16, switch.y, self.snapshots);
        text_right(buffer, switch.right(), switch.y, "Tab", FAINT, false);
        let mut targets = vec![(switch, SWITCH)];

        let search = Rect::new(inner.x, inner.y + 2, inner.width, 1);
        self.search.draw(buffer, search, true);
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

/// A popup with the options of a new world.
#[derive(Clone)]
pub struct NewWorldForm {
    /// The options entered so far, except for the texts.
    world: NewWorld,
    /// The field for the name.
    name: TextField,
    /// The field for the seed.
    seed: TextField,
    /// The kinds of terrain that the selected version supports.
    kinds: Vec<WorldKind>,
    /// The focused row, where [`FORM_ROWS`] stands for the "Create" button and the number after it
    /// for the "Cancel" button.
    focus: usize,
    /// Whether to open the data packs of the world after creating it.
    add_packs: bool,
    /// Whether the selected version has data packs.
    has_packs: bool,
    /// Why the world was refused.
    error: Option<String>,
    /// Whether the world was sent and there is no answer yet.
    waiting: bool,
}

/// The number of rows with options.
const FORM_ROWS: usize = 6;

impl NewWorldForm {
    /// Creates an empty form.
    pub fn new(app: &App) -> Self {
        let kinds = WorldKind::available(&app.snapshot.released);
        let (name, seed) = Default::default();
        Self { world: NewWorld::named(""), name, seed, kinds, focus: 0, add_packs: false, has_packs: packs::supported(app), error: None, waiting: false }
    }

    /// Handles a key press.
    fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        if key == KeyCode::Esc {
            return Step::Close;
        }
        if self.waiting {
            return Step::Stay;
        }
        let typed = match self.focus {
            0 => Some(&mut self.name),
            1 => Some(&mut self.seed),
            _ => None,
        };
        match (key, typed) {
            (KeyCode::Enter | KeyCode::Char(' '), _) if self.focus == FORM_ROWS => return self.create(app),
            (KeyCode::Enter | KeyCode::Char(' '), _) if self.focus > FORM_ROWS => return Step::Close,
            (KeyCode::Left | KeyCode::Right, _) if self.focus >= FORM_ROWS => self.focus = 2 * FORM_ROWS + 1 - self.focus,
            // Both buttons are in the same row
            (KeyCode::Up, _) if self.focus >= FORM_ROWS => self.focus = FORM_ROWS - 1,
            (KeyCode::Down, _) if self.focus >= FORM_ROWS => self.focus = 0,
            (KeyCode::Up, _) if self.focus == 0 => self.focus = FORM_ROWS,
            (KeyCode::Up | KeyCode::BackTab, _) => self.focus = (self.focus + FORM_ROWS + 1) % (FORM_ROWS + 2),
            (KeyCode::Down | KeyCode::Tab, _) => self.focus = (self.focus + 1) % (FORM_ROWS + 2),
            (KeyCode::Enter, Some(_)) => self.focus += 1,
            (KeyCode::Char(_), Some(field)) if field.len() >= 100 => {}
            (_, Some(field)) => {
                if field.on_key(key) {
                    self.error = None;
                }
            }
            (KeyCode::Left, None) => self.change(-1),
            (KeyCode::Right | KeyCode::Enter | KeyCode::Char(' '), None) => self.change(1),
            _ => {}
        }
        Step::Stay
    }

    /// Changes the option in the focused row to its next or previous value.
    fn change(&mut self, step: isize) {
        match self.focus {
            2 => {
                let index = self.kinds.iter().position(|kind| *kind == self.world.kind).unwrap_or(0) as isize;
                self.world.kind = self.kinds[(index + step).rem_euclid(self.kinds.len() as isize) as usize];
            }
            3 => self.world.structures = !self.world.structures,
            4 => self.world.hardcore = !self.world.hardcore,
            5 => self.add_packs = self.has_packs && !self.add_packs,
            _ => {}
        }
    }

    /// Sends the new world to the service if its name is allowed.
    fn create(&mut self, app: &mut App) -> Step {
        self.world.name = self.name.value().trim().into();
        self.world.seed = self.seed.value().trim().into();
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

    /// Handles a click on a row or button.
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

    /// Draws the options and the buttons.
    fn draw(&self, _app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let note = self.error.as_deref().unwrap_or("It's generated the first time you start the server with it.");
        let inner = window(buffer, area, 58, 14 + wrap(note, 52).len() as u16, "Create world");
        let mut targets = vec![];
        for (index, label) in ["Name", "Seed", "World type", "Structures", "Hardcore", "Data packs"].iter().enumerate() {
            let line = Rect::new(inner.x - 2, inner.y + 1 + index as u16, inner.width + 4, 1);
            let focused = index == self.focus;
            row(buffer, line, focused);
            text(buffer, line.x + 2, line.y, 14, label, if focused { TEXT } else { MUTED }, focused);
            let x = line.x + 16;
            let box_area = Rect::new(x, line.y, line.right().saturating_sub(x + 2), 1);
            match index {
                0 => self.name.draw(buffer, box_area, focused),
                1 => {
                    self.seed.draw(buffer, box_area, focused);
                    if self.seed.is_empty() {
                        text(buffer, box_area.x + 3, line.y, 20, "Random", FAINT, false);
                    }
                }
                2 => chooser(buffer, x, line.y, self.world.kind.label(), focused),
                3 => toggle(buffer, x, line.y, self.world.structures),
                4 => toggle(buffer, x, line.y, self.world.hardcore),
                _ if self.has_packs => {
                    toggle(buffer, x, line.y, self.add_packs);
                    text(buffer, x + 9, line.y, 24, "you choose them next", FAINT, false);
                }
                _ => {
                    text(buffer, x, line.y, 32, "need Minecraft 1.13 or newer", FAINT, false);
                }
            }
            targets.push((line, index));
        }
        paragraph(buffer, inner, inner.y + 8, note, if self.error.is_some() { BAD } else { FAINT });
        let focus = (self.focus >= FORM_ROWS).then_some(self.focus == FORM_ROWS);
        targets.extend(buttons(buffer, inner, "Cancel", "Create", GREEN_SURFACE, focus));
        targets
    }
}

// ---- Upload ----

/// A popup that lists the uploads, checks the chosen one, and imports it after a confirmation.
#[derive(Clone)]
pub struct UploadPopup {
    /// What the upload is supposed to contain.
    kind: UploadKind,
    /// The world that a data pack is for, or an empty string.
    world: String,
    /// The position of the selected upload.
    selected: usize,
    /// The upload being checked or reviewed.
    current: Option<String>,
    /// Whether the service accepted the check. Its outcome then appears in a snapshot.
    checking: bool,
    /// The number of snapshots in a row without a running job or an outcome.
    ///
    /// The first ones can be from before the check started.
    missing: usize,
    /// The outcome of the check.
    review: Option<Review>,
    /// The field for the name of a world or the address for a resource pack.
    field: TextField,
    /// The focused part of the outcome.
    focus: Focus,
    /// The first visible line of the remarks.
    scroll: usize,
    /// The highest value for `scroll`, which depends on the size of the screen.
    last_scroll: Cell<usize>,
    /// Why the import failed.
    error: Option<String>,
    /// Whether the import was sent and there is no answer yet.
    importing: bool,
    /// Whether the popup is asking whether to keep the file.
    leaving: bool,
    /// Whether the button that deletes the file is focused.
    delete_focused: bool,
}

impl UploadPopup {
    /// Creates the popup without a chosen upload.
    pub fn new(kind: UploadKind) -> Self {
        Self {
            kind,
            world: String::new(),
            selected: 0,
            current: None,
            checking: false,
            missing: 0,
            review: None,
            field: TextField::default(),
            focus: Focus::Field,
            scroll: 0,
            last_scroll: Cell::new(0),
            error: None,
            importing: false,
            leaving: false,
            delete_focused: false,
        }
    }

    /// Creates the popup for something that is added to a world.
    pub fn for_world(kind: UploadKind, world: &str) -> Self {
        Self { world: world.into(), ..Self::new(kind) }
    }

    /// Follows the selected upload and its check in a new snapshot.
    fn on_update(&mut self, app: &mut App) -> Step {
        self.selected = self.selected.min(app.snapshot.uploads.len().saturating_sub(1));
        if self.checking && self.review.is_none() {
            let review = app.snapshot.review.as_ref().filter(|review| Some(&review.upload) == self.current.as_ref());
            match review {
                Some(review) => {
                    self.field = TextField::new(review.name.as_str());
                    self.focus = if self.has_field() { Focus::Field } else { Focus::Yes };
                    self.review = Some(review.clone());
                }
                // The check ended without an outcome, for example after a restart of the container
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

    /// Returns whether a text has to be entered for the import.
    fn has_field(&self) -> bool {
        matches!(self.kind, UploadKind::World | UploadKind::ResourcePack)
    }

    /// Returns whether several uploads of this kind can be in use at once.
    fn takes_many(&self) -> bool {
        matches!(self.kind, UploadKind::Addon | UploadKind::DataPack)
    }

    /// Returns the number of uploads that can be imported together.
    fn count_all(&self, app: &App) -> usize {
        if self.takes_many() { app.snapshot.uploads.iter().filter(|upload| upload.complete).count() } else { 0 }
    }

    /// Returns whether the up and down keys scroll the remarks, as there are more than fit.
    fn scrolls(&self) -> bool {
        !self.has_field() && self.review.is_some() && !self.leaving && self.last_scroll.get() > 0
    }

    /// Returns to the list of uploads.
    fn reset(&mut self) {
        *self = Self::for_world(self.kind, &self.world);
    }

    /// Handles the outcome of a check or an import.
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
                // The snapshot can still have the imported file
                let more = app.snapshot.uploads.iter().any(|upload| Some(&upload.name) != self.current.as_ref());
                if result.is_ok() && self.takes_many() && more {
                    self.reset();
                    return Step::Stay;
                }
                finish(app, &mut self.error, result)
            }
            // The service shows the progress and the outcome
            (Command::ImportAll { .. }, Ok(())) if self.importing => Step::Close,
            (Command::ImportAll { .. }, Err(_)) => {
                self.importing = false;
                Step::Stay
            }
            _ => Step::Stay,
        }
    }

    /// Handles a key press.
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
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == Focus::No => {
                (self.leaving, self.delete_focused) = (true, false);
            }
            KeyCode::Enter => self.import(app),
            KeyCode::Char(' ') if self.focus == Focus::Yes => self.import(app),
            KeyCode::Up if self.scrolls() => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down if self.scrolls() => self.scroll = (self.scroll + 1).min(self.last_scroll.get()),
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => {
                self.focus = self.focus.moved(key, self.has_field());
            }
            _ if self.focus != Focus::Field => self.focus = self.focus.moved(key, self.has_field()),
            _ => {
                if self.field.on_key(key) {
                    self.error = None;
                }
            }
        }
        Step::Stay
    }

    /// Imports the checked upload if the entered text is valid.
    fn import(&mut self, app: &mut App) {
        let text = if self.kind == UploadKind::DataPack { self.world.clone() } else { self.field.value().trim().to_string() };
        let valid = match self.kind {
            UploadKind::World => worlds::check_name(&text),
            UploadKind::ResourcePack => pack::check_address(&text),
            UploadKind::Addon | UploadKind::DataPack | UploadKind::Icon => Ok(()),
        };
        if let Err(error) = valid {
            self.error = Some(capitalized(&error.to_string()));
            self.focus = Focus::Field;
            return;
        }
        self.importing = true;
        self.error = None;
        app.send(Command::Import(text));
    }

    /// Handles a key press in the list of uploads.
    fn on_waiting_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        let count = app.snapshot.uploads.len().max(1);
        match key {
            // A check in progress continues, and the next check discards its outcome
            KeyCode::Esc | KeyCode::Char('q') => return Step::Close,
            _ if self.current.is_some() || self.importing => {}
            KeyCode::Char('a' | 'A') if self.count_all(app) > 1 => {
                self.importing = true;
                app.send(Command::ImportAll { world: (self.kind == UploadKind::DataPack).then(|| self.world.clone()) });
            }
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

    /// Closes the popup without importing, and deletes the upload unless `keep` is set.
    fn leave(&mut self, app: &mut App, keep: bool) -> Step {
        match &self.review {
            Some(review) if !keep => app.send(Command::DeleteUpload(review.upload.clone())),
            _ => app.send(Command::CancelImport),
        }
        Step::Close
    }

    /// Handles a click on an upload or a button.
    fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match (index, self.leaving) {
            (NO, true) => self.leave(app, true),
            (YES, true) => self.leave(app, false),
            (NO, false) => self.on_key(app, KeyCode::Esc),
            (FIELD, _) => {
                self.focus = Focus::Field;
                Step::Stay
            }
            (YES, false) if self.review.as_ref().is_some_and(|review| review.error.is_none()) && !self.importing => {
                self.import(app);
                Step::Stay
            }
            (YES, false) => self.on_key(app, KeyCode::Enter),
            (ALL, _) if self.review.is_none() => self.on_key(app, KeyCode::Char('a')),
            _ if self.review.is_none() => {
                self.selected = index;
                self.on_key(app, KeyCode::Enter)
            }
            _ => Step::Stay,
        }
    }

    /// Draws the list of uploads, or the outcome of the check.
    fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let title = match self.kind {
            UploadKind::World => "Upload a world",
            UploadKind::Addon if app.snapshot.config.as_ref().is_some_and(|config| config.server.jar_type == JarType::Fabric) => "Upload mods",
            UploadKind::Addon => "Upload plugins",
            UploadKind::ResourcePack => "Upload a resource pack",
            UploadKind::DataPack => "Upload a data pack",
            UploadKind::Icon => "Upload a server icon",
        };
        match &self.review {
            None => self.draw_waiting(app, buffer, area, title),
            Some(review) => self.draw_review(app, buffer, area, title, review),
        }
    }

    /// Draws the instructions and the list of uploads.
    fn draw_waiting(&self, app: &App, buffer: &mut Buffer, area: Rect, title: &str) -> Targets {
        const ROWS: usize = 5;
        let what = match self.kind {
            UploadKind::World => "Put a .zip or world folder in the upload folder. Connect with a file manager or SFTP app, using the same key as for SSH:",
            UploadKind::ResourcePack | UploadKind::DataPack => "Put the pack in the upload folder, as a .zip or a folder. Connect with a file manager or SFTP app, using the same key as for SSH:",
            UploadKind::Icon => "Put a picture of any size in the upload folder, as PNG, JPG, WebP, GIF or BMP. Connect with a file manager or SFTP app, using the same key as for SSH:",
            UploadKind::Addon => "Put .jar files, or a folder or .zip of them, in the upload folder. Connect with a file manager or SFTP app, using the same key as for SSH:",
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
        let count = self.count_all(app);
        if count > 1 {
            let line = Rect::new(inner.x, first_row - 1, inner.width, 1);
            text(buffer, line.x, line.y, line.width, &format!("Press A to import all {count}"), GOOD, true);
            targets.push((line, ALL));
        }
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
        text(buffer, inner.x, inner.bottom() - 1, inner.width, "Enter imports the selected file, Del deletes it", FAINT, false);
        targets
    }

    /// Draws the outcome of the check, or the question whether to keep the file.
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
        let notes: Vec<String> = review.notes.iter().flat_map(|note| wrap(&format!("• {}", printable(note)), 52)).collect();
        let error = self.error.as_deref().map(|error| wrap(error, 52)).unwrap_or_default();
        let room = usize::from(area.height).saturating_sub(error.len() + 9).max(1);
        let shown = notes.len().min(room);
        self.last_scroll.set(notes.len() - shown);
        let first = self.scroll.min(notes.len() - shown);
        let inner = window(buffer, area, 58, (shown + error.len()) as u16 + 9, title);
        let mut targets = vec![];
        if self.has_field() {
            let label = if self.kind == UploadKind::World { "Name" } else { "Address" };
            let end = text(buffer, inner.x, inner.y + 1, 8, label, MUTED, false) + 2;
            let area = Rect::new(end, inner.y + 1, inner.right() - end, 1);
            self.field.draw(buffer, area, !self.importing && self.focus == Focus::Field);
            targets.push((area, FIELD));
        } else {
            text(buffer, inner.x, inner.y + 1, inner.width, &printable(&review.name), DIAMOND, true);
        }
        scrollbar(buffer, Rect::new(inner.x, inner.y + 3, inner.width + 2, shown as u16), first, notes.len());
        for (index, note) in notes.iter().skip(first).take(shown).enumerate() {
            text(buffer, inner.x, inner.y + 3 + index as u16, inner.width, note, MUTED, false);
        }
        for (index, line) in error.iter().enumerate() {
            text(buffer, inner.x, inner.y + 3 + (shown + index) as u16, inner.width, line, BAD, false);
        }
        let label = if self.importing { format!("{} Importing", spinner(app.tick)) } else { "Import".into() };
        targets.extend(buttons(buffer, inner, "Cancel", &label, GREEN_SURFACE, self.focus.button()));
        targets
    }
}

/// Returns the address of the SFTP login.
pub fn sftp_address(app: &App) -> String {
    format!("sftp://files@localhost:{}", app.snapshot.ssh_port)
}

/// Returns a file name with its control characters replaced, as they would disturb the screen.
pub fn printable(name: &str) -> String {
    name.chars().map(|character| if character.is_control() { '?' } else { character }).collect()
}
