//! The popup that picks a time of day.

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;

use super::app::App;
use super::popup::{Focus, NO, Step, Targets, YES, buttons, window};
use super::theme::*;
use super::widgets::*;
use crate::protocol::Command;
use crate::schedule::ClockTime;

/// The number of columns: hours, minutes, and the half of the day.
const COLUMNS: usize = 3;
/// The width of a column.
const COLUMN_WIDTH: u16 = 8;
/// The distance between the starts of two columns.
const COLUMN_STEP: u16 = 11;
/// The number of minutes that one step moves.
const MINUTE_STEP: i8 = 5;

/// What happens at the picked time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Daily {
    /// A backup of the active world.
    Backup,
    /// A restart of the server.
    Restart,
}

/// A popup with columns for the hour, the minute, and AM or PM.
#[derive(Clone)]
pub struct TimePicker {
    /// What happens at the picked time.
    daily: Daily,
    /// The hour, from 1 to 12.
    hour: i8,
    /// The minute, from 0 to 59.
    minute: i8,
    /// Whether the time is after noon.
    afternoon: bool,
    /// The selected column.
    column: usize,
    /// Whether the columns or a button are focused.
    focus: Focus,
    /// The number typed so far in the selected column.
    typed: Option<i8>,
    /// Why the time was refused.
    pub error: Option<String>,
    /// The command that was sent and has no answer yet.
    pub sent: Option<Command>,
}

impl TimePicker {
    /// Creates a picker that starts at 4:00 AM.
    pub fn new(daily: Daily) -> Self {
        Self {
            daily,
            hour: 4,
            minute: 0,
            afternoon: false,
            column: 0,
            focus: Focus::Field,
            typed: None,
            error: None,
            sent: None,
        }
    }

    /// Returns whether the columns are focused.
    pub fn in_columns(&self) -> bool {
        self.focus == Focus::Field
    }

    /// Handles a key press.
    pub fn on_key(&mut self, app: &mut App, key: KeyCode) -> Step {
        if key == KeyCode::Esc {
            return Step::Close;
        }
        if self.sent.is_some() {
            return Step::Stay;
        }
        if !matches!(key, KeyCode::Char('0'..='9')) {
            self.typed = None;
        }
        match (self.focus, key) {
            (Focus::No, KeyCode::Enter | KeyCode::Char(' ')) => return Step::Close,
            (_, KeyCode::Enter) | (Focus::Yes, KeyCode::Char(' ')) => self.add(app),
            (Focus::Field, KeyCode::Up) => self.turn(1),
            (Focus::Field, KeyCode::Down) => self.turn(-1),
            (Focus::Field, KeyCode::Left | KeyCode::BackTab) if self.column > 0 => self.column -= 1,
            (Focus::Field, KeyCode::Right | KeyCode::Tab | KeyCode::Char(':')) if self.column + 1 < COLUMNS => self.column += 1,
            (Focus::Field, KeyCode::Tab) => self.focus = Focus::Yes,
            (Focus::Field, KeyCode::BackTab) => self.focus = Focus::No,
            (Focus::Field, KeyCode::Char(digit @ '0'..='9')) => self.type_digit(digit as i8 - b'0' as i8),
            (Focus::Field, KeyCode::Char('a' | 'A')) => (self.afternoon, self.column) = (false, COLUMNS - 1),
            (Focus::Field, KeyCode::Char('p' | 'P')) => (self.afternoon, self.column) = (true, COLUMNS - 1),
            (Focus::Field, _) => {}
            _ => {
                self.focus = self.focus.moved(key, true);
                if self.focus == Focus::Field {
                    self.column = if key == KeyCode::BackTab { COLUMNS - 1 } else { 0 };
                }
            }
        }
        Step::Stay
    }

    /// Handles a turn of the mouse wheel, given as an arrow key.
    pub fn on_scroll(&mut self, app: &mut App, key: KeyCode) -> Step {
        if self.in_columns() { self.on_key(app, key) } else { Step::Stay }
    }

    /// Handles a click on a button, or on the upper, middle or lower part of a column.
    pub fn on_click(&mut self, app: &mut App, index: usize) -> Step {
        match index {
            NO => return Step::Close,
            _ if self.sent.is_some() => {}
            YES => self.add(app),
            _ => {
                (self.focus, self.column, self.typed) = (Focus::Field, index / 3, None);
                self.turn(1 - (index % 3) as i8);
            }
        }
        Step::Stay
    }

    /// Sends the time to the service.
    fn add(&mut self, app: &mut App) {
        let time = ClockTime::from_halves(self.hour, self.minute, self.afternoon);
        let command = match self.daily {
            Daily::Backup => Command::AddBackupTime(time),
            Daily::Restart => Command::AddRestartTime(time),
        };
        self.error = None;
        self.sent = Some(command.clone());
        app.send(command);
    }

    /// Moves the selected column forward if `step` is 1, or back if it is -1.
    fn turn(&mut self, step: i8) {
        match self.column {
            0 => self.hour = (self.hour - 1 + step).rem_euclid(12) + 1,
            1 if step > 0 => self.minute = (self.minute / MINUTE_STEP + 1) * MINUTE_STEP % 60,
            // From an exact minute, the first step goes to the multiple below it
            1 if step < 0 => self.minute = (self.minute - 1).rem_euclid(60) / MINUTE_STEP * MINUTE_STEP,
            _ => self.afternoon ^= step != 0,
        }
    }

