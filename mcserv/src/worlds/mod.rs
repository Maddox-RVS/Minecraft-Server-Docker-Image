//! The worlds, and what is recorded about them.

pub mod archive;
pub mod backups;
pub mod import;
pub mod packs;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use packs::DataPack;
use crate::provisioner::cfgmaker::JarType;
use crate::server::{level, properties, state_dir, worlds_dir, write_file};

/// The name of the world that is active when none is selected.
pub const DEFAULT_WORLD: &str = "world";
/// The suffix of the separate folder that Paper before 26 uses for the Nether and the End, and the
/// name of the dimension's folder inside it.
const PARTS: [(&str, &str); 2] = [("_nether", "DIM-1"), ("_the_end", "DIM1")];

/// The kinds of terrain a new world can have.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorldKind {
    /// The default terrain.
    #[default]
    Normal,
    /// A flat world.
    Flat,
    /// Default terrain with larger biomes.
    LargeBiomes,
    /// Terrain with extreme heights.
    Amplified,
}

impl WorldKind {
    /// Returns the kinds that a version with this release date can generate.
    pub fn available(released: &str) -> Vec<WorldKind> {
        let mut kinds = vec![WorldKind::Normal, WorldKind::Flat];
        if released >= "2012-07-25" {
            kinds.push(WorldKind::LargeBiomes); // 1.3
        }
        if released >= "2013-10-22" {
            kinds.push(WorldKind::Amplified); // 1.7
        }
        kinds
    }

    /// Returns the name to show for this kind.
    pub fn label(self) -> &'static str {
        match self {
            WorldKind::Normal => "Normal",
            WorldKind::Flat => "Superflat",
            WorldKind::LargeBiomes => "Large biomes",
            WorldKind::Amplified => "Amplified",
        }
    }

    /// Returns the `level-type` value for this kind, in the notation of a version with this release
    /// date.
    fn property(self, released: &str) -> &'static str {
        let names = released >= "2022-06-07"; // 1.19
        match self {
            WorldKind::Normal if names => "minecraft:normal",
            WorldKind::Normal => "default",
            WorldKind::Flat if names => "minecraft:flat",
            WorldKind::Flat => "flat",
            WorldKind::LargeBiomes if names => "minecraft:large_biomes",
            WorldKind::LargeBiomes => "largebiomes",
            WorldKind::Amplified if names => "minecraft:amplified",
            WorldKind::Amplified => "amplified",
        }
    }
}

/// The options for generating a world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewWorld {
    /// The name of the world and its folder.
    pub name: String,
    /// The seed, or an empty string for a random one.
    pub seed: String,
    /// The kind of terrain.
    pub kind: WorldKind,
    /// Whether structures such as villages are generated.
    pub structures: bool,
    /// Whether the world is in hardcore mode.
    pub hardcore: bool,
}

impl NewWorld {
    /// Creates the default options for a world with this name.
    pub fn named(name: &str) -> Self {
        Self { name: name.into(), seed: String::new(), kind: WorldKind::Normal, structures: true, hardcore: false }
    }
}

/// The software that last opened a world.
///
/// Versions before 1.9 do not record this in the world itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastUsed {
    /// The Minecraft version.
    pub version: String,
    /// When that version came out.
    pub released: String,
    /// The kind of server software.
    pub jar_type: JarType,
}

/// What exists of a world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorldState {
    /// The world has a folder with a `level.dat`.
    Ready,
    /// The world has no `level.dat`, and is generated when the server starts with it.
    New,
    /// The world was deleted, but still has backups.
    OnlyBackups,
}

/// A world in the list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct World {
    /// The name of the world.
    pub name: String,
    /// Whether the server uses this world.
    pub active: bool,
    /// What exists of the world.
    pub state: WorldState,
    /// The Minecraft version that last used the world, if it is known.
    pub version: Option<String>,
    /// Whether the world is in hardcore mode.
    pub hardcore: bool,
    /// The number of backups, including safety copies.
    pub backups: usize,
    /// The data packs, including disabled ones.
    pub packs: Vec<DataPack>,
}

