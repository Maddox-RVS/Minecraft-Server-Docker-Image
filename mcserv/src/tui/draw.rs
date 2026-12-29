use std::time::Duration;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier};

use super::app::{App, Item, Target, Tone, capitalized};
use super::theme::*;
use super::widgets::*;
use crate::server::status::Phase;

const MIN_WIDTH: u16 = 64;
const MIN_HEIGHT: u16 = 20;
const SPINNER: [&str; 8] = ["⣷", "⣯", "⣟", "⡿", "⢿", "⣻", "⣽", "⣾"];
const SPLASHES: [&str; 6] = [
    "Freshly mined!",
    "Creeper-proof console!",
    "Now 100% more blocky!",
    "Never dig straight down!",
    "Smelted with Rust!",
    "Punch trees, not servers!",
];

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

    let roomy = area.height >= 32;
    let [header_area, body, footer] =
        Layout::vertical([Constraint::Length(if roomy { 6 } else { 3 }), Constraint::Min(0), Constraint::Length(1)])
            .areas(area);
    header(buffer, header_area, SPLASHES[std::process::id() as usize % SPLASHES.len()]);

    let [sidebar, main] = Layout::horizontal([Constraint::Length(17), Constraint::Min(0)]).areas(body);
    draw_sidebar(buffer, sidebar);
    let main = if roomy { main.inner(Margin::new(1, 1)) } else { main };
    draw_server_tab(app, buffer, main, u16::from(roomy));
    draw_footer(app, buffer, footer);

    if app.picker.is_some() {
        draw_picker(app, buffer, body);
    }
    if app.confirm.is_some() {
        draw_confirm(app, buffer, body);
    }
}

fn draw_sidebar(buffer: &mut Buffer, area: Rect) {
    fill(buffer, area, PANEL_DARK);
    let tab = Rect::new(area.x, area.y + 1, area.width, 3);
    raised(buffer, tab, GREEN_SURFACE);
    text(buffer, tab.x + 2, tab.y + 1, tab.width - 3, "■ Server", TEXT, true);
}

fn draw_server_tab(app: &mut App, buffer: &mut Buffer, area: Rect, gap: u16) {
    let settings_height = Item::SETTINGS.len() as u16 + 2;
    let [status, power, settings, activity] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(3),
        Constraint::Length(settings_height),
        Constraint::Min(0),
    ])
    .spacing(gap)
    .areas(area);
    draw_status(app, buffer, status);
    draw_power(app, buffer, power);
    draw_settings(app, buffer, settings);
    draw_activity(app, buffer, activity);
}

