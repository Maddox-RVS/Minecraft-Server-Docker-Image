//! The colors of the TUI.

use ratatui::style::Color;

/// The main color of grass.
pub const GRASS: Color = Color::Rgb(108, 176, 66);
/// The light spots in grass, also used for highlights.
pub const GRASS_LIGHT: Color = Color::Rgb(146, 210, 92);
/// The dark spots in grass, also used for selections.
pub const GRASS_DARK: Color = Color::Rgb(58, 104, 34);
/// The main color of dirt.
pub const DIRT: Color = Color::Rgb(74, 53, 38);
/// The light spots in dirt.
pub const DIRT_LIGHT: Color = Color::Rgb(90, 65, 46);
/// The dark spots in dirt.
pub const DIRT_DARK: Color = Color::Rgb(58, 41, 30);

/// The background of the screen.
pub const BACKGROUND: Color = Color::Rgb(24, 22, 21);
/// The face of a panel.
pub const PANEL: Color = Color::Rgb(44, 42, 41);
/// The lit edge of a panel.
pub const PANEL_LIGHT: Color = Color::Rgb(84, 81, 79);
/// The shaded edge of a panel, also used for sunken areas.
pub const PANEL_DARK: Color = Color::Rgb(14, 13, 12);
/// The background of the focused row.
pub const ROW_SELECTED: Color = Color::Rgb(66, 64, 62);

/// The face of a gray button.
pub const STONE: Color = Color::Rgb(104, 104, 104);
/// The lit edge of a gray button.
pub const STONE_LIGHT: Color = Color::Rgb(156, 156, 156);
/// The shaded edge of a gray button.
pub const STONE_DARK: Color = Color::Rgb(56, 56, 56);
/// The face of a red button.
pub const RED_STONE: Color = Color::Rgb(158, 44, 36);
/// The lit edge of a red button.
pub const RED_LIGHT: Color = Color::Rgb(218, 92, 78);
/// The shaded edge of a red button.
pub const RED_DARK: Color = Color::Rgb(94, 22, 18);

/// Ordinary text.
pub const TEXT: Color = Color::Rgb(238, 236, 232);
/// Less important text.
pub const MUTED: Color = Color::Rgb(152, 147, 142);
/// Hints and placeholders.
pub const FAINT: Color = Color::Rgb(100, 96, 92);
/// Titles, warnings and work in progress.
pub const GOLD: Color = Color::Rgb(255, 200, 64);
/// The phrase next to the title, and reminders.
pub const SPLASH: Color = Color::Rgb(255, 255, 85);
/// Versions, addresses and Minecraft's share of a graph.
pub const DIAMOND: Color = Color::Rgb(94, 226, 216);
/// Success, and switches that are on.
pub const GOOD: Color = Color::Rgb(128, 226, 92);
/// Errors and destructive choices.
pub const BAD: Color = Color::Rgb(255, 106, 92);
/// The filled part of a progress bar.
pub const XP: Color = Color::Rgb(128, 255, 32);
/// The empty part of a progress bar.
pub const XP_EMPTY: Color = Color::Rgb(40, 58, 26);
