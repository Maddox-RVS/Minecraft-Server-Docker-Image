//! The popup that finds plugins, mods, data packs and resource packs.

use std::cell::Cell;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;

use super::app::{App, Message, capitalized};
use super::field::TextField;
use super::popup::{FIELD, NO, Step, Targets, YES, buttons, printable, window};
use super::theme::*;
use super::widgets::*;
use crate::modrinth::{Page, Plan, Project, split_link};
use crate::protocol::{Command, Request, Response};
use crate::provisioner::cfgmaker::JarType;
use crate::worlds::archive::size_text;

/// How long to wait after a key press before searching.
const TYPING_PAUSE: Duration = Duration::from_millis(350);
/// The number of rows between the selected result and the end at which more results are requested.
const LOAD_AHEAD: usize = 10;

/// A popup that searches Modrinth and installs what is picked.
#[derive(Clone, Default)]
pub struct Browser {
    /// The world to find data packs for, or `None` for plugins or mods.
    world: Option<String>,
    /// Whether to find a resource pack instead, of which only one can be picked.
    resource_pack: bool,
    /// The field with the search text.
    search: TextField,
    /// When the search text changed, until the search for it starts.
    typed: Option<Instant>,
    /// The text that the results belong to, or `None` before the first search.
    query: Option<String>,
    /// The results so far.
    results: Vec<Project>,
    /// Where the next results start, if there are more.
    next: Option<usize>,
    /// Where the results that are being requested start.
    loading: Option<usize>,
    /// The position of the selected result.
    selected: usize,
    /// The picked projects.
    picked: Vec<String>,
    /// Whether the results or a button are focused.
    focus: Option<bool>,
    /// Whether a plan is being made.
    planning: bool,
    /// What will be installed, once that is known.
    plan: Option<Plan>,
    /// The first visible line of the plan.
    scroll: Cell<usize>,
    /// Whether the popup only installs updates, and has no results.
    only_updates: bool,
    /// Why something failed.
    pub error: Option<String>,
    /// The command that was sent and has no answer yet.
    pub sent: Option<Command>,
}

impl Browser {
    /// Creates a popup that searches for data packs for a `world`, or for plugins or mods.
    pub fn new(world: Option<String>) -> Self {
        Self { world, ..Self::default() }
    }

    /// Creates a popup that searches for a resource pack.
    pub fn for_resource_pack() -> Self {
        Self { resource_pack: true, ..Self::default() }
    }

    /// Returns whether a project is installed, and the version of an update if there is one.
    fn installed(&self, app: &App, project: &str) -> Option<Option<String>> {
        if !self.resource_pack {
            return app.addon_update(project, self.world.as_deref()).map(|update| update.map(|version| version.to_string()));
        }
        let (_, url) = app.snapshot.properties.iter().find(|(name, _)| name == "resource-pack")?;
        split_link(url).filter(|(used, _)| *used == project).map(|_| None)
    }

    /// Creates a popup that asks to install the newest versions of these projects.
    pub fn for_updates(world: Option<String>, projects: Vec<String>) -> Self {
        Self { world, only_updates: true, picked: projects, focus: Some(true), ..Self::default() }
    }

    /// Returns whether typed characters go into the search field.
    pub fn takes_text(&self) -> bool {
        !self.only_updates && !self.planning && self.plan.is_none() && self.focus.is_none()
    }

