//! Drawing the tabs.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::Color;

use super::app::{App, Target};
use super::popup::{printable, sftp_address};
use super::tabs::{self, Act, COMMON, Control, Tab, control};
use super::theme::*;
use super::widgets::*;
use crate::addons;
use crate::modrinth::split_link;
use crate::protocol::{Phase, Tone};
use crate::provisioner::cfgmaker::JarType;
use crate::server::log::clean;
use crate::server::pack::Link;
use crate::server::players::List;
use crate::worlds::backups::{Backup, KEPT_COPIES};
use crate::worlds::{World, WorldState};
use crate::worlds::archive::{RESERVED_SPACE, size_text};

/// The minimum number of columns the TUI needs.
const MIN_WIDTH: u16 = 64;
/// The minimum number of rows the TUI needs.
const MIN_HEIGHT: u16 = 20;

/// Draws the whole screen and records its clickable areas in [`App::targets`].
pub fn draw(app: &mut App, frame: &mut Frame) {
    let area = frame.area();
    let buffer = frame.buffer_mut();
    app.targets.clear();
    fill(buffer, area, BACKGROUND);

    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let middle = area.y + area.height / 2;
        text_centered(buffer, area, middle.saturating_sub(1), "Make the window a bit bigger", GOLD, true);
        let sizes = format!("{}x{}, needs {MIN_WIDTH}x{MIN_HEIGHT}", area.width, area.height);
        text_centered(buffer, area, middle, &sizes, MUTED, false);
        return;
    }

    let roomy = area.height >= 34;
    let [header_area, body, footer] =
        Layout::vertical([Constraint::Length(if roomy { 6 } else { 3 }), Constraint::Min(0), Constraint::Length(1)])
            .areas(area);
    header(buffer, header_area);

    let [sidebar, main] = Layout::horizontal([Constraint::Length(17), Constraint::Min(0)]).areas(body);
    draw_sidebar(app, buffer, sidebar);
    let main = if roomy { main.inner(Margin::new(1, 1)) } else { main };
    let gap = u16::from(roomy);
    match app.tab {
        _ if !app.loaded => {
            let message = match &app.lost {
                Some(_) => format!("{} Waiting for the server manager to start", spinner(app.tick)),
                None => format!("{} Connecting", spinner(app.tick)),
            };
            text_centered(buffer, main, main.y + main.height / 2, &message, GOLD, true);
        }
        Tab::Server => draw_server(app, buffer, main, gap),
        Tab::Console => draw_console(app, buffer, main),
        Tab::Players => draw_players(app, buffer, main, gap),
        Tab::Worlds => draw_worlds(app, buffer, main, gap),
        Tab::Backups => draw_backups(app, buffer, main, gap),
        Tab::Addons => draw_addons(app, buffer, main, gap),
        Tab::Settings => draw_settings(app, buffer, main),
        Tab::Diagnostics => draw_diagnostics(app, buffer, main, gap),
    }

    // A popup borrows the app while it draws, so it cannot stay inside the app
    let popups = std::mem::take(&mut app.popups);
    if let Some(popup) = popups.last() {
        popup.draw(app, buffer, body);
    }
    app.popups = popups;
    draw_toast(app, buffer, body);
    draw_footer(app, buffer, footer);
}

/// Draws the list of tabs.
fn draw_sidebar(app: &mut App, buffer: &mut Buffer, area: Rect) {
    fill(buffer, area, PANEL_DARK);
    let jar_type = tabs::jar_type(app);
    let shown = Tab::shown(jar_type);
    let tall = area.height >= shown.len() as u16 * 3;
    for (index, tab) in shown.into_iter().enumerate() {
        let selected = tab == app.tab;
        let height = if tall { 3 } else { 1 };
        let top = area.y + index as u16 * height + if tall { 0 } else { 1 };
        let line = Rect::new(area.x, top, area.width, height).intersection(area);
        if selected && tall {
            raised(buffer, line, GREEN_SURFACE);
        } else if selected {
            fill(buffer, line, GRASS_DARK);
        }
        let label = format!("{} {}", if selected { "■" } else { "·" }, tab.label(jar_type));
        let y = line.y + line.height / 2;
        text(buffer, line.x + 2, y, line.width - 3, &label, if selected { TEXT } else { MUTED }, selected);
        app.targets.push((line, Target::Tab(tab)));
    }
}

/// Draws the notification, or a warning while the service cannot be reached.
fn draw_toast(app: &App, buffer: &mut Buffer, area: Rect) {
    let lost = app.lost.as_ref().filter(|_| app.loaded).map(|_| "Lost the connection to the server manager, trying again".to_string());
    let (tone, message) = match (&lost, &app.toast) {
        (Some(message), _) => (Tone::Bad, message),
        (None, Some((tone, message, _))) => (*tone, message),
        _ => return,
    };
    let width = (area.width - 4).min(60);
    let mut lines = wrap(message, usize::from(width) - 6);
    lines.truncate(6);
    let used = lines.iter().map(|line| line.chars().count()).max().unwrap_or(0) as u16 + 6;
    let height = lines.len() as u16 + 2;
    let spot = Rect::new(area.right() - used - 1, area.bottom().saturating_sub(height + 1), used, height);
    let surface = if tone == Tone::Bad { RED_SURFACE } else { GREEN_SURFACE };
    raised(buffer, spot, surface);
    for (row, line) in lines.iter().enumerate() {
        text(buffer, spot.x + 3, spot.y + 1 + row as u16, used - 4, line, TEXT, true);
    }
}

/// Draws the available keys and the job in progress.
fn draw_footer(app: &App, buffer: &mut Buffer, area: Rect) {
    fill(buffer, area, PANEL_DARK);
    let keys: &[(&str, &str)] = match (app.popups.last(), app.tab) {
        (Some(popup), _) => popup.keys(),
        (_, Tab::Console) if !app.suggestions().words.is_empty() => {
            &[("▲ ▼", "choose"), ("Tab", "complete"), ("Enter", "send"), ("Ctrl+▲ ▼", "history")]
        }
        (_, Tab::Console) if !app.console.input.is_empty() => {
            &[("Enter", "send"), ("◀ ▶", "move"), ("Esc", "clear"), ("Ctrl+▲ ▼", "history")]
        }
        (_, Tab::Console) => &[("Enter", "send"), ("Ctrl+▲ ▼", "history"), ("PgUp PgDn", "scroll"), ("Tab", "next tab"), ("Ctrl+C", "disconnect")],
        (_, Tab::Diagnostics) => &[("Tab", "next tab"), ("Q", "disconnect")],
        _ => &[("Tab", "next tab"), ("▲ ▼", "move"), ("Enter", "select"), ("Q", "disconnect")],
    };
    let mut x = area.x + 1;
    for (key, action) in keys {
        x = text(buffer, x, area.y, area.right().saturating_sub(x), key, GRASS_LIGHT, true);
        x = text(buffer, x + 1, area.y, area.right().saturating_sub(x + 1), action, MUTED, false) + 3;
    }
    // The job in progress is visible in every tab
    let job = app.snapshot.side_job.as_ref().or(app.snapshot.main_job.as_ref());
    let status = match job {
        Some(job) => {
            let percent = job.progress.map(|progress| format!(" {:.0}%", progress * 100.0)).unwrap_or_default();
            format!("{} {}{percent}", spinner(app.tick), job.title)
        }
        None if app.working > 0 => format!("{} One moment", spinner(app.tick)),
        None => return,
    };
    let start = area.right().saturating_sub(status.chars().count() as u16 + 1);
    if start > x {
        text(buffer, start, area.y, area.width, &status, GOLD, true);
    }
}

/// Returns whether an item is focused and no popup covers it.
fn is_focused(app: &App, act: &Act) -> bool {
    app.popups.is_empty() && app.focused().as_ref() == Some(act)
}

/// Returns the position of an item in the open tab.
fn index_of(app: &App, act: &Act) -> usize {
    tabs::items(app).iter().position(|item| item == act).unwrap_or(0)
}

/// Draws a button for one of the tab's items, and makes it clickable.
fn item_button(app: &mut App, buffer: &mut Buffer, area: Rect, label: &str, surface: Surface, act: Act) {
    button(buffer, area, label, surface, is_focused(app, &act));
    app.targets.push((area, Target::Item(index_of(app, &act))));
}

/// A line of a list.
enum Line {
    /// An item that can be selected.
    Item(Act),
    /// A heading.
    Heading(String),
    /// A remark.
    Note(String),
    /// An empty line.
    Gap,
}

/// Draws the part of a list around the focused line. `draw` fills in the row of an item.
fn draw_list(app: &mut App, buffer: &mut Buffer, area: Rect, lines: &[Line], draw: impl Fn(&mut App, &mut Buffer, Rect, &Act, bool)) {
    let height = usize::from(area.height);
    if height == 0 {
        return;
    }
    let focused = app.focused();
    let position = lines.iter().position(|line| matches!(line, Line::Item(act) if Some(act) == focused.as_ref()));
    let scroll = &mut app.scroll[app.tab as usize];
    match position {
        // Keeps the headings above the first item in view
        Some(position) if !lines[..position].iter().any(|line| matches!(line, Line::Item(_))) => *scroll = 0,
        Some(position) => *scroll = (*scroll).clamp((position + 1).saturating_sub(height), position),
        None => *scroll = 0,
    }
    *scroll = (*scroll).min(lines.len().saturating_sub(height));
    let first = *scroll;
    let wide = lines.len() > height;
    let popups_closed = app.popups.is_empty();
    for (row, line) in lines.iter().skip(first).take(height).enumerate() {
        let spot = Rect::new(area.x, area.y + row as u16, area.width - u16::from(wide), 1);
        match line {
            Line::Gap => {}
            Line::Heading(heading) => {
                text(buffer, spot.x + 2, spot.y, spot.width - 2, heading, GOLD, true);
            }
            Line::Note(note) => {
                text(buffer, spot.x + 2, spot.y, spot.width - 2, note, FAINT, false);
            }
            Line::Item(act) => {
                let focused = popups_closed && Some(act) == focused.as_ref();
                if focused {
                    fill(buffer, spot, ROW_SELECTED);
                    text(buffer, spot.x, spot.y, 1, "▌", GRASS_LIGHT, false);
                }
                app.targets.push((spot, Target::Item(index_of(app, act))));
                draw(app, buffer, spot, act, focused);
            }
        }
    }
    scrollbar(buffer, area, first, lines.len());
}

/// Returns the space for rows inside a panel, which is wider than the space for text.
fn row_area(panel: Rect) -> Rect {
    Rect::new(panel.x - 2, panel.y, panel.width + 4, panel.height)
}

// ---- Server ----

