//! The popup with the data packs of a world.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;

use super::app::App;
use super::browser::Browser;
use super::popup::{Choice, Confirm, Entry, Menu, Popup, Step, Targets, UploadPopup, printable, row, window};
use super::tabs::{self, Act};
use super::theme::*;
use super::widgets::*;
use crate::protocol::{Command, Phase, UploadKind};
use crate::worlds::archive::size_text;
use crate::worlds::packs::{self, DataPack};
use crate::worlds::{World, WorldState};

/// A popup that lists the data packs of a world and adds new ones.
#[derive(Clone)]
pub struct PacksPopup {
    /// The name of the world.
    pub world: String,
    /// The position of the selected item.
    selected: usize,
    /// Whether the list starts with the restart.
    has_restart: bool,
}

/// Something that can be selected in the popup.
#[derive(Clone)]
enum Item {
    /// The restart that applies the changes.
    Restart,
    /// The search on Modrinth.
    Find,
    /// The list of uploads.
    Upload,
    /// The installation of all updates.
    Update,
    /// A pack.
    Pack(DataPack),
}

/// Returns whether the selected Minecraft version has data packs.
pub fn supported(app: &App) -> bool {
    app.snapshot.released.is_empty() || app.snapshot.released.as_str() >= packs::FIRST_RELEASE
}

impl PacksPopup {
    /// Creates the popup for a world.
    pub fn new(world: &str) -> Self {
        Self { world: world.into(), selected: 0, has_restart: false }
    }