/// Checks that a name is allowed for a world.
///
/// Names of folders that the server uses are reserved, because 1.2.5 needs a link with the world's
/// name in the server folder.
///
/// # Errors
///
/// Returns an error that describes the first rule the name breaks.
pub fn check_name(name: &str) -> Result<()> {
    const TAKEN: [&str; 12] = [
        "logs", "plugins", "mods", "config", "cache", "libraries", "versions", "worlds", "crash-reports", "debug",
        "bundler", "moonrise",
    ];
    ensure!(!name.is_empty(), "give the world a name");
    ensure!(name.len() <= 32, "the name can be 32 characters at most");
    ensure!(
        name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b" _-".contains(&byte)),
        "the name can only have letters, numbers, spaces, - and _"
    );
    ensure!(
        !name.starts_with([' ', '-']) && !name.ends_with(' '),
        "the name can't start with a space or -, or end with a space"
    );
    ensure!(!TAKEN.contains(&name.to_lowercase().as_str()), "the server needs the name \"{name}\" for itself");
    ensure!(
        PARTS.iter().all(|(suffix, _)| !name.ends_with(suffix)),
        "names ending in _nether or _the_end are reserved for those dimensions"
    );
    Ok(())
}

/// Returns the active world's name according to `server.properties`.
pub fn active_name(properties: &[(String, String)]) -> String {
    properties::get(properties, "level-name").filter(|name| !name.is_empty()).unwrap_or(DEFAULT_WORLD).into()
}

/// Returns whether a world has a `level.dat`.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn exists(name: &str) -> Result<bool> {
    Ok(worlds_dir()?.join(name).join("level.dat").is_file())
}

/// Returns the existing folders of a world: its own, and the separate ones of its dimensions.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn folders(name: &str) -> Result<Vec<PathBuf>> {
    let worlds = worlds_dir()?;
    let names = std::iter::once(name.to_string()).chain(PARTS.iter().map(|(suffix, _)| format!("{name}{suffix}")));
    Ok(names.map(|name| worlds.join(name)).filter(|path| path.is_dir()).collect())
}

/// Lists every world: generated ones, new ones, and deleted ones that still have backups.
///
/// The active world comes first and deleted ones come last. The active world is missing if nothing of
/// it exists, unless the server is `running` and about to generate it.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn list(active: &str, running: bool) -> Result<Vec<World>> {
    let names = folder_names(&worlds_dir()?);
    let is_part = |name: &str| {
        PARTS.iter().any(|(suffix, _)| {
            name.strip_suffix(suffix).is_some_and(|base| names.iter().any(|other| other == base))
        })
    };
    let mut worlds: BTreeMap<String, World> = BTreeMap::new();
    let mut add = |name: &str, state: WorldState| {
        let path = worlds_dir().map(|dir| dir.join(name)).unwrap_or_default();
        let level = if state == WorldState::Ready { level::read(&path).unwrap_or_default() } else { Default::default() };
        let last_used = last_used(name).filter(|_| state == WorldState::Ready);
        worlds.entry(name.to_string()).or_insert_with(|| World {
            name: name.into(),
            active: name == active,
            state,
            version: level.version.or(last_used.map(|used| used.version)),
            hardcore: level.hardcore || (state == WorldState::New && new_world(name).is_some_and(|new| new.hardcore)),
            backups: backups::list(name).len(),
            packs: packs::list(name),
        });
    };
    names.iter().filter(|name| !is_part(name) && exists(name).unwrap_or(false)).for_each(|name| add(name, WorldState::Ready));
    folder_names(&new_worlds_dir()?).iter().filter_map(|name| name.strip_suffix(".toml")).for_each(|name| {
        add(name, WorldState::New);
    });
    if running {
        add(active, WorldState::New);
    }
    folder_names(&crate::server::backups_dir()?)
        .iter()
        .filter(|name| !backups::list(name).is_empty())
        .for_each(|name| add(name, WorldState::OnlyBackups));
    let mut worlds: Vec<World> = worlds.into_values().collect();
    worlds.sort_by_key(|world| (world.state == WorldState::OnlyBackups, !world.active));
    Ok(worlds)
}

