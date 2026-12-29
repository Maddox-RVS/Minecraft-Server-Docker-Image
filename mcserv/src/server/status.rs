use std::fs;
use std::time::Duration;

use anyhow::Result;

use super::ping::{self, Players};
use super::{files, log, server_dir, session, start};
use crate::provisioner::cfgmaker::Config;
use crate::provisioner::jarinstaller;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
}

/// Everything about the server that can change on its own.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub phase: Phase,
    pub players: Option<Players>,
    pub whitelist: Option<bool>,
    pub port: u16,
    pub uptime: Duration,
    /// The config the server was last started with.
    pub launched: Option<Config>,
    pub installed_version: Option<String>,
    pub world_exists: bool,
}

pub fn read() -> Result<Status> {
    let dir = server_dir()?;
    let network = files::network_settings(&dir)?;
    let uptime = session::uptime()?;
    let installed = jarinstaller::installed_jar(&dir);
    let released = installed.as_ref().map_or("", |jar| jar.released.as_str());
    let players = uptime.and_then(|_| ping::players(&network.ip, network.port, released).ok());
    let phase = match (uptime, players) {
        (None, _) => Phase::Stopped,
        (Some(_), Some(_)) => Phase::Running,
        // Not answering: it's still loading, shutting down, or has status replies turned off
        (Some(_), None) => phase_from_log(&fs::read(log::path(&dir, released)).unwrap_or_default()),
    };
    Ok(Status {
        phase,
        players,
        whitelist: network.whitelist,
        port: network.port,
        uptime: uptime.unwrap_or_default(),
        launched: start::launched_config(&dir),
        installed_version: installed.map(|jar| jar.version),
        world_exists: files::world(&dir)?.1,
    })
}

fn phase_from_log(log: &[u8]) -> Phase {
    let log = String::from_utf8_lossy(log);
    if log.contains("INFO]: Stopping") || log.contains("[INFO] Stopping") {
        Phase::Stopping
    } else if log.contains(start::READY_TEXT) {
        Phase::Running
    } else {
        Phase::Starting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_phase_from_the_log() {
        let starting = "[12:00:00] [Server thread/INFO]: Preparing spawn area: 5%\n";
        let running = format!("{starting}[12:00:01] [Server thread/INFO]: Done (1.7s)! For help, type \"help\"\n");
        let stopping = format!("{running}[12:00:02] [Server thread/INFO]: Stopping the server\n");
        assert_eq!(phase_from_log(starting.as_bytes()), Phase::Starting);
        assert_eq!(phase_from_log(running.as_bytes()), Phase::Running);
        assert_eq!(phase_from_log(stopping.as_bytes()), Phase::Stopping);

        let old = "2012-04-01 12:00:00 [INFO] Starting minecraft server version 1.2.5\n";
        let old_done = format!("{old}2012-04-01 12:00:01 [INFO] Done (123ns)! For help, type \"help\"\n");
        let old_stopped = format!("{old_done}2012-04-01 12:00:02 [INFO] Stopping server\n");
        assert_eq!(phase_from_log(old_done.as_bytes()), Phase::Running);
        assert_eq!(phase_from_log(old_stopped.as_bytes()), Phase::Stopping);
    }
}
