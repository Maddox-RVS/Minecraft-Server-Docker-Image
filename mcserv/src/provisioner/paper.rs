//! Paper's downloads service, see https://docs.papermc.io/misc/downloads-service

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::Version;
use super::http;
use super::jarfinder::{Checksum, JarDownload, JarVersion};

const REST: &str = "https://fill.papermc.io/v3/projects/paper";
const GRAPHQL: &str = "https://fill.papermc.io/graphql";
/// One request for every version and its newest builds.
const QUERY: &str = r#"{ project(key: "paper") { versions(first: 100) { nodes { key builds(last: 20) { nodes { number channel } } } } } }"#;

pub fn versions(mojang: &[JarVersion]) -> Result<Vec<Version>> {
    let reply: Value = http::client()?
        .post(GRAPHQL)
        .json(&json!({ "query": QUERY }))
        .send()?
        .error_for_status()?
        .json()?;
    parse_versions(&reply, mojang)
}

fn parse_versions(reply: &Value, mojang: &[JarVersion]) -> Result<Vec<Version>> {
    let nodes = reply["data"]["project"]["versions"]["nodes"].as_array().context("unexpected reply")?;
    let mut versions: Vec<Version> = nodes
        .iter()
        .filter_map(|node| {
            let id = node["key"].as_str()?;
            let channels: Vec<&str> =
                node["builds"]["nodes"].as_array()?.iter().filter_map(|build| build["channel"].as_str()).collect();
            let newest = channels.last()?;
            let stable = channels.iter().any(|channel| is_stable(channel));
            let candidate = id.contains('-');
            Some(Version {
                id: id.into(),
                released: released(id, mojang),
                preview: candidate || !stable,
                note: match (candidate, stable) {
                    (true, _) => "release candidate".into(),
                    (_, false) => newest.to_lowercase(),
                    _ => String::new(),
                },
            })
        })
        .collect();
    versions.sort_by(|a, b| b.released.cmp(&a.released));
    if versions.is_empty() {
        bail!("Paper lists no versions");
    }
    Ok(versions)
}

fn is_stable(channel: &str) -> bool {
    matches!(channel, "STABLE" | "RECOMMENDED")
}

/// Paper only knows when its own builds were made, so ask Mojang's list when the version came out.
pub fn released(id: &str, mojang: &[JarVersion]) -> String {
    let find = |id: &str| mojang.iter().find(|version| version.version_id == id).map(|version| version.released.clone());
    find(id)
        .or_else(|| find(id.split('-').next()?))
        // Newer than everything Mojang lists
        .unwrap_or_else(|| "9999".into())
}

/// The newest stable build, or the newest of any kind when there are no stable ones yet.
pub fn download(version: &str) -> Result<JarDownload> {
    let details = http::get_json(&format!("{REST}/versions/{version}"))
        .with_context(|| format!("Paper has no version {version}"))?;
    let builds = http::get_json(&format!("{REST}/versions/{version}/builds"))
        .with_context(|| format!("could not get Paper's builds for {version}"))?;
    parse_download(&details, &builds).with_context(|| format!("Paper has no download for {version}"))
}

fn parse_download(details: &Value, builds: &Value) -> Result<JarDownload> {
    let builds = builds.as_array().context("unexpected reply")?;
    let newest = |stable: bool| {
        builds
            .iter()
            .filter(|build| !stable || build["channel"].as_str().is_some_and(is_stable))
            .max_by_key(|build| build["id"].as_u64())
    };
    let build = newest(true).or_else(|| newest(false)).context("there are no builds")?;
    let file = &build["downloads"]["server:default"];
    Ok(JarDownload {
        url: file["url"].as_str().context("the build has no download")?.into(),
        checksum: Checksum::Sha256(file["checksums"]["sha256"].as_str().context("the build has no checksum")?.into()),
        size: file["size"].as_u64().unwrap_or(0),
        java_version: details["version"]["java"]["version"]["minimum"].as_u64().unwrap_or(8) as u32,
        build: build["id"].to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mojang(id: &str, released: &str) -> JarVersion {
        JarVersion {
            version_id: id.into(),
            version_type: "release".into(),
            released: released.into(),
            jar_info_url: String::new(),
        }
    }

    #[test]
    fn beta_only_versions_are_previews() {
        let reply = json!({"data": {"project": {"versions": {"nodes": [
            {"key": "1.21.11", "builds": {"nodes": [{"number": 1, "channel": "BETA"}, {"number": 2, "channel": "STABLE"}]}},
            {"key": "26.4.1-rc-4", "builds": {"nodes": [{"number": 1, "channel": "ALPHA"}]}},
            {"key": "26.4.1", "builds": {"nodes": [{"number": 1, "channel": "BETA"}]}},
        ]}}}});
        let mojang = [mojang("26.4.1", "2026-12-17"), mojang("1.21.11", "2025-12-09")];
        let versions = parse_versions(&reply, &mojang).unwrap();
        let shown: Vec<_> =
            versions.iter().map(|version| (version.id.as_str(), version.preview, version.note.as_str())).collect();
        assert_eq!(shown[2], ("1.21.11", false, ""));
        assert!(shown.contains(&("26.4.1", true, "beta")));
        assert!(shown.contains(&("26.4.1-rc-4", true, "release candidate")));
    }

    #[test]
    fn prefers_stable_builds() {
        let build = |id: u64, channel: &str| {
            json!({"id": id, "channel": channel, "downloads": {"server:default":
                {"url": format!("https://x/{id}"), "size": 5, "checksums": {"sha256": "ab"}}}})
        };
        let details = json!({"version": {"java": {"version": {"minimum": 21}}}});
        let pick = |builds| parse_download(&details, &builds).unwrap().url;
        assert_eq!(pick(json!([build(3, "BETA"), build(2, "STABLE"), build(1, "STABLE")])), "https://x/2");
        assert_eq!(pick(json!([build(3, "BETA"), build(2, "ALPHA")])), "https://x/3");
    }
}
