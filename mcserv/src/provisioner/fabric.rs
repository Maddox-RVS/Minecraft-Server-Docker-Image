//! Versions and downloads from Fabric's version service.
//!
//! See <https://github.com/FabricMC/fabric-meta>.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::jarfinder::{Checksum, JarDownload, JarVersion};
use super::{Version, http, preview_note};

/// The address that every request to Fabric's version service starts with.
const META: &str = "https://meta.fabricmc.net/v2/versions";

/// Lists the versions that Fabric supports, newest first.
///
/// # Errors
///
/// Returns an error if the service cannot be reached or its reply is not understood.
pub fn versions(mojang: &[JarVersion]) -> Result<Vec<Version>> {
    parse_versions(&http::get_json(&format!("{META}/game"))?, mojang)
}

/// Combines Fabric's version list with Mojang's.
///
/// Versions that are missing from Mojang's list are left out.
///
/// # Errors
///
/// Returns an error if the reply is not a list, or no version in it is known to Mojang.
fn parse_versions(reply: &Value, mojang: &[JarVersion]) -> Result<Vec<Version>> {
    let stable: HashMap<&str, bool> = reply
        .as_array()
        .context("unexpected reply")?
        .iter()
        .filter_map(|version| Some((version["version"].as_str()?, version["stable"].as_bool()?)))
        .collect();
    let versions: Vec<Version> = mojang
        .iter()
        .filter_map(|version| {
            let stable = *stable.get(version.version_id.as_str())?;
            let note = preview_note(version);
            Some(Version {
                id: version.version_id.clone(),
                released: version.released.clone(),
                preview: !stable,
                note: if stable { String::new() } else if note.is_empty() { "preview".into() } else { note },
            })
        })
        .collect();
    if versions.is_empty() {
        bail!("Fabric lists no versions");
    }
    Ok(versions)
}

/// Returns the download for the newest stable loader and installer of a version.
///
/// The jar is a launcher that downloads Minecraft itself the first time it runs.
///
/// # Errors
///
/// Returns an error if Fabric cannot be reached, or lists no loader or installer.
pub fn download(version: &str, java_version: u32) -> Result<JarDownload> {
    let newest = |kind: &str| -> Result<String> {
        let list = http::get_json(&format!("{META}/{kind}")).context("could not reach Fabric")?;
        newest_stable(&list).with_context(|| format!("Fabric lists no {kind}"))
    };
    let (loader, installer) = (newest("loader")?, newest("installer")?);
    Ok(JarDownload {
        url: format!("{META}/loader/{version}/{loader}/{installer}/server/jar"),
        checksum: Checksum::None,
        size: 0,
        java_version,
        build: loader,
    })
}

/// Returns the version of the first stable entry, or of the first entry if none is stable.
fn newest_stable(list: &Value) -> Option<String> {
    let list = list.as_array()?;
    let entry = list.iter().find(|entry| entry["stable"] == true).or(list.first())?;
    Some(entry["version"].as_str()?.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_lists_versions_mojang_has_too() {
        let mojang: Vec<JarVersion> = ["1.14", "19w14b"]
            .iter()
            .zip(["release", "snapshot"])
            .map(|(id, kind)| JarVersion {
                version_id: id.to_string(),
                version_type: kind.into(),
                released: "2019".into(),
                jar_info_url: String::new(),
            })
            .collect();
        let reply = json!([
            {"version": "1.14", "stable": true},
            {"version": "19w14b", "stable": false},
            {"version": "1.14_combat-0", "stable": false}
        ]);
        let versions = parse_versions(&reply, &mojang).unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!((versions[0].preview, versions[1].preview), (false, true));
        assert_eq!(versions[1].note, "snapshot");
    }

    #[test]
    fn picks_the_newest_stable_loader() {
        let list = json!([{"version": "2-beta", "stable": false}, {"version": "1", "stable": true}]);
        assert_eq!(newest_stable(&list).as_deref(), Some("1"));
    }
}