    /// Returns the keys that the popup uses, with what they do.
    pub fn keys(&self) -> &'static [(&'static str, &'static str)] {
        match () {
            _ if self.plan.is_some() => &[("▲ ▼", "scroll"), ("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "back")],
            _ if !self.takes_text() => &[("◀ ▶", "choose"), ("▲", "up"), ("Enter", "confirm"), ("Esc", "cancel")],
            _ if self.resource_pack => &[("Type", "search"), ("▲ ▼", "move"), ("Enter", "pick"), ("Esc", "cancel")],
            _ => &[("Type", "search"), ("▲ ▼", "move"), ("Enter", "pick"), ("Tab", "install"), ("Esc", "cancel")],
        }
    }

    /// Starts a search, loads more results or makes the plan for updates if it is time to.
    pub fn on_tick(&mut self, app: &App) {
        if self.plan.is_some() || self.planning {
            return;
        }
        if self.only_updates {
            if self.error.is_none() {
                self.make_plan(app);
            }
            return;
        }
        let new = self.query.is_none() || self.typed.is_some_and(|typed| typed.elapsed() >= TYPING_PAUSE);
        if new {
            self.typed = None;
            let query = self.search.value().trim().to_string();
            if self.query.as_ref() == Some(&query) {
                return;
            }
            self.query = Some(query);
            (self.results, self.next, self.selected, self.error) = (vec![], None, 0, None);
            self.load(app, 0);
        } else if let Some(next) = self.next
            && self.loading.is_none()
            && self.error.is_none()
            && self.selected + LOAD_AHEAD >= self.results.len()
        {
            self.load(app, next);
        }
    }

    /// Requests the results that start at `offset`, in the background.
    fn load(&mut self, app: &App, offset: usize) {
        self.loading = Some(offset);
        let query = self.query.clone().unwrap_or_default();
        let request = if self.resource_pack {
            Request::SearchResourcePacks { query: query.clone(), offset }
        } else {
            Request::SearchAddons { world: self.world.clone(), query: query.clone(), offset }
        };
        app.ask(request, move |reply| {
            let page = reply.and_then(|response| match response {
                Response::Addons(page) => Ok(page),
                _ => Err("unexpected reply".into()),
            });
            Message::Addons { query, offset, page }
        });
    }

    /// Handles the arrival of search results. Results for an earlier text are ignored.
    pub fn on_results(&mut self, query: &str, offset: usize, page: Result<Page, String>) {
        if self.query.as_deref() != Some(query) || self.loading != Some(offset) {
            return;
        }
        self.loading = None;
        match page {
            Ok(page) => {
                // The order can change between two requests
                for project in page.projects {
                    if !self.results.iter().any(|known| known.id == project.id) {
                        self.results.push(project);
                    }
                }
                self.next = page.next;
            }
            Err(error) => self.error = Some(capitalized(&error)),
        }
    }

    /// Asks the service what has to be installed for the picked projects, in the background.
    fn make_plan(&mut self, app: &App) {
        (self.planning, self.error) = (true, None);
        let projects = self.picked.clone();
        app.ask(Request::PlanAddons { world: self.world.clone(), projects: projects.clone() }, move |reply| {
            let plan = reply.and_then(|response| match response {
                Response::AddonPlan(plan) => Ok(plan),
                _ => Err("unexpected reply".into()),
            });
            Message::AddonPlan { projects, plan }
        });
    }

    /// Handles the arrival of the plan. Plans that are not wanted anymore are ignored.
    pub fn on_plan(&mut self, projects: &[String], plan: Result<Plan, String>) {
        if !self.planning || self.picked != projects {
            return;
        }
        self.planning = false;
        match plan {
            Ok(plan) => {
                self.scroll.set(0);
                (self.plan, self.focus) = (Some(plan), Some(true));
            }
            Err(error) => self.error = Some(capitalized(&error)),
        }
    }

    /// Handles a key press.
    pub fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        if key == KeyCode::Esc {
            return self.back();
        }
        if self.sent.is_some() || self.planning {
            return Step::Stay;
        }
        let last = self.results.len().saturating_sub(1);
        if !self.results.is_empty() {
            self.error = None;
        }
        match (self.focus, key) {
            (Some(yes), KeyCode::Enter | KeyCode::Char(' ')) => return self.press(app, yes),
            (Some(_), KeyCode::Up) if self.plan.is_some() => self.scroll.set(self.scroll.get().saturating_sub(1)),
            (Some(_), KeyCode::Down) if self.plan.is_some() => self.scroll.set(self.scroll.get() + 1),
            (Some(yes), KeyCode::Left | KeyCode::Right) => self.focus = Some(!yes),
            (Some(yes), KeyCode::Tab | KeyCode::BackTab) if self.plan.is_some() || self.only_updates => self.focus = Some(!yes),
            (Some(true), KeyCode::Tab) => self.focus = Some(false),
            (Some(false), KeyCode::BackTab) => self.focus = Some(true),
            (Some(_), KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab) if !self.only_updates => self.focus = None,
            (Some(_), _) => {}
            (None, KeyCode::Up) => self.selected = self.selected.saturating_sub(1),
            (None, KeyCode::Down) => self.selected = (self.selected + 1).min(last),
            (None, KeyCode::PageUp) => self.selected = self.selected.saturating_sub(10),
            (None, KeyCode::PageDown) => self.selected = (self.selected + 10).min(last),
            (None, KeyCode::Tab) => self.focus = Some(true),
            (None, KeyCode::BackTab) => self.focus = Some(false),
            // The results on screen are not the ones for the new text yet
            (None, KeyCode::Enter) if self.typed.is_some() => self.typed = Instant::now().checked_sub(TYPING_PAUSE),
            (None, KeyCode::Enter) if self.results.is_empty() => self.query = None,
            (None, KeyCode::Enter) => self.pick(app),
            (None, KeyCode::Char(_)) if self.search.len() >= 100 => {}
            (None, _) => {
                if self.search.on_key(key) {
                    self.typed = Some(Instant::now());
                }
            }
        }
        Step::Stay
    }