/// Draws the Server tab.
fn draw_server(app: &mut App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let [status, power, version, activity] =
        Layout::vertical([Constraint::Length(6), Constraint::Length(3), Constraint::Length(4), Constraint::Min(0)])
            .spacing(gap)
            .areas(area);
    draw_status(app, buffer, status);

    let phase = app.snapshot.phase;
    let busy = app.snapshot.main_job.is_some();
    let (label, surface) = match phase {
        Phase::Stopped if busy => ("Cancel", STONE_SURFACE),
        Phase::Stopped => ("Start Server", GREEN_SURFACE),
        Phase::Starting => ("Cancel", RED_SURFACE),
        Phase::Running => ("Stop Server", RED_SURFACE),
        Phase::Stopping if busy => ("Stopping...", STONE_SURFACE),
        Phase::Stopping => ("Force Stop", RED_SURFACE),
    };
    if phase == Phase::Running {
        let [stop, restart] = Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)]).spacing(1).areas(power);
        item_button(app, buffer, stop, label, surface, Act::Power);
        item_button(app, buffer, restart, "Restart", STONE_SURFACE, Act::Restart);
    } else {
        item_button(app, buffer, power, label, surface, Act::Power);
    }

    let inner = panel(buffer, version, "Version");
    if app.snapshot.restart_needed {
        text_right(buffer, version.right() - 2, version.y, " Restart to apply ", NOTICE, true);
    }
    let lines = [Line::Item(Act::JarType), Line::Item(Act::Version)];
    draw_list(app, buffer, row_area(inner), &lines, |app, buffer, line, act, focused| {
        let server = app.snapshot.config.as_ref().map(|config| &config.server);
        let (label, value, color) = match act {
            Act::JarType => ("Jar type", server.map(|server| server.jar_type.to_string()), TEXT),
            _ => ("Minecraft", server.map(|server| server.version.clone()), DIAMOND),
        };
        text(buffer, line.x + 2, line.y, 14, label, if focused { TEXT } else { MUTED }, focused);
        let missing = if app.snapshot.config_error.is_some() { "invalid config" } else { "loading..." };
        let color = if value.is_some() { color } else { FAINT };
        text(buffer, line.x + 16, line.y, 26, value.as_deref().unwrap_or(missing), color, true);
        if focused {
            text_right(buffer, line.right() - 2, line.y, "Enter to change", MUTED, false);
        }
    });
    draw_activity(app, buffer, activity);
}

/// Draws the panel with the state of the server.
fn draw_status(app: &App, buffer: &mut Buffer, area: Rect) {
    let inner = panel(buffer, area, "Status");
    let snapshot = &app.snapshot;
    let phase = snapshot.phase;
    let preparing = phase == Phase::Stopped && snapshot.main_job.as_ref().is_some_and(|job| job.title.contains("tarting"));
    let (icon, name, color) = match phase {
        _ if preparing => (spinner(app.tick), "Preparing", GOLD),
        Phase::Stopped if snapshot.crash.is_some() => ("●", "Crashed", BAD),
        Phase::Stopped => ("●", "Stopped", BAD),
        Phase::Starting => (spinner(app.tick), "Starting", GOLD),
        Phase::Running => ("●", "Running", GOOD),
        Phase::Stopping => (spinner(app.tick), "Stopping", GOLD),
    };
    let x = text(buffer, inner.x, inner.y, 2, icon, color, true);
    text(buffer, x + 1, inner.y, 20, name, color, true);

    let listed = snapshot.worlds.iter().any(|world| world.active);
    let world = if listed { format!("World {}", snapshot.active_world) } else { "New world on start".into() };
    // A running server can differ from the selected settings
    let selected = snapshot.config.as_ref().map(|config| &config.server);
    let half = inner.width / 2 - 1;
    if let Some(server) = snapshot.launched.as_ref().filter(|_| phase != Phase::Stopped).or(selected) {
        text(buffer, inner.x, inner.y + 1, half, &format!("{} {}", server.jar_type, server.version), TEXT, false);
    }
    text(buffer, inner.x, inner.y + 2, half, &world, MUTED, false);
    let low = snapshot.stats.disk_total > 0 && snapshot.stats.disk_free < RESERVED_SPACE * 4;
    let (detail, color) = match phase {
        _ if low => (format!("Only {} of disk space left!", size_text(snapshot.stats.disk_free)), BAD),
        Phase::Running => (format!("Up {}", duration(snapshot.uptime)), MUTED),
        _ => (String::new(), MUTED),
    };
    text(buffer, inner.x, inner.y + 3, half, &detail, color, low);

    let label_x = inner.x + inner.width / 2;
    let value_x = label_x + 11;
    let width = inner.right().saturating_sub(value_x);
    for (row, label) in ["Players", "Whitelist", "Port", "Memory"].iter().enumerate() {
        text(buffer, label_x, inner.y + row as u16, 10, label, MUTED, false);
    }
    match snapshot.players.filter(|_| phase == Phase::Running) {
        Some(players) => {
            let count = format!("{} / {}", players.online, players.max);
            let color = if players.online > 0 { GOOD } else { TEXT };
            let end = text(buffer, value_x, inner.y, width, &count, color, true);
            let bar_width = inner.right().saturating_sub(end + 2).min(10);
            let ratio = players.online as f64 / players.max.max(1) as f64;
            bar(buffer, end + 2, inner.y, bar_width, ratio, XP, XP_EMPTY);
        }
        None => {
            let value = if phase == Phase::Running { "unknown" } else { "-" };
            text(buffer, value_x, inner.y, width, value, FAINT, false);
        }
    }
    let (whitelist, color) = match snapshot.whitelist {
        Some(true) => ("On", GOOD),
        Some(false) => ("Off", TEXT),
        None => ("-", FAINT),
    };
    text(buffer, value_x, inner.y + 1, width, whitelist, color, true);
    text(buffer, value_x, inner.y + 2, width, &snapshot.minecraft_port, TEXT, false);
    let used = snapshot.stats.server_memory.back().copied().filter(|_| phase != Phase::Stopped);
    let memory = match used {
        Some(used) => format!("{} / {}", gibibytes(used), gibibytes(snapshot.memory_limit)),
        None => gibibytes(snapshot.memory_limit),
    };
    text(buffer, value_x, inner.y + 3, width, &memory, TEXT, false);
}

/// Draws the most recent events and the progress of the current job.
fn draw_activity(app: &App, buffer: &mut Buffer, area: Rect) {
    if area.height < 3 {
        return;
    }
    let inner = panel(buffer, area, "Activity");
    let job = app.snapshot.main_job.as_ref().or(app.snapshot.side_job.as_ref());
    let rows = usize::from(inner.height - u16::from(job.is_some()));

    if app.snapshot.activity.is_empty() && job.is_none() {
        text(buffer, inner.x, inner.y, inner.width, "Nothing going on yet", FAINT, false);
    }
    let mut lines: Vec<(Color, String)> = vec![];
    for entry in app.snapshot.activity.iter().rev() {
        let (prefix, color) = match entry.tone {
            Tone::Info => ("› ", TEXT),
            Tone::Log => ("  ", log_color(&entry.text, FAINT)),
            Tone::Good => ("✓ ", GOOD),
            Tone::Bad => ("✗ ", BAD),
        };
        let message = if entry.tone == Tone::Log { short_log(&entry.text) } else { &entry.text };
        let mut wrapped = wrap(&clean(message), inner.width.saturating_sub(2) as usize);
        for (index, line) in wrapped.iter_mut().enumerate() {
            *line = format!("{}{line}", if index == 0 { prefix } else { "  " });
        }
        lines.extend(wrapped.into_iter().rev().map(|line| (color, line)));
        if lines.len() >= rows {
            break;
        }
    }
    // The lines are in reverse order, so this drops the oldest ones
    lines.truncate(rows);
    for (row, (color, line)) in lines.iter().rev().enumerate() {
        text(buffer, inner.x, inner.y + row as u16, inner.width, line, *color, false);
    }

    if let Some(job) = job {
        let y = inner.bottom() - 1;
        let label = match job.progress {
            _ if !job.detail.is_empty() => job.detail.clone(),
            Some(progress) => format!("{:.0}%", progress * 100.0),
            None => String::new(),
        };
        let label_width = if label.is_empty() { 0 } else { label.chars().count() as u16 + 2 };
        let width = inner.width.saturating_sub(label_width);
        match job.progress {
            Some(progress) => bar(buffer, inner.x, y, width, progress, XP, XP_EMPTY),
            None => {
                // Without a known length, a lit patch moves along the bar
                bar(buffer, inner.x, y, width, 0.0, XP, XP_EMPTY);
                let head = (app.tick * 2 % (width as usize + 10)) as u16;
                for column in head.saturating_sub(10)..head.min(width) {
                    text(buffer, inner.x + column, y, 1, "■", XP, false);
                }
            }
        }
        text_right(buffer, inner.right(), y, &label, TEXT, false);
    }
}

// ---- Console ----

/// Draws the Console tab.
fn draw_console(app: &App, buffer: &mut Buffer, area: Rect) {
    let [output, input] = Layout::vertical([Constraint::Min(0), Constraint::Length(3)]).areas(area);
    let inner = panel(buffer, output, "Console");
    let inner = Rect::new(inner.x - 1, inner.y, inner.width + 2, inner.height);
    let console = &app.console;
    let rows = usize::from(inner.height);
    if console.lines.is_empty() {
        text(buffer, inner.x, inner.y, inner.width, "The server's output shows up here", FAINT, false);
    }
    // Scrolling ends with the oldest line at the top
    let scroll = console.scroll.min(console.lines.len().saturating_sub(rows));
    let mut lines: Vec<(Color, String)> = vec![];
    for line in console.lines.iter().rev().skip(scroll) {
        let color = if line.starts_with("> ") { GRASS_LIGHT } else { log_color(line, MUTED) };
        let wrapped = wrap(&clean(line), inner.width.into());
        lines.extend(wrapped.into_iter().rev().map(|line| (color, line)));
        if lines.len() >= rows {
            break;
        }
    }
    lines.truncate(rows);
    for (row, (color, line)) in lines.iter().rev().enumerate() {
        text(buffer, inner.x, inner.y + row as u16, inner.width, line, *color, false);
    }
    if scroll > 0 {
        text_right(buffer, output.right() - 2, output.y, " End to see the newest ", NOTICE, true);
    }

    raised(buffer, input, PANEL_SURFACE);
    let line = Rect::new(input.x + 2, input.y + 1, input.width - 4, 1);
    fill(buffer, line, PANEL_DARK);
    if app.snapshot.phase == Phase::Stopped {
        text(buffer, line.x + 1, line.y, line.width - 2, "Start the server to type commands", FAINT, false);
        return;
    }
    text(buffer, line.x + 1, line.y, 1, ">", GRASS_LIGHT, true);
    console.input.draw(buffer, Rect::new(line.x + 2, line.y, line.width - 2, 1), true);
    if console.input.is_empty() {
        text(buffer, line.x + 5, line.y, 30, "Type a command", FAINT, false);
    }
    draw_suggestions(app, buffer, output);
}

/// Draws the suggestions for the typed command over the bottom of an area.
fn draw_suggestions(app: &App, buffer: &mut Buffer, area: Rect) {
    const ROWS: usize = 8;
    let suggestions = app.suggestions();
    let (words, values) = (&suggestions.words, &suggestions.values);
    let highlighted = app.console.highlighted.min(words.len().saturating_sub(1));
    if words.is_empty() && values.is_empty() {
        return;
    }
    let rows = words.len().min(ROWS).min(usize::from(area.height).saturating_sub(5));
    let list = Rect::new(area.x, area.bottom().saturating_sub((rows + usize::from(!values.is_empty())) as u16 + 2), area.width, 0);
    let list = Rect { height: area.bottom() - list.y, ..list };
    let inner = panel(buffer, list, "Suggestions");
    if words.len() > 1 {
        text_right(buffer, list.right() - 2, list.y, &format!(" {} of {} ", highlighted + 1, words.len()), MUTED, false);
    }
    let first = (highlighted + 1).saturating_sub(rows);
    let widest = words.iter().skip(first).take(rows).map(|suggestion| suggestion.word.chars().count()).max().unwrap_or(0);
    let column = (widest as u16 + 2).min(inner.width / 2);
    for (row, (index, suggestion)) in words.iter().enumerate().skip(first).take(rows).enumerate() {
        let line = Rect::new(inner.x - 2, inner.y + row as u16, inner.width + 4, 1);
        let focused = index == highlighted;
        if focused {
            fill(buffer, line, ROW_SELECTED);
            text(buffer, line.x, line.y, 1, "▌", GRASS_LIGHT, false);
        }
        text(buffer, inner.x, line.y, column - 1, &suggestion.word, if focused { TEXT } else { DIAMOND }, focused);
        text(buffer, inner.x + column, line.y, inner.width.saturating_sub(column + 1), &suggestion.hint, FAINT, false);
    }
    scrollbar(buffer, Rect::new(inner.x, inner.y, inner.width + 2, rows as u16), first, words.len());
    if !values.is_empty() {
        text(buffer, inner.x, inner.y + rows as u16, inner.width, &values.join("  or  "), MUTED, false);
    }
}