    /// Adds a digit to the number in the selected column, or starts a new number with it.
    fn type_digit(&mut self, digit: i8) {
        let (value, allowed) = match self.column {
            0 => (&mut self.hour, 1..=12),
            1 => (&mut self.minute, 0..=59),
            _ => return,
        };
        let longer = self.typed.map(|typed| typed * 10 + digit).filter(|number| allowed.contains(number));
        let number = longer.unwrap_or(digit);
        // A third digit starts over
        self.typed = longer.is_none().then_some(number);
        if allowed.contains(&number) {
            *value = number;
        }
    }

    /// Returns the text of a column.
    fn label(&self, column: usize) -> String {
        match column {
            0 => self.hour.to_string(),
            1 => format!("{:02}", self.minute),
            _ => if self.afternoon { "PM" } else { "AM" }.into(),
        }
    }

    /// Draws the columns and the buttons.
    pub fn draw(&self, app: &App, buffer: &mut Buffer, area: Rect) -> Targets {
        let note = match (&self.error, &self.sent) {
            (Some(error), _) => (error.clone(), BAD),
            (_, Some(_)) => ("One moment...".into(), GOLD),
            _ => (format!("It is now {}", app.snapshot.clock), FAINT),
        };
        let lines = wrap(&note.0, 42);
        let title = if self.daily == Daily::Backup { "Back up every day at" } else { "Restart every day at" };
        let inner = window(buffer, area, 48, 12 + lines.len() as u16, title);
        let left = inner.x + (inner.width - COLUMN_STEP * (COLUMNS as u16 - 1) - COLUMN_WIDTH) / 2;
        let mut targets = vec![];
        for column in 0..COLUMNS {
            let focused = self.in_columns() && column == self.column;
            let spot = |row: u16, height: u16| Rect::new(left + column as u16 * COLUMN_STEP, inner.y + row, COLUMN_WIDTH, height);
            let neighbor = |step: i8| {
                let mut other = Self { column, ..self.clone() };
                other.turn(step);
                other.label(column)
            };
            let arrow = if focused { GRASS_LIGHT } else { FAINT };
            let middle = spot(2, 1);
            fill(buffer, middle, if focused { GRASS_DARK } else { PANEL_DARK });
            text_centered(buffer, spot(0, 1), inner.y, "▲", arrow, focused);
            text_centered(buffer, spot(1, 1), inner.y + 1, &neighbor(1), FAINT, false);
            text_centered(buffer, middle, middle.y, &self.label(column), TEXT, true);
            text_centered(buffer, spot(3, 1), inner.y + 3, &neighbor(-1), FAINT, false);
            text_centered(buffer, spot(4, 1), inner.y + 4, "▼", arrow, focused);
            for (part, (row, height)) in [(0, 2), (2, 1), (3, 2)].into_iter().enumerate() {
                targets.push((spot(row, height), column * 3 + part));
            }
        }
        text(buffer, left + COLUMN_WIDTH + 1, inner.y + 2, 1, ":", TEXT, true);
        for (row, line) in lines.iter().enumerate() {
            text_centered(buffer, inner, inner.y + 6 + row as u16, line, note.1, false);
        }
        targets.extend(buttons(buffer, inner, "Cancel", "Add", GREEN_SURFACE, self.focus.button()));
        targets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(keys: &[KeyCode]) -> String {
        let mut app = App::new();
        let mut picker = TimePicker::new(Daily::Backup);
        for key in keys {
            picker.on_key(&mut app, *key);
        }
        picker.on_key(&mut app, KeyCode::Enter);
        let Some(Command::AddBackupTime(time)) = picker.sent else { panic!("nothing was sent") };
        time.to_string()
    }

    #[test]
    fn arrows_turn_the_columns() {
        use KeyCode::{Down, Left, Right, Up};
        assert_eq!(picked(&[]), "4:00 AM");
        assert_eq!(picked(&[Up, Right, Up, Up, Right, Up]), "5:10 PM");
        assert_eq!(picked(&[Down, Down, Down, Down, Right, Down]), "12:55 AM");
        assert_eq!(picked(&[Right, Right, Right, Down, Left, Up, Left, Up]), "5:05 PM");
    }

    #[test]
    fn digits_set_exact_numbers() {
        let keys = |text: &str| text.chars().map(KeyCode::Char).collect::<Vec<_>>();
        assert_eq!(picked(&keys("12:37p")), "12:37 PM");
        assert_eq!(picked(&keys("06:09")), "6:09 AM");
        assert_eq!(picked(&keys("45:75")), "5:05 AM"); // neither 45 nor 75 exists, so the last digit counts
        assert_eq!(picked(&[keys("4:37"), vec![KeyCode::Up]].concat()), "4:40 AM");
        assert_eq!(picked(&[keys("4:37"), vec![KeyCode::Down]].concat()), "4:35 AM");
    }

    #[test]
    fn cancel_sends_nothing() {
        let mut app = App::new();
        let mut picker = TimePicker::new(Daily::Backup);
        for key in [KeyCode::Tab, KeyCode::Tab, KeyCode::Tab, KeyCode::Left] {
            picker.on_key(&mut app, key);
        }
        assert!(picker.focus == Focus::No && matches!(picker.on_key(&mut app, KeyCode::Enter), Step::Close));
        assert!(picker.sent.is_none() && matches!(picker.on_click(&mut app, NO), Step::Close));
        picker.on_click(&mut app, 3); // above the minute
        assert_eq!((picker.minute, picker.column), (5, 1));
    }
}
