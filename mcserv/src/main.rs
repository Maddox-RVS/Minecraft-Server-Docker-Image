pub mod provisioner;
pub mod server;
pub mod tui;

fn main() -> anyhow::Result<()> {
    tui::run()
}