/// Returns the color for a log line: red for errors, gold for warnings, and `normal` otherwise.
fn log_color(line: &str, normal: Color) -> Color {
    let start: String = line.chars().take(60).collect();
    match () {
        _ if start.contains("ERROR") || start.contains("FATAL") || start.contains("SEVERE") => BAD,
        _ if start.contains("WARN") => GOLD,
        _ => normal,
    }
}

/// Returns a log line without its time and source, if it is an ordinary message.
fn short_log(line: &str) -> &str {
    line.split_once("INFO]: ").or_else(|| line.split_once("[INFO] ")).map_or(line, |(_, message)| message)
}

// ---- Players ----

/// Draws the Players tab.
fn draw_players(app: &mut App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let [top, list] = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).spacing(gap).areas(area);
    let [whitelist, add] = Layout::horizontal([Constraint::Fill(1); 2]).spacing(1).areas(top);
    let (label, surface) = match app.snapshot.whitelist {
        Some(true) => ("Whitelist: On", GREEN_SURFACE),
        Some(false) => ("Whitelist: Off", STONE_SURFACE),
        None => ("Turn on whitelist", STONE_SURFACE),
    };
    item_button(app, buffer, whitelist, label, surface, Act::Whitelist);
    item_button(app, buffer, add, "Add Player", STONE_SURFACE, Act::AddPlayer);

    let online = app.snapshot.player_list.iter().filter(|player| player.online).count();
    let inner = panel(buffer, list, &format!("Players, {online} online"));
    let rows = row_area(inner);
    if app.snapshot.player_list.is_empty() {
        let hint = "Nobody has joined yet. Add players to let them in while the whitelist is on.";
        for (row, line) in wrap(hint, inner.width.into()).iter().enumerate() {
            text(buffer, inner.x, inner.y + row as u16, inner.width, line, FAINT, false);
        }
        return;
    }
    let columns = |line: Rect| [line.right() - 32, line.right() - 21, line.right() - 11];
    let title = Rect::new(rows.x, rows.y, rows.width, 1);
    for (x, label) in columns(title).into_iter().zip(["Whitelist", "Operator", "Banned"]) {
        text(buffer, x, title.y, 10, label, FAINT, false);
    }
    let rows = Rect::new(rows.x, rows.y + 1, rows.width, rows.height.saturating_sub(1));
    let lines: Vec<Line> =
        app.snapshot.player_list.iter().map(|player| Line::Item(Act::Player(player.name.clone()))).collect();
    draw_list(app, buffer, rows, &lines, |app, buffer, line, act, focused| {
        let Act::Player(name) = act else { return };
        let Some(player) = app.snapshot.player_list.iter().find(|player| player.name == *name).cloned() else { return };
        let (dot, color) = if player.online { ("●", GOOD) } else { ("○", FAINT) };
        text(buffer, line.x + 2, line.y, 1, dot, color, false);
        let color = if player.banned { BAD } else if player.online || focused { TEXT } else { MUTED };
        let room = columns(line)[0].saturating_sub(line.x + 5);
        text(buffer, line.x + 4, line.y, room, name, color, focused || player.online);
        let switches = [
            (List::Whitelist, player.whitelisted),
            (List::Operators, player.operator),
            (List::Bans, player.banned),
        ];
        for (x, (list, on)) in columns(line).into_iter().zip(switches) {
            toggle(buffer, x, line.y, on);
            app.targets.push((Rect::new(x, line.y, 8, 1), Target::Act(Act::TogglePlayer(name.clone(), list))));
        }
    });
}

// ---- Worlds ----

/// Draws the Worlds tab.
fn draw_worlds(app: &mut App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let downloads = !app.snapshot.downloads.is_empty();
    let [top, list, ready] =
        Layout::vertical([Constraint::Length(3), Constraint::Min(0), Constraint::Length(if downloads { 4 } else { 0 })])
            .spacing(gap)
            .areas(area);
    let [create, upload] = Layout::horizontal([Constraint::Fill(1); 2]).spacing(1).areas(top);
    item_button(app, buffer, create, "Create World", GREEN_SURFACE, Act::NewWorld);
    item_button(app, buffer, upload, "Upload World", STONE_SURFACE, Act::UploadWorld);

    let inner = panel(buffer, list, "Worlds");
    if app.snapshot.restart_needed {
        text_right(buffer, list.right() - 2, list.y, " Restart to apply ", NOTICE, true);
    }
    let (deleted, worlds): (Vec<&World>, Vec<&World>) =
        app.snapshot.worlds.iter().partition(|world| world.state == WorldState::OnlyBackups);
    let item = |world: &&World| Line::Item(Act::World(world.name.clone()));
    let mut lines: Vec<Line> = worlds.iter().map(item).collect();
    if worlds.is_empty() {
        lines.push(Line::Note("No worlds, the next start makes a new one".into()));
    }
    if !deleted.is_empty() {
        lines.extend([Line::Gap, Line::Heading("Deleted worlds (only backups are left)".into())]);
        lines.extend(deleted.iter().map(item));
    }
    draw_list(app, buffer, row_area(inner), &lines, |app, buffer, line, act, focused| {
        let Act::World(name) = act else { return };
        let Some(world) = app.snapshot.worlds.iter().find(|world| world.name == *name) else { return };
        let (dot, color) = if world.active { ("■", GRASS_LIGHT) } else { ("□", FAINT) };
        text(buffer, line.x + 2, line.y, 1, dot, color, false);
        let color = if world.active || focused { TEXT } else { MUTED };
        let mut details = vec![];
        match world.state {
            WorldState::Ready => details.extend(world.version.clone()),
            WorldState::New => details.push("new, made on next start".into()),
            WorldState::OnlyBackups => {}
        }
        if world.hardcore {
            details.push("hardcore".into());
        }
        if world.backups > 0 {
            details.push(format!("{} backup{}", world.backups, if world.backups == 1 { "" } else { "s" }));
        }
        if world.active {
            details.push("active".into());
        }
        let details = details.join(" · ");
        let room = line.width.saturating_sub(details.chars().count() as u16 + 8);
        text(buffer, line.x + 4, line.y, room, name, color, world.active || focused);
        text_right(buffer, line.right() - 2, line.y, &details, if world.active { GOOD } else { FAINT }, false);
    });
    draw_downloads(app, buffer, ready);
}

/// Draws the files that are ready to download, their address and the time until they are deleted.
fn draw_downloads(app: &App, buffer: &mut Buffer, area: Rect) {
    if area.height < 3 {
        return;
    }
    let inner = panel(buffer, area, "Ready to download");
    let left = app.snapshot.downloads_cleared_in.map(|seconds| format!(" removed in {}:{:02} ", seconds / 60, seconds % 60));
    text_right(buffer, area.right() - 2, area.y, &left.unwrap_or_default(), GOLD, false);
    let files: Vec<String> =
        app.snapshot.downloads.iter().map(|(name, size)| format!("{} ({})", printable(name), size_text(*size))).collect();
    text(buffer, inner.x, inner.y, inner.width, &files.join(", "), TEXT, false);
    let address = format!("{}/download", sftp_address(app));
    text(buffer, inner.x, inner.y + 1, inner.width, &address, DIAMOND, false);
}

// ---- Backups ----

/// Draws the Backups tab.
fn draw_backups(app: &mut App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let downloads = !app.snapshot.downloads.is_empty();
    let [top, options, list, ready] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(5),
        Constraint::Min(0),
        Constraint::Length(if downloads { 4 } else { 0 }),
    ])
    .spacing(gap)
    .areas(area);
    item_button(app, buffer, top, "Back Up Now", GREEN_SURFACE, Act::BackUp);

    let inner = panel(buffer, options, "Automatic backups");
    let rows = row_area(inner);
    let lines = [Line::Item(Act::BackupTimes), Line::Item(Act::BackupKeep)];
    let backups = app.snapshot.config.as_ref().map(|config| config.backups.clone()).unwrap_or_default();
    let (count, keep) = (backups.times.len() as u64, backups.keep as u64);
    let times = backups.times.iter().map(|time| time.to_string()).collect::<Vec<_>>().join(", ");
    // The scroll position belongs to the list of backups, not to these two rows
    let scroll = app.scroll[app.tab as usize];
    draw_list(app, buffer, Rect::new(rows.x, rows.y, rows.width, 2), &lines, |app, buffer, line, act, focused| {
        let next = app.snapshot.next_backup.map(|left| format!("next in {}", duration(left))).unwrap_or_else(|| "Enter to set".into());
        let (label, value) = match act {
            Act::BackupTimes if count == 0 => ("Daily at", "Off".into()),
            Act::BackupTimes if times.len() + 16 > usize::from(line.width) => ("Daily at", format!("{count} times")),
            Act::BackupTimes => ("Daily at", times.clone()),
            _ => ("Keep", format!("{keep} per world")),
        };
        text(buffer, line.x + 2, line.y, 10, label, if focused { TEXT } else { MUTED }, focused);
        if *act == Act::BackupKeep {
            chooser(buffer, line.x + 14, line.y, &value, focused);
        } else {
            text(buffer, line.x + 14, line.y, line.width - 14, &value, TEXT, focused);
            if value.len() + next.len() + 18 <= usize::from(line.width) {
                text_right(buffer, line.right() - 2, line.y, &next, FAINT, false);
            }
        }
    });
    app.scroll[app.tab as usize] = scroll;
    let covers = match count {
        0 => format!("Tip: one time a day would cover about {}", period(1440 * keep)),
        _ => format!("{keep} backup{} about {}", if keep == 1 { " covers" } else { "s cover" }, period(1440 * keep / count)),
    };
    text(buffer, inner.x, rows.y + 2, inner.width, &covers, FAINT, false);

    let inner = panel(buffer, list, &format!("Backups of {}", app.snapshot.active_world));
    let (normal, copies) = tabs::backups(app);
    let item = |backup: &&Backup| Line::Item(Act::Backup(backup.file.clone()));
    let mut lines = vec![Line::Heading(format!("Backups ({})", kept(backups.keep)))];
    lines.extend(normal.iter().map(item));
    if normal.is_empty() {
        lines.push(Line::Note("This world has no backups yet".into()));
    }
    lines.extend(leftover(normal.len(), backups.keep));
    if !copies.is_empty() {
        lines.extend([Line::Gap, Line::Heading(format!("Safety copy ({})", kept(KEPT_COPIES)))]);
        lines.push(Line::Note("Lets you undo a load or a version change".into()));
        lines.extend(copies.iter().map(item));
        lines.extend(leftover(copies.len(), KEPT_COPIES));
    }
    draw_list(app, buffer, row_area(inner), &lines, |app, buffer, line, act, focused| {
        let Act::Backup(file) = act else { return };
        let Some(backup) = app.snapshot.backups.iter().find(|backup| backup.file == *file) else { return };
        let color = if focused { TEXT } else { MUTED };
        text(buffer, line.x + 2, line.y, 28, &backup.time, color, focused);
        let size = size_text(backup.size);
        let details = match &backup.reason {
            Some(reason) if reason.len() + size.len() + 37 <= usize::from(line.width) => format!("{reason} · {size}"),
            _ => size,
        };
        text_right(buffer, line.right() - 2, line.y, &details, FAINT, false);
    });
    draw_downloads(app, buffer, ready);
}