/// Returns the sorted names of everything in a folder that is not hidden.
fn folder_names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// Returns the folder with the options of worlds that are not generated yet.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
fn new_worlds_dir() -> Result<PathBuf> {
    Ok(state_dir()?.join("new-worlds"))
}

/// Returns the path of the options of a world that is not generated yet.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
fn new_world_path(name: &str) -> Result<PathBuf> {
    Ok(new_worlds_dir()?.join(format!("{name}.toml")))
}

/// Returns the options of a world that is not generated yet.
fn new_world(name: &str) -> Option<NewWorld> {
    toml::from_str(&fs::read_to_string(new_world_path(name).ok()?).ok()?).ok()
}

/// Returns the path of the record of what a world was last opened with.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
fn last_used_path(name: &str) -> Result<PathBuf> {
    Ok(state_dir()?.join("last-used").join(format!("{name}.toml")))
}

/// Returns what a world was last opened with, if that is recorded.
pub fn last_used(name: &str) -> Option<LastUsed> {
    toml::from_str(&fs::read_to_string(last_used_path(name).ok()?).ok()?).ok()
}

/// Records what a world was opened with.
///
/// # Errors
///
/// Returns an error if the record cannot be written.
pub fn set_last_used(name: &str, used: &LastUsed) -> Result<()> {
    write_file(&last_used_path(name)?, &toml::to_string(used)?)
}

/// Returns whether no world or backup uses a name, ignoring case.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
pub fn is_free(name: &str) -> Result<bool> {
    let same = |other: &String| other.trim_end_matches(".toml").eq_ignore_ascii_case(name);
    Ok(!folder_names(&worlds_dir()?).iter().any(same)
        && !folder_names(&new_worlds_dir()?).iter().any(same)
        && !folder_names(&crate::server::backups_dir()?).iter().any(same))
}

/// Returns a name that no world or backup uses: `name` itself, or `name` with a number.
pub fn free_name(name: &str) -> String {
    let free = |name: &String| is_free(name).unwrap_or(false);
    let numbered = (2..).map(|number| format!("{name} {number}"));
    std::iter::once(name.to_string()).chain(numbered).take(10_000).find(free).unwrap_or_else(|| name.into())
}

/// Saves the options of a new world, which is generated the first time the server starts with it.
///
/// # Errors
///
/// Returns an error if the name is not allowed or taken, the seed is longer than 100 characters, or
/// the options cannot be written.
pub fn create(world: &NewWorld) -> Result<()> {
    check_name(&world.name)?;
    ensure!(is_free(&world.name)?, "there already is a world named \"{}\", or backups of one", world.name);
    ensure!(world.seed.chars().count() <= 100, "the seed is too long");
    write_file(&new_world_path(&world.name)?, &toml::to_string(world)?)
}

/// Renames a world's folders, backups and records.
///
/// # Errors
///
/// Returns an error if the new name is not allowed or taken, or a file cannot be renamed.
pub fn rename(from: &str, to: &str) -> Result<()> {
    check_name(to)?;
    let only_case = from.eq_ignore_ascii_case(to) && from != to;
    ensure!(only_case || is_free(to)?, "there already is a world named \"{to}\", or backups of one");
    let worlds = worlds_dir()?;
    for folder in folders(from)? {
        let suffix = folder.file_name().and_then(|name| name.to_str()).map_or("", |name| &name[from.len()..]).to_string();
        fs::rename(&folder, worlds.join(format!("{to}{suffix}"))).context("could not rename the world")?;
    }
    let backups = crate::server::backups_dir()?;
    if backups.join(from).is_dir() {
        fs::rename(backups.join(from), backups.join(to)).context("could not rename the world's backups")?;
    }
    if let Some(new) = new_world(from) {
        write_file(&new_world_path(to)?, &toml::to_string(&NewWorld { name: to.into(), ..new })?)?;
        fs::remove_file(new_world_path(from)?)?;
    }
    if last_used_path(from)?.exists() {
        fs::rename(last_used_path(from)?, last_used_path(to)?)?;
    }
    Ok(())
}

