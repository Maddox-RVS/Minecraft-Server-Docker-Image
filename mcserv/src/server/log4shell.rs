//! Protection against CVE-2021-44228, a vulnerability in Log4j.
//!
//! It affects the servers of 1.7 to 1.18, where a chat message can run code on the server. The
//! configuration files are the ones that Mojang published at
//! <https://help.minecraft.net/hc/en-us/articles/4416199399693>.

use std::fs;
use std::path::Path;

use anyhow::Result;

use crate::provisioner::cfgmaker::JarType;

/// The name of the Log4j configuration file in the server folder.
const CONFIG_NAME: &str = ".mcserv-log4j2.xml";
/// The configuration for 1.7 to 1.11.
const CONFIG_1_7: &str = include_str!("log4j/log4j2_17-111.xml");
/// The configuration for 1.12 to 1.16.
const CONFIG_1_12: &str = include_str!("log4j/log4j2_112-116.xml");

/// Returns the Java options that protect a version, or an empty string if it is not affected.
///
/// For Vanilla, this also writes the configuration file that the options refer to. Paper and Fabric
/// keep the Log4j configuration they ship with.
///
/// # Errors
///
/// Returns an error if the configuration file cannot be written.
pub fn protect(server_dir: &Path, jar_type: JarType, released: &str) -> Result<String> {
    if released >= "2021-12-10" {
        return Ok(String::new()); // fixed in 1.18.1
    }
    let mut options = String::from("-Dlog4j2.formatMsgNoLookups=true");
    if let Some(config) = config(released).filter(|_| jar_type == JarType::Vanilla) {
        fs::write(server_dir.join(CONFIG_NAME), config)?;
        options += &format!(" -Dlog4j.configurationFile={CONFIG_NAME}");
    }
    Ok(options)
}

/// Returns the Log4j configuration for a release date, or `None` if that version needs none.
fn config(released: &str) -> Option<&'static str> {
    match released {
        _ if released < "2013-09-01" => None, // these versions do not use Log4j
        _ if released < "2017-04-12" => Some(CONFIG_1_7),
        _ if released < "2021-06-08" => Some(CONFIG_1_12),
        _ => None, // from 1.17 on the option alone is enough
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_version_gets_its_fix() {
        assert_eq!(config("2012-03-29T22:00:00+00:00"), None); // 1.2.5
        assert_eq!(config("2013-10-25T13:00:00+00:00"), Some(CONFIG_1_7)); // 1.7.2
        assert_eq!(config("2016-12-21T09:29:12+00:00"), Some(CONFIG_1_7)); // 1.11.2
        assert_eq!(config("2017-06-02T13:50:27+00:00"), Some(CONFIG_1_12)); // 1.12
        assert_eq!(config("2021-01-14T16:05:32+00:00"), Some(CONFIG_1_12)); // 1.16.5
        assert_eq!(config("2021-06-08T11:00:40+00:00"), None); // 1.17
        let dir = std::env::temp_dir();
        assert!(protect(&dir, JarType::Vanilla, "2021-11-30T09:16:29+00:00").unwrap().contains("NoLookups")); // 1.18
        assert!(protect(&dir, JarType::Vanilla, "2021-12-10T08:23:00+00:00").unwrap().is_empty()); // 1.18.1
    }
}
