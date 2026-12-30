//! Asking the server how its commands are used.

use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use super::Service;
use crate::protocol::{Phase, Usage};
use crate::provisioner::cfgmaker::JarType;
use crate::provisioner::jarinstaller;
use crate::server::log::clean;
use crate::server::{server_dir, session};

/// The release date of 1.3, the first version that lists its commands with a slash.
const LISTED_HELP: &str = "2012-08-01";
/// The release date of 1.13, the first version that describes the parts of commands.
const NESTED_HELP: &str = "2018-07-18";
/// How long the server can take to start an answer that lists commands.
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the server can take to answer about one command. Some have no answer.
const COMMAND_TIMEOUT: Duration = Duration::from_millis(1200);
/// The pause after which an answer counts as finished.
const PAUSE: Duration = Duration::from_millis(250);
/// The maximum number of answers that are kept.
const MAX_ANSWERS: usize = 1000;

/// The lines of an answer that is being received.
#[derive(Default)]
pub struct Answer {
    /// The messages so far, without time and source.
    lines: Vec<String>,
    /// When the last one arrived.
    last: Option<Instant>,
}

impl Answer {
    /// Adds a log message if it belongs to an answer of `help`, and returns whether it does.
    pub fn take(&mut self, message: &str) -> bool {
        const OTHERS: [&str; 6] =
            ["--- Showing help page", "--------- Help", "Use /help", "Tip: Use the <tab>", "Unknown command", "Unknown or incomplete"];
        let message = clean(message);
        let message = message.strip_prefix("System chat: ").unwrap_or(&message);
        let belongs = message.starts_with('/')
            || OTHERS.iter().any(|start| message.starts_with(start))
            || message.contains(": All commands for ")
            || message == "Aliases: Lists command aliases";
        if belongs {
            self.lines.push(message.into());
            self.last = Some(Instant::now());
        }
        belongs
    }
}

impl Service {
    /// Returns how a command can be continued, or a list of all commands if it is empty.
    ///
    /// Each answer is kept until the server starts again. The server's output for it does not
    /// appear in the console.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is not ready or does not answer. Versions that do not describe
    /// their commands have an empty list.
    pub fn usage(&self, command: &str) -> Result<Usage> {
        static ASKING: Mutex<()> = Mutex::new(());
        let _asking = ASKING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(usage) = self.state().usages.get(command) {
            return Ok(usage.clone());
        }
        ensure!(command.len() <= 500, "the command is too long");
        let jar = jarinstaller::installed_jar(&server_dir()?);
        let is_paper = jar.as_ref().is_some_and(|jar| jar.jar_type == JarType::Paper);
        if jar.as_ref().is_some_and(|jar| jar.released.as_str() < LISTED_HELP) {
            return Ok(Usage::default());
        }
        let nested = jar.is_some_and(|jar| jar.released.as_str() >= NESTED_HELP);
        // Paper's own "help" has no usages, but it still has the original one
        let help = if is_paper { "minecraft:help" } else { "help" };

        let usage = if !command.is_empty() {
            ensure!(nested, "this version doesn't describe the parts of commands");
            let start = format!("/{command} ");
            let lines = self.ask(&format!("{help} {command}"), COMMAND_TIMEOUT)?;
            Usage { lines: lines.iter().filter_map(|line| line.strip_prefix(&start)).map(String::from).collect(), nested }
        } else {
            let mut lines = self.ask(help, LIST_TIMEOUT)?;
            let pages = lines.iter().find_map(|line| pages(line)).unwrap_or(1);
            for page in 2..=pages.min(50) {
                lines.extend(self.ask(&format!("{help} {page}"), LIST_TIMEOUT)?);
            }
            let mut commands: Vec<String> = lines.iter().filter_map(|line| line.strip_prefix('/')).map(String::from).collect();
            if is_paper && !nested {
                // The commands of plugins are only in Paper's own list, as "/name: description"
                for line in self.ask("help", LIST_TIMEOUT)? {
                    let Some((name, _)) = line.strip_prefix('/').and_then(|line| line.split_once(": ")) else { continue };
                    if !commands.iter().any(|known| known.split(' ').next() == Some(name)) {
                        commands.push(name.into());
                    }
                }
            }
            ensure!(!commands.is_empty(), "the server didn't list its commands");
            commands.sort();
            Usage { lines: commands, nested }
        };
        let mut state = self.state();
        if state.usages.len() >= MAX_ANSWERS {
            state.usages.clear();
        }
        state.usages.insert(command.into(), usage.clone());
        Ok(usage)
    }

    /// Types a `help` command into the console and collects its answer, which can be empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the server is not ready, or a command typed by a user came in between.
    fn ask(&self, question: &str, timeout: Duration) -> Result<Vec<String>> {
        {
            let mut state = self.state();
            ensure!(state.phase() == Phase::Running, "the server isn't ready for commands");
            state.answer = Some(Answer::default());
        }
        let sent = session::send(question);
        let started = Instant::now();
        while sent.is_ok() {
            thread::sleep(Duration::from_millis(30));
            let state = self.state();
            let Some(answer) = &state.answer else { break };
            let finished = answer.last.map_or(started.elapsed() > timeout, |last| last.elapsed() > PAUSE);
            if finished || state.phase() != Phase::Running {
                break;
            }
        }
        let answer = self.state().answer.take();
        sent?;
        answer.map(|answer| answer.lines).ok_or_else(|| anyhow::anyhow!("the question was interrupted"))
    }
}

/// Returns the number of pages from the first line of a page of commands.
fn pages(line: &str) -> Option<usize> {
    line.strip_prefix("--- Showing help page 1 of ")?.split(' ').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_other_messages_apart() {
        let mut answer = Answer::default();
        for line in ["System chat: /time (add|query|set)", "\x1b[0;33m/op: \x1b[mA command.", "--- Showing help page 1 of 9 (/help <page>) ---"] {
            assert!(answer.take(line), "{line}");
        }
        for line in ["<Notch> /time set day", "Notch issued server command: /help", "Notch joined the game", "System chat: Set the time to 5"] {
            assert!(!answer.take(line), "{line}");
        }
        assert_eq!(answer.lines[..2], ["/time (add|query|set)", "/op: A command."]);
        assert_eq!(pages(&answer.lines[2]), Some(9));
    }
}