/// Describes how many backups of a kind are kept.
fn kept(count: usize) -> String {
    if count == 1 { "only the newest is kept".into() } else { format!("the newest {count} are kept") }
}

/// Returns a remark if there are more backups of a kind than are kept, as the service only deletes
/// old ones after it makes a new backup.
fn leftover(count: usize, keep: usize) -> Option<Line> {
    let extra = count.checked_sub(keep.max(1)).filter(|extra| *extra > 0)?;
    let subject = if extra == 1 { "The oldest is".into() } else { format!("The oldest {extra} are") };
    Some(Line::Note(format!("{subject} deleted at the next backup")))
}

// ---- Plugins and mods ----

/// Draws the Plugins or Mods tab.
fn draw_addons(app: &mut App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let jar_type = tabs::jar_type(app);
    let Some(folder) = addons::folder(jar_type) else { return };
    let [top, list] = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).spacing(gap).areas(area);
    let title = if jar_type == JarType::Fabric { "Mods" } else { "Plugins" };
    let updates = app.updates(None).len();
    let columns = Layout::horizontal(vec![Constraint::Fill(1); if updates > 0 { 3 } else { 2 }]).spacing(1).split(top);
    item_button(app, buffer, columns[0], &format!("Find {title}"), GREEN_SURFACE, Act::BrowseAddons);
    item_button(app, buffer, columns[1], "Upload", STONE_SURFACE, Act::UploadAddon);
    if updates > 0 {
        item_button(app, buffer, columns[2], &format!("Update {updates}"), STONE_SURFACE, Act::UpdateAddons);
    }
    let inner = panel(buffer, list, title);
    if app.snapshot.phase != Phase::Stopped {
        text_right(buffer, list.right() - 2, list.y, " Stop the server to change ", NOTICE, true);
    }
    if app.snapshot.addons.is_empty() {
        text(buffer, inner.x, inner.y, inner.width, &format!("No {folder} yet"), FAINT, false);
    }
    let lines: Vec<Line> = app.snapshot.addons.iter().map(|addon| Line::Item(Act::Addon(addon.file.clone()))).collect();
    draw_list(app, buffer, row_area(inner), &lines, |app, buffer, line, act, focused| {
        let Act::Addon(file) = act else { return };
        let Some(addon) = app.snapshot.addons.iter().find(|addon| addon.file == *file) else { return };
        let color = if focused { TEXT } else if addon.enabled { MUTED } else { FAINT };
        let end = text(buffer, line.x + 2, line.y, 30, &printable(&addon.name), color, focused);
        text(buffer, end + 1, line.y, 16, &printable(&addon.version), DIAMOND, false);
        let outdated = app.origins.get(file).is_some_and(|origin| origin.update.is_some());
        let (hint, color) = match () {
            _ if !addon.enabled => ("disabled".into(), NOTICE),
            _ if outdated => ("update available".into(), GOLD),
            _ => (size_text(addon.size), FAINT),
        };
        text_right(buffer, line.right() - 2, line.y, &hint, color, false);
    });
}

// ---- Settings ----

/// Draws the row with the times of day for restarts.
fn draw_restart_times(app: &App, buffer: &mut Buffer, line: Rect, focused: bool) {
    let times = app.snapshot.config.as_ref().map(|config| config.restarts.times.clone()).unwrap_or_default();
    let x = line.x + 25.min(line.width / 2);
    let all = times.iter().map(|time| time.to_string()).collect::<Vec<_>>().join(", ");
    let value = match times.len() {
        0 => "Off".into(),
        count if all.len() + 2 > usize::from(line.right().saturating_sub(x)) => format!("{count} times"),
        _ => all,
    };
    text(buffer, line.x + 2, line.y, 20, "Restart daily at", if focused { TEXT } else { MUTED }, focused);
    let end = text(buffer, x, line.y, line.right().saturating_sub(x), &value, TEXT, focused);
    let hint = app.snapshot.next_restart.map_or_else(|| "Enter to set".into(), |left| format!("in {}", duration(left)));
    if end + hint.len() as u16 + 4 <= line.right() {
        text_right(buffer, line.right() - 2, line.y, &hint, FAINT, false);
    }
}

/// Draws the Settings tab.
fn draw_settings(app: &mut App, buffer: &mut Buffer, area: Rect) {
    let inner = panel(buffer, area, "Settings");
    if app.snapshot.restart_needed {
        text_right(buffer, area.right() - 2, area.y, " Restart to apply ", NOTICE, true);
    }
    let (common, advanced) = tabs::settings(app);
    let item = |(key, _): &(String, String)| Line::Item(Act::Property(key.clone()));
    let mut lines = vec![Line::Heading("Daily restarts".into()), Line::Item(Act::RestartTimes), Line::Gap, Line::Heading("Common".into()), Line::Item(Act::Icon)];
    lines.extend(common.into_iter().map(item));
    if !advanced.is_empty() {
        lines.extend([Line::Gap, Line::Item(Act::Advanced)]);
        if app.advanced_open {
            lines.extend(advanced.into_iter().map(item));
        }
    }
    draw_list(app, buffer, row_area(inner), &lines, |app, buffer, line, act, focused| {
        let key = match act {
            Act::Property(key) => key,
            Act::RestartTimes => return draw_restart_times(app, buffer, line, focused),
            Act::Icon => {
                let x = line.x + 25.min(line.width / 2);
                let (value, color) = match () {
                    _ if !tabs::has_icons(app) => ("Needs Minecraft 1.7", FAINT),
                    _ if app.snapshot.has_icon => ("Set", TEXT),
                    _ if focused => ("None, Enter to add", FAINT),
                    _ => ("None", FAINT),
                };
                text(buffer, line.x + 2, line.y, 20, "Server icon", if focused { TEXT } else { MUTED }, focused);
                text(buffer, x, line.y, line.right().saturating_sub(x + 2), value, color, false);
                return;
            }
            _ => {
                let arrow = if app.advanced_open { "▼" } else { "▶" };
                text(buffer, line.x + 2, line.y, 40, &format!("Advanced {arrow}"), GOLD, true);
                return;
            }
        };
        let Some((_, value)) = app.snapshot.properties.iter().find(|(name, _)| name == key) else { return };
        let common = COMMON.iter().find(|(name, ..)| name == key);
        let label = common.map_or(key.as_str(), |(_, label, _)| label);
        let x = line.x + if common.is_some() { 25 } else { 33 }.min(line.width / 2);
        text(buffer, line.x + 2, line.y, x - line.x - 4, label, if focused { TEXT } else { MUTED }, focused);
        let room = line.right().saturating_sub(x + 2);
        match control(key, value) {
            Control::Switch(on) => toggle(buffer, x, line.y, on),
            Control::Choice(choices, index) => chooser(buffer, x, line.y, choices[index], focused),
            Control::Number(number) => chooser(buffer, x, line.y, &number.to_string(), focused),
            Control::Text if value.is_empty() && key == "resource-pack" => {
                text(buffer, x, line.y, room, if focused { "None, Enter to add one" } else { "None" }, FAINT, false);
            }
            Control::Text if key == "resource-pack" && Link::parse(value).is_some() => {
                let address = Link::parse(value).map(|link| link.address).unwrap_or_default();
                text(buffer, x, line.y, room, &format!("Uploaded, from {address}"), TEXT, focused);
            }
            Control::Text if key == "resource-pack" && split_link(value).is_some() => {
                let name = split_link(value).map(|(_, file)| clean(file.trim_end_matches(".zip"))).unwrap_or_default();
                text(buffer, x, line.y, room, &format!("{name}, from Modrinth"), TEXT, focused);
            }
            Control::Text if value.is_empty() => {
                text(buffer, x, line.y, room, "empty", FAINT, false);
            }
            Control::Text => {
                text(buffer, x, line.y, room, &clean(value), TEXT, focused);
            }
        }
        if let Some((_, _, hint)) = common.filter(|_| focused && !matches!(control(key, value), Control::Text)) {
            text_right(buffer, line.right() - 2, line.y, hint, FAINT, false);
        }
    });
}

// ---- Diagnostics ----

