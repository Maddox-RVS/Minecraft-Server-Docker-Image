//! Paper plugins and Fabric mods, installed as jar files in the server folder.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::ZipArchive;

use crate::provisioner::cfgmaker::JarType;
use crate::server::{copy_file, server_dir};

/// The maximum number of bytes read from a description file inside a jar.
const MAX_DESCRIPTION: u64 = 1024 * 1024;

/// An installed plugin or mod.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Addon {
    /// The name of the jar file.
    pub file: String,
    /// The name the jar gives itself, or its file name without the extension.
    pub name: String,
    /// The version the jar gives itself, or an empty string.
    pub version: String,
    /// The size of the jar file in bytes.
    pub size: u64,
}

/// Returns the name of the folder that a jar type loads its add-ons from, or `None` for Vanilla.
pub fn folder(jar_type: JarType) -> Option<&'static str> {
    match jar_type {
        JarType::Vanilla => None,
        JarType::Paper => Some("plugins"),
        JarType::Fabric => Some("mods"),
    }
}

/// Returns the path of the folder that holds the add-ons of a jar type.
///
/// # Errors
///
/// Returns an error for [`JarType::Vanilla`], which has no such folder, or if `HOME` is not set.
fn directory(jar_type: JarType) -> Result<PathBuf> {
    let folder = folder(jar_type).context("vanilla servers can't use plugins or mods")?;
    Ok(server_dir()?.join(folder))
}

/// Lists the installed add-ons of a jar type, sorted by name.
///
/// Returns an empty list if the folder does not exist or the jar type has no add-ons.
pub fn list(jar_type: JarType) -> Vec<Addon> {
    let Ok(dir) = directory(jar_type) else { return vec![] };
    let mut addons: Vec<Addon> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok().filter(|name| is_jar(name))?;
            let metadata = entry.metadata().ok()?;
            let size = metadata.len();
            let (_, name, version) = remembered(&entry.path(), (size, metadata.modified().ok()))
                .unwrap_or_else(|_| (jar_type, file[..file.len() - 4].to_string(), String::new()));
            Some(Addon { file, name, version, size })
        })
        .collect();
    addons.sort_by_key(|addon| addon.name.to_lowercase());
    addons
}

/// Returns whether a file name ends in `.jar` and does not start with a dot.
fn is_jar(name: &str) -> bool {
    !name.starts_with('.') && name.len() > 4 && name.to_lowercase().ends_with(".jar")
}

/// The software a jar is made for, its name and its version.
type Description = (JarType, String, String);

/// Returns the result of [`describe`], and reads a jar only once per `state`.
///
/// `state` is the file's size and modification time.
///
/// # Errors
///
/// Returns an empty error if [`describe`] fails. Failures are remembered as well.
fn remembered(path: &Path, state: (u64, Option<SystemTime>)) -> Result<Description, ()> {
    type Known = HashMap<PathBuf, ((u64, Option<SystemTime>), Result<Description, ()>)>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    match known.get(path) {
        Some((seen, description)) if *seen == state => description.clone(),
        _ => {
            let description = describe(path).map_err(|_| ());
            known.insert(path.into(), (state, description.clone()));
            description
        }
    }
}

/// Reads the software a jar is made for, its name and its version from the description inside it.
///
/// # Errors
///
/// Returns an error if the file is not a readable zip archive, or contains neither a plugin nor a
/// mod description.
fn describe(path: &Path) -> Result<Description> {
    let mut jar = ZipArchive::new(BufReader::new(File::open(path)?)).context("the file is damaged or incomplete")?;
    let mut text = |name: &str| {
        let mut text = String::new();
        jar.by_name(name).ok()?.take(MAX_DESCRIPTION).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if let Some(yaml) = text("paper-plugin.yml").or_else(|| text("plugin.yml")) {
        let value = |key: &str| {
            let line = yaml.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':'));
            line.map(|value| value.trim().trim_matches(['"', '\'']).to_string()).unwrap_or_default()
        };
        return Ok((JarType::Paper, value("name"), value("version")));
    }
    if let Some(json) = text("fabric.mod.json") {
        // Some mods have raw line breaks inside strings, which strict JSON does not allow
        let json: Value = serde_json::from_str(&json.replace(['\n', '\r', '\t'], " ")).unwrap_or_default();
        let value = |key: &str| json[key].as_str().unwrap_or_default().to_string();
        let name = if json["name"].is_string() { value("name") } else { value("id") };
        return Ok((JarType::Fabric, name, value("version")));
    }
    bail!("this jar is neither a Paper plugin nor a Fabric mod")
}

