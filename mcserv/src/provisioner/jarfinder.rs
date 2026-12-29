//! Mojang's version list and server downloads.

use serde_json::Value;
use anyhow::Result;

use super::http;

/// The address of Mojang's list of Minecraft versions.
const JAR_MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// A Minecraft version in Mojang's list.
#[derive(Debug, Clone)]
pub struct JarVersion {
    /// The name of the version, such as `1.21.11`.
    pub version_id: String,
    /// Mojang's name for the kind of version, such as `release` or `snapshot`.
    pub version_type: String,
    /// The release date, such as `2019-04-23T14:52:44+00:00`.
    ///
    /// Dates in this format can be compared as text.
    pub released: String,
    /// The address of the details of this version.
    pub jar_info_url: String,
}

/// The release date of 1.2.5, the first version that Mojang provides a server jar for.
const OLDEST_SERVER: &str = "2012-03-29";

/// Lists every version that has a server jar, newest first.
///
/// # Errors
///
/// Returns an error if Mojang's list cannot be downloaded or an entry lacks a field.
pub fn get_jar_versions() -> Result<Vec<JarVersion>> {
    let json: Value = http::get_json(JAR_MANIFEST_URL)?;
    let versions = &json["versions"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing or non-array versions field"))?;
    let mut jar_versions: Vec<JarVersion> = vec![];
    for version in *versions {
        let id = version["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing or non-string id for version field: {version}"))?
            .to_string();
        let version_type = version["type"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing or non-string type for version field: {version}"))?
            .to_string();

        let released = version["releaseTime"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing or non-string releaseTime for version field: {version}"))?
            .to_string();
        if released.as_str() < OLDEST_SERVER {
            continue;
        }

        let version_info_url = version["url"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing or non-string url for version field: {version}"))?
            .to_string();

        jar_versions.push(JarVersion {
            version_id: id,
            version_type: version_type,
            released,
            jar_info_url: version_info_url,
        });
    }
    
    Ok(jar_versions)
}

/// The information needed to download and run a server jar.
#[derive(Debug)]
pub struct JarDownload {
    /// The address of the jar.
    pub url: String,
    /// The checksum the jar must have.
    pub checksum: Checksum,
    /// The size in bytes, or 0 if it is not known.
    pub size: u64,
    /// The lowest Java version that can run the jar.
    pub java_version: u32,
    /// The build of the version, or an empty string for Vanilla.
    pub build: String,
}

/// The expected checksum of a download.
#[derive(Debug)]
pub enum Checksum {
    /// A SHA-1 checksum in lowercase hexadecimal.
    Sha1(String),
    /// A SHA-256 checksum in lowercase hexadecimal.
    Sha256(String),
    /// No checksum is published for the download.
    None,
}

/// Finds the server jar in the details of a Minecraft version.
///
/// # Errors
///
/// Returns an error if the details cannot be downloaded or lack a field, or the version has no
/// server jar.
pub fn get_jar_download_from_jar_info_url(jar_info_url: &str) -> Result<JarDownload> {
    let version_info_json: Value = http::get_json(jar_info_url)?;
    let server = version_info_json["downloads"]["server"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("Mojang doesn't provide a server jar for this version"))?;
    let url = server["url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing or non-string url field: {server:#?}"))?
        .to_string();
    let sha1 = server["sha1"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing or non-string sha1 field: {server:#?}"))?
        .to_string();
    let size = server["size"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("missing or non-number size field: {server:#?}"))?;
    // The oldest versions list no Java version, and all of them run on Java 8
    let java_version = version_info_json["javaVersion"]["majorVersion"].as_u64().unwrap_or(8) as u32;
    Ok(JarDownload { url, checksum: Checksum::Sha1(sha1), size, java_version, build: String::new() })
}
