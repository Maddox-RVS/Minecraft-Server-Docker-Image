//! The connection from the TUI to the background service.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::protocol::{Request, Response};
use crate::server::socket_path;

/// How long the service can take to answer.
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long the service can take for an answer that needs several requests to a website.
const LONG_TIMEOUT: Duration = Duration::from_secs(180);

/// A connection to the background service that opens itself again after a failure.
#[derive(Default)]
pub struct Client {
    /// The open connection, or `None` before the first request and after a failure.
    stream: Option<BufReader<UnixStream>>,
    /// Whether to wait longer for answers.
    patient: bool,
}

impl Client {
    /// Creates a connection that waits longer for answers.
    pub fn patient() -> Self {
        Self { stream: None, patient: true }
    }

    /// Sends a request and waits for its response.
    ///
    /// The connection is opened when needed. After a failure it is closed, so the next request
    /// opens a new one.
    ///
    /// # Errors
    ///
    /// Returns an error if the service cannot be reached, closes the connection, takes too long, or
    /// sends an invalid response.
    pub fn request(&mut self, request: &Request) -> Result<Response> {
        let result = self.exchange(request);
        if result.is_err() {
            self.stream = None;
        }
        result
    }

    /// Writes one request and reads one response over the current connection, opening it if needed.
    ///
    /// # Errors
    ///
    /// Returns an error if connecting, writing, reading or decoding fails.
    fn exchange(&mut self, request: &Request) -> Result<Response> {
        let stream = match &mut self.stream {
            Some(stream) => stream,
            None => {
                let stream = UnixStream::connect(socket_path()?).context("the mcserv service isn't running")?;
                stream.set_read_timeout(Some(if self.patient { LONG_TIMEOUT } else { TIMEOUT }))?;
                stream.set_write_timeout(Some(Duration::from_secs(10)))?;
                self.stream.insert(BufReader::new(stream))
            }
        };
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        stream.get_mut().write_all(line.as_bytes())?;
        line.clear();
        if stream.read_line(&mut line)? == 0 {
            bail!("the mcserv service closed the connection");
        }
        Ok(serde_json::from_str(&line)?)
    }
}