/// Checks an uploaded jar, and returns it with the file names of the installed jars it would
/// replace.
///
/// # Errors
///
/// Returns an error if the upload is not a regular `.jar` file, cannot be read, or is made for
/// another jar type.
pub fn check(upload: &Path, jar_type: JarType) -> Result<(Addon, Vec<String>)> {
    let file = upload.file_name().and_then(|name| name.to_str()).context("the upload has an unreadable name")?;
    let metadata = fs::symlink_metadata(upload).context("the upload is gone")?;
    ensure!(metadata.is_file() && is_jar(file), "plugins and mods have to be .jar files");
    let (made_for, name, version) = describe(upload)?;
    ensure!(
        made_for == jar_type,
        "this is a {}, but the server uses {jar_type}",
        if made_for == JarType::Paper { "Paper plugin" } else { "Fabric mod" }
    );
    let addon = Addon { file: file.into(), name: if name.is_empty() { file.into() } else { name }, version, size: metadata.len() };
    let replaced = list(jar_type)
        .into_iter()
        .filter(|installed| installed.file == addon.file || installed.name == addon.name)
        .map(|installed| installed.file)
        .collect();
    Ok((addon, replaced))
}

/// Installs an uploaded jar and removes the installed files it replaces.
///
/// The jar is copied under a temporary name first and then renamed, so the folder never holds a
/// partial jar under its final name.
///
/// # Errors
///
/// Returns an error if [`check`] refuses the upload, the disk has too little space, or a file
/// cannot be copied, removed or renamed.
pub fn install(upload: &Path, jar_type: JarType) -> Result<Addon> {
    let (addon, replaced) = check(upload, jar_type)?;
    let dir = directory(jar_type)?;
    fs::create_dir_all(&dir)?;
    crate::worlds::archive::ensure_space(&dir, addon.size)?;
    let part = dir.join(format!(".{}.part", addon.file));
    let copied = copy_file(upload, &part).context("could not copy the file")?;
    if copied != addon.size {
        fs::remove_file(&part).ok();
        bail!("the upload changed while it was being copied, try again");
    }
    for old in replaced.iter().filter(|old| **old != addon.file) {
        fs::remove_file(dir.join(old)).context("could not remove the old version")?;
    }
    fs::rename(&part, dir.join(&addon.file))?;
    Ok(addon)
}

/// Deletes an installed add-on by its file name.
///
/// # Errors
///
/// Returns an error if the add-on is not installed or its file cannot be deleted.
pub fn delete(jar_type: JarType, file: &str) -> Result<()> {
    ensure!(list(jar_type).iter().any(|addon| addon.file == file), "that file doesn't exist anymore");
    fs::remove_file(directory(jar_type)?.join(file)).context("could not delete the file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn jar(name: &str, inner: &str, text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("mcserv-addon-{}-{name}.jar", std::process::id()));
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(inner, SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }

    #[test]
    fn tells_plugins_and_mods_apart() {
        let plugin = jar("plugin", "plugin.yml", "main: a.B\nname: 'WorldEdit'\nversion: \"7.3\"\ncommands:\n  name: x\n");
        assert_eq!(describe(&plugin).unwrap(), (JarType::Paper, "WorldEdit".into(), "7.3".into()));
        let fabric = jar("mod", "fabric.mod.json", "{\"id\": \"lithium\", \"version\": \"1\", \"description\": \"two\nlines\"}");
        assert_eq!(describe(&fabric).unwrap(), (JarType::Fabric, "lithium".into(), "1".into()));
        let other = jar("other", "readme.txt", "hi");
        assert!(describe(&other).is_err());
        assert!(check(&plugin, JarType::Fabric).unwrap_err().to_string().contains("Paper plugin"));
        [plugin, fabric, other].iter().for_each(|path| fs::remove_file(path).unwrap());
    }
}