/// Draws the Diagnostics tab.
fn draw_diagnostics(app: &App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let stats = &app.snapshot.stats;
    let core_columns: u16 = if area.width >= 90 { 4 } else { 2 };
    let core_rows = (stats.cores.len() as u16).div_ceil(core_columns).clamp(1, 4);
    let [graphs, cores, storage, machine] = Layout::vertical([
        Constraint::Min(5),
        Constraint::Length(core_rows + 2),
        Constraint::Length(4),
        Constraint::Length(if area.height >= 26 { 6 } else { 4 }),
    ])
    .spacing(if area.height >= 32 { gap } else { 0 })
    .areas(area);

    let [cpu, memory] = Layout::horizontal([Constraint::Fill(1); 2]).spacing(1).areas(graphs);
    let percent: Vec<f64> = stats.cpu.iter().map(|value| f64::from(*value) / 100.0).collect();
    let now = stats.cpu.back().copied().unwrap_or(0.0);
    draw_graph(buffer, cpu, &format!("CPU  {now:.0}%"), &percent, &[], "100%");
    let share = |values: &VecDeque<u64>| -> Vec<f64> {
        values.iter().map(|value| *value as f64 / stats.memory_total.max(1) as f64).collect()
    };
    let used = stats.memory.back().copied().unwrap_or(0);
    let title = format!("RAM  {} / {}", gibibytes(used), gibibytes(stats.memory_total));
    draw_graph(buffer, memory, &title, &share(&stats.memory), &share(&stats.server_memory), &gibibytes(stats.memory_total));
    if app.snapshot.phase != Phase::Stopped {
        text_right(buffer, memory.right() - 10, memory.bottom() - 1, " ■ Minecraft ", DIAMOND, false);
    }

    let inner = panel(buffer, cores, "Cores");
    let width = inner.width / core_columns;
    let shown = usize::from(core_columns * core_rows);
    // If there is not enough room for every core, only the busiest ones are shown
    let mut order: Vec<usize> = (0..stats.cores.len()).collect();
    if order.len() > shown {
        order.sort_by(|a, b| stats.cores[*b].total_cmp(&stats.cores[*a]));
        order.truncate(shown);
        order.sort();
    }
    for (position, core) in order.into_iter().enumerate() {
        let (column, row) = (position as u16 % core_columns, position as u16 / core_columns);
        let (x, y) = (inner.x + column * width, inner.y + row);
        let usage = f64::from(stats.cores[core]) / 100.0;
        text(buffer, x, y, 3, &format!("{:>2}", core + 1), MUTED, false);
        bar(buffer, x + 3, y, width.saturating_sub(10), usage, heat(usage), PANEL_LIGHT);
        text(buffer, x + width.saturating_sub(6), y, 5, &format!("{:>3.0}%", usage * 100.0), TEXT, false);
    }

    let inner = panel(buffer, storage, "Storage");
    let used = stats.disk_total.saturating_sub(stats.disk_free);
    let ratio = used as f64 / stats.disk_total.max(1) as f64;
    let label = format!("{} free of {}", size_text(stats.disk_free), size_text(stats.disk_total));
    let bar_width = inner.width.saturating_sub(label.chars().count() as u16 + 2);
    bar(buffer, inner.x, inner.y, bar_width, ratio, heat(ratio), PANEL_LIGHT);
    text_right(buffer, inner.right(), inner.y, &label, TEXT, false);
    let mine = stats.worlds_size + stats.backups_size;
    let parts = format!(
        "Worlds {}   Backups {}   Other {}",
        size_text(stats.worlds_size),
        size_text(stats.backups_size),
        size_text(used.saturating_sub(mine))
    );
    text(buffer, inner.x, inner.y + 1, inner.width, &parts, MUTED, false);

    let inner = panel(buffer, machine, "Machine");
    let speed = match (stats.ticks_per_second, app.snapshot.phase) {
        (Some(ticks), Phase::Running) => (format!("{ticks:.1} / 20 ticks"), heat(f64::from(20.0 - ticks) / 8.0)),
        (_, Phase::Running) => ("not measured".into(), FAINT),
        _ => ("-".into(), FAINT),
    };
    let temperature = match stats.temperature {
        Some(degrees) => (format!("{degrees:.0}°C"), heat((f64::from(degrees) - 45.0) / 40.0)),
        None => ("unknown".into(), FAINT),
    };
    let network = format!("↓ {}/s  ↑ {}/s", size_text(stats.download as u64), size_text(stats.upload as u64));
    let server = stats.server_memory.back().copied().unwrap_or(0);
    let facts = [
        ("Game speed", speed),
        ("Temperature", temperature),
        ("Network", (network, TEXT)),
        ("Minecraft", (format!("{} RAM", gibibytes(server)), TEXT)),
        ("Processor", (stats.processor.replace("(R)", "").replace("(TM)", ""), TEXT)),
        ("Up for", (duration(stats.machine_uptime), TEXT)),
        ("System", (stats.system.clone(), TEXT)),
    ];
    let half = inner.width * 3 / 5;
    for (index, (label, (value, color))) in facts.iter().enumerate().take(usize::from(inner.height) * 2) {
        let (x, y) = (inner.x + index as u16 % 2 * half, inner.y + index as u16 / 2);
        text(buffer, x, y, 12, label, MUTED, false);
        text(buffer, x + 12, y, if index % 2 == 0 { half - 13 } else { inner.width - half - 12 }, value, *color, false);
    }
}

/// Draws a panel with a graph. `top` is the label of the highest value.
///
/// See [`graph`] for `values` and `share`.
fn draw_graph(buffer: &mut Buffer, area: Rect, title: &str, values: &[f64], share: &[f64], top: &str) {
    let inner = panel(buffer, area, title);
    let axis = top.chars().count() as u16;
    text(buffer, inner.x - 1, inner.y, axis, top, FAINT, false);
    text_right(buffer, inner.x - 1 + axis, inner.bottom() - 1, "0", FAINT, false);
    let plot = Rect::new(inner.x + axis, inner.y, (inner.width + 1).saturating_sub(axis), inner.height);
    for y in plot.top()..plot.bottom() {
        text(buffer, plot.x - 1, y, 1, "│", PANEL_LIGHT, false);
    }
    graph(buffer, plot, values, share, heat);
    text_right(buffer, area.right() - 2, area.bottom() - 1, " 5 min ", FAINT, false);
}

/// Formats a number of bytes in units of 2^30 bytes.
fn gibibytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
}