/// Deletes a world and keeps its backups.
///
/// # Errors
///
/// Returns an error if there is no such world or a folder cannot be moved.
pub fn delete(name: &str) -> Result<()> {
    ensure!(check_name(name).is_ok() || folders(name)?.iter().any(|path| path.is_dir()), "there is no such world");
    // Moving the folders first keeps a partly deleted world out of the list
    let staging = archive::new_staging("delete")?;
    for folder in folders(name)? {
        let target = staging.join(folder.file_name().unwrap_or_default());
        fs::rename(&folder, target).context("could not remove the world")?;
    }
    fs::remove_dir_all(&staging).ok();
    for path in [new_world_path(name)?, last_used_path(name)?] {
        fs::remove_file(path).ok();
    }
    Ok(())
}

/// Moves a checked world into the worlds folder, and replaces the world with that name.
///
/// If the new world cannot be moved into place, the previous one is put back.
///
/// # Errors
///
/// Returns an error if a folder cannot be moved.
pub fn install(layout: &import::Layout, name: &str) -> Result<()> {
    let worlds = worlds_dir()?;
    fs::create_dir_all(&worlds)?;
    let old = archive::new_staging("replaced")?;
    for folder in folders(name)? {
        fs::rename(&folder, old.join(folder.file_name().unwrap_or_default()))?;
    }
    let result = layout.folders().try_for_each(|(folder, suffix)| {
        fs::rename(folder, worlds.join(format!("{name}{suffix}"))).context("could not move the world into place")
    });
    if let Err(error) = result {
        for folder in folders(name)? {
            fs::remove_dir_all(folder)?;
        }
        for entry in fs::read_dir(&old)?.flatten() {
            fs::rename(entry.path(), worlds.join(entry.file_name()))?;
        }
        return Err(error);
    }
    fs::remove_dir_all(&old).ok();
    fs::remove_file(new_world_path(name)?).ok();
    fs::remove_file(last_used_path(name)?).ok();
    Ok(())
}

/// Prepares a world for a start, and returns the options it needs in `server.properties`.
///
/// The folders that Paper creates are converted for the other jar types. A world without saved
/// options is generated with the default ones.
///
/// # Errors
///
/// Returns an error if the world cannot be converted or its `level.dat` cannot be read.
pub fn prepare(name: &str, jar_type: JarType, released: &str) -> Result<Vec<(&'static str, String)>> {
    let folder = worlds_dir()?.join(name);
    if exists(name)? {
        if jar_type != JarType::Paper {
            join_dimensions(&folder)?;
            share_settings(&folder)?;
        }
        let hardcore = level::read(&folder)?.hardcore;
        return Ok(vec![("hardcore", hardcore.to_string())]);
    }
    // server.properties still has the seed of the previous world, so the defaults have to replace it
    let new = new_world(name).unwrap_or_else(|| NewWorld::named(name));
    let kind = if WorldKind::available(released).contains(&new.kind) { new.kind } else { WorldKind::Normal };
    Ok(vec![
        ("level-seed", new.seed),
        ("level-type", kind.property(released).into()),
        ("generator-settings", String::new()),
        ("generate-structures", new.structures.to_string()),
        ("hardcore", new.hardcore.to_string()),
    ])
}

