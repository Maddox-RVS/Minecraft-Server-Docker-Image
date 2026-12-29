use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::protocol::{Request, Response};
use crate::server::socket_path;

/// A connection to the background service, which reconnects by itself when it's lost.
#[derive(Default)]
pub struct Client {
    stream: Option<BufReader<UnixStream>>,
}

impl Client {
    pub fn request(&mut self, request: &Request) -> Result<Response> {
        let result = self.exchange(request);
        if result.is_err() {
            self.stream = None;
        }
        result
    }

    fn exchange(&mut self, request: &Request) -> Result<Response> {
        let stream = match &mut self.stream {
            Some(stream) => stream,
            None => {
                let stream = UnixStream::connect(socket_path()?).context("the mcserv service isn't running")?;
                stream.set_read_timeout(Some(Duration::from_secs(60)))?;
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
