//! The Minecraft server runs in its own tmux session, so it outlives `mcserv` and SSH logins.

use std::path::Path;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use super::files::WORLDS_DIR;
use crate::provisioner::jarinstaller::JAR_NAME;

const NAME: &str = "mcserv";
const STOP_TIMEOUT: Duration = Duration::from_secs(120);

/// Holds Java's own errors, such as running out of memory, and the entire log before 1.7.
pub const ERROR_LOG: &str = "logs/startup-errors.log";

/// Returns how long the server has been running, or `None` if it isn't.
pub fn uptime() -> Result<Option<Duration>> {
    let output = tmux(&["list-sessions", "-F", "#{session_created}"])?;
    if !output.status.success() {
        return Ok(None);
    }
    let created: u64 = String::from_utf8_lossy(&output.stdout).trim().parse().unwrap_or(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(Some(now.saturating_sub(Duration::from_secs(created))))
}

pub fn is_running() -> Result<bool> {
    Ok(uptime()?.is_some())
}

pub fn launch(server_dir: &Path, java: &Path, java_options: &str) -> Result<()> {
    std::fs::create_dir_all(server_dir.join("logs"))?;
    std::fs::remove_file(server_dir.join(ERROR_LOG)).ok(); // so a new run is never mistaken for the last one
    let server_dir = server_dir.to_str().context("the server directory isn't valid UTF-8")?;
    let command = format!(
        "exec '{}' {java_options} -jar {JAR_NAME} --universe {WORLDS_DIR} nogui 2> {ERROR_LOG}",
        java.display()
    );
    let output = tmux(&["new-session", "-d", "-s", NAME, "-x", "200", "-y", "50", "-c", server_dir, &command])?;
    if !output.status.success() {
        bail!("tmux could not start the server: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

/// Asks the server to save and shut down, then waits until it has.
pub fn stop() -> Result<()> {
    // Ctrl+U clears anything left half-typed in the console
    let output = tmux(&["send-keys", "-t", NAME, "C-u", "stop", "Enter"])?;
    if !output.status.success() && is_running()? {
        bail!("could not reach the server console: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let started = Instant::now();
    while is_running()? {
        if started.elapsed() > STOP_TIMEOUT {
            bail!("the server hasn't stopped after {} seconds, it may still be saving", STOP_TIMEOUT.as_secs());
        }
        thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn tmux(args: &[&str]) -> Result<Output> {
    Command::new("tmux")
        .args(["-L", NAME])
        .args(args)
        .output()
        .context("could not run tmux")
}
