//! The terminal interface shown to every SSH login.

mod app;
mod browser;
mod completion;
mod draw;
mod field;
mod packs;
mod popup;
mod tabs;
mod theme;
mod time_picker;
mod widgets;

use std::io::{IsTerminal, stdin, stdout};
use std::time::Duration;

use anyhow::{Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
};
use ratatui::crossterm::execute;

use app::App;
pub use tabs::Tab;

/// Runs the TUI until the user disconnects, starting on the given tab.
///
/// # Errors
///
/// Returns an error if standard input or output is not a terminal, or the terminal cannot be read
/// or drawn to.
pub fn run(tab: Tab) -> Result<()> {
    if !stdin().is_terminal() || !stdout().is_terminal() {
        bail!("the server manager needs a terminal, connect with plain \"ssh\" and no command");
    }
    let mut terminal = ratatui::init();
    let restore = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        execute!(stdout(), DisableMouseCapture, DisableBracketedPaste).ok();
        restore(info);
    }));
    execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;

    let result = main_loop(&mut terminal, tab);

    execute!(stdout(), DisableMouseCapture, DisableBracketedPaste).ok();
    ratatui::restore();
    result
}

/// Opens the tab, then draws the screen and handles input until the user quits.
///
/// # Errors
///
/// Returns an error if the terminal cannot be read or drawn to.
fn main_loop(terminal: &mut DefaultTerminal, tab: Tab) -> Result<()> {
    let mut app = App::new();
    app.open_tab(tab);
    app.connect();
    while !app.quit {
        app.receive_messages();
        terminal.draw(|frame| draw::draw(&mut app, frame))?;

        // Handles all waiting input before the next frame, so fast input does not lag
        let mut timeout = Duration::from_millis(if app.is_animating() { 80 } else { 200 });
        while event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) => app.on_key(key),
                Event::Mouse(mouse) => app.on_mouse(mouse),
                Event::Paste(text) => app.on_paste(&text),
                _ => {}
            }
            timeout = Duration::ZERO;
        }
    }
    Ok(())
}
