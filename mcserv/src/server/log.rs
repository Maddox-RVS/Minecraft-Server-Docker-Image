use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::session::ERROR_LOG;

/// The first version that logs to latest.log, 13w39a.
const NEW_LOG: &str = "2013-09-26";

/// Returns the file to read a version's log from. Before that the location varies, but those
/// versions also send everything to the error output, which is always saved in the same place.
pub fn path(server_dir: &Path, released: &str) -> PathBuf {
    server_dir.join(if released < NEW_LOG { ERROR_LOG } else { "logs/latest.log" })
}

const KEPT_LINES: usize = 3000;

/// The console output of the current run, numbered so readers can ask for only what's new.
#[derive(Default)]
pub struct LogBuffer {
    lines: VecDeque<String>,
    next: u64,
}

impl LogBuffer {
    pub fn push(&mut self, line: String) {
        self.lines.push_back(line);
        self.next += 1;
        if self.lines.len() > KEPT_LINES {
            self.lines.pop_front();
        }
    }

    /// The number the next line will get.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// Returns every line from a number on. Numbers from another run simply return everything.
    pub fn since(&self, number: u64) -> Vec<String> {
        let first = self.next - self.lines.len() as u64;
        let skip = if number > self.next { 0 } else { number.saturating_sub(first) };
        self.lines.iter().skip(skip as usize).cloned().collect()
    }
}

/// Follows the server log, skipping whatever a previous run left in it.
/// The file is replaced each time the server starts.
pub struct LogFollower {
    path: PathBuf,
    previous: Option<FileId>,
    position: u64,
    partial: Vec<u8>,
}

#[derive(PartialEq)]
struct FileId {
    inode: u64,
    created: Option<SystemTime>,
    size: u64,
}

impl LogFollower {
    /// Must be called before the server is launched.
    pub fn new(path: PathBuf) -> Self {
        let previous = file_id(&path);
        Self { path, previous, position: 0, partial: vec![] }
    }

    /// Reads a log that is already there, from the start.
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
            return vec![]; // not created yet
        }
        let Some(end) = self.partial.iter().rposition(|byte| *byte == b'\n') else {
            return vec![];
        };
        let complete: Vec<u8> = self.partial.drain(..=end).collect();
        String::from_utf8_lossy(&complete).lines().map(String::from).collect()
    }

    fn read_new_bytes(&mut self) -> std::io::Result<()> {
        let mut file = File::open(&self.path)?;
        if file.metadata()?.len() < self.position {
            self.position = 0; // replaced or cleared
            self.partial.clear();
        }
        file.seek(SeekFrom::Start(self.position))?;
        self.position += file.read_to_end(&mut self.partial)? as u64;
        Ok(())
    }
}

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