/// Moves separate folders of the Nether and the End into the world, where Vanilla and Fabric look.
///
/// A dimension with terrain in both places is left as it is.
///
/// # Errors
///
/// Returns an error if a dimension cannot be moved.
pub fn join_dimensions(world: &Path) -> Result<()> {
    for (suffix, dimension) in PARTS {
        let mut part = world.as_os_str().to_os_string();
        part.push(suffix);
        let part = PathBuf::from(part);
        let (from, to) = (part.join(dimension), world.join(dimension));
        if !from.is_dir() {
            continue;
        }
        if to.exists() {
            if has_chunks(&to) {
                continue; // both contain terrain, and neither can be discarded
            }
            fs::remove_dir_all(&to)?;
        }
        fs::rename(&from, &to).context("could not move a dimension into the world")?;
        fs::remove_dir_all(&part).ok();
    }
    Ok(())
}

/// The settings that Paper keeps per dimension since version 26, and other servers once per world.
const SHARED: [&str; 6] = [
    "world_gen_settings.dat", "game_rules.dat", "scheduled_events.dat", "weather.dat", "wandering_trader.dat",
    "world_clocks.dat",
];
/// The folder with a world's or dimension's settings, relative to that world or dimension.
const DATA: &str = "data/minecraft";
/// The folder of the Overworld since version 26, relative to the world.
const OVERWORLD: &str = "dimensions/minecraft/overworld";

/// Moves the settings of the Overworld to where Vanilla and Fabric look, and deletes the copies of
/// the other dimensions.
///
/// Nothing happens if the world does not have separate settings.
///
/// # Errors
///
/// Returns an error if a file cannot be moved.
fn share_settings(world: &Path) -> Result<()> {
    if !has_split_settings(world) {
        return Ok(());
    }
    fs::create_dir_all(world.join(DATA))?;
    // `has_split_settings` looks for the first file, so an interrupted move is resumed
    for file in SHARED.iter().rev() {
        for other in ["the_nether", "the_end"] {
            fs::remove_file(world.join("dimensions/minecraft").join(other).join(DATA).join(file)).ok();
        }
        match fs::rename(world.join(OVERWORLD).join(DATA).join(file), world.join(DATA).join(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error).context("could not move the world's settings");
            }
            _ => {}
        }
    }
    Ok(())
}

/// Returns the name a file gets in a download, where the settings are moved like in
/// [`share_settings`].
///
/// Returns `None` for files to leave out.
pub fn shared_name(name: &str, world: &str) -> Option<String> {
    let Some((place, file)) = name.rsplit_once('/').filter(|(_, file)| SHARED.contains(file)) else {
        return Some(name.into());
    };
    let shared = format!("{world}/{DATA}");
    if place == format!("{world}/{OVERWORLD}/{DATA}") {
        return Some(format!("{shared}/{file}"));
    }
    let copy = place == shared || place.starts_with(&format!("{world}/dimensions/minecraft/the_")) && place.ends_with(DATA);
    (!copy).then(|| name.into())
}

/// Returns whether a world keeps its settings per dimension, as Paper does since version 26.
pub fn has_split_settings(world: &Path) -> bool {
    world.join(OVERWORLD).join(DATA).join(SHARED[0]).is_file()
}

/// Returns whether a world has folders that only Paper creates.
pub fn looks_like_paper(name: &str) -> bool {
    worlds_dir().is_ok_and(|dir| {
        has_split_settings(&dir.join(name))
            || PARTS.iter().any(|(suffix, dimension)| dir.join(format!("{name}{suffix}")).join(dimension).is_dir())
    })
}

/// Returns whether a dimension's folder contains region files.
fn has_chunks(dimension: &Path) -> bool {
    fs::read_dir(dimension.join("region")).is_ok_and(|mut files| files.next().is_some())
}

