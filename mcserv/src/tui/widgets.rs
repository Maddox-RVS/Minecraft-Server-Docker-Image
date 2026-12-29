//! Building blocks drawn from "pixels": every terminal cell is two half-block pixels tall.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use super::theme::*;

/// The three colors of a raised, block-like surface.
#[derive(Clone, Copy)]
pub struct Surface {
    pub face: Color,
    pub light: Color,
    pub dark: Color,
}

pub const PANEL_SURFACE: Surface = Surface { face: PANEL, light: PANEL_LIGHT, dark: PANEL_DARK };
pub const GREEN_SURFACE: Surface = Surface { face: GRASS_DARK, light: GRASS_LIGHT, dark: Color::Rgb(30, 56, 18) };
pub const RED_SURFACE: Surface = Surface { face: RED_STONE, light: RED_LIGHT, dark: RED_DARK };
pub const STONE_SURFACE: Surface = Surface { face: STONE, light: STONE_LIGHT, dark: STONE_DARK };

pub fn fill(buffer: &mut Buffer, area: Rect, color: Color) {
    let area = area.intersection(buffer.area);
    for position in area.positions() {
        buffer[position].reset();
        buffer[position].set_bg(color);
    }
}

/// Fills an area and gives it a lit top left edge and a shaded bottom right one.
pub fn raised(buffer: &mut Buffer, area: Rect, surface: Surface) {
    let area = area.intersection(buffer.area);
    if area.width < 2 || area.height < 2 {
        return;
    }
    fill(buffer, area, surface.face);
    let (right, bottom) = (area.right() - 1, area.bottom() - 1);
    for y in area.top()..area.bottom() {
        buffer[(area.x, y)].set_char('▌').set_fg(surface.light);
        buffer[(right, y)].set_char('▐').set_fg(surface.dark);
    }
    for x in area.x..right {
        buffer[(x, area.y)].set_char('▀').set_fg(surface.light);
    }
    for x in area.x + 1..=right {
        buffer[(x, bottom)].set_char('▄').set_fg(surface.dark);
    }
    buffer[(area.x, area.y)].set_char('▛');
    buffer[(right, bottom)].set_char('▟');
}

/// Draws a titled panel and returns the space inside it.
pub fn panel(buffer: &mut Buffer, area: Rect, title: &str) -> Rect {
    raised(buffer, area, PANEL_SURFACE);
    text(buffer, area.x + 2, area.y, area.width.saturating_sub(4), &format!(" {title} "), GOLD, true);
    Rect::new(area.x + 3, area.y + 1, area.width.saturating_sub(6), area.height.saturating_sub(2))
}

/// Writes text over whatever background is already there, and returns the column after it.
pub fn text(buffer: &mut Buffer, x: u16, y: u16, width: u16, text: &str, color: Color, bold: bool) -> u16 {
    if !buffer.area.contains((x, y).into()) {
        return x;
    }
    let style = Style::new().fg(color);
    let style = if bold { style.add_modifier(Modifier::BOLD) } else { style };
    buffer.set_stringn(x, y, text, width as usize, style).0
}

pub fn text_centered(buffer: &mut Buffer, area: Rect, y: u16, value: &str, color: Color, bold: bool) {
    let width = (value.chars().count() as u16).min(area.width);
    text(buffer, area.x + (area.width - width) / 2, y, width, value, color, bold);
}

pub fn text_right(buffer: &mut Buffer, right: u16, y: u16, value: &str, color: Color, bold: bool) {
    let width = value.chars().count() as u16;
    text(buffer, right.saturating_sub(width), y, width, value, color, bold);
}

/// A three-row button. When focused it gets a bright outline and arrows.
pub fn button(buffer: &mut Buffer, area: Rect, label: &str, surface: Surface, focused: bool) {
    let surface = if focused { Surface { light: TEXT, dark: TEXT, ..surface } } else { surface };
    raised(buffer, area, surface);
    let label = if focused { format!("▶ {label} ◀") } else { label.to_string() };
    text_centered(buffer, area, area.y + area.height / 2, &label, TEXT, true);
}

