//! A line of text that can be edited at any position.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;

use super::theme::*;
use super::widgets::{fill, text};

/// The text in a field, and the position in it where typed text appears.
#[derive(Clone, Default)]
pub struct TextField {
    /// The text.
    value: String,
    /// The number of characters before the cursor.
    cursor: usize,
}

impl TextField {
    /// Creates a field with the cursor behind its text.
    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into();
        Self { cursor: value.chars().count(), value }
    }

    /// Returns the text.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Returns the text before the cursor.
    pub fn before_cursor(&self) -> &str {
        &self.value[..self.byte(self.cursor)]
    }

    /// Returns whether the field has no text.
    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Returns the number of characters.
    pub fn len(&self) -> usize {
        self.value.chars().count()
    }

    /// Returns the byte position of the character with this number.
    fn byte(&self, position: usize) -> usize {
        self.value.char_indices().nth(position).map_or(self.value.len(), |(byte, _)| byte)
    }

    /// Moves the cursor or edits the text, and returns whether the text changed.
    ///
    /// Keys that a text field does not use are ignored.
    pub fn on_key(&mut self, key: KeyCode) -> bool {
        match key {
            KeyCode::Char(character) => {
                self.value.insert(self.byte(self.cursor), character);
                self.cursor += 1;
                return true;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.value.remove(self.byte(self.cursor));
                return true;
            }
            KeyCode::Delete if self.cursor < self.len() => {
                self.value.remove(self.byte(self.cursor));
                return true;
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.len(),
            _ => {}
        }
        false
    }

    /// Replaces the last `count` characters before the cursor with other text.
    pub fn replace_before_cursor(&mut self, count: usize, new: &str) {
        let start = self.cursor.saturating_sub(count);
        self.value.replace_range(self.byte(start)..self.byte(self.cursor), new);
        self.cursor = start + new.chars().count();
    }

    /// Draws the field. If the text is too long, the part around the cursor is visible.
    ///
    /// The cursor is only visible in a `focused` field.
    pub fn draw(&self, buffer: &mut Buffer, area: Rect, focused: bool) {
        fill(buffer, area, PANEL_DARK);
        let room = usize::from(area.width).saturating_sub(2);
        // One more than the text, as the cursor can be behind it
        let last = (self.len() + 1).saturating_sub(room);
        let first = self.cursor.saturating_sub(room / 2).min(last);
        let shown: Vec<char> = self.value.chars().skip(first).take(room).collect();
        let shown: String = shown.into_iter().collect();
        text(buffer, area.x + 1, area.y, room as u16, &shown, if focused { TEXT } else { MUTED }, false);
        if focused {
            let before: String = self.value.chars().skip(first).take(self.cursor - first).collect();
            let width = ratatui::text::Span::raw(before).width() as u16;
            let spot = (area.x + 1 + width, area.y);
            if area.contains(spot.into()) && buffer.area.contains(spot.into()) {
                buffer[spot].set_bg(TEXT).set_fg(PANEL_DARK);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_the_cursor() {
        let mut field = TextField::new("wörld");
        assert!(!field.on_key(KeyCode::Home) && field.on_key(KeyCode::Char('é')));
        assert_eq!((field.value(), field.before_cursor()), ("éwörld", "é"));
        field.on_key(KeyCode::Right);
        field.on_key(KeyCode::Right);
        assert!(field.on_key(KeyCode::Backspace) && field.on_key(KeyCode::Delete));
        assert_eq!((field.value(), field.before_cursor()), ("éwld", "éw"));
        field.replace_before_cursor(1, "gold");
        assert_eq!((field.value(), field.before_cursor()), ("égoldld", "égold"));
        field.on_key(KeyCode::End);
        assert!(!field.on_key(KeyCode::Delete) && !field.on_key(KeyCode::Right));
        assert_eq!(field.before_cursor(), "égoldld");
        assert!(!TextField::default().on_key(KeyCode::Backspace));
    }

    #[test]
    fn the_cursor_stays_in_view() {
        let area = Rect::new(0, 0, 12, 1);
        let mut field = TextField::new("0123456789abcdefghij");
        for _ in 0..21 {
            let mut buffer = Buffer::empty(area);
            field.draw(&mut buffer, area, true);
            let cursor: Vec<u16> = (0..12).filter(|x| buffer[(*x, 0)].bg == TEXT).collect();
            assert_eq!(cursor.len(), 1);
            let expected = field.value().chars().nth(field.cursor).unwrap_or(' ').to_string();
            assert_eq!(buffer[(cursor[0], 0)].symbol(), expected);
            field.on_key(KeyCode::Left);
        }
    }
}
