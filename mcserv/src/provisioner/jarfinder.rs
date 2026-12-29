use serde_json::Value;
use anyhow::Result;
use reqwest;

const JAR_MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Debug)]
pub struct JarVersion {
    pub version_id: String,
    pub version_type: String,
    pub jar_info_url: String,
}

pub fn get_jar_versions() -> Result<Vec<JarVersion>> {
    let json: Value = reqwest::blocking::get(JAR_MANIFEST_URL)?
        .error_for_status()?
        .json()?;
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

        let version_info_url = version["url"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing or non-string url for version field: {version}"))?
            .to_string();

        jar_versions.push(JarVersion {
            version_id: id,
            version_type: version_type,
            jar_info_url: version_info_url,
        });
    }
    
    Ok(jar_versions)
}

pub fn get_jar_url_from_jar_info_url(jar_info_url: &str) -> Result<String> {
    let version_info_json: Value = reqwest::blocking::get(jar_info_url)?
        .error_for_status()?
        .json()?;
    let downloads = version_info_json["downloads"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("missing or non-object downloads field: {version_info_json}"))?;
    let server = downloads["server"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("missing or non-object server field: {downloads:#?}"))?;
    let url = server["url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing or non-string url field: {server:#?}"))?
        .to_string();
    Ok(url)
}