/// A segmented bar in the style of an experience bar.
pub fn bar(buffer: &mut Buffer, x: u16, y: u16, width: u16, ratio: f64, filled: Color, empty: Color) {
    let lit = (f64::from(width) * ratio.clamp(0.0, 1.0)).round() as u16;
    let lit = if ratio > 0.0 { lit.max(1) } else { lit };
    for column in 0..width {
        let color = if column < lit { filled } else { empty };
        text(buffer, x + column, y, 1, "■", color, false);
    }
}

const LETTERS: [(char, [&str; 5]); 6] = [
    ('M', ["#...#", "##.##", "#.#.#", "#...#", "#...#"]),
    ('C', ["####", "#...", "#...", "#...", "####"]),
    ('S', ["####", "#...", "####", "...#", "####"]),
    ('E', ["####", "#...", "###.", "#...", "####"]),
    ('R', ["####", "#..#", "###.", "#..#", "#..#"]),
    ('V', ["#...#", "#...#", "#...#", ".#.#.", "..#.."]),
];

/// A strip of grass-topped dirt, with the title carved into it when it's tall enough.
pub fn header(buffer: &mut Buffer, area: Rect, splash: &str) {
    let large = area.height >= 6;
    let logo = if large { logo_pixels("MCSERV") } else { vec![] };
    let (logo_x, logo_y) = (3, 5);
    let is_logo = |x: i32, y: i32| logo.contains(&(x - logo_x, y - logo_y));

    for row in 0..area.height {
        for column in 0..area.width {
            let pixel = |half: i32| {
                let (x, y) = (i32::from(column), i32::from(row) * 2 + half);
                if is_logo(x, y) {
                    if y - logo_y < 2 { Color::Rgb(255, 255, 255) } else { Color::Rgb(214, 214, 214) }
                } else if is_logo(x - 1, y - 1) {
                    Color::Rgb(28, 20, 14)
                } else {
                    ground(x, y)
                }
            };
            let (top, bottom) = (pixel(0), pixel(1));
            buffer[(area.x + column, area.y + row)].set_char('▀').set_fg(top).set_bg(bottom);
        }
    }

    let y = area.y + area.height / 2;
    if large {
        let logo_end = area.x + 36;
        if area.right() > logo_end + splash.chars().count() as u16 + 3 {
            text(buffer, logo_end + 2, y + 1, area.width, splash, SPLASH, true);
        }
    } else {
        text(buffer, area.x + 2, y, area.width, "MCSERV", Color::Rgb(255, 255, 255), true);
        text(buffer, area.x + 11, y, area.width.saturating_sub(12), splash, SPLASH, false);
    }
}

fn logo_pixels(word: &str) -> Vec<(i32, i32)> {
    let mut pixels = vec![];
    let mut offset = 0;
    for letter in word.chars() {
        let Some((_, rows)) = LETTERS.iter().find(|(name, _)| *name == letter) else { continue };
        for (y, row) in rows.iter().enumerate() {
            pixels.extend(row.char_indices().filter(|(_, c)| *c == '#').map(|(x, _)| (offset + x as i32, y as i32)));
        }
        offset += rows[0].len() as i32 + 1;
    }
    pixels
}

fn ground(x: i32, y: i32) -> Color {
    let grass_depth = 1 + (noise(x, 99) % 2) as i32;
    let shades = if y <= grass_depth { [GRASS, GRASS_LIGHT, GRASS_DARK] } else { [DIRT, DIRT_LIGHT, DIRT_DARK] };
    match noise(x, y) % 6 {
        0 => shades[1],
        1 | 2 => shades[2],
        _ => shades[0],
    }
}

/// A fixed pseudo-random number per pixel, so the texture never flickers.
fn noise(x: i32, y: i32) -> u32 {
    let mut value = (x as u32).wrapping_mul(374_761_393).wrapping_add((y as u32).wrapping_mul(668_265_263));
    value = (value ^ (value >> 13)).wrapping_mul(1_274_126_177);
    (value ^ (value >> 16)) >> 4
}
