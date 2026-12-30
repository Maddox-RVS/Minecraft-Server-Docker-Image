//! Following and buffering the server's log.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::session::ERROR_LOG;

/// The release date of 13w39a, the first version that writes `logs/latest.log`.
const NEW_LOG: &str = "2013-09-26";

/// Returns the path of the log that a version with this release date writes.
///
/// Older versions write their log to the error output, which [`ERROR_LOG`] holds.
pub fn path(server_dir: &Path, released: &str) -> PathBuf {
    server_dir.join(if released < NEW_LOG { ERROR_LOG } else { "logs/latest.log" })
}

/// Removes terminal colors, Minecraft's color codes and control characters.
pub fn clean(line: &str) -> String {
    let mut text = String::new();
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\x1b' if characters.next_if_eq(&'[').is_some() => {
                while characters.next().is_some_and(|character| !character.is_ascii_alphabetic()) {}
            }
            '§' => {
                characters.next();
            }
            '\t' => text += "  ",
            _ if character.is_control() => {}
            _ => text.push(character),
        }
    }
    text
}

/// The maximum number of lines in a [`LogBuffer`].
const KEPT_LINES: usize = 3000;

/// The console output of the current run, as numbered lines.
#[derive(Default)]
pub struct LogBuffer {
    /// The most recent lines, oldest first.
    lines: VecDeque<String>,
    /// The number the next line gets.
    next: u64,
}

impl LogBuffer {
    /// Adds a line, and drops the oldest one when the buffer is full.
    pub fn push(&mut self, line: String) {
        self.lines.push_back(line);
        self.next += 1;
        if self.lines.len() > KEPT_LINES {
            self.lines.pop_front();
        }
    }

    /// Returns the number that the next line will get.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// Returns the lines with this number and higher.
    ///
    /// Returns every line if the number was not reached yet, as it then belongs to a previous run.
    pub fn since(&self, number: u64) -> Vec<String> {
        let first = self.next - self.lines.len() as u64;
        let skip = if number > self.next { 0 } else { number.saturating_sub(first) };
        self.lines.iter().skip(skip as usize).cloned().collect()
    }
}

/// Reads new lines from the server's log.
///
/// The server replaces the file each time it starts. A file that is left from the previous run is
/// not read.
pub struct LogFollower {
    /// The log file to follow.
    path: PathBuf,
    /// The file as the previous run left it, until a new one replaces it.
    previous: Option<FileId>,
    /// The position in the file up to which it was read.
    position: u64,
    /// The start of a line that is not complete yet.
    partial: Vec<u8>,
}

/// The properties that tell two files at the same path apart.
#[derive(PartialEq)]
struct FileId {
    /// The inode number.
    inode: u64,
    /// The creation time, if the file system records it.
    created: Option<SystemTime>,
    /// The size in bytes.
    size: u64,
}

impl LogFollower {
    /// Creates a follower for the next run, which skips the current contents of the file.
    ///
    /// This has to happen before the server is launched.
    pub fn new(path: PathBuf) -> Self {
        let previous = file_id(&path);
        Self { path, previous, position: 0, partial: vec![] }
    }

    /// Creates a follower that reads the existing file from the start.
    pub fn from_start(path: PathBuf) -> Self {
        Self { path, previous: None, position: 0, partial: vec![] }
    }

    /// Returns the complete lines written since the last call.
    pub fn new_lines(&mut self) -> Vec<String> {
        if let Some(previous) = &self.previous {
            match file_id(&self.path) {
                Some(current)
                    if current.inode != previous.inode
                        || current.created != previous.created
                        || current.size < previous.size =>
                {
                    self.previous = None;
                }
                _ => return vec![],
            }
        }
        if self.read_new_bytes().is_err() {
            return vec![]; // the file does not exist yet
        }
        let Some(end) = self.partial.iter().rposition(|byte| *byte == b'\n') else {
            return vec![];
        };
        let complete: Vec<u8> = self.partial.drain(..=end).collect();
        String::from_utf8_lossy(&complete).lines().map(String::from).collect()
    }

    /// Appends everything written since the last call to `partial`.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be opened or read.
    fn read_new_bytes(&mut self) -> std::io::Result<()> {
        let mut file = File::open(&self.path)?;
        if file.metadata()?.len() < self.position {
            self.position = 0; // the file was replaced or cleared
            self.partial.clear();
        }
        file.seek(SeekFrom::Start(self.position))?;
        self.position += file.read_to_end(&mut self.partial)? as u64;
        Ok(())
    }
}

/// Returns the identity of a file, or `None` if it does not exist.
fn file_id(path: &Path) -> Option<FileId> {
    let metadata = fs::metadata(path).ok()?;
    Some(FileId {
        inode: metadata.ino(),
        created: metadata.created().ok(),
        size: metadata.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn readers_get_only_new_lines() {
        let mut buffer = LogBuffer::default();
        (0..KEPT_LINES + 5).for_each(|number| buffer.push(number.to_string()));
        assert_eq!(buffer.since(0).len(), KEPT_LINES);
        assert_eq!(buffer.since(buffer.next() - 1), [(KEPT_LINES + 4).to_string()]);
        assert!(buffer.since(buffer.next()).is_empty());
        assert_eq!(buffer.since(buffer.next() + 9).len(), KEPT_LINES);
    }

    #[test]
    fn skips_the_previous_log_and_partial_lines() {
        let dir = std::env::temp_dir().join(format!("mcserv-log-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("logs")).unwrap();
        let path = dir.join("logs/latest.log");
        fs::write(&path, "old line, long enough to be bigger\n").unwrap();

        let mut follower = LogFollower::new(path.clone());
        assert!(follower.new_lines().is_empty());

        fs::remove_file(&path).unwrap();
        let mut file = File::create(&path).unwrap();
        write!(file, "one\ntw").unwrap();
        assert_eq!(follower.new_lines(), ["one"]);
        writeln!(file, "o").unwrap();
        assert_eq!(follower.new_lines(), ["two"]);

        fs::remove_dir_all(&dir).unwrap();
    }
}