/// Formats a number of minutes as minutes, hours or days.
fn period(minutes: u64) -> String {
    let (count, unit) = match minutes {
        0..60 => (minutes, "minute"),
        60..2880 if minutes != 1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// Formats a number of seconds with its two largest units.
fn duration(seconds: u64) -> String {
    match (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60) {
        (0, 0, 0) => format!("{seconds}s"),
        (0, 0, minutes) => format!("{minutes}m"),
        (0, hours, 0) => format!("{hours}h"),
        (0, hours, minutes) => format!("{hours}h {minutes}m"),
        (days, 0, _) => format!("{days}d"),
        (days, hours, _) => format!("{days}d {hours}h"),
    }
}

#[cfg(test)]
mod tests {
    use crate::protocol::Command;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;
    use crate::addons::Addon;
    use crate::tui::packs::PacksPopup;
    use crate::tui::popup::Popup;
    use crate::worlds::packs::DataPack;
    use crate::modrinth::{Install, Origin, Page, Plan, Project};
    use crate::protocol::{Activity, Job, Review, Snapshot, Upload, UploadKind};
    use crate::provisioner::Version;
    use crate::server::players::Player;
    use crate::tui::app::Message;

    fn snapshot() -> Snapshot {
        let mut stats = crate::stats::Stats { memory_total: 8 << 30, cores: vec![50.0; 16], ..Default::default() };
        stats.cpu.extend([10.0, 90.0]);
        stats.memory.extend([1 << 30, 7 << 30]);
        Snapshot {
            phase: Phase::Running,
            config: Some(toml::from_str("[server]\nversion = \"1.21.11\"\njar_type = \"paper\"").unwrap()),
            released: "2025-12-09".into(),
            side_job: Some(Job { title: "Backing up".into(), progress: Some(0.5), detail: "x".into() }),
            activity: vec![Activity { number: 1, tone: Tone::Bad, text: "a long error ".repeat(20) }],
            player_list: vec![Player { name: "Notch".into(), online: true, ..Default::default() }],
            worlds: (0..30)
                .map(|index| crate::worlds::World {
                    name: format!("world {index}"),
                    active: index == 0,
                    state: WorldState::Ready,
                    version: Some("1.21.11".into()),
                    hardcore: true,
                    backups: 2,
                    packs: vec![],
                })
                .collect(),
            backups: vec![crate::worlds::backups::Backup { file: "a.zip".into(), time: "now".into(), size: 5, reason: None }],
            downloads: vec![("world.zip".into(), 5)],
            uploads: vec![Upload { name: "a\u{1b}[31m.zip".into(), size: 1, complete: true }],
            properties: [("motd", "§aHi"), ("difficulty", "3"), ("pvp", "true"), ("max-players", "20"), ("rate-limit", "0")]
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .into(),
            stats,
            ..Default::default()
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.on_message(Message::Snapshot(Box::new(snapshot())));
        app.on_message(Message::Versions(
            JarType::Paper,
            Ok(["26.4.1", "1.21.11", "1.12.2"]
                .map(|id| Version { id: id.into(), released: String::new(), preview: id == "26.4.1", note: "beta".into() })
                .into()),
        ));
        app
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>() + "\n").collect()
    }

    fn press(app: &mut App, keys: &[KeyCode]) {
        keys.iter().for_each(|key| app.on_key(KeyEvent::from(*key)));
    }

    #[test]
    fn draws_everything_at_any_size() {
        for (width, height) in [(1, 1), (10, 3), (64, 20), (80, 24), (110, 42), (250, 80)] {
            render(&mut App::new(), width, height);
            let mut app = app();
            app.advanced_open = true;
            for tab in Tab::ALL {
                app.tab = tab;
                render(&mut app, width, height);
                // Whatever every item opens has to fit too
                for index in 0..tabs::items(&app).len() {
                    app.focus[tab as usize] = index;
                    press(&mut app, &[KeyCode::Enter]);
                    while !app.popups.is_empty() {
                        render(&mut app, width, height);
                        press(&mut app, &[KeyCode::Esc]);
                    }
                }
            }
        }
    }

    #[test]
    fn small_windows_show_every_tab() {
        let mut app = app();
        for tab in Tab::ALL {
            app.tab = tab;
            let screen = render(&mut app, 64, 20);
            assert!(screen.contains("Diagnostics") && screen.contains(tab.label(JarType::Paper)), "{screen}");
        }
        app.tab = Tab::Settings;
        assert!(render(&mut app, 80, 24).contains("hard"), "numbers from old versions get names");
    }

    #[test]
    fn vanilla_has_no_tab_for_plugins() {
        let mut app = app();
        app.tab = Tab::Addons;
        let mut vanilla = snapshot();
        vanilla.config.as_mut().unwrap().server.jar_type = JarType::Vanilla;
        app.on_message(Message::Snapshot(Box::new(vanilla)));
        assert_eq!(app.tab, Tab::Server);
        for (width, height) in [(64, 20), (110, 42)] {
            let screen = render(&mut app, width, height);
            assert!(!screen.contains("Plugins") && !screen.contains("Mods") && screen.contains("Diagnostics"), "{screen}");
        }
        app.tab = Tab::Backups;
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!(app.tab, Tab::Settings);
        press(&mut app, &[KeyCode::BackTab]);
        assert_eq!(app.tab, Tab::Backups);
        press(&mut app, &[KeyCode::Char('7')]);
        assert_eq!(app.tab, Tab::Diagnostics);
        press(&mut app, &[KeyCode::Char('8'), KeyCode::Tab]);
        assert_eq!(app.tab, Tab::Server);
    }

    #[test]
    fn stale_refreshes_change_nothing_under_the_users_hands() {
        let mut app = app();
        app.tab = Tab::Settings;
        press(&mut app, &[KeyCode::End, KeyCode::Up]);
        while app.focused() != Some(Act::Property("max-players".into())) {
            press(&mut app, &[KeyCode::Up]);
        }
        press(&mut app, &[KeyCode::Right]);
        app.on_message(Message::Snapshot(Box::new(snapshot()))); // still has the old number
        press(&mut app, &[KeyCode::Right]);
        assert!(app.snapshot.properties.contains(&("max-players".into(), "22".into())));

        // Letting anyone in under any name is worth a second look
        app.on_message(Message::Done(crate::protocol::Command::Stop, Ok(())));
        let sent = app.working;
        app.snapshot.properties.push(("online-mode".into(), "true".into()));
        tabs::act(&mut app, Act::Property("online-mode".into()), 1);
        assert!(render(&mut app, 80, 24).contains("any name") && app.working == sent);
        app.on_paste("yes"); // pasted text isn't an answer
        assert!(app.working == sent && app.popups.len() == 1);
        press(&mut app, &[KeyCode::Char('y')]);
        assert_eq!(app.working, sent + 1);
        app.working = 0;

        // "Restart" appears above the focused item once the server runs
        app.tab = Tab::Server;
        app.snapshot.phase = Phase::Starting;
        app.focus[0] = 1;
        assert_eq!(app.focused(), Some(Act::JarType));
        app.on_message(Message::Snapshot(Box::new(snapshot())));
        assert_eq!(app.focused(), Some(Act::JarType));
    }

    #[test]
    fn long_lists_scroll_with_the_focus() {
        let mut app = app();
        app.tab = Tab::Worlds;
        press(&mut app, &[KeyCode::End]);
        let screen = render(&mut app, 80, 24);
        assert!(screen.contains("world 29") && !screen.contains("world 0 "), "{screen}");
        press(&mut app, &[KeyCode::Down]);
        assert_eq!(app.focused(), Some(Act::NewWorld));
    }

    #[test]
    fn the_picker_hides_previews_until_asked() {
        let mut app = app();
        press(&mut app, &[KeyCode::End, KeyCode::Enter]);
        let screen = render(&mut app, 100, 40);
        assert!(screen.contains("1.12.2") && !screen.contains("26.4.1"), "{screen}");
        press(&mut app, &[KeyCode::Tab]);
        assert!(render(&mut app, 100, 40).contains("26.4.1"));
        press(&mut app, &[KeyCode::Char('1'), KeyCode::Char('2'), KeyCode::Enter]);
        assert_eq!(app.snapshot.config.unwrap().server.version, "1.12.2");
    }

    #[test]
    fn risky_starts_and_busy_servers_ask_first() {
        let mut app = app();
        app.snapshot.phase = Phase::Stopped;
        app.snapshot.risk = Some("It can break.".into());
        press(&mut app, &[KeyCode::Enter]);
        assert!(render(&mut app, 80, 24).contains("It can break."));
        assert_eq!(app.working, 0);
        press(&mut app, &[KeyCode::Enter]); // "Cancel" is focused
        assert!(app.popups.is_empty() && app.working == 0);
        app.snapshot.risk = None;
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.working, 1);
    }

    #[test]
    fn uploads_are_reviewed_before_importing() {
        let mut app = app();
        app.tab = Tab::Worlds;
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 80, 30).contains("a?[31m.zip"));
        press(&mut app, &[KeyCode::Enter]);
        let name = app.snapshot.uploads[0].name.clone();
        let check = crate::protocol::Command::CheckUpload { kind: UploadKind::World, name: name.clone() };
        app.on_message(Message::Done(check, Ok(())));
        let mut next = snapshot();
        next.review = Some(Review {
            kind: UploadKind::World,
            upload: name,
            name: "Castle".into(),
            notes: vec!["Last used with Minecraft 1.21".into()],
            error: None,
        });
        app.on_message(Message::Snapshot(Box::new(next)));
        let screen = render(&mut app, 80, 30);
        assert!(screen.contains("Castle") && screen.contains("Import"), "{screen}");
        press(&mut app, &[KeyCode::Esc]);
        assert!(render(&mut app, 80, 30).contains("Keep the file"));
    }

    #[test]
    fn colors_and_controls_are_left_out() {
        assert_eq!(clean("\x1b[31;1mred\x1b[0m §agreen\tx\u{7}"), "red green  x");
    }

    #[test]
    fn formats_durations() {
        assert_eq!([5, 65, 3700, 90000, 172800].map(duration), ["5s", "1m", "1h 1m", "1d 1h", "2d"]);
        assert_eq!([30, 60, 720, 1440, 2880].map(period), ["30 minutes", "1 hour", "12 hours", "1 day", "2 days"]);
    }

    #[test]
    fn an_upload_is_kept_unless_told_otherwise() {
        for (keys, deleted) in [(vec![KeyCode::Enter], false), (vec![KeyCode::Right, KeyCode::Enter], true)] {
            let mut app = App::new();
            let mut state = snapshot();
            let upload = "Castle.zip".to_string();
            state.uploads = vec![crate::protocol::Upload { name: upload.clone(), size: 5, complete: true }];
            state.review = Some(crate::protocol::Review {
                kind: UploadKind::World,
                upload: upload.clone(),
                name: "Castle".into(),
                notes: vec![],
                error: None,
            });
            app.on_message(Message::Snapshot(Box::new(state.clone())));
            tabs::act(&mut app, Act::UploadWorld, 0);
            press(&mut app, &[KeyCode::Enter]);
            app.on_message(Message::Done(Command::CheckUpload { kind: UploadKind::World, name: upload }, Ok(())));
            press(&mut app, &[KeyCode::Esc]);
            assert!(render(&mut app, 80, 24).contains("Keep the file"));
            app.on_paste("y");
            press(&mut app, &keys);
            assert!(app.popups.is_empty());
            assert_eq!(matches!(app.last_sent, Some(Command::DeleteUpload(_))), deleted);
        }
    }

    #[test]
    fn late_version_lists_are_ignored() {
        let mut app = App::new();
        app.fetch_versions(JarType::Paper);
        app.on_message(Message::Versions(JarType::Vanilla, Ok(vec![])));
        assert!(app.versions.is_none());
        app.on_message(Message::Versions(JarType::Paper, Ok(vec![])));
        assert!(app.versions.is_some());
    }

    #[test]
    fn the_picker_shows_a_beta_thats_in_use() {
        let mut app = App::new();
        app.on_message(Message::Snapshot(Box::new(snapshot())));
        let server = &mut app.snapshot.config.as_mut().unwrap().server;
        server.version = "99.1".into();
        let jar_type = server.jar_type;
        tabs::act(&mut app, Act::Version, 0);
        let version = |id: &str, preview| crate::provisioner::Version {
            id: id.into(),
            released: String::new(),
            preview,
            note: String::new(),
        };
        let list = vec![version("99.2-rc", true), version("99.1", true), version("99.0", false)];
        app.on_message(Message::Versions(jar_type, Ok(list)));
        let screen = render(&mut app, 80, 24);
        assert!(screen.contains("99.1") && screen.contains("99.0") && !screen.contains("99.2"));
        press(&mut app, &[KeyCode::Enter]);
        assert!(matches!(&app.last_sent, Some(Command::SetVersion { version, clear_addons: false }) if version == "99.1"));
    }

    #[test]
    fn switching_the_version_warns_about_addons() {
        let mut app = app();
        app.snapshot.addon_count = 3;
        // Nothing can be deleted while the server runs
        tabs::act(&mut app, Act::JarType, 0);
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Stop the server first"));
        press(&mut app, &[KeyCode::Esc]);
        tabs::act(&mut app, Act::Version, 0);
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Stop the server first"));
        press(&mut app, &[KeyCode::Esc]);
        assert!(app.popups.is_empty() && app.last_sent.is_none());

        app.snapshot.phase = Phase::Stopped;
        tabs::act(&mut app, Act::JarType, 0);
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Switch to Fabric?") && screen.contains("all 3 plugins"), "{screen}");
        press(&mut app, &[KeyCode::Enter]);
        assert!(app.popups.is_empty() && app.last_sent.is_none());

        tabs::act(&mut app, Act::Version, 0);
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Switch to Paper 1.12.2?"));
        assert!(app.last_sent.is_none());
        press(&mut app, &[KeyCode::Right, KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::SetVersion { version: "1.12.2".into(), clear_addons: true }));
        // Selecting the current version again deletes nothing
        app.last_sent = None;
        tabs::act(&mut app, Act::Version, 0);
        press(&mut app, &[KeyCode::Enter]);
        assert!(app.popups.is_empty());
    }

    fn found(id: &str) -> Project {
        Project {
            id: id.into(),
            slug: id.into(),
            title: format!("Plugin {id}"),
            author: "someone".into(),
            description: "Does a lot\nof useful things.\r\n".repeat(6),
            downloads: 1_234_567,
            version: "1.0".into(),
            preview: false,
            size: 2_000_000,
        }
    }

    #[test]
    fn addons_can_be_found_and_installed() {
        let mut app = app();
        app.tab = Tab::Addons;
        app.snapshot.addons =
            vec![Addon { file: "b.jar".into(), name: "B".into(), version: "1".into(), size: 5, enabled: true }];
        app.on_message(Message::Origins(None, Ok([("b.jar".into(), Origin { project: "b".into(), update: None })].into())));
        for act in [Act::BrowseAddons, Act::UploadAddon, Act::UpdateAddons] {
            tabs::act(&mut app, act, 0);
            assert!(app.popups.is_empty());
            assert!(render(&mut app, 64, 20).contains("Stop the server"));
        }
        app.toast = None;
        app.snapshot.phase = Phase::Stopped;
        tabs::act(&mut app, Act::BrowseAddons, 0);
        app.receive_messages();
        let page = |ids: &[&str], next| Ok(Page { projects: ids.iter().map(|id| found(id)).collect(), next });
        app.on_message(Message::Addons { query: "old text".into(), offset: 0, page: page(&["z"], None) });
        app.on_message(Message::Addons { query: String::new(), offset: 0, page: page(&["a", "b", "c"], None) });
        for (width, height) in [(64, 20), (100, 34), (200, 60)] {
            let screen = render(&mut app, width, height);
            for part in ["Plugin a", "Plugin c", "installed", "1.2M", "Does a lot of", "Most popular for Paper", "Cancel"] {
                assert!(screen.contains(part), "{width} {part}\n{screen}");
            }
            assert!(!screen.contains("Plugin z"));
        }
        press(&mut app, &[KeyCode::Enter, KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("is installed already"));
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Install 2"));
        press(&mut app, &[KeyCode::Tab, KeyCode::Enter]);

        let install = |id: &str, needed_by: Option<&str>| Install {
            release: format!("release {id}"),
            title: format!("Plugin {id}"),
            version: "1.0".into(),
            size: 1_000_000,
            needed_by: needed_by.map(str::to_string),
            update: false,
        };
        let plan = Plan {
            installs: vec![install("a", None), install("c", None), install("d", Some("Plugin a"))],
            warnings: vec!["Plugin c doesn't work together with Plugin x".into()],
        };
        app.on_message(Message::AddonPlan { projects: vec!["a".into()], plan: Ok(Plan::default()) });
        assert!(!render(&mut app, 64, 20).contains("Ready to install?"));
        app.on_message(Message::AddonPlan { projects: vec!["a".into(), "c".into()], plan: Ok(plan) });
        let screen = render(&mut app, 64, 20);
        for part in ["needed by Plugin a", "3.0 MB in total", "Install 3", "work together", "Back"] {
            assert!(screen.contains(part), "{part}\n{screen}");
        }
        press(&mut app, &[KeyCode::Enter]);
        let command = Command::InstallAddons { world: None, releases: ["a", "c", "d"].map(|id| format!("release {id}")).into() };
        assert_eq!(app.last_sent, Some(command.clone()));
        app.on_message(Message::Done(command.clone(), Err("no space".into())));
        assert!(render(&mut app, 64, 20).contains("No space"));
        press(&mut app, &[KeyCode::Enter]);
        app.on_message(Message::Done(command, Ok(())));
        assert!(app.popups.is_empty());
    }

    #[test]
    fn worlds_have_data_packs() {
        let mut app = app();
        app.tab = Tab::Worlds;
        let pack = |file: &str, enabled| DataPack { file: file.into(), size: 5, enabled };
        app.snapshot.worlds[1].packs = (0..30).map(|index| pack(&format!("pack {index:02}.zip"), index != 1)).collect();
        tabs::act(&mut app, Act::World("world 1".into()), 0);
        assert!(render(&mut app, 64, 20).contains("Data packs (30)"));
        press(&mut app, &[KeyCode::Down, KeyCode::Down, KeyCode::Enter]);
        app.receive_messages();
        let origin = |update: Option<&str>| Origin { project: "p".into(), update: update.map(str::to_string) };
        app.on_message(Message::Origins(Some("world 2".into()), Ok([("pack 03.zip".into(), origin(Some("9")))].into())));
        assert!(app.updates(Some("world 1")).is_empty());
        app.on_message(Message::Origins(Some("world 1".into()), Ok([("pack 00.zip".into(), origin(Some("2.0")))].into())));
        for (width, height) in [(64, 20), (100, 34)] {
            let screen = render(&mut app, width, height);
            for part in ["Data packs of world 1", "Find on Modrinth", "+ Upload", "Update 1", "pack 00", "disabled", "update available"] {
                assert!(screen.contains(part), "{part}\n{screen}");
            }
        }
        press(&mut app, &[KeyCode::Up]);
        assert!(render(&mut app, 64, 20).contains("▌ pack 29"));
        press(&mut app, &[KeyCode::Enter, KeyCode::Enter]);
        let command = Command::SetPackEnabled { world: "world 1".into(), file: "pack 29.zip".into(), enabled: false };
        assert_eq!(app.last_sent, Some(command));
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Find data packs for world 1"));
    }

    #[test]
    fn data_packs_offer_a_restart() {
        let mut app = app();
        let pack = |file: &str| DataPack { file: file.into(), size: 5, enabled: true };
        app.snapshot.worlds[0].packs = vec![pack("a.zip"), pack("b.zip")];
        app.snapshot.worlds[1].packs = vec![pack("c.zip")];
        app.popups.push(Popup::Packs(PacksPopup::new("world 0")));
        press(&mut app, &[KeyCode::Up, KeyCode::Char('r')]);
        assert!(!render(&mut app, 64, 20).contains("Restart now") && app.last_sent.is_none());

        // The selection stays on the same pack
        app.snapshot.restart_needed = true;
        app.receive_messages();
        for (width, height) in [(64, 20), (100, 34)] {
            let screen = render(&mut app, width, height);
            assert!(screen.contains("Restart now to apply") && screen.contains("▌ b "), "{screen}");
        }
        press(&mut app, &[KeyCode::Char('r')]);
        let restart = Command::Restart { accept_risk: false };
        assert_eq!(app.last_sent.take(), Some(restart.clone()));
        app.power_used = None; // as if some time passed
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert_eq!(app.last_sent.take(), Some(restart));
        assert!(matches!(&app.popups[..], [Popup::Packs(_)]));
        app.power_used = None;

        // Players online are a reason to ask first
        app.snapshot.players = Some(crate::server::ping::Players { online: 2, max: 20 });
        press(&mut app, &[KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("2 players are online") && app.last_sent.is_none());

        // A world that the server doesn't use has nothing to restart for
        app.popups = vec![Popup::Packs(PacksPopup::new("world 1"))];
        app.receive_messages();
        assert!(!render(&mut app, 64, 20).contains("Restart now"));
    }

    #[test]
    fn new_worlds_can_open_their_data_packs() {
        let mut app = app();
        tabs::act(&mut app, Act::NewWorld, 0);
        press(&mut app, &[KeyCode::Char('a'), KeyCode::BackTab, KeyCode::BackTab, KeyCode::BackTab, KeyCode::Enter]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("you choose them next"), "{screen}");
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        let Some(Command::CreateWorld(world)) = app.last_sent.clone() else { panic!("not created") };
        app.on_message(Message::Done(Command::CreateWorld(world), Ok(())));
        assert!(matches!(&app.popups[..], [Popup::Packs(packs)] if packs.world == "a"));
        assert!(render(&mut app, 64, 20).contains("No data packs yet"));

        app.popups.clear();
        app.snapshot.released = "2017-09-18".into();
        tabs::act(&mut app, Act::NewWorld, 0);
        assert!(render(&mut app, 64, 20).contains("need Minecraft 1.13"));
    }

    #[test]
    fn updates_are_offered() {
        let mut app = app();
        app.tab = Tab::Addons;
        let addon = |file: &str, enabled| Addon { file: file.into(), name: file.into(), version: "1".into(), size: 5, enabled };
        app.snapshot.addons = vec![addon("a.jar", true), addon("b.jar", true), addon("c.jar.disabled", false)];
        assert!(!render(&mut app, 64, 20).contains("Update"));
        let origin = |id: &str| Origin { project: id.into(), update: Some("2.0".into()) };
        app.on_message(Message::Origins(None, Ok([("a.jar".into(), origin("a")), ("c.jar.disabled".into(), origin("c"))].into())));
        assert_eq!(app.updates(None), ["a"]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Update 1") && screen.contains("update available"), "{screen}");
        app.snapshot.phase = Phase::Stopped;
        tabs::act(&mut app, Act::Addon("a.jar".into()), 0);
        assert!(render(&mut app, 64, 20).contains("Update to 2.0"));
        press(&mut app, &[KeyCode::Enter]);
        app.receive_messages();
        app.on_message(Message::AddonPlan { projects: vec!["a".into()], plan: Err("offline".into()) });
        assert!(render(&mut app, 64, 20).contains("Offline"));
        press(&mut app, &[KeyCode::Esc]);
        assert!(app.popups.is_empty());
    }

    #[test]
    fn text_popups_have_a_cursor_and_two_buttons() {
        let open = || {
            let mut app = app();
            tabs::act(&mut app, Act::Property("motd".into()), 0);
            app
        };
        let mut app = open();
        assert!(render(&mut app, 64, 20).contains("Esc cancel"));
        press(&mut app, &[KeyCode::Left, KeyCode::Char('!'), KeyCode::Tab]);
        assert!(render(&mut app, 64, 20).contains("▶ Save ◀"));
        app.on_paste("ignored"); // the field is not focused
        press(&mut app, &[KeyCode::Left]);
        assert!(render(&mut app, 64, 20).contains("▶ Cancel ◀"));
        press(&mut app, &[KeyCode::Right, KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::SetProperty { key: "motd".into(), value: "§aH!i".into() }));

        let mut app = open();
        press(&mut app, &[KeyCode::Down, KeyCode::Right, KeyCode::Enter]);
        assert!(app.popups.is_empty() && app.last_sent.is_none());

        // The form for a world has the same buttons below its rows
        tabs::act(&mut app, Act::NewWorld, 0);
        press(&mut app, &[KeyCode::Up, KeyCode::Left]);
        assert!(render(&mut app, 80, 24).contains("▶ Cancel ◀"));
        press(&mut app, &[KeyCode::Enter]);
        assert!(app.popups.is_empty() && app.last_sent.is_none());
    }

    #[test]
    fn addons_are_disabled_while_the_server_is_off() {
        let mut app = app();
        app.tab = Tab::Addons;
        app.snapshot.addons = vec![crate::addons::Addon {
            file: "vault.jar.disabled".into(), name: "Vault".into(), version: "1.7".into(), size: 5, enabled: false,
        }];
        let screen = render(&mut app, 80, 24);
        assert!(screen.contains("Vault 1.7") && screen.contains("disabled"), "{screen}");
        tabs::act(&mut app, Act::Addon("vault.jar.disabled".into()), 0);
        assert!(render(&mut app, 80, 24).contains("Stop the server first"));
        app.popups.clear();
        app.snapshot.phase = Phase::Stopped;
        tabs::act(&mut app, Act::Addon("vault.jar.disabled".into()), 0);
        press(&mut app, &[KeyCode::Enter]);
        let command = Command::SetAddonEnabled { file: "vault.jar.disabled".into(), enabled: true };
        assert_eq!(app.last_sent, Some(command));
    }

    #[test]
    fn uploads_can_be_imported_together() {
        let mut app = app();
        app.snapshot.phase = Phase::Stopped;
        let upload = |name: &str, complete| Upload { name: name.into(), size: 5, complete };
        app.snapshot.uploads = vec![upload("a.zip", true), upload("b.zip", true), upload("c.zip", false)];
        // Worlds need a name each
        tabs::act(&mut app, Act::UploadWorld, 0);
        assert!(!render(&mut app, 64, 20).contains("import all"));
        press(&mut app, &[KeyCode::Char('a')]);
        assert_eq!(app.last_sent, None);
        app.popups.clear();
        tabs::act(&mut app, Act::UploadAddon, 0);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Press A to import all 2") && screen.contains("A import all") && screen.contains("Esc close"), "{screen}");
        press(&mut app, &[KeyCode::Char('a'), KeyCode::Char('a'), KeyCode::Enter]);
        assert_eq!((app.last_sent.clone(), app.working), (Some(Command::ImportAll { world: None }), 1));
        app.on_message(Message::Done(Command::ImportAll { world: None }, Ok(())));
        assert!(app.popups.is_empty());
    }

    #[test]
    fn importing_one_upload_returns_to_the_others() {
        for (names, stays) in [(vec!["a.jar", "b.jar"], true), (vec!["a.jar"], false)] {
            let mut app = app();
            let mut state = snapshot();
            state.phase = Phase::Stopped;
            state.uploads = names.iter().map(|name| Upload { name: name.to_string(), size: 5, complete: true }).collect();
            state.review = Some(Review { kind: UploadKind::Addon, upload: "a.jar".into(), name: "A".into(), notes: vec![], error: None });
            app.on_message(Message::Snapshot(Box::new(state)));
            tabs::act(&mut app, Act::UploadAddon, 0);
            press(&mut app, &[KeyCode::Enter]);
            app.on_message(Message::Done(Command::CheckUpload { kind: UploadKind::Addon, name: "a.jar".into() }, Ok(())));
            press(&mut app, &[KeyCode::Enter]);
            app.on_message(Message::Done(Command::Import("A".into()), Ok(())));
            assert_eq!(!app.popups.is_empty(), stays);
        }
    }

    #[test]
    fn long_reviews_scroll() {
        let mut app = app();
        app.tab = Tab::Addons;
        app.snapshot.phase = Phase::Stopped;
        tabs::act(&mut app, Act::UploadAddon, 0);
        press(&mut app, &[KeyCode::Enter]);
        let name = app.snapshot.uploads[0].name.clone();
        app.on_message(Message::Done(Command::CheckUpload { kind: UploadKind::Addon, name: name.clone() }, Ok(())));
        let notes = (1..=60).map(|number| format!("Plugin number {number}.")).collect();
        let mut next = snapshot();
        next.review = Some(Review { kind: UploadKind::Addon, upload: name, name: "60 plugins".into(), notes, error: None });
        app.on_message(Message::Snapshot(Box::new(next)));
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("60 plugins") && screen.contains("number 1.") && screen.contains("▲ ▼ scroll"), "{screen}");
        press(&mut app, &[KeyCode::Down; 100]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("number 60.") && screen.contains("▶ Import ◀"), "{screen}");
        press(&mut app, &[KeyCode::Up]);
        assert!(!render(&mut app, 64, 20).contains("number 60."));
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::Import("60 plugins".into())));
    }

    #[test]
    fn every_world_can_be_deleted() {
        let mut app = app();
        app.tab = Tab::Worlds;
        app.snapshot.phase = Phase::Stopped;
        app.snapshot.worlds.truncate(2);
        let question = |app: &mut App| {
            tabs::act(app, Act::World("world 0".into()), 0);
            press(app, &[KeyCode::Up, KeyCode::Enter]);
            let screen = render(app, 100, 40);
            app.popups.clear();
            screen
        };
        let screen = question(&mut app);
        assert!(screen.contains("becomes the active world"), "{screen}");
        app.snapshot.worlds.truncate(1);
        let screen = question(&mut app);
        assert!(screen.contains("the last one"), "{screen}");

        app.snapshot.worlds[0].state = WorldState::OnlyBackups;
        app.snapshot.worlds[0].active = false;
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("No worlds, the next start makes a new one") && screen.contains("Deleted worlds"), "{screen}");
        app.tab = Tab::Server;
        assert!(render(&mut app, 64, 20).contains("New world on start"));
    }

    #[test]
    fn safety_copies_are_listed_apart() {
        let mut app = app();
        app.tab = Tab::Backups;
        let backup = |file: &str, reason: Option<&str>| Backup { file: file.into(), time: file.into(), size: 5, reason: reason.map(str::to_string) };
        let copy = Some("before loading a backup");
        app.snapshot.config.as_mut().unwrap().backups.keep = 2;
        app.snapshot.backups = vec![backup("copy-2", copy), backup("normal-2", None), backup("copy-1", copy), backup("normal-1", None)];
        let screen = render(&mut app, 100, 40);
        let found = ["Backups (the newest 2 are kept)", "normal-2", "normal-1", "Safety copy (only the newest is kept)", "copy-2", "copy-1", "The oldest is deleted at the next backup"]
            .map(|part| screen.find(part).unwrap_or_else(|| panic!("{part} is missing:\n{screen}")));
        assert!(found.is_sorted() && screen.matches("at the next backup").count() == 1, "{screen}");
        // The keys follow the order on the screen
        press(&mut app, &[KeyCode::Down; 5]);
        press(&mut app, &[KeyCode::Enter]);
        let screen = render(&mut app, 100, 40);
        assert!(screen.contains("copy-2 (") && screen.contains("Saved automatically before loading"), "{screen}");
    }

    #[test]
    fn tab_completes_commands() {
        let mut app = app();
        app.tab = Tab::Console;
        let usage = |lines: &[&str]| Some(crate::protocol::Usage { lines: lines.iter().map(|line| line.to_string()).collect(), nested: true });
        app.on_message(Message::Usage(String::new(), usage(&["time (add|set)", "title <targets>", "stop"])));
        app.on_message(Message::Usage("time".into(), usage(&["add <time>", "set (day|noon)"])));
        app.on_paste("ti");
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("(add|set)") && screen.contains("<targets>"), "{screen}");
        // Nothing is filled in before Tab, which takes the highlighted suggestion
        press(&mut app, &[KeyCode::Down]);
        assert_eq!(app.console.input.value(), "ti");
        assert!(render(&mut app, 64, 20).contains("▌ title"));
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!(app.console.input.value(), "title ");
        press(&mut app, &[KeyCode::Esc, KeyCode::Char('t'), KeyCode::Tab]);
        assert_eq!(app.console.input.value(), "time ");
        press(&mut app, &[KeyCode::Down, KeyCode::Tab]);
        assert_eq!(app.console.input.value(), "time set ");
        assert_eq!(app.tab, Tab::Console);
        press(&mut app, &[KeyCode::Home, KeyCode::Char('/'), KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::Console("/time set ".into())));
        press(&mut app, &[KeyCode::Tab]); // without text, it opens the next tab
        assert_eq!(app.tab, Tab::Players);
    }

    #[test]
    fn suggestions_and_history_have_their_own_keys() {
        use KeyCode::{Backspace, Char, Down, Enter, Esc, Up};
        let mut app = app();
        app.tab = Tab::Console;
        let lines = ["time (add|set)", "title <targets>", "stop"].map(str::to_string).into();
        app.on_message(Message::Usage(String::new(), Some(crate::protocol::Usage { lines, nested: true })));
        let check = |app: &mut App, keys: &[KeyCode], text: &str| {
            press(app, keys);
            assert_eq!(app.console.input.value(), text, "{keys:?}");
        };
        let recall = |app: &mut App, key: KeyCode, text: &str| {
            app.on_key(KeyEvent::new(key, KeyModifiers::CONTROL));
            assert_eq!(app.console.input.value(), text, "{key:?}");
        };
        recall(&mut app, Up, "");
        for command in ["/ti", "list"] {
            app.on_paste(command);
            press(&mut app, &[Enter]);
        }
        // The arrows move the highlight and around the end
        app.on_paste("/ti");
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("▲ ▼ choose") && screen.contains("history"), "{screen}");
        for (key, highlighted) in [(Down, "▌ title"), (Down, "▌ time"), (Up, "▌ title")] {
            check(&mut app, &[key], "/ti");
            assert!(render(&mut app, 64, 20).contains(highlighted));
        }
        check(&mut app, &[KeyCode::Tab], "/title ");
        // Typing starts over at the first suggestion
        check(&mut app, &[Esc, Char('t'), Down, Char('i'), KeyCode::Tab], "time ");
        // They never bring back a command
        check(&mut app, &[Esc, Up], "");
        check(&mut app, &[Down], "");
        // With Ctrl, they go through the history and return to the unfinished text
        check(&mut app, &[Char('t'), Char('i')], "ti");
        recall(&mut app, Up, "list");
        recall(&mut app, Char('p'), "/ti");
        recall(&mut app, Up, "/ti");
        // An earlier command has suggestions like any other text
        check(&mut app, &[Down], "/ti");
        assert!(render(&mut app, 64, 20).contains("▌ title"));
        recall(&mut app, Char('n'), "list");
        recall(&mut app, Down, "ti");
        recall(&mut app, Down, "ti");
        // An edited command counts as new text
        recall(&mut app, Up, "list");
        check(&mut app, &[Backspace], "lis");
        recall(&mut app, Up, "list");
        recall(&mut app, Down, "lis");
    }

    #[test]
    fn server_icons_have_a_menu() {
        let mut app = app();
        app.tab = Tab::Settings;
        press(&mut app, &[KeyCode::Down]);
        assert!(render(&mut app, 64, 20).contains("None, Enter to add"));
        press(&mut app, &[KeyCode::Enter]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Upload a picture") && !screen.contains("Remove the icon"), "{screen}");
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        app.on_paste("example.com/a.png");
        press(&mut app, &[KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("starts with https://") && app.last_sent.is_none());
        press(&mut app, &[KeyCode::Home]);
        app.on_paste("https://");
        press(&mut app, &[KeyCode::Enter]);
        let command = Command::UseIcon("https://example.com/a.png".into());
        assert_eq!(app.last_sent, Some(command.clone()));
        app.on_message(Message::Done(command, Ok(())));
        assert!(app.popups.is_empty());

        app.snapshot.has_icon = true;
        press(&mut app, &[KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Remove the icon"));
        press(&mut app, &[KeyCode::Enter]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Upload a server icon") && screen.contains("WebP"), "{screen}");
    }

    #[test]
    fn resource_packs_come_from_modrinth() {
        let mut app = app();
        app.tab = Tab::Settings;
        let url = "https://cdn.modrinth.com/data/b/versions/v/Low%20Fire.zip";
        app.snapshot.properties.push(("resource-pack".into(), url.into()));
        assert!(render(&mut app, 100, 30).contains("Low Fire, from Modrinth"));
        tabs::act(&mut app, Act::Property("resource-pack".into()), 0);
        assert!(render(&mut app, 64, 20).contains("Players download Low Fire.zip"));
        press(&mut app, &[KeyCode::Enter]);
        app.receive_messages();
        let project = |id: &str| crate::modrinth::Project {
            id: id.into(), slug: id.into(), title: format!("Pack {id}"), author: "x".into(), description: "Nice".into(),
            downloads: 5, version: "1".into(), preview: false, size: 5,
        };
        let page = crate::modrinth::Page { projects: vec![project("a"), project("b")], next: None };
        app.on_message(Message::Addons { query: String::new(), offset: 0, page: Ok(page) });
        for (width, height) in [(64, 20), (110, 34)] {
            let screen = render(&mut app, width, height);
            assert!(["Find a resource pack", "Pack a", "in use", "Use this pack"].iter().all(|part| screen.contains(part)), "{screen}");
        }
        press(&mut app, &[KeyCode::Enter, KeyCode::Up, KeyCode::Down, KeyCode::Enter, KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::UseResourcePack("b".into())));
        app.on_message(Message::Done(Command::UseResourcePack("b".into()), Ok(())));
        assert!(app.popups.is_empty());
    }

    #[test]
    fn resource_packs_have_a_menu() {
        let mut app = app();
        app.tab = Tab::Settings;
        let url = format!("http://play.example.com:25566/{}.zip", "a".repeat(40));
        app.snapshot.properties.push(("resource-pack".into(), url));
        assert!(render(&mut app, 80, 24).contains("Uploaded, from play.example.com"));
        tabs::act(&mut app, Act::Property("resource-pack".into()), 0);
        let screen = render(&mut app, 80, 24);
        assert!(screen.contains("Upload a pack") && screen.contains("Remove the pack"), "{screen}");
        press(&mut app, &[KeyCode::Down, KeyCode::Down, KeyCode::Enter, KeyCode::Home]);
        app.on_paste("http://");
        press(&mut app, &[KeyCode::Enter]);
        assert!(render(&mut app, 80, 24).contains("without http://") && app.last_sent.is_none());
        press(&mut app, &[KeyCode::Backspace; 7]);
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::SetPackAddress("play.example.com".into())));
    }

    #[test]
    fn restart_times_are_added_and_removed() {
        let mut app = app();
        app.tab = Tab::Settings;
        assert_eq!(app.focused(), Some(Act::RestartTimes));
        press(&mut app, &[KeyCode::Enter]);
        assert!(render(&mut app, 64, 20).contains("Restart every day at"));
        press(&mut app, &[KeyCode::Enter]);
        let time: crate::schedule::ClockTime = "4:00".parse().unwrap();
        assert_eq!(app.last_sent, Some(Command::AddRestartTime(time)));
        app.on_message(Message::Done(Command::AddRestartTime(time), Ok(())));
        app.snapshot.config.as_mut().unwrap().restarts.times = vec![time];
        app.snapshot.next_restart = Some(7200);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Daily restarts") && screen.contains("4:00 AM") && screen.contains("in 2"), "{screen}");
        press(&mut app, &[KeyCode::Enter, KeyCode::Down, KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::RemoveRestartTime(time)));
    }

    #[test]
    fn backup_times_are_added_and_removed() {
        let mut app = app();
        app.tab = Tab::Backups;
        press(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Back up every day at") && screen.contains("Add"), "{screen}");
        press(&mut app, &[KeyCode::Enter]);
        let times: Vec<crate::schedule::ClockTime> = ["4:00", "18:00"].map(|time| time.parse().unwrap()).into();
        let add = Command::AddBackupTime(times[0]);
        assert_eq!(app.last_sent, Some(add.clone()));
        app.on_message(Message::Done(add.clone(), Err("4:00 AM is already on the list".into())));
        assert!(render(&mut app, 64, 20).contains("already on the list"));
        press(&mut app, &[KeyCode::Enter]);
        app.on_message(Message::Done(add, Ok(())));
        assert!(app.popups.is_empty());

        app.snapshot.config.as_mut().unwrap().backups.times = times.clone();
        assert!(render(&mut app, 64, 20).contains("4:00 AM, 6:00 PM"));
        press(&mut app, &[KeyCode::Enter, KeyCode::End, KeyCode::Down, KeyCode::Down]);
        assert!(render(&mut app, 64, 20).contains("Remove 6:00 PM"));
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.last_sent, Some(Command::RemoveBackupTime(times[1])));

        // The menu scrolls if there are more times than rows
        let many = (0..24).map(|hour| format!("{hour}:00").parse().unwrap()).collect();
        app.snapshot.config.as_mut().unwrap().backups.times = many;
        assert!(render(&mut app, 64, 20).contains("24 times"));
        press(&mut app, &[KeyCode::Enter, KeyCode::Up]);
        let screen = render(&mut app, 64, 20);
        assert!(screen.contains("Remove 11:00 PM") && !screen.contains("Add a time"), "{screen}");
    }
}