    /// Picks the selected result, or undoes that.
    fn pick(&mut self, app: &App) {
        let Some(project) = self.results.get(self.selected) else { return };
        self.error = None;
        if let Some(index) = self.picked.iter().position(|id| *id == project.id) {
            self.picked.remove(index);
        } else if self.resource_pack {
            // The server has one pack, which can be set again to get its newest version
            self.picked = vec![project.id.clone()];
            self.focus = Some(true);
        } else if self.installed(app, &project.id) == Some(None) {
            self.error = Some(format!("{} is installed already", project.title));
        } else {
            self.picked.push(project.id.clone());
        }
    }

    /// Goes back from the plan to the results, or closes the popup.
    fn back(&mut self) -> Step {
        let searches = self.plan.is_none() && !self.planning;
        if self.only_updates || searches || self.sent.is_some() {
            return Step::Close;
        }
        (self.plan, self.planning, self.focus, self.error) = (None, false, None, None);
        Step::Stay
    }

    /// Presses one of the buttons.
    fn press(&mut self, app: &mut App, yes: bool) -> Step {
        match &self.plan {
            _ if !yes => return self.back(),
            _ if self.sent.is_some() || self.planning => {}
            Some(plan) if plan.installs.is_empty() => {}
            Some(plan) => {
                let releases = plan.installs.iter().map(|install| install.release.clone()).collect();
                let command = Command::InstallAddons { world: self.world.clone(), releases };
                self.error = None;
                self.sent = Some(command.clone());
                app.send(command);
            }
            None if self.picked.is_empty() => {
                self.error = Some("Pick something from the list first, with Enter".into());
                self.focus = None;
            }
            None if self.resource_pack => {
                let command = Command::UseResourcePack(self.picked[0].clone());
                self.error = None;
                self.sent = Some(command.clone());
                app.send(command);
            }
            None => self.make_plan(app),
        }
        Step::Stay
    }

    /// Handles a turn of the mouse wheel, given as an arrow key.
    pub fn on_scroll(&mut self, app: &mut App, key: KeyCode) -> Step {
        if self.plan.is_none() && !self.only_updates {
            self.focus = None;
        }
        self.on_key(app, key)
    }

