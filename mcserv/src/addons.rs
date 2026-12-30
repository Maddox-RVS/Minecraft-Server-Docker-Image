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
use crate::worlds::archive;

/// The end of the file name of a disabled add-on, which keeps servers from loading it.
const DISABLED: &str = ".disabled";
/// The maximum depth at which jar files are searched for in an uploaded folder.
const MAX_DEPTH: usize = 8;
/// The maximum number of bytes read from a description file inside a jar.
const MAX_DESCRIPTION: u64 = 1024 * 1024;

/// An installed plugin or mod.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Addon {
    /// The name of the jar file, including the ending of a disabled one.
    pub file: String,
    /// The name the jar gives itself, or its file name without the extension.
    pub name: String,
    /// The version the jar gives itself, or an empty string.
    pub version: String,
    /// The size of the jar file in bytes.
    pub size: u64,
    /// Whether the server loads this add-on.
    pub enabled: bool,
}

/// A jar file in an upload that can be installed.
pub struct Found {
    /// Where the file is.
    pub path: PathBuf,
    /// What the file describes itself as.
    pub addon: Addon,
    /// The file names of the installed jars that it replaces.
    pub replaced: Vec<String>,
}

/// The jar files in an upload.
#[derive(Default)]
pub struct Bundle {
    /// The files to install.
    pub found: Vec<Found>,
    /// The names of the files that cannot be installed, each with the reason.
    pub skipped: Vec<(String, String)>,
    /// The holding folder with the unpacked files, if the upload is a zip file.
    pub staging: Option<PathBuf>,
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
pub fn directory(jar_type: JarType) -> Result<PathBuf> {
    let folder = folder(jar_type).context("vanilla servers can't use plugins or mods")?;
    Ok(server_dir()?.join(folder))
}

/// Returns the number of installed add-ons of all jar types, including disabled ones.
pub fn count() -> usize {
    JarType::ALL.iter().map(|jar_type| list(*jar_type).len()).sum()
}

/// Deletes the installed add-ons of all jar types, including disabled ones, and returns how many
/// there were.
///
/// Their settings are kept.
///
/// # Errors
///
/// Returns an error if a file cannot be deleted.
pub fn clear() -> Result<usize> {
    let mut count = 0;
    for &jar_type in JarType::ALL {
        for addon in list(jar_type) {
            delete(jar_type, &addon.file)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Lists the installed add-ons of a jar type, including disabled ones, sorted by name.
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
            let file = entry.file_name().into_string().ok()?;
            let jar = enabled_name(&file);
            if !is_jar(jar) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            let size = metadata.len();
            let (_, name, version) = remembered(&entry.path(), jar_type, (size, metadata.modified().ok()))
                .unwrap_or_else(|_| (jar_type, jar[..jar.len() - 4].to_string(), String::new()));
            Some(Addon { enabled: jar == file, file, name, version, size })
        })
        .collect();
    addons.sort_by_key(|addon| addon.name.to_lowercase());
    addons
}

/// Returns the file name that an add-on has while it is enabled.
fn enabled_name(file: &str) -> &str {
    file.strip_suffix(DISABLED).unwrap_or(file)
}

/// Returns whether a file name ends in `.jar` and does not start with a dot.
fn is_jar(name: &str) -> bool {
    !name.starts_with('.') && name.len() > 4 && name.to_lowercase().ends_with(".jar")
}

/// The software a jar is made for, its name and its version.
type Description = (JarType, String, String);

/// Returns the result of [`describe`], and reads a jar only once per `state`.
///
/// `state` is the file's size and modification time. `path` has to be in the folder of `jar_type`.
///
/// # Errors
///
/// Returns an empty error if [`describe`] fails. Failures are remembered as well.
fn remembered(path: &Path, jar_type: JarType, state: (u64, Option<SystemTime>)) -> Result<Description, ()> {
    type Known = HashMap<PathBuf, ((u64, Option<SystemTime>), Result<Description, ()>)>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    match known.get(path) {
        Some((seen, description)) if *seen == state => description.clone(),
        _ => {
            let description = describe(path, jar_type).map_err(|_| ());
            known.insert(path.into(), (state, description.clone()));
            description
        }
    }
}

/// Reads the software a jar is made for, its name and its version from the description inside it.
///
/// Some jars are made for several kinds of software. `preferred` is returned if it is one of them.
///
/// # Errors
///
/// Returns an error if the file is not a readable zip archive, or contains neither a plugin nor a
/// mod description.
fn describe(path: &Path, preferred: JarType) -> Result<Description> {
    let mut jar = ZipArchive::new(BufReader::new(File::open(path)?)).context("the file is damaged or incomplete")?;
    let mut text = |name: &str| {
        let mut text = String::new();
        jar.by_name(name).ok()?.take(MAX_DESCRIPTION).read_to_string(&mut text).ok()?;
        Some(text)
    };
    let plugin = text("paper-plugin.yml").or_else(|| text("plugin.yml"));
    let fabric_mod = text("fabric.mod.json");
    if let Some(yaml) = plugin.filter(|_| preferred != JarType::Fabric || fabric_mod.is_none()) {
        let value = |key: &str| {
            let line = yaml.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':'));
            line.map(|value| value.trim().trim_matches(['"', '\'']).to_string()).unwrap_or_default()
        };
        return Ok((JarType::Paper, value("name"), value("version")));
    }
    if let Some(json) = fabric_mod {
        // Some mods have raw line breaks inside strings, which strict JSON does not allow
        let json: Value = serde_json::from_str(&json.replace(['\n', '\r', '\t'], " ")).unwrap_or_default();
        let value = |key: &str| json[key].as_str().unwrap_or_default().to_string();
        let name = if json["name"].is_string() { value("name") } else { value("id") };
        return Ok((JarType::Fabric, name, value("version")));
    }
    bail!("this jar is neither a Paper plugin nor a Fabric mod")
}

