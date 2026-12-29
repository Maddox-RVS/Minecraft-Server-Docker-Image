//! Asking the server for its player count, the way the multiplayer screen does.
//!
//! See <https://minecraft.wiki/w/Java_Edition_protocol/Server_List_Ping>.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long connecting, reading and writing can each take.
const TIMEOUT: Duration = Duration::from_secs(1);
/// The date from which versions use the current protocol, the release of 1.7.2.
const NEW_PROTOCOL: &str = "2013-10-25";
/// The date from which servers expect the longer request, during the snapshots of 1.6.
///
/// Servers before 1.5 refuse that request.
const LONG_REQUEST: &str = "2013-04-01";
/// The maximum size of a reply in bytes.
const MAX_RESPONSE: usize = 1024 * 1024;

/// A server's player count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Players {
    /// The number of players online.
    pub online: u64,
    /// The number of players that can be online at once.
    pub max: u64,
}

/// Asks a server for its player count, in the protocol of the version with this release date.
///
/// # Errors
///
/// Returns an error if the server cannot be reached, does not answer in time, or sends an invalid
/// reply.
pub fn players(ip: &str, port: u16, released: &str) -> Result<Players> {
    let address = (ip, port).to_socket_addrs()?.next().context("the server has no address")?;
    let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    if released < NEW_PROTOCOL { legacy_players(stream, ip, port, released) } else { modern_players(stream, ip, port) }
}

/// Asks for the player count in the protocol used before 1.7.
///
/// The server answers with one line of text that ends in `§online§max` or `\0online\0max`.
///
/// # Errors
///
/// Returns an error if the connection fails or the reply is invalid.
fn legacy_players(mut stream: TcpStream, ip: &str, port: u16, released: &str) -> Result<Players> {
    let mut request = vec![0xfe, 0x01];
    if released >= LONG_REQUEST {
        let mut details = vec![74]; // protocol version, any will do
        write_legacy_text(&mut details, ip);
        details.extend(i32::from(port).to_be_bytes());
        request.push(0xfa);
        write_legacy_text(&mut request, "MC|PingHost");
        request.extend((details.len() as u16).to_be_bytes());
        request.extend(details);
    }
    stream.write_all(&request)?;
    let mut start = [0; 3];
    stream.read_exact(&mut start)?;
    if start[0] != 0xff {
        bail!("unexpected reply");
    }
    let mut text = vec![0; usize::from(u16::from_be_bytes([start[1], start[2]])) * 2];
    stream.read_exact(&mut text)?;
    let characters: Vec<u16> = text.chunks_exact(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]])).collect();
    parse_legacy_players(&String::from_utf16_lossy(&characters))
}

/// Appends text as UTF-16 with its length in front.
fn write_legacy_text(buffer: &mut Vec<u8>, text: &str) {
    let characters: Vec<u16> = text.encode_utf16().collect();
    buffer.extend((characters.len() as u16).to_be_bytes());
    buffer.extend(characters.iter().flat_map(|character| character.to_be_bytes()));
}

/// Reads the player count from the end of an old server's reply.
///
/// # Errors
///
/// Returns an error if the reply does not end in two numbers.
fn parse_legacy_players(text: &str) -> Result<Players> {
    let mut parts = text.rsplit(if text.contains('\0') { '\0' } else { '§' });
    let mut next = || parts.next().and_then(|part| part.parse().ok()).context("the reply has no player count");
    let max = next()?;
    Ok(Players { online: next()?, max })
}

/// Asks for the status in the protocol used since 1.7.
///
/// # Errors
///
/// Returns an error if the connection fails or the reply is invalid.
fn modern_players(mut stream: TcpStream, ip: &str, port: u16) -> Result<Players> {
    let mut handshake = vec![0x00]; // packet id
    write_varint(&mut handshake, -1); // protocol version: unknown, only asking for the status
    write_varint(&mut handshake, ip.len() as i32);
    handshake.extend(ip.as_bytes());
    handshake.extend(port.to_be_bytes());
    write_varint(&mut handshake, 1); // next state: status

    let mut request = vec![];
    write_varint(&mut request, handshake.len() as i32);
    request.extend(handshake);
    request.extend([0x01, 0x00]); // status request: one byte long, packet id 0
    stream.write_all(&request)?;

    let _packet_length = read_varint(&mut stream)?;
    if read_varint(&mut stream)? != 0 {
        bail!("unexpected reply");
    }
    let length = usize::try_from(read_varint(&mut stream)?)?;
    if length > MAX_RESPONSE {
        bail!("the reply is too long");
    }
    let mut json = vec![0; length];
    stream.read_exact(&mut json)?;
    parse_players(&json)
}

/// Reads the player count from a JSON status.
///
/// # Errors
///
/// Returns an error if the status is not valid JSON or has no player count.
fn parse_players(json: &[u8]) -> Result<Players> {
    let status: Value = serde_json::from_slice(json)?;
    let count = |key: &str| status["players"][key].as_u64().context("the reply has no player count");
    Ok(Players { online: count("online")?, max: count("max")? })
}

/// Appends a number in the protocol's variable-length format.
fn write_varint(buffer: &mut Vec<u8>, value: i32) {
    let mut value = value as u32;
    while value >= 0x80 {
        buffer.push(value as u8 | 0x80);
        value >>= 7;
    }
    buffer.push(value as u8);
}

/// Reads a number in the protocol's variable-length format.
///
/// # Errors
///
/// Returns an error if reading fails or the number is longer than five bytes.
fn read_varint(reader: &mut impl Read) -> Result<i32> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let mut byte = [0];
        reader.read_exact(&mut byte)?;
        value |= u32::from(byte[0] & 0x7f) << shift;
        if byte[0] & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    bail!("invalid number in the reply")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_survive_a_round_trip() {
        for value in [0, 1, 127, 128, 25565, i32::MAX, -1] {
            let mut buffer = vec![];
            write_varint(&mut buffer, value);
            assert_eq!(read_varint(&mut buffer.as_slice()).unwrap(), value);
        }
        assert!(read_varint(&mut [0xff; 6].as_slice()).is_err());
    }

    #[test]
    fn reads_the_player_count() {
        let json = br#"{"version":{"name":"26.4.1"},"players":{"max":20,"online":3}}"#;
        assert_eq!(parse_players(json).unwrap(), Players { online: 3, max: 20 });
        assert!(parse_players(b"{}").is_err());
        let expected = Players { online: 3, max: 20 };
        assert_eq!(parse_legacy_players("A §aMinecraft Server§3§20").unwrap(), expected);
        assert_eq!(parse_legacy_players(&["§1", "78", "1.6.4", "A Server", "3", "20"].join("\0")).unwrap(), expected);
    }
}
