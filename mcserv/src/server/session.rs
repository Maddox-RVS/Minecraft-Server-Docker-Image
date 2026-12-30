//! The process of the Minecraft server, which runs in a tmux session that provides its console.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::{STATE_DIR, WORLDS_DIR, server_dir};
use crate::provisioner::jarinstaller::JAR_NAME;

/// The name of the tmux session, and of the tmux server it runs on.
const NAME: &str = "mcserv";
/// The file with the server's process ID, relative to the server folder.
const PID_FILE: &str = ".mcserv/pid";
/// The file with the server's exit code, relative to the server folder.
const EXIT_FILE: &str = ".mcserv/exit-code";

/// The file with Java's error output, relative to the server folder.
///
/// Versions before 1.7 write their entire log to it.
pub const ERROR_LOG: &str = "logs/startup-errors.log";

/// Returns the server's process ID, or `None` if it isn't running.
pub fn pid() -> Option<u32> {
    let pid: u32 = fs::read_to_string(server_dir().ok()?.join(PID_FILE)).ok()?.trim().parse().ok()?;
    // The ID in the file can belong to another process after a restart of the container
    let command = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    String::from_utf8_lossy(&command).contains(JAR_NAME).then_some(pid)
}

/// Returns whether the server's process exists.
pub fn is_running() -> bool {
    pid().is_some()
}

/// Returns how long the server has been running, or `None` if it isn't.
pub fn uptime() -> Option<Duration> {
    pid()?;
    fs::metadata(server_dir().ok()?.join(PID_FILE)).ok()?.modified().ok()?.elapsed().ok()
}

/// Returns the exit code of the last run, or `None` if there is none.
pub fn exit_code() -> Option<i32> {
    fs::read_to_string(server_dir().ok()?.join(EXIT_FILE)).ok()?.trim().parse().ok()
}

/// Starts the installed jar in a new tmux session, and waits up to 10 seconds for its process ID.
///
/// `java_options` is inserted into a shell command as it is.
///
/// # Errors
///
/// Returns an error if a folder cannot be created or tmux cannot start the session.
pub fn launch(server_dir: &Path, java: &Path, java_options: &str) -> Result<()> {
    wait_for_exit();
    fs::create_dir_all(server_dir.join("logs"))?;
    fs::create_dir_all(server_dir.join(STATE_DIR))?;
    for old in [ERROR_LOG, PID_FILE, EXIT_FILE] {
        fs::remove_file(server_dir.join(old)).ok(); // the files of the last run would describe the new one
    }
    let directory = server_dir.to_str().context("the server directory isn't valid UTF-8")?;
    let command = format!(
        "sh -c 'echo $$ > {PID_FILE}; exec \"{}\" {java_options} -jar {JAR_NAME} --universe {WORLDS_DIR} nogui 2> {ERROR_LOG}'; \
         echo $? > {EXIT_FILE}",
        java.display()
    );
    let output = tmux(&["new-session", "-d", "-s", NAME, "-x", "200", "-y", "50", "-c", directory, &command])?;
    if !output.status.success() {
        bail!("tmux could not start the server: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let started = Instant::now();
    while !server_dir.join(PID_FILE).exists() && started.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Types a command into the server's console.
///
/// Control characters are removed, and an empty command does nothing.
///
/// # Errors
///
/// Returns an error if tmux cannot be run or the session does not exist.
pub fn send(command: &str) -> Result<()> {
    static TYPING: Mutex<()> = Mutex::new(());
    let _typing = TYPING.lock().unwrap_or_else(PoisonError::into_inner);

    let mut command: String = command.chars().filter(|character| !character.is_control()).collect();
    if command.trim().is_empty() {
        return Ok(());
    }
    // tmux reads a semicolon at the end as a separator between its own commands
    if command.ends_with(';') {
        command.insert(command.len() - 1, '\\');
    }
    // Ctrl+U clears any text that is already on the input line
    for keys in [&["send-keys", "-t", NAME, "C-u"][..], &["send-keys", "-t", NAME, "-l", "--", &command], &["send-keys", "-t", NAME, "Enter"]] {
        let output = tmux(keys)?;
        if !output.status.success() {
            bail!("could not reach the server console: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
    }
    Ok(())
}

/// Waits up to 5 seconds for the tmux session to end.
///
/// The session continues for a moment after the server stops, to write the exit code.
pub fn wait_for_exit() {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5)
        && tmux(&["has-session", "-t", NAME]).is_ok_and(|output| output.status.success())
    {
        thread::sleep(Duration::from_millis(20));
    }
}

/// Asks the server to save and shut down, and waits until its process is gone.
///
/// # Errors
///
/// Returns an error if the command cannot be sent to a running server, or the server is still
/// running after `timeout`.
pub fn stop(timeout: Duration) -> Result<()> {
    if let Err(error) = send("stop")
        && is_running()
    {
        return Err(error);
    }
    let started = Instant::now();
    while is_running() {
        if started.elapsed() > timeout {
            bail!("the server hasn't stopped after {} seconds, it may still be saving", timeout.as_secs());
        }
        thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// Runs a tmux command on mcserv's own tmux server.
///
/// # Errors
///
/// Returns an error if tmux cannot be run.
fn tmux(args: &[&str]) -> Result<Output> {
    Command::new("tmux").args(["-u", "-L", NAME]).args(args).output().context("could not run tmux")
}
