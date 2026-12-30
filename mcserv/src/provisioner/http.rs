//! HTTP clients and JSON requests.

use std::time::Duration;

use anyhow::Result;
use reqwest::blocking::Client;
use serde_json::Value;

/// The name that every request identifies the program with. Paper's service refuses clients without
/// one.
const USER_AGENT: &str = concat!("mcserv/", env!("CARGO_PKG_VERSION"));

/// Creates a client for short requests.
///
/// # Errors
///
/// Returns an error if the client cannot be set up.
pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()?)
}

/// Creates a client for large files, with a time limit of 30 minutes.
///
/// # Errors
///
/// Returns an error if the client cannot be set up.
pub fn download_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30 * 60))
        .tcp_user_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(20))
        .build()?)
}

/// Requests an address and parses the reply as JSON.
///
/// # Errors
///
/// Returns an error if the request fails, the server answers with an error status, or the reply is
/// not JSON.
pub fn get_json(url: &str) -> Result<Value> {
    Ok(client()?.get(url).send()?.error_for_status()?.json()?)
}