/// Creates a link to the world in the server folder for 1.2.5, which cannot use another folder.
///
/// For newer versions, an existing link is removed.
///
/// # Errors
///
/// Returns an error if something else has the link's name, or a file cannot be created or removed.
pub fn link_for_old_versions(server_dir: &Path, name: &str, released: &str) -> Result<()> {
    let link = server_dir.join(name);
    let is_link = link.is_symlink();
    if released >= "2012-07-25" {
        if is_link {
            fs::remove_file(&link)?;
        }
        return Ok(());
    }
    let target = Path::new(crate::server::WORLDS_DIR).join(name);
    fs::create_dir_all(server_dir.join(&target))?;
    if is_link {
        return Ok(());
    }
    if link.exists() {
        bail!("{} is in the way of the world, rename the world", link.display());
    }
    std::os::unix::fs::symlink(&target, &link).with_context(|| format!("could not create {}", link.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_folder_names() {
        for name in ["world", "My World 2", "a_b-c"] {
            assert!(check_name(name).is_ok(), "{name}");
        }
        for name in ["", "..", "a/b", ".hidden", "-rf", " a", "a ", "logs", "Plugins", "x_nether", "é", &"a".repeat(33)] {
            assert!(check_name(name).is_err(), "{name}");
        }
    }

    #[test]
    fn world_kinds_follow_the_version() {
        assert_eq!(WorldKind::available("2012-03-29").len(), 2);
        assert_eq!(WorldKind::available("2026-12-17").len(), 4);
        assert_eq!(WorldKind::LargeBiomes.property("2021-01-14"), "largebiomes");
        assert_eq!(WorldKind::LargeBiomes.property("2022-06-07T09:42:18+00:00"), "minecraft:large_biomes");
    }

    #[test]
    fn papers_settings_are_shared_again() {
        let dir = std::env::temp_dir().join(format!("mcserv-settings-{}", std::process::id()));
        let write = |name: &str, text: &str| {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat", "seed");
        write("dimensions/minecraft/overworld/data/minecraft/world_clocks.dat", "now");
        write("dimensions/minecraft/overworld/data/minecraft/raids.dat", "stays");
        write("dimensions/minecraft/the_nether/data/minecraft/world_gen_settings.dat", "copy");
        write("data/minecraft/world_clocks.dat", "old");
        assert!(has_split_settings(&dir));
        share_settings(&dir).unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
        assert_eq!(read("data/minecraft/world_gen_settings.dat").as_deref(), Some("seed"));
        assert_eq!(read("data/minecraft/world_clocks.dat").as_deref(), Some("now"));
        assert!(read("dimensions/minecraft/overworld/data/minecraft/raids.dat").is_some());
        assert_eq!(read("dimensions/minecraft/the_nether/data/minecraft/world_gen_settings.dat"), None);
        assert!(!has_split_settings(&dir));
        share_settings(&dir).unwrap(); // vanilla's own layout stays as it is
        assert!(read("data/minecraft/world_gen_settings.dat").is_some());
        fs::remove_dir_all(dir).unwrap();

        let shared = |name| shared_name(name, "w");
        assert_eq!(
            shared("w/dimensions/minecraft/overworld/data/minecraft/weather.dat").as_deref(),
            Some("w/data/minecraft/weather.dat")
        );
        assert_eq!(shared("w/data/minecraft/weather.dat"), None);
        assert_eq!(shared("w/dimensions/minecraft/the_end/data/minecraft/weather.dat"), None);
        assert_eq!(shared("w/data/minecraft/scoreboard.dat").as_deref(), Some("w/data/minecraft/scoreboard.dat"));
    }

    #[test]
    fn dimensions_move_back_into_the_world() {
        let dir = std::env::temp_dir().join(format!("mcserv-dimensions-{}", std::process::id()));
        fs::create_dir_all(dir.join("w/DIM1/region")).unwrap();
        fs::write(dir.join("w/DIM1/region/mine"), "keep").unwrap();
        fs::create_dir_all(dir.join("w_nether/DIM-1/region")).unwrap();
        fs::write(dir.join("w_nether/DIM-1/region/r.0.0.mca"), "x").unwrap();
        fs::create_dir_all(dir.join("w_the_end/DIM1/region")).unwrap();
        join_dimensions(&dir.join("w")).unwrap();
        assert!(dir.join("w/DIM-1/region/r.0.0.mca").is_file() && !dir.join("w_nether").exists());
        assert!(dir.join("w/DIM1/region/mine").is_file() && dir.join("w_the_end").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