    /// Handles a click on a result, the search field or a button.
    pub fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match index {
            YES | NO => return self.press(app, index == YES),
            FIELD => self.focus = None,
            _ if !self.planning && self.plan.is_none() => {
                (self.focus, self.selected) = (None, index);
                self.pick(app);
            }
            _ => {}
        }
        Step::Stay
    }

    /// Draws the results or the plan.
    pub fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        if self.plan.is_some() || self.only_updates {
            return self.draw_plan(app, buffer, area);
        }
        let title = match &self.world {
            Some(world) => format!("Find data packs for {}", printable(world)),
            None if self.resource_pack => "Find a resource pack".into(),
            None if super::tabs::jar_type(app) == JarType::Fabric => "Find mods".into(),
            None => "Find plugins".into(),
        };
        let inner = window(buffer, area, 110, area.height.min(40), &title);
        let field = Rect::new(inner.x, inner.y, inner.width, 1);
        self.search.draw(buffer, field, self.focus.is_none());
        if self.search.is_empty() {
            text(buffer, inner.x + 3, inner.y, inner.width - 3, "Search Modrinth", FAINT, false);
        }
        let mut targets = vec![(field, FIELD)];

        let server = app.snapshot.config.as_ref().map(|config| match self.world {
            _ if self.resource_pack || self.world.is_some() => format!("Minecraft {}", config.server.version),
            _ => format!("{} {}", config.server.jar_type, config.server.version),
        });
        let server = server.unwrap_or_default();
        let (status, color) = match () {
            _ if self.error.is_some() => (self.error.clone().unwrap_or_default(), BAD),
            _ if self.sent.is_some() => ("One moment...".into(), GOLD),
            _ if self.planning => (format!("{} Checking what else is needed", spinner(app.tick)), GOLD),
            _ if self.results.is_empty() && self.loading.is_none() && self.next.is_none() && self.query.is_some() => {
                (format!("Nothing found that works with {server}"), MUTED)
            }
            _ if self.loading.is_some() || self.typed.is_some() => (format!("{} Searching", spinner(app.tick)), GOLD),
            _ if self.query.as_ref().is_some_and(|query| query.is_empty()) => (format!("Most popular for {server}"), MUTED),
            _ => (format!("Works with {server}"), MUTED),
        };
        text(buffer, inner.x, inner.y + 1, inner.width, &status, color, false);

        let body = Rect::new(inner.x, inner.y + 3, inner.width, inner.height.saturating_sub(7));
        let [list, details] = if body.width >= 84 {
            Layout::horizontal([Constraint::Fill(1), Constraint::Percentage(42)]).spacing(3).areas(body)
        } else {
            Layout::vertical([Constraint::Fill(1), Constraint::Length(if body.height > 12 { 5 } else { 3 })]).areas(body)
        };
        let rows = usize::from(list.height);
        let first = (self.selected + 1).saturating_sub(rows);
        for (row_index, (index, project)) in self.results.iter().enumerate().skip(first).take(rows).enumerate() {
            let line = Rect::new(list.x, list.y + row_index as u16, list.width, 1);
            let focused = index == self.selected;
            if focused {
                fill(buffer, line, ROW_SELECTED);
                if self.focus.is_none() {
                    text(buffer, line.x, line.y, 1, "▌", GRASS_LIGHT, false);
                }
            }
            let picked = self.picked.contains(&project.id);
            let (hint, hint_color) = match self.installed(app, &project.id) {
                Some(None) if self.resource_pack => ("in use".into(), GOOD),
                Some(None) => ("installed".into(), GOOD),
                Some(Some(_)) => ("update".into(), NOTICE),
                None => (short_count(project.downloads), FAINT),
            };
            text(buffer, line.x + 1, line.y, 1, if picked { "■" } else { "□" }, if picked { GRASS_LIGHT } else { FAINT }, false);
            let color = if focused || picked { TEXT } else { MUTED };
            let room = line.width.saturating_sub(hint.len() as u16 + 6);
            text(buffer, line.x + 3, line.y, room, &printable(&project.title), color, focused);
            text_right(buffer, line.right() - 2, line.y, &hint, hint_color, false);
            targets.push((line, index));
        }
        scrollbar(buffer, list, first, self.results.len());
        if let Some(project) = self.results.get(self.selected) {
            draw_details(buffer, details, project);
        }

        let label = if self.resource_pack {
            "Use this pack".to_string()
        } else if self.picked.is_empty() {
            "Install".to_string()
        } else { format!("Install {}", self.picked.len()) };
        targets.extend(buttons(buffer, inner, "Cancel", &label, GREEN_SURFACE, self.focus));
        targets
    }

    /// Draws what will be installed.
    fn draw_plan(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let mut lines: Vec<(String, String, Color)> = vec![];
        let plan = self.plan.clone().unwrap_or_default();
        for warning in &plan.warnings {
            lines.extend(wrap(&format!("! {}", printable(&capitalized(warning))), 56).into_iter().map(|line| (line, String::new(), NOTICE)));
        }
        for install in &plan.installs {
            lines.push((format!("{} {}", printable(&install.title), printable(&install.version)), size_text(install.size), TEXT));
            if let Some(parent) = &install.needed_by {
                lines.push((format!("  needed by {}", printable(parent)), String::new(), FAINT));
            } else if install.update {
                lines.push(("  replaces the installed version".into(), String::new(), FAINT));
            }
        }
        let error = self.error.as_deref().map(|error| wrap(error, 56)).unwrap_or_default();
        let shown = lines.len().max(1).min(usize::from(area.height).saturating_sub(error.len() + 9).max(1));
        let inner = window(buffer, area, 62, (shown + error.len()) as u16 + 9, "Ready to install?");
        let total = plan.installs.iter().map(|install| install.size).sum();
        let (status, color) = match () {
            _ if self.planning => (format!("{} Checking what is needed", spinner(app.tick)), GOLD),
            _ if self.sent.is_some() => ("One moment...".into(), GOLD),
            _ if self.plan.is_none() => (String::new(), MUTED),
            _ if plan.installs.is_empty() => ("There is nothing to install".into(), MUTED),
            _ => (format!("{} in total, from Modrinth", size_text(total)), MUTED),
        };
        text(buffer, inner.x, inner.y, inner.width, &status, color, false);
        let first = self.scroll.get().min(lines.len().saturating_sub(shown));
        self.scroll.set(first);
        for (row, (line, size, color)) in lines.iter().skip(first).take(shown).enumerate() {
            let y = inner.y + 2 + row as u16;
            text(buffer, inner.x, y, inner.width.saturating_sub(size.len() as u16 + 1), line, *color, false);
            text_right(buffer, inner.right(), y, size, FAINT, false);
        }
        scrollbar(buffer, Rect::new(inner.x, inner.y + 2, inner.width + 2, shown as u16), first, lines.len());
        for (row, line) in error.iter().enumerate() {
            text(buffer, inner.x, inner.y + 2 + (shown + row) as u16, inner.width, line, BAD, false);
        }
        let label = if plan.installs.is_empty() { "Install".to_string() } else { format!("Install {}", plan.installs.len()) };
        buttons(buffer, inner, if self.only_updates { "Cancel" } else { "Back" }, &label, GREEN_SURFACE, self.focus)
    }
}

