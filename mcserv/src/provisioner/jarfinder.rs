use serde_json::Value;
use anyhow::Result;

use super::http;

const JAR_MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug, Clone)]
pub struct JarVersion {
    pub version_id: String,
    pub version_type: String,
    /// When it came out, such as `2019-04-23T14:52:44+00:00`. Sorts correctly as text.
    pub released: String,
    pub jar_info_url: String,
}

/// Mojang doesn't provide server jars for anything older than 1.2.5.
const OLDEST_SERVER: &str = "2012-03-29";

/// Lists every version that has a server jar, newest first.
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

/// Everything needed to download and run a server jar.
#[derive(Debug)]
pub struct JarDownload {
    pub url: String,
    pub checksum: Checksum,
    /// Zero when it isn't known beforehand.
    pub size: u64,
    pub java_version: u32,
    /// Which build of the version this is, empty for vanilla.
    pub build: String,
}

#[derive(Debug)]
pub enum Checksum {
    Sha1(String),
    Sha256(String),
    None,
}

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
    // The oldest versions don't list a Java version, they all run on Java 8
    let java_version = version_info_json["javaVersion"]["majorVersion"].as_u64().unwrap_or(8) as u32;
    Ok(JarDownload { url, checksum: Checksum::Sha1(sha1), size, java_version, build: String::new() })
}
