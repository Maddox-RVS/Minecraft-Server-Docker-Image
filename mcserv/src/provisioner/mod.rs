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

/// A version one of the jar types can run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Version {
    pub id: String,
    /// When Minecraft itself came out, which sorts versions and decides how old ones are handled.
    pub released: String,
    /// Snapshots, release candidates and beta builds, hidden unless asked for.
    pub preview: bool,
    /// What kind of preview it is.
    pub note: String,
}

/// Lists what a jar type offers, newest first.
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

/// Finds the download for a version, and when it was released.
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
