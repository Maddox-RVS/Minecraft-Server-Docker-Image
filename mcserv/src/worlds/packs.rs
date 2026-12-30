//! Data packs, which are kept in the folder of the world that uses them.

use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use super::{archive, exists, new_world};
use crate::server::{copy_file, worlds_dir};

/// The release date of 1.13, the first version with data packs.
pub const FIRST_RELEASE: &str = "2018-07-18";
/// The folder in a world that Minecraft loads packs from.
const ENABLED: &str = "datapacks";
/// The folder in a world for disabled packs, which Minecraft does not know.
const DISABLED: &str = "datapacks-disabled";
/// A pack that Paper creates in every world for its own use.
const BUKKIT: &str = "bukkit";

/// A data pack of a world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataPack {
    /// The name of the zip file or folder.
    pub file: String,
    /// The size of the zip file in bytes, or 0 for a folder.
    pub size: u64,
    /// Whether the world uses the pack.
    pub enabled: bool,
}

/// Returns the name of a pack for the user, from its file name.
pub fn label(file: &str) -> &str {
    file.strip_suffix(".zip").unwrap_or(file)
}

/// Returns whether a pack contains anything that Minecraft only loads when a world opens, such as
/// terrain, dimensions or enchantments.
pub fn needs_restart(pack: &Path) -> bool {
    // Versions before 1.21 use plural names
    const RELOADED: [&str; 14] = [
        "advancement", "advancements", "function", "functions", "item_modifier", "item_modifiers", "loot_table",
        "loot_tables", "predicate", "predicates", "recipe", "recipes", "structure", "structures",
    ];
    let is_other = |kind: &str| kind != "tags" && !RELOADED.contains(&kind);
    if pack.is_dir() {
        let folders = |path: PathBuf| fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path());
        return folders(pack.join("data"))
            .flat_map(folders)
            .any(|path| path.is_dir() && path.file_name().and_then(|name| name.to_str()).is_some_and(is_other));
    }
    let Ok(zip) = fs::File::open(pack).map_err(anyhow::Error::from).and_then(|file| Ok(ZipArchive::new(BufReader::new(file))?)) else {
        return false;
    };
    // The kind is the third part of "data/<namespace>/<kind>/<file>", which can be in another folder
    zip.file_names().flatten().any(|name| {
        let mut parts = name.split('/').skip_while(|part| *part != "data").skip(2);
        matches!((parts.next(), parts.next()), (Some(kind), Some(_)) if is_other(kind))
    })
}

/// Returns whether the server keeps using parts of a pack after it is removed, until it restarts.
fn in_use_until_restart(world: &str, pack: &DataPack) -> bool {
    pack.enabled && path(world, pack).is_ok_and(|path| needs_restart(&path))
}

/// Returns the path of a pack in a world.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn path(world: &str, pack: &DataPack) -> Result<PathBuf> {
    Ok(folder(world, pack.enabled)?.join(&pack.file))
}

/// Returns the folder for the enabled or disabled packs of a world.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
fn folder(world: &str, enabled: bool) -> Result<PathBuf> {
    Ok(worlds_dir()?.join(world).join(if enabled { ENABLED } else { DISABLED }))
}

/// Lists the packs of a world, including disabled ones, sorted by name.
pub fn list(world: &str) -> Vec<DataPack> {
    let mut packs = vec![];
    for enabled in [true, false] {
        let entries = folder(world, enabled).and_then(|folder| Ok(fs::read_dir(folder)?));
        for entry in entries.into_iter().flatten().flatten() {
            let (Ok(file), Ok(metadata)) = (entry.file_name().into_string(), fs::metadata(entry.path())) else { continue };
            let is_zip = metadata.is_file() && file.ends_with(".zip");
            let is_folder = metadata.is_dir() && entry.path().join("pack.mcmeta").is_file();
            if file.starts_with('.') || file == BUKKIT || !(is_zip || is_folder) {
                continue;
            }
            packs.push(DataPack { file, size: if is_zip { metadata.len() } else { 0 }, enabled });
        }
    }
    packs.sort_by_key(|pack| pack.file.to_lowercase());
    packs
}

