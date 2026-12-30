//! Version lists and downloads for each kind of server software.

pub mod cfgmaker;
pub mod fabric;
pub mod http;
pub mod jarfinder;
pub mod jarinstaller;
pub mod paper;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use cfgmaker::JarType;
use jarfinder::{JarDownload, JarVersion};

pub use jarfinder::get_jar_download_from_jar_info_url;
pub use jarfinder::get_jar_versions;

/// A version that a jar type offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// The name of the version, such as `1.21.11`.
    pub id: String,
    /// The release date of the Minecraft version, in the format of [`JarVersion::released`].
    pub released: String,
    /// Whether this is a snapshot, a release candidate or a beta build.
    pub preview: bool,
    /// The kind of preview, or an empty string.
    pub note: String,
}

/// Lists the versions that a jar type offers, newest first.
///
/// # Errors
///
/// Returns an error if the service of the jar type cannot be reached or its reply is not
/// understood.
pub fn versions(jar_type: JarType, mojang: &[JarVersion]) -> Result<Vec<Version>> {
    match jar_type {
        JarType::Vanilla => Ok(mojang
            .iter()
            .map(|version| Version {
                id: version.version_id.clone(),
                released: version.released.clone(),
                preview: version.version_type != "release",
                note: preview_note(version),
            })
            .collect()),
        JarType::Paper => paper::versions(mojang).context("could not get the version list from Paper"),
        JarType::Fabric => fabric::versions(mojang).context("could not get the version list from Fabric"),
    }
}

/// Returns what kind of preview a version is, or an empty string for a release.
fn preview_note(version: &JarVersion) -> String {
    let id = &version.version_id;
    match version.version_type.as_str() {
        "release" => "",
        _ if id.contains("-rc") => "release candidate",
        _ if id.contains("-pre") || id.contains("Pre") => "pre-release",
        _ => "snapshot",
    }
    .into()
}

/// Finds the download for a version and its release date.
///
/// # Errors
///
/// Returns an error if a version list cannot be downloaded, or the version does not exist for the
/// jar type.
pub fn find_download(jar_type: JarType, version: &str) -> Result<(JarDownload, String)> {
    let mojang = get_jar_versions().context("could not get the version list from Mojang")?;
    let found = mojang.iter().find(|candidate| candidate.version_id == version);
    if jar_type == JarType::Paper {
        let released = paper::released(version, &mojang);
        return Ok((paper::download(version)?, released));
    }
    let found = found.with_context(|| format!("Minecraft version \"{version}\" doesn't exist"))?;
    let vanilla = get_jar_download_from_jar_info_url(&found.jar_info_url)
        .with_context(|| format!("could not get the download for {version}"))?;
    let download = match jar_type {
        JarType::Fabric => fabric::download(version, vanilla.java_version)?,
        _ => vanilla,
    };
    Ok((download, found.released.clone()))
}
