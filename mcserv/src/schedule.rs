//! Times of day, and when they come around next.

use std::fmt;
use std::str::FromStr;

use anyhow::{Result, ensure};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use serde::{Deserialize, Serialize};

/// A time of day in hours and minutes.
///
/// It is shown as `4:30 PM`, and stored as `16:30`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ClockTime {
    /// The hour, from 0 to 23.
    hour: i8,
    /// The minute, from 0 to 59.
    minute: i8,
}

impl FromStr for ClockTime {
    type Err = anyhow::Error;

    /// Reads a time such as `16:30`, `4:30 pm` or `4pm`.
    fn from_str(text: &str) -> Result<Self> {
        let error = || format!("\"{}\" isn't a time, write it like 4:30 pm or 16:30", text.trim());
        let lower = text.trim().to_lowercase();
        let half = [("am", 0), ("pm", 12)].into_iter().find_map(|(suffix, hours)| Some((lower.strip_suffix(suffix)?, hours)));
        let clock = half.map_or(lower.as_str(), |(clock, _)| clock).trim();
        let (hour, minute) = clock.split_once(':').unwrap_or((clock, "00"));
        let is_number = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        ensure!((1..=2).contains(&hour.len()) && minute.len() == 2 && is_number(hour) && is_number(minute), error());
        let (mut hour, minute): (i8, i8) = (hour.parse()?, minute.parse()?);
        if let Some((_, hours)) = half {
            ensure!((1..=12).contains(&hour), error());
            hour = hour % 12 + hours;
        }
        ensure!(hour < 24 && minute < 60, error());
        Ok(Self { hour, minute })
    }
}

impl TryFrom<String> for ClockTime {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse().map_err(|error: anyhow::Error| error.to_string())
    }
}

impl From<ClockTime> for String {
    fn from(time: ClockTime) -> Self {
        format!("{:02}:{:02}", time.hour, time.minute)
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let half = if self.hour < 12 { "AM" } else { "PM" };
        write!(f, "{}:{:02} {half}", (self.hour + 11) % 12 + 1, self.minute)
    }
}

impl ClockTime {
    /// Returns the moment of this time on a date.
    ///
    /// When the clock is changed that day, a time that is skipped moves forward by the length of
    /// the change, and one that happens twice means the first.
    fn on(self, date: Date, zone: &TimeZone) -> Option<Timestamp> {
        zone.to_timestamp(date.at(self.hour, self.minute, 0, 0)).ok()
    }
}

/// Reads several times that are separated by commas.
///
/// # Errors
///
/// Returns an error if one of them is not a time.
pub fn parse_times(text: &str) -> Result<Vec<ClockTime>> {
    text.split(',').map(str::parse).collect()
}

/// Returns the first moment after `since` at which one of the times comes around.
///
/// Returns `None` if there are no times.
pub fn next_moment(times: &[ClockTime], since: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let today = ZonedDateTime::new(since, zone.clone()).date();
    let tomorrow = today.tomorrow().ok()?;
    [today, tomorrow]
        .into_iter()
        .flat_map(|date| times.iter().filter_map(move |time| time.on(date, zone)))
        .filter(|moment| *moment > since)
        .min()
}

/// Returns the current time and the name of the time zone, for display.
pub fn clock() -> String {
    let now = ZonedDateTime::now();
    let zone = now.time_zone().iana_name().map_or_else(|| now.strftime("%Z").to_string(), str::to_string);
    format!("{} ({zone})", now.strftime("%-I:%M %p"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(text: &str) -> Vec<ClockTime> {
        parse_times(text).unwrap()
    }

    #[test]
    fn reads_common_ways_to_write_a_time() {
        let read = |text: &str| text.parse::<ClockTime>().map(String::from).ok();
        for (text, time) in [
            ("4:00", "04:00"),
            (" 16:30 ", "16:30"),
            ("4pm", "16:00"),
            ("4:05 PM", "16:05"),
            ("12am", "00:00"),
            ("12:30pm", "12:30"),
            ("0:00", "00:00"),
            ("16", "16:00"),
        ] {
            assert_eq!(read(text).as_deref(), Some(time), "{text}");
        }
        for text in ["", "24:00", "4:60", "13pm", "0am", "4:5", "430", "-4:00", "+4:00", "pm", "4:00:00", "é:00", "noon"] {
            assert_eq!(read(text), None, "{text}");
        }
        assert!(parse_times("4:00,").is_err());
        let shown = times("0:05, 11:59, 12:00, 23:30").iter().map(ClockTime::to_string).collect::<Vec<_>>();
        assert_eq!(shown, ["12:05 AM", "11:59 AM", "12:00 PM", "11:30 PM"]);
    }

    #[test]
    fn finds_the_next_moment() {
        let zone = TimeZone::get("Europe/Amsterdam").unwrap();
        let next = |since: &str, text: &str| {
            let since: Timestamp = since.parse().unwrap();
            next_moment(&times(text), since, &zone).map(|moment| moment.to_string())
        };
        assert_eq!(next("2026-01-10T10:00:00Z", "16:00, 4:00").as_deref(), Some("2026-01-10T15:00:00Z"));
        assert_eq!(next("2026-01-10T15:00:00Z", "16:00, 4:00").as_deref(), Some("2026-01-11T03:00:00Z"));
        assert_eq!(next("2026-01-10T15:00:00Z", "16:00").as_deref(), Some("2026-01-11T15:00:00Z"));
        // The clock goes from 2:00 to 3:00 on March 29, and from 3:00 to 2:00 on October 25
        assert_eq!(next("2026-03-28T23:30:00Z", "2:30").as_deref(), Some("2026-03-29T01:30:00Z"));
        assert_eq!(next("2026-10-24T22:30:00Z", "2:30").as_deref(), Some("2026-10-25T00:30:00Z"));
        assert_eq!(next("2026-10-25T00:30:00Z", "2:30").as_deref(), Some("2026-10-26T01:30:00Z"));
        assert_eq!(next_moment(&[], Timestamp::now(), &zone), None);
    }
}