/// Finds the add-ons in an upload, which is a jar file, or a folder or zip file with jar files in it.
///
/// Everything else in a folder or zip file is ignored. `progress` receives the number of bytes
/// unpacked and the total.
///
/// # Errors
///
/// Returns an error if the upload cannot be read or unpacked, or nothing in it can be installed.
pub fn open(upload: &Path, jar_type: JarType, progress: impl FnMut(u64, u64)) -> Result<Bundle> {
    directory(jar_type)?;
    let metadata = fs::symlink_metadata(upload).context("the upload is gone")?;
    let is_zip = upload.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
    if metadata.is_dir() {
        return find(upload, jar_type);
    }
    if !(metadata.is_file() && is_zip) {
        let (addon, replaced) = check(upload, jar_type)?;
        return Ok(Bundle { found: vec![Found { path: upload.into(), addon, replaced }], ..Default::default() });
    }
    let staging = archive::new_staging("addons")?;
    let result = archive::unpack(upload, &staging, progress).and_then(|()| find(&staging, jar_type));
    if result.is_err() {
        fs::remove_dir_all(&staging).ok();
    }
    Ok(Bundle { staging: Some(staging), ..result? })
}

/// Checks every jar file in a folder.
///
/// # Errors
///
/// Returns an error if the folder cannot be read, or nothing in it can be installed.
fn find(folder: &Path, jar_type: JarType) -> Result<Bundle> {
    let mut jars = vec![];
    collect_jars(folder, 0, &mut jars)?;
    let mut bundle = Bundle::default();
    for path in jars {
        let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match check(&path, jar_type) {
            Ok((addon, _)) if bundle.found.iter().any(|found| found.addon.file == addon.file || found.addon.name == addon.name) => {
                bundle.skipped.push((file, format!("{} is in there more than once", addon.name)));
            }
            Ok((addon, replaced)) => bundle.found.push(Found { path, addon, replaced }),
            Err(error) => bundle.skipped.push((file, format!("{error:#}"))),
        }
    }
    bundle.found.sort_by_key(|found| found.addon.name.to_lowercase());
    match (bundle.found.len(), bundle.skipped.first()) {
        (0, Some((file, reason))) => bail!("nothing in here works on this server. {file}: {reason}"),
        (0, None) if ["modrinth.index.json", "manifest.json"].iter().any(|name| folder.join(name).is_file()) => {
            bail!("this modpack only has a list of downloads in it, not the mods themselves")
        }
        (0, None) => bail!("there are no .jar files in here"),
        _ => Ok(bundle),
    }
}

/// Collects the jar files in a folder, sorted by name.
///
/// Links and hidden folders are left out. Paper keeps changed copies of its plugins in such a
/// folder.
///
/// # Errors
///
/// Returns an error if a folder cannot be read.
fn collect_jars(folder: &Path, depth: usize, jars: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(folder)?.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else { continue };
        if kind.is_file() && is_jar(&name) {
            jars.push(entry.path());
        } else if kind.is_dir() && !name.starts_with('.') && depth < MAX_DEPTH {
            collect_jars(&entry.path(), depth + 1, jars)?;
        }
    }
    Ok(())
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
    ensure!(metadata.is_file() && is_jar(file), "upload a .jar file, or a folder or .zip file with .jar files in it");
    let (made_for, name, version) = describe(upload, jar_type)?;
    ensure!(
        made_for == jar_type,
        "this is a {}, but the server uses {jar_type}",
        if made_for == JarType::Paper { "Paper plugin" } else { "Fabric mod" }
    );
    let addon = Addon { file: file.into(), name: if name.is_empty() { file.into() } else { name }, version, size: metadata.len(), enabled: true };
    let replaced = list(jar_type)
        .into_iter()
        .filter(|installed| enabled_name(&installed.file) == addon.file || installed.name == addon.name)
        .map(|installed| installed.file)
        .collect();
    Ok((addon, replaced))
}

