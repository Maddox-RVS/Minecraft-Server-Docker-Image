//! The backups of each world.
//!
//! Every world has a folder of zip files, which are named after the time they were made.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};
use jiff::ZonedDateTime;
use jiff::civil::DateTime;
use serde::{Deserialize, Serialize};

use super::archive;
use super::import;
use crate::server::backups_dir;

/// The format of the time in a backup's file name, which includes milliseconds.
const TIME_FORMAT: &str = "%Y-%m-%d_%H-%M-%S-%3f";
/// The length of a time in [`TIME_FORMAT`].
const TIME_LENGTH: usize = 23;
/// The format of the time in names without milliseconds, which are accepted as well.
const SHORT_FORMAT: &str = "%Y-%m-%d_%H-%M-%S";
/// The length of a time in [`SHORT_FORMAT`].
const SHORT_LENGTH: usize = 19;
/// The number of safety copies to keep per world, in addition to the normal backups.
pub const KEPT_COPIES: usize = 1;

/// A stored backup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    /// The name of the file.
    pub file: String,
    /// The time the backup was made, formatted for display.
    pub time: String,
    /// The size in bytes.
    pub size: u64,
    /// Why a safety copy was made, or `None` for a normal backup.
    pub reason: Option<String>,
}

/// Lists a world's backups, newest first.
pub fn list(world: &str) -> Vec<Backup> {
    let Ok(dir) = backups_dir() else { return vec![] };
    let mut backups: Vec<Backup> = fs::read_dir(dir.join(world))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            let (time, reason) = parse_name(&file)?;
            Some(Backup { file, time, reason, size: entry.metadata().ok()?.len() })
        })
        .collect();
    let time = |backup: &Backup| split_time(&backup.file).map(|(time, ..)| time);
    backups.sort_by_cached_key(|backup| std::cmp::Reverse((time(backup), backup.file.clone())));
    backups
}

/// Splits a backup's file name into the time to show and the reason.
///
/// Returns `None` for files that are not backups.
fn parse_name(file: &str) -> Option<(String, Option<String>)> {
    let (time, has_milliseconds, rest) = split_time(file.strip_suffix(".zip")?)?;
    let shown = if has_milliseconds { "%b %-d %Y, %-I:%M:%S.%3f %p" } else { "%b %-d %Y, %-I:%M:%S %p" };
    let reason = match rest {
        "" => None,
        reason => Some(reason.strip_prefix('_')?.replace('-', " ")),
    };
    Some((time.strftime(shown).to_string(), reason))
}

/// Splits the time off the start of a backup's name.
///
/// Returns the time, whether it includes milliseconds, and the rest of the name.
fn split_time(name: &str) -> Option<(DateTime, bool, &str)> {
    let read = |format, length| Some((DateTime::strptime(format, name.get(..length)?).ok()?, &name[length..]));
    match read(TIME_FORMAT, TIME_LENGTH) {
        Some((time, rest)) => Some((time, true, rest)),
        None => read(SHORT_FORMAT, SHORT_LENGTH).map(|(time, rest)| (time, false, rest)),
    }
}

/// Returns the path of a backup.
///
/// Only names of existing backups are accepted.
///
/// # Errors
///
/// Returns an error if the world has no such backup.
pub fn path(world: &str, file: &str) -> Result<PathBuf> {
    ensure!(list(world).iter().any(|backup| backup.file == file), "that backup doesn't exist anymore");
    Ok(backups_dir()?.join(world).join(file))
}

/// Returns the path for a new backup. A `reason` marks it as a safety copy.
///
/// # Errors
///
/// Returns an error if the world's backup folder cannot be created.
pub fn new_path(world: &str, reason: Option<&str>) -> Result<PathBuf> {
    let dir = backups_dir()?.join(world);
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let suffix = reason.map(|reason| format!("_{}", reason.replace(' ', "-"))).unwrap_or_default();
    Ok(dir.join(format!("{}{suffix}.zip", next_time(ZonedDateTime::now().datetime(), &list(world)).strftime(TIME_FORMAT))))
}

/// Returns the time for the name of a new backup.
///
/// This is `now`, or one millisecond after the newest backup if that is later. Sorting by time then
/// always matches the order in which backups were made.
fn next_time(now: DateTime, backups: &[Backup]) -> DateTime {
    let newest = backups.first().and_then(|backup| split_time(&backup.file));
    let after = newest.and_then(|(newest, ..)| newest.checked_add(jiff::Span::new().milliseconds(1)).ok());
    after.map_or(now, |after| after.max(now))
}

/// Returns when the newest safety copy with this reason was made.
pub fn last_copy(world: &str, reason: &str) -> Option<SystemTime> {
    let copy = list(world).into_iter().find(|backup| backup.reason.as_deref() == Some(reason))?;
    fs::metadata(backups_dir().ok()?.join(world).join(copy.file)).ok()?.modified().ok()
}