/// Draws the description of a project, shortened to what fits.
fn draw_details(buffer: &mut Buffer, area: Rect, project: &Project) {
    let beta = if project.preview { " (beta)" } else { "" };
    let facts = format!("{}{beta} · {} · {} downloads", project.version, size_text(project.size), short_count(project.downloads));
    let mut lines = vec![];
    if area.height > 3 {
        lines.push((printable(&project.title), DIAMOND, true));
    }
    if area.height > 6 {
        lines.push((format!("by {}", printable(&project.author)), MUTED, false));
    }
    lines.push((printable(&facts), MUTED, false));
    let page = format!("modrinth.com/project/{}", project.slug);
    // Some descriptions contain line breaks, which would use up the little room there is
    let description = project.description.split_whitespace().collect::<Vec<_>>().join(" ");
    let description = wrap(&printable(&description), area.width.into());
    if area.height > 6 {
        lines.push((String::new(), TEXT, false));
    }
    let room = usize::from(area.height).saturating_sub(lines.len() + if area.height > 6 { 2 } else { 0 });
    lines.extend(description.into_iter().take(room).map(|line| (line, TEXT, false)));
    if area.height > 6 {
        lines.extend([(String::new(), TEXT, false), (printable(&page), FAINT, false)]);
    }
    let start = if area.height > 6 { 0 } else { 1 };
    for (row, (line, color, bold)) in lines.iter().enumerate().take(usize::from(area.height.saturating_sub(start))) {
        text(buffer, area.x, area.y + start + row as u16, area.width, line, *color, *bold);
    }
}

/// Formats a large number, such as `1.2M`.
fn short_count(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}K", count / 1_000),
        1_000_000..1_000_000_000 => format!("{:.1}M", count as f64 / 1e6),
        _ => format!("{:.1}B", count as f64 / 1e9),
    }
}