    /// Returns the world. A world that was just created is missing until the next snapshot.
    fn world<'a>(&self, app: &'a App) -> Option<&'a World> {
        app.snapshot.worlds.iter().find(|world| world.name == self.world)
    }

    /// Returns whether the server is using the world, so that changes reload its data packs.
    fn in_use(&self, app: &App) -> bool {
        app.snapshot.phase != Phase::Stopped && self.world(app).is_some_and(|world| world.active)
    }

    /// Returns whether the server has to restart to apply all changes.
    pub fn needs_restart(&self, app: &App) -> bool {
        app.snapshot.restart_needed && self.in_use(app)
    }

    /// Keeps the same item selected when the restart appears in the list or disappears.
    pub fn on_tick(&mut self, app: &App) {
        let needed = self.needs_restart(app);
        match (self.has_restart, needed) {
            (false, true) => self.selected += 1,
            (true, false) => self.selected = self.selected.saturating_sub(1),
            _ => {}
        }
        self.has_restart = needed;
    }

    /// Returns everything that can be selected, from top to bottom.
    fn items(&self, app: &App) -> Vec<Item> {
        let update = (!app.updates(Some(&self.world)).is_empty()).then_some(Item::Update);
        let packs = self.world(app).into_iter().flat_map(|world| world.packs.iter().cloned().map(Item::Pack));
        let restart = self.needs_restart(app).then_some(Item::Restart);
        restart.into_iter().chain([Item::Find, Item::Upload]).chain(update).chain(packs).collect()
    }

    /// Handles a key press.
    pub fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        self.on_tick(app);
        let items = self.items(app);
        self.selected = self.selected.min(items.len() - 1);
        match key {
            KeyCode::Char('r' | 'R') if self.has_restart => tabs::act(app, Act::Restart, 0),
            KeyCode::Esc | KeyCode::Char('q') => return Step::Close,
            KeyCode::Up | KeyCode::BackTab => self.selected = (self.selected + items.len() - 1) % items.len(),
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1) % items.len(),
            KeyCode::Enter | KeyCode::Char(' ') => {
                let popup = match &items[self.selected] {
                    Item::Restart => {
                        tabs::act(app, Act::Restart, 0);
                        return Step::Stay;
                    }
                    Item::Find => Popup::Browse(Browser::new(Some(self.world.clone()))),
                    Item::Upload => Popup::Upload(UploadPopup::for_world(UploadKind::DataPack, &self.world)),
                    Item::Update => Popup::Browse(Browser::for_updates(Some(self.world.clone()), app.updates(Some(&self.world)))),
                    Item::Pack(pack) => self.pack_menu(app, pack),
                };
                app.popups.push(popup);
            }
            _ => {}
        }
        Step::Stay
    }

    /// Handles a click on an item.
    pub fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        self.selected = index;
        self.on_key(app, KeyCode::Enter)
    }

    /// Creates the menu of a pack.
    fn pack_menu(&self, app: &App, pack: &DataPack) -> Popup {
        let (world, file) = (self.world.clone(), pack.file.clone());
        let mut entries = vec![];
        // An update would enable the pack
        if pack.enabled
            && let Some((project, version)) = app.pack_origins.get(&file).and_then(|origin| Some((&origin.project, origin.update.as_ref()?)))
        {
            let browser = Browser::for_updates(Some(world.clone()), vec![project.clone()]);
            entries.push(Entry::new(&format!("Update to {}", printable(version)), Choice::Open(Box::new(Popup::Browse(browser)))));
        }
        let command = Command::SetPackEnabled { world: world.clone(), file: file.clone(), enabled: !pack.enabled };
        entries.push(Entry::new(if pack.enabled { "Disable" } else { "Enable" }, Choice::Send(command)));
        let text = format!("Delete {} from \"{world}\"? Things it added to the world can disappear.", printable(&file));
        let delete = Confirm::new("Delete data pack", text, "Delete", Choice::Send(Command::DeletePack { world, file }));
        entries.push(Entry::danger("Delete", Choice::Open(Box::new(Popup::Confirm(delete)))));
        let lines = if pack.enabled { vec![] } else { vec!["It's disabled, so the world doesn't use it.".into()] };
        Popup::Menu(Menu { title: printable(&pack.file), lines, entries, selected: 0 })
    }

    /// Draws the list.
    pub fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let items = self.items(app);
        let selected = self.selected.min(items.len() - 1);
        let note = match self.world(app).map(|world| world.state) {
            _ if self.needs_restart(app) => "Restart the server to apply every change. New terrain only affects places nobody has visited yet.",
            _ if self.in_use(app) => "Changes reload the running server right away. Packs with new terrain also need a restart, and only affect places nobody has visited yet.",
            Some(WorldState::Ready) => "Packs that change the terrain only affect places nobody has visited yet.",
            _ => "The world is generated with these packs when you start the server with it.",
        };
        let note = wrap(note, 56);
        let first_pack = items.iter().position(|item| matches!(item, Item::Pack(_)));
        let actions = first_pack.unwrap_or(items.len());
        let packs = items.len() - actions;
        let fixed = actions + note.len() + 6;
        let shown = packs.max(1).min(usize::from(area.height).saturating_sub(fixed).max(1));
        let inner = window(buffer, area, 62, (fixed + shown) as u16, &format!("Data packs of {}", printable(&self.world)));
        let first = (selected + 1).saturating_sub(actions + shown);
        let list_y = inner.y + 1 + actions as u16 + 1;
        let mut targets = vec![];
        for (index, item) in items.iter().enumerate() {
            let y = match index.checked_sub(actions) {
                None => inner.y + 1 + index as u16,
                Some(position) if (first..first + shown).contains(&position) => list_y + (position - first) as u16,
                Some(_) => continue,
            };
            let line = Rect::new(inner.x - 2, y, inner.width + 4, 1);
            let focused = index == selected;
            row(buffer, line, focused);
            let (label, hint, color) = match item {
                Item::Restart => ("↻ Restart now to apply".into(), "R".into(), NOTICE),
                Item::Find => ("+ Find on Modrinth".into(), String::new(), GRASS_LIGHT),
                Item::Upload => ("+ Upload".into(), String::new(), GRASS_LIGHT),
                Item::Update => (format!("↑ Update {}", app.updates(Some(&self.world)).len()), String::new(), GOLD),
                Item::Pack(pack) => {
                    let outdated = app.pack_origins.get(&pack.file).is_some_and(|origin| origin.update.is_some());
                    let hint = match () {
                        _ if !pack.enabled => "disabled".into(),
                        _ if outdated => "update available".into(),
                        _ if pack.size == 0 => "folder".into(),
                        _ => size_text(pack.size),
                    };
                    let name = packs::label(&pack.file);
                    (printable(name), hint, if pack.enabled { MUTED } else { FAINT })
                }
            };
            let color = if focused { TEXT } else { color };
            text(buffer, line.x + 2, y, line.width.saturating_sub(hint.len() as u16 + 5), &label, color, focused);
            let color = if hint == "disabled" { NOTICE } else if hint == "update available" { GOLD } else { FAINT };
            text_right(buffer, line.right() - 2, y, &hint, color, false);
            targets.push((line, index));
        }
        if packs == 0 {
            text(buffer, inner.x, list_y, inner.width, "No data packs yet", FAINT, false);
        }
        scrollbar(buffer, Rect::new(inner.x, list_y, inner.width + 2, shown as u16), first, packs);
        for (index, line) in note.iter().enumerate() {
            text(buffer, inner.x, list_y + (shown + 1 + index) as u16, inner.width, line, FAINT, false);
        }
        targets
    }
}