/// Finds a pack of a world by its file name.
///
/// # Errors
///
/// Returns an error if the world does not have it.
fn entry(world: &str, file: &str) -> Result<DataPack> {
    list(world).into_iter().find(|pack| pack.file == file).context("that data pack doesn't exist anymore")
}

/// Adds a zip file to a world under a name, and replaces the pack with that name.
///
/// Returns whether a reload does not apply everything in the new or the replaced pack.
///
/// The world can be one that is not generated yet. An `unpacked` file is linked instead of copied
/// if possible.
///
/// # Errors
///
/// Returns an error if the world does not exist, the name is not one for a zip file, the disk has
/// too little space, or a file cannot be copied, removed or renamed.
pub fn install(source: &Path, name: &str, world: &str, unpacked: bool) -> Result<bool> {
    ensure!(!world.contains('/') && (exists(world)? || new_world(world).is_some()), "there is no such world");
    ensure!(name.ends_with(".zip") && !name.starts_with('.') && !name.contains('/'), "the data pack has an unusable name");
    let folder = folder(world, true)?;
    fs::create_dir_all(&folder)?;
    let size = fs::metadata(source)?.len();
    archive::ensure_space(&folder, size)?;
    // Minecraft ignores the file under this name, so it never finds a partial pack
    let part = folder.join(format!(".{name}.part"));
    fs::remove_file(&part).ok();
    let linked = unpacked && fs::hard_link(source, &part).is_ok();
    let copied = if linked { size } else { copy_file(source, &part).context("could not copy the file")? };
    if copied != size {
        fs::remove_file(&part).ok();
        bail!("the upload changed while it was being copied, try again");
    }
    let mut partly = needs_restart(&part);
    if let Ok(old) = entry(world, name) {
        partly |= in_use_until_restart(world, &old);
        remove(&path(world, &old)?).context("could not remove the old version")?;
    }
    fs::rename(&part, folder.join(name))?;
    Ok(partly)
}

/// Enables or disables a pack of a world.
///
/// Returns whether a reload does not apply everything in it.
///
/// # Errors
///
/// Returns an error if the world does not have the pack or it cannot be moved.
pub fn set_enabled(world: &str, file: &str, enabled: bool) -> Result<bool> {
    let pack = entry(world, file)?;
    let to = folder(world, enabled)?;
    fs::create_dir_all(&to)?;
    if pack.enabled != enabled {
        ensure!(!to.join(file).exists(), "there already is a data pack named {file}");
        fs::rename(path(world, &pack)?, to.join(file)).context("could not move the data pack")?;
    }
    Ok(needs_restart(&to.join(file)))
}

/// Deletes a pack of a world.
///
/// Returns `None` if the pack was disabled, or else whether a reload does not remove everything
/// that it added.
///
/// # Errors
///
/// Returns an error if the world does not have the pack or it cannot be deleted.
pub fn delete(world: &str, file: &str) -> Result<Option<bool>> {
    let pack = entry(world, file)?;
    let partly = in_use_until_restart(world, &pack);
    remove(&path(world, &pack)?).context("could not delete the data pack")?;
    Ok(pack.enabled.then_some(partly))
}

/// Deletes a file or folder.
///
/// # Errors
///
/// Returns an error if it cannot be deleted.
fn remove(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn tells_what_a_reload_applies() {
        let path = std::env::temp_dir().join(format!("mcserv-pack-{}.zip", std::process::id()));
        for (file, expected) in [
            ("data/a/recipe/x.json", false),
            ("data/a/functions/x.mcfunction", false),
            ("data/a/tags/worldgen/x.json", false),
            ("data/a/worldgen/biome/x.json", true),
            ("new/data/a/enchantment/x.json", true),
            ("data/a/readme.txt", false),
        ] {
            let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"{}").unwrap();
            zip.finish().unwrap();
            assert_eq!(needs_restart(&path), expected, "{file}");
        }
        fs::remove_file(path).unwrap();
    }
}