/// Deletes the oldest backups beyond the `keep` newest ones, and the oldest safety copies beyond
/// [`KEPT_COPIES`].
///
/// # Errors
///
/// Returns an error if a file cannot be deleted.
pub fn prune(world: &str, keep: usize) -> Result<()> {
    let dir = backups_dir()?.join(world);
    let (normal, copies): (Vec<Backup>, Vec<Backup>) = list(world).into_iter().partition(|backup| backup.reason.is_none());
    for backup in normal.iter().skip(keep.max(1)).chain(copies.iter().skip(KEPT_COPIES)) {
        fs::remove_file(dir.join(&backup.file)).context("could not delete an old backup")?;
    }
    Ok(())
}

/// Deletes a backup, and the world's backup folder once it is empty.
///
/// # Errors
///
/// Returns an error if the backup does not exist or cannot be deleted.
pub fn delete(world: &str, file: &str) -> Result<()> {
    fs::remove_file(path(world, file)?).context("could not delete the backup")?;
    fs::remove_dir(backups_dir()?.join(world)).ok(); // this fails while there are other backups, which is fine
    Ok(())
}

/// Deletes every backup of a world.
///
/// # Errors
///
/// Returns an error if a backup cannot be deleted.
pub fn delete_all(world: &str) -> Result<()> {
    list(world).iter().try_for_each(|backup| delete(world, &backup.file))
}

/// Unpacks and checks a backup, so that it can be moved into place.
///
/// # Errors
///
/// Returns an error if the backup does not exist or [`import::check`] refuses it.
pub fn unpack(world: &str, file: &str, progress: impl FnMut(u64, u64)) -> Result<import::Checked> {
    import::check(&path(world, file)?, progress)
}

/// Deletes unfinished backups that an interruption left behind.
pub fn clean_unfinished() {
    let Ok(dir) = backups_dir() else { return };
    let worlds = fs::read_dir(dir).into_iter().flatten().flatten();
    for entry in worlds.flat_map(|world| fs::read_dir(world.path()).into_iter().flatten().flatten()) {
        if entry.file_name().to_str().is_some_and(|name| name.ends_with(".zip.part")) {
            fs::remove_file(entry.path()).ok();
        }
    }
}

/// Returns the space needed to back up a world of this size.
///
/// The zip file takes at most about as much space as the world. If the world is `copied` first,
/// that takes the same amount again.
pub fn space_needed(size: u64, copied: bool) -> u64 {
    if copied { size.saturating_mul(2) } else { size }
}

/// Checks that there is room for a backup of a world with this size.
///
/// # Errors
///
/// Returns an error if there is too little disk space.
pub fn ensure_space(size: u64, copied: bool) -> Result<()> {
    archive::ensure_space(&backups_dir()?, space_needed(size, copied))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_backups_sort_last_even_if_the_clock_went_back() {
        let time = |text: &str| split_time(text).unwrap().0;
        let backup = |file: &str| Backup { file: file.into(), time: String::new(), size: 0, reason: None };
        let existing = [backup("2026-11-01_01-45-00-999_before-loading.zip"), backup("2026-10-31_10-00-00.zip")];
        assert_eq!(next_time(time("2026-11-01_01-30-00"), &existing), time("2026-11-01_01-45-01-000"));
        assert_eq!(next_time(time("2026-11-01_02-00-00"), &existing), time("2026-11-01_02-00-00"));
        assert_eq!(next_time(time("2026-11-01_01-30-00"), &[]), time("2026-11-01_01-30-00"));
    }

    #[test]
    fn names_hold_the_time_and_reason() {
        let (time, reason) = parse_name("2026-12-29_20-55-01-042.zip").unwrap();
        assert_eq!((time.as_str(), reason), ("Dec 29 2026, 8:55:01.042 PM", None));
        assert_eq!(parse_name("2026-12-29_20-55-01.zip").unwrap().0, "Dec 29 2026, 8:55:01 PM");
        assert_eq!(parse_name("2026-12-29_20-55-01-042_before-loading.zip").unwrap().1.as_deref(), Some("before loading"));
        let moment = split_time("2026-12-29_20-55-01-042").unwrap().0;
        assert_eq!(moment.strftime(TIME_FORMAT).to_string(), "2026-12-29_20-55-01-042");
        assert_eq!(parse_name("2026-12-29_20-55-01_before-loading.zip").unwrap().1.as_deref(), Some("before loading"));
        for other in ["notes.txt", "2026-12-29.zip", "2026-13-29_20-55-01.zip", "2026-12-29_20-55-01.zip.part", "2026-12-29_20-55-01-04.zip", "é2026-12-29_20-55-0.zip"] {
            assert_eq!(parse_name(other), None, "{other}");
        }
    }
}
