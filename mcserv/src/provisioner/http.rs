use std::time::Duration;

use anyhow::Result;
use reqwest::blocking::Client;
use serde_json::Value;

/// Paper turns away clients that don't say what they are.
const USER_AGENT: &str = concat!("mcserv/", env!("CARGO_PKG_VERSION"));

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()?)
}

/// For large files: only fails once nothing arrives for a while, however long the whole thing takes.
pub fn download_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .timeout(None)
        .tcp_user_timeout(Duration::from_secs(60))
        .tcp_keepalive(Duration::from_secs(20))
        .build()?)
}

pub fn get_json(url: &str) -> Result<Value> {
    Ok(client()?.get(url).send()?.error_for_status()?.json()?)
}