fn draw_status(app: &App, buffer: &mut Buffer, area: Rect) {
    let inner = panel(buffer, area, "Status");
    let status = &app.status;
    let phase = app.phase();
    let spinner = SPINNER[app.tick % SPINNER.len()];
    let (icon, name, color) = match phase {
        Phase::Stopped => ("●", "Stopped", BAD),
        Phase::Starting => (spinner, "Starting", GOLD),
        Phase::Running => ("●", "Running", GOOD),
        Phase::Stopping => (spinner, "Stopping", GOLD),
    };
    let x = text(buffer, inner.x, inner.y, 2, icon, color, true);
    text(buffer, x + 1, inner.y, 20, name, color, true);

    // While running, show what's actually running rather than what's selected
    let config = status.launched.as_ref().filter(|_| phase == Phase::Running).or(app.config.as_ref());
    if let Some(config) = config {
        let label = format!("{} {}", capitalized(config.server.jar_type), config.server.version);
        text(buffer, inner.x, inner.y + 1, inner.width / 2 - 1, &label, TEXT, false);
    }
    let detail = match phase {
        Phase::Running => format!("Up {}", duration(status.uptime)),
        _ => String::new(),
    };
    text(buffer, inner.x, inner.y + 2, inner.width / 2 - 1, &detail, MUTED, false);

    let label_x = inner.x + inner.width / 2;
    let value_x = label_x + 11;
    let width = inner.right().saturating_sub(value_x);
    for (row, label) in ["Players", "Whitelist", "Port"].iter().enumerate() {
        text(buffer, label_x, inner.y + row as u16, 10, label, MUTED, false);
    }
    match status.players.filter(|_| phase == Phase::Running) {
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
    let (whitelist, color) = match status.whitelist {
        Some(true) => ("Enabled", GOOD),
        Some(false) => ("Disabled", TEXT),
        None => ("-", FAINT),
    };
    text(buffer, value_x, inner.y + 1, width, whitelist, color, true);
    text(buffer, value_x, inner.y + 2, width, &status.port.to_string(), TEXT, false);
}

fn draw_power(app: &mut App, buffer: &mut Buffer, area: Rect) {
    let (label, surface) = match app.phase() {
        Phase::Stopped => ("Start Server", GREEN_SURFACE),
        Phase::Starting if app.job.is_some() => ("Starting...", STONE_SURFACE),
        Phase::Starting | Phase::Running => ("Stop Server", RED_SURFACE),
        Phase::Stopping => ("Stopping...", STONE_SURFACE),
    };
    button(buffer, area, label, surface, app.focus == Item::Power);
    app.targets.push((area, Target::Item(Item::Power)));
}

fn draw_settings(app: &mut App, buffer: &mut Buffer, area: Rect) {
    let inner = panel(buffer, area, "Settings");
    if app.restart_needed() {
        text_right(buffer, area.right() - 2, area.y, " Restart to apply ", SPLASH, true);
    }
    for (row, item) in Item::SETTINGS.iter().enumerate() {
        let line = Rect::new(area.x + 1, inner.y + row as u16, area.width - 2, 1);
        draw_setting(app, buffer, line, *item);
        app.targets.push((line, Target::Item(*item)));
    }
}

fn draw_setting(app: &App, buffer: &mut Buffer, line: Rect, item: Item) {
    let focused = app.focus == item;
    if focused {
        fill(buffer, line, ROW_SELECTED);
        text(buffer, line.x, line.y, 1, "▌", GRASS_LIGHT, false);
    }
    let label = match item {
        Item::Power => "",
        Item::Version => "Version",
        Item::JarType => "Jar type",
        Item::Difficulty => "Difficulty",
        Item::Gamemode => "Gamemode",
        Item::ForceGamemode => "Force gamemode",
        Item::Hardcore => "Hardcore",
    };
    let label_color = if focused { TEXT } else { MUTED };
    text(buffer, line.x + 2, line.y, 16, label, label_color, focused);

    let Some(config) = &app.config else {
        let reason = if app.config_broken { "invalid config" } else { "loading..." };
        text(buffer, line.x + 20, line.y, 16, reason, FAINT, false);
        return;
    };
    let gameplay = &config.gameplay;
    let toggle = |on: bool| if on { ("□■ On".to_string(), GOOD) } else { ("■□ Off".to_string(), MUTED) };
    let (value, color) = match item {
        Item::Power => return,
        Item::Version => (config.server.version.clone(), DIAMOND),
        Item::JarType => (capitalized(config.server.jar_type), TEXT),
        Item::Difficulty => (capitalized(gameplay.difficulty), TEXT),
        Item::Gamemode => (capitalized(gameplay.gamemode), TEXT),
        Item::ForceGamemode => toggle(gameplay.force_gamemode),
        Item::Hardcore => toggle(gameplay.hardcore),
    };
    let arrows = focused && matches!(item, Item::JarType | Item::Difficulty | Item::Gamemode);
    if arrows {
        text(buffer, line.x + 18, line.y, 1, "◀", GRASS_LIGHT, false);
    }
    let end = text(buffer, line.x + 20, line.y, 16, &value, color, focused);
    if arrows {
        text(buffer, end + 1, line.y, 1, "▶", GRASS_LIGHT, false);
    }
    if focused {
        let hint = match item {
            Item::Version => "Enter to choose",
            Item::JarType => "More coming soon",
            Item::ForceGamemode => "Reset mode on join",
            Item::Hardcore => "New worlds only",
            _ => "",
        };
        let space = line.right().saturating_sub(end + 4) as usize;
        if hint.len() <= space {
            text_right(buffer, line.right() - 1, line.y, hint, MUTED, false);
        }
    }
}

fn draw_activity(app: &App, buffer: &mut Buffer, area: Rect) {
    if area.height < 3 {
        return;
    }
    let inner = panel(buffer, area, "Activity");
    let working = app.job.is_some();
    let rows = (inner.height - u16::from(working)) as usize;

    if app.activity.is_empty() && !working {
        text(buffer, inner.x, inner.y, inner.width, "Nothing going on yet", FAINT, false);
    }
    let mut lines: Vec<(Color, String)> = vec![];
    for (tone, message) in app.activity.iter().rev() {
        let (prefix, color) = match tone {
            Tone::Info => ("› ", TEXT),
            Tone::Log if message.contains("ERROR") || message.contains("FATAL") => ("  ", BAD),
            Tone::Log if message.contains("WARN") => ("  ", GOLD),
            Tone::Log => ("  ", FAINT),
            Tone::Good => ("✓ ", GOOD),
            Tone::Bad => ("✗ ", BAD),
        };
        let message = if *tone == Tone::Log { short_log(message) } else { message };
        let mut wrapped = wrap(&message.replace('\t', "  "), inner.width.saturating_sub(2) as usize);
        for (index, line) in wrapped.iter_mut().enumerate() {
            *line = format!("{}{line}", if index == 0 { prefix } else { "  " });
        }
        lines.extend(wrapped.into_iter().rev().map(|line| (color, line)));
        if lines.len() >= rows {
            break;
        }
    }
    // The newest line stays visible at the bottom when there isn't room for everything
    lines.truncate(rows);
    for (row, (color, line)) in lines.iter().rev().enumerate() {
        text(buffer, inner.x, inner.y + row as u16, inner.width, line, *color, false);
    }

    if working {
        let y = inner.bottom() - 1;
        let label = match (app.download, app.progress) {
            (Some((done, total)), _) => format!("{} / {} MB", done / 1_000_000, total / 1_000_000),
            (None, Some(progress)) => format!("{:.0}%", progress * 100.0),
            _ => String::new(),
        };
        let label_width = if label.is_empty() { 0 } else { 13 };
        let width = inner.width.saturating_sub(label_width);
        match app.progress {
            Some(progress) => bar(buffer, inner.x, y, width, progress, XP, XP_EMPTY),
            None => {
                // Unknown length: a glowing patch travels along the bar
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

fn draw_footer(app: &App, buffer: &mut Buffer, area: Rect) {
    fill(buffer, area, PANEL_DARK);
    let keys: &[(&str, &str)] = if app.confirm.is_some() {
        &[("◀ ▶", "choose"), ("Enter", "confirm"), ("Esc", "back")]
    } else if app.picker.is_some() {
        &[("Type", "search"), ("▲ ▼", "move"), ("Tab", "snapshots"), ("Enter", "choose"), ("Esc", "back")]
    } else {
        &[("▲ ▼", "move"), ("◀ ▶", "change"), ("Enter", "select"), ("S", "start/stop"), ("Q", "disconnect")]
    };
    let mut x = area.x + 1;
    for (key, action) in keys {
        x = text(buffer, x, area.y, area.right().saturating_sub(x), key, GRASS_LIGHT, true);
        x = text(buffer, x + 1, area.y, area.right().saturating_sub(x + 1), action, MUTED, false) + 3;
    }
}

/// Dims what's behind and draws a centered panel on top of it.
fn popup(app: &mut App, buffer: &mut Buffer, area: Rect, width: u16, height: u16, title: &str) -> Rect {
    app.targets.clear();
    for position in buffer.area.positions() {
        let cell = &mut buffer[position];
        cell.fg = dimmed(cell.fg);
        cell.bg = dimmed(cell.bg);
        cell.modifier.remove(Modifier::BOLD);
    }
    panel(buffer, area.centered(Constraint::Length(width), Constraint::Length(height)), title)
}

fn dimmed(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => Color::Rgb(r / 5 * 2, g / 5 * 2, b / 5 * 2),
        other => other,
    }
}

fn draw_picker(app: &mut App, buffer: &mut Buffer, area: Rect) {
    let inner = popup(app, buffer, area, 46, area.height.min(20), "Choose a version");
    let Some(picker) = &app.picker else { return };
    let (selected, snapshots) = (picker.selected, picker.snapshots);

    let search = Rect::new(inner.x, inner.y, inner.width, 1);
    fill(buffer, search, PANEL_DARK);
    if picker.search.is_empty() {
        text(buffer, search.x + 1, search.y, search.width, "█", MUTED, false);
        text(buffer, search.x + 3, search.y, search.width, "Search", FAINT, false);
    } else {
        text(buffer, search.x + 1, search.y, search.width - 2, &format!("{}█", picker.search), TEXT, false);
    }
    let filter = if snapshots { "All versions" } else { "Releases" };
    text_right(buffer, search.right() - 1, search.y, filter, GRASS_LIGHT, false);

    let list = Rect::new(inner.x, inner.y + 2, inner.width, inner.height.saturating_sub(2));
    match &app.versions {
        None => {
            let message = format!("{} Asking Mojang", SPINNER[app.tick % SPINNER.len()]);
            return text_centered(buffer, list, list.y + list.height / 2, &message, GOLD, false);
        }
        Some(Err(_)) => {
            return text_centered(buffer, list, list.y + list.height / 2, "Couldn't reach Mojang", BAD, false);
        }
        _ => {}
    }
    let versions = app.picker_versions();
    if versions.is_empty() {
        return text_centered(buffer, list, list.y + list.height / 2, "No matching versions", MUTED, false);
    }

    let height = list.height as usize;
    let first = selected.saturating_sub(height / 2).min(versions.len().saturating_sub(height));
    let current = app.config.as_ref().map(|config| config.server.version.as_str());
    let mut rows = vec![];
    for (row, (index, version)) in versions.iter().enumerate().skip(first).take(height).enumerate() {
        let line = Rect::new(list.x, list.y + row as u16, list.width - 1, 1);
        let focused = index == selected;
        if focused {
            fill(buffer, line, GRASS_DARK);
        }
        let is_current = Some(version.version_id.as_str()) == current;
        let color = if focused { TEXT } else if is_current { DIAMOND } else { MUTED };
        text(buffer, line.x + 1, line.y, 28, &version.version_id, color, focused || is_current);
        let note = match (is_current, version.version_type.as_str()) {
            (true, _) => "selected",
            (_, "release") => "",
            (_, "old_beta") => "beta",
            (_, "old_alpha") => "alpha",
            (_, other) => other,
        };
        text_right(buffer, line.right() - 1, line.y, note, if focused { TEXT } else { FAINT }, false);
        rows.push((line, Target::PickerRow(index)));
    }
    if versions.len() > height {
        let thumb = selected * (height - 1) / (versions.len() - 1);
        for row in 0..height {
            let color = if row == thumb { STONE_LIGHT } else { PANEL_DARK };
            text(buffer, list.right() - 1, list.y + row as u16, 1, "▐", color, false);
        }
    }
    app.targets.extend(rows);
}

fn draw_confirm(app: &mut App, buffer: &mut Buffer, area: Rect) {
    let Some(confirm) = &app.confirm else { return };
    let (title, yes, yes_focused) = (confirm.title, confirm.yes, confirm.yes_focused);
    let lines = wrap(&confirm.text, 44);
    let inner = popup(app, buffer, area, 50, lines.len() as u16 + 7, title);
    for (row, line) in lines.iter().enumerate() {
        text_centered(buffer, inner, inner.y + 1 + row as u16, line, TEXT, false);
    }
    let buttons = Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 3);
    let [no_area, yes_area] = Layout::horizontal([Constraint::Fill(1); 2]).spacing(2).areas(buttons);
    button(buffer, no_area, "Cancel", STONE_SURFACE, !yes_focused);
    button(buffer, yes_area, yes, RED_SURFACE, yes_focused);
    app.targets.push((no_area, Target::Confirm(false)));
    app.targets.push((yes_area, Target::Confirm(true)));
}

/// Drops the `[12:00:00] [Server thread/INFO]: ` part of routine log lines.
fn short_log(line: &str) -> &str {
    line.split_once("INFO]: ").or_else(|| line.split_once("[INFO] ")).map_or(line, |(_, message)| message)
}

fn wrap(message: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    for paragraph in message.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            while line.chars().count() > width.max(1) {
                let rest = line.chars().skip(width.max(1)).collect();
                lines.push(line.chars().take(width.max(1)).collect());
                line = rest;
            }
        }
        lines.push(line);
    }
    lines
}

fn duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60) {
        (0, 0, 0) => format!("{seconds}s"),
        (0, 0, minutes) => format!("{minutes}m"),
        (0, hours, minutes) => format!("{hours}h {minutes}m"),
        (days, hours, _) => format!("{days}d {hours}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn draws_at_any_size() {
        for (width, height) in [(1, 1), (10, 3), (64, 20), (80, 24), (200, 60)] {
            for popup in 0..3 {
                let mut app = App::new();
                app.versions = Some(Ok(vec![]));
                app.say(Tone::Bad, "a long error ".repeat(20));
                match popup {
                    1 => app.picker = Some(Default::default()),
                    2 => {
                        app.confirm = Some(super::super::app::Confirm {
                            title: "Title",
                            text: "Some text".into(),
                            yes: "Yes",
                            yes_focused: false,
                            action: super::super::app::Action::Quit,
                        });
                    }
                    _ => {}
                }
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal.draw(|frame| draw(&mut app, frame)).unwrap();
            }
        }
    }

    #[test]
    fn wraps_long_words_and_lines() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
    }

    #[test]
    fn formats_durations() {
        let format = |seconds| duration(Duration::from_secs(seconds));
        assert_eq!([format(5), format(65), format(3700), format(90000)], ["5s", "1m", "1h 1m", "1d 1h"]);
    }
}