/// Installs an uploaded jar and removes the installed files it replaces.
///
/// The jar is copied under a temporary name first and then renamed, so the folder never holds a
/// partial jar under its final name. An `unpacked` jar is linked instead of copied if possible.
///
/// # Errors
///
/// Returns an error if [`check`] refuses the upload, the disk has too little space, or a file
/// cannot be copied, removed or renamed.
pub fn install(upload: &Path, jar_type: JarType, unpacked: bool) -> Result<Addon> {
    let (addon, replaced) = check(upload, jar_type)?;
    let dir = directory(jar_type)?;
    fs::create_dir_all(&dir)?;
    archive::ensure_space(&dir, addon.size)?;
    let part = dir.join(format!(".{}.part", addon.file));
    fs::remove_file(&part).ok();
    let linked = unpacked && fs::hard_link(upload, &part).is_ok();
    let copied = if linked { addon.size } else { copy_file(upload, &part).context("could not copy the file")? };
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

/// Enables or disables an installed add-on, by its file name.
///
/// # Errors
///
/// Returns an error if the add-on is not installed, there is another file with the new name, or the
/// file cannot be renamed.
pub fn set_enabled(jar_type: JarType, file: &str, enabled: bool) -> Result<()> {
    ensure!(list(jar_type).iter().any(|addon| addon.file == file), "that file doesn't exist anymore");
    let name = enabled_name(file);
    let new = if enabled { name.to_string() } else { format!("{name}{DISABLED}") };
    let dir = directory(jar_type)?;
    ensure!(new == file || !dir.join(&new).exists(), "there already is a file named {new}");
    fs::rename(dir.join(file), dir.join(new)).context("could not rename the file")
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
        assert_eq!(describe(&plugin, JarType::Paper).unwrap(), (JarType::Paper, "WorldEdit".into(), "7.3".into()));
        let fabric = jar("mod", "fabric.mod.json", "{\"id\": \"lithium\", \"version\": \"1\", \"description\": \"two\nlines\"}");
        assert_eq!(describe(&fabric, JarType::Paper).unwrap(), (JarType::Fabric, "lithium".into(), "1".into()));
        let other = jar("other", "readme.txt", "hi");
        assert!(describe(&other, JarType::Paper).is_err());
        let both = jar("both", "plugin.yml", "name: Via");
        let mut writer = zip::ZipWriter::new_append(File::options().read(true).write(true).open(&both).unwrap()).unwrap();
        writer.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(b"{}").unwrap();
        writer.finish().unwrap();
        for jar_type in [JarType::Paper, JarType::Fabric] {
            assert_eq!(describe(&both, jar_type).unwrap().0, jar_type);
        }
        assert!(check(&plugin, JarType::Fabric).unwrap_err().to_string().contains("Paper plugin"));
        [plugin, fabric, other, both].iter().for_each(|path| fs::remove_file(path).unwrap());
    }

    #[test]
    fn finds_every_jar_in_a_folder() {
        let folder = std::env::temp_dir().join(format!("mcserv-addons-{}", std::process::id()));
        fs::create_dir_all(folder.join("more/.paper-remapped")).unwrap();
        assert!(find(&folder, JarType::Paper).err().unwrap().to_string().contains("no .jar"));
        fs::write(folder.join("modrinth.index.json"), "{}").unwrap();
        assert!(find(&folder, JarType::Fabric).err().unwrap().to_string().contains("list of downloads"));
        let put = |name: &str, inner: &str, text: &str| {
            fs::rename(jar(&name.replace('/', "-"), inner, text), folder.join(name)).unwrap();
        };
        put("mod.jar", "fabric.mod.json", "{\"id\": \"lithium\"}");
        let error = find(&folder, JarType::Paper).err().unwrap().to_string();
        assert!(error.contains("mod.jar") && error.contains("Fabric mod"), "{error}");
        put("b.jar", "plugin.yml", "name: Vault");
        put("more/a.jar", "plugin.yml", "name: Essentials");
        put("more/b2.jar", "plugin.yml", "name: Vault");
        put("more/.paper-remapped/c.jar", "plugin.yml", "name: Copy");
        fs::write(folder.join("more/config.yml"), "x").unwrap();
        let bundle = find(&folder, JarType::Paper).unwrap();
        let names: Vec<&str> = bundle.found.iter().map(|found| found.addon.name.as_str()).collect();
        assert_eq!(names, ["Essentials", "Vault"]);
        assert_eq!(bundle.skipped.iter().map(|(file, _)| file.as_str()).collect::<Vec<_>>(), ["mod.jar", "b2.jar"]);
        fs::remove_dir_all(folder).unwrap();
    }
}
