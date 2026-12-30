//! A Minecraft server manager for a container.
//!
//! The program has two modes. `mcserv service` runs the background service, which owns the
//! Minecraft server. Without an argument it runs the terminal interface, which controls the service
//! over a socket. `mcserv diagnostics` opens the interface on the Diagnostics tab, for a screen that
//! always shows it.

pub mod addons;
pub mod client;
pub mod modrinth;
pub mod protocol;
pub mod provisioner;
pub mod schedule;
pub mod server;
pub mod service;
pub mod stats;
pub mod tui;
pub mod worlds;

use tui::Tab;

/// Runs the service or the terminal interface, depending on the first argument.
///
/// # Errors
///
/// Returns the error that ended the service or the interface.
fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        // The container starts one service
        Some("service") => service::run(),
        // Every SSH login starts its own interface
        Some("diagnostics") => tui::run(Tab::Diagnostics),
        _ => tui::run(Tab::Server),
    }
}
