//! Daily restarts, which are announced in the game's chat.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::Service;
use crate::protocol::{Phase, Tone};
use crate::schedule::{self, ClockTime};

/// How long before a restart the players are told.
const NOTICE: Duration = Duration::from_secs(30);
/// How long before a restart its thread starts, so that the notice comes on time.
const LEAD: Duration = Duration::from_secs(32);
/// The number of seconds that are counted down at the end.
const COUNTDOWN: u64 = 10;

/// Returns the seconds until the next daily restart, or `None` if there are no times.
pub fn next_restart(times: &[ClockTime]) -> Option<u64> {
    let now = Timestamp::now();
    let next = schedule::next_moment(times, now, &TimeZone::system())?;
    Some(next.as_second().saturating_sub(now.as_second()).max(0) as u64)
}

/// Starts the countdown on its own thread if a daily restart is close and the server is running.
///
/// A time that passes while the server is off is skipped.
pub fn restart_if_due(service: &Arc<Service>) {
    let now = Timestamp::now();
    let Some(moment) = schedule::next_moment(&service.restart_times(), now, &TimeZone::system()) else { return };
    let left = Duration::try_from(moment.duration_since(now)).unwrap_or_default();
    if left > LEAD || service.is_stopping() {
        return;
    }
    {
        let mut state = service.state();
        if state.counting_down || state.phase() != Phase::Running {
            return;
        }
        state.counting_down = true;
    }
    let service = service.clone();
    thread::spawn(move || {
        service.count_down(moment, Instant::now() + left);
        service.state().counting_down = false;
    });
}

impl Service {
    /// Returns the times of day for restarts.
    fn restart_times(&self) -> Vec<ClockTime> {
        self.state().config.as_ref().map(|config| config.restarts.times.clone()).unwrap_or_default()
    }

    /// Tells the players about a restart, counts down, and restarts the server.
    ///
    /// `moment` is the time it is planned for, and `due` is the same moment. Work in progress, such
    /// as a backup, delays the restart. It is called off if the server stops or the time is removed,
    /// and skipped if the selected version needs a confirmation.
    fn count_down(self: &Arc<Self>, moment: Timestamp, mut due: Instant) {
        if self.state().snapshot.risk.is_some() {
            self.say(Tone::Bad, "Skipped the daily restart, because the selected version needs a confirmation. Restart from the Server tab.");
            // Leaving earlier would start another countdown for the same time
            self.wait_until(due + Duration::from_secs(1), moment);
            return;
        }
        if self.is_busy() {
            if !self.wait_for_jobs(moment) {
                return;
            }
            due = due.max(Instant::now() + NOTICE);
        }
        if due.saturating_duration_since(Instant::now()) > NOTICE && !self.wait_until(due - NOTICE, moment) {
            return;
        }
        let left = due.saturating_duration_since(Instant::now()).as_secs_f64().round() as u64;
        if left > COUNTDOWN {
            self.tell_restart(&[("Server restarting in ", "yellow"), (&format!("{left} seconds"), "gold")]);
        }
        for second in (1..=COUNTDOWN.min(left)).rev() {
            if !self.wait_until(due - Duration::from_secs(second), moment) {
                return;
            }
            let color = match second {
                1..=3 => "red",
                4..=6 => "gold",
                _ => "yellow",
            };
            self.tell_restart(&[("Restarting in ", "gray"), (&second.to_string(), color)]);
        }
        if !self.wait_until(due, moment) || !self.wait_for_jobs(moment) {
            return;
        }
        self.tell_restart(&[("Restarting now, ", "red"), ("see you in a moment!", "green")]);
        self.say(Tone::Info, "Starting the daily restart");
        if let Err(error) = self.begin_restart(false) {
            self.say(Tone::Bad, format!("The daily restart failed: {error:#}"));
        }
    }

    /// Shows the players a message about a restart. Failures are ignored, as they should not keep the
    /// server from restarting.
    fn tell_restart(&self, message: &[(&str, &str)]) {
        let message: Vec<(String, &str)> = message.iter().map(|(text, color)| (text.to_string(), *color)).collect();
        self.tell("Restart", &message).ok();
    }

    /// Returns whether a job is in progress.
    fn is_busy(&self) -> bool {
        let state = self.state();
        state.main_job.is_some() || state.side_job.is_some()
    }

    /// Waits until no job is in progress, and returns whether the restart is still wanted.
    fn wait_for_jobs(&self, moment: Timestamp) -> bool {
        while self.is_busy() {
            if !self.wait_until(Instant::now() + Duration::from_millis(500), moment) {
                return false;
            }
        }
        true
    }

    /// Waits until a time, and returns whether the restart is still wanted.
    ///
    /// Returns early if it is not, and tells the players if its time was removed.
    fn wait_until(&self, end: Instant, moment: Timestamp) -> bool {
        loop {
            if self.is_stopping() || self.state().phase() != Phase::Running {
                return false;
            }
            let before = moment - jiff::SignedDuration::from_secs(1);
            if schedule::next_moment(&self.restart_times(), before, &TimeZone::system()) != Some(moment) {
                self.tell_restart(&[("The restart was called off", "green")]);
                return false;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
}
