pub mod addons;
pub mod client;
pub mod protocol;
pub mod provisioner;
pub mod server;
pub mod service;
pub mod stats;
pub mod tui;
pub mod worlds;

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        // Started once by the container, looks after the server
        Some("service") => service::run(),
        // Every login gets its own
        _ => tui::run(),
    }
}
