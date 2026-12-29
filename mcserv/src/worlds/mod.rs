pub mod archive;
pub mod backups;
pub mod import;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::provisioner::cfgmaker::JarType;
use crate::server::{level, properties, state_dir, worlds_dir, write_file};

pub const DEFAULT_WORLD: &str = "world";
/// Paper versions before 26 keep the Nether and End in folders of their own next to the world.
const PARTS: [(&str, &str); 2] = [("_nether", "DIM-1"), ("_the_end", "DIM1")];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorldKind {
    #[default]
    Normal,
    Flat,
    LargeBiomes,
    Amplified,
}

impl WorldKind {
    /// The kinds a version can generate.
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

    pub fn label(self) -> &'static str {
        match self {
            WorldKind::Normal => "Normal",
            WorldKind::Flat => "Superflat",
            WorldKind::LargeBiomes => "Large biomes",
            WorldKind::Amplified => "Amplified",
        }
    }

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

/// What a world gets generated with, the first time it starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewWorld {
    pub name: String,
    pub seed: String,
    pub kind: WorldKind,
    pub structures: bool,
    pub hardcore: bool,
}

impl NewWorld {
    pub fn named(name: &str) -> Self {
        Self { name: name.into(), seed: String::new(), kind: WorldKind::Normal, structures: true, hardcore: false }
    }
}

/// The software a world was last opened with, for versions that don't write it down themselves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastUsed {
    pub version: String,
    pub released: String,
    pub jar_type: JarType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorldState {
    Ready,
    /// Generated the next time the server starts with it.
    New,
    /// The world is gone, but it still has backups.
    OnlyBackups,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct World {
    pub name: String,
    pub active: bool,
    pub state: WorldState,
    pub version: Option<String>,
    pub hardcore: bool,
    pub backups: usize,
}

/// Names become folder names, and 1.2.5 needs them free in the server's own folder too.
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

pub fn active_name(properties: &[(String, String)]) -> String {
    properties::get(properties, "level-name").filter(|name| !name.is_empty()).unwrap_or(DEFAULT_WORLD).into()
}

pub fn exists(name: &str) -> Result<bool> {
    Ok(worlds_dir()?.join(name).join("level.dat").is_file())
}

/// The folders that make up a world: its own, and its Nether and End if they're separate.
pub fn folders(name: &str) -> Result<Vec<PathBuf>> {
    let worlds = worlds_dir()?;
    let names = std::iter::once(name.to_string()).chain(PARTS.iter().map(|(suffix, _)| format!("{name}{suffix}")));
    Ok(names.map(|name| worlds.join(name)).filter(|path| path.is_dir()).collect())
}

pub fn list(active: &str) -> Result<Vec<World>> {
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
        });
    };
    names.iter().filter(|name| !is_part(name) && exists(name).unwrap_or(false)).for_each(|name| add(name, WorldState::Ready));
    folder_names(&new_worlds_dir()?).iter().filter_map(|name| name.strip_suffix(".toml")).for_each(|name| {
        add(name, WorldState::New);
    });
    add(active, WorldState::New);
    folder_names(&crate::server::backups_dir()?)
        .iter()
        .filter(|name| !backups::list(name).is_empty())
        .for_each(|name| add(name, WorldState::OnlyBackups));
    let mut worlds: Vec<World> = worlds.into_values().collect();
    worlds.sort_by_key(|world| (!world.active, world.state == WorldState::OnlyBackups));
    Ok(worlds)
}

fn folder_names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

fn new_worlds_dir() -> Result<PathBuf> {
    Ok(state_dir()?.join("new-worlds"))
}

fn new_world_path(name: &str) -> Result<PathBuf> {
    Ok(new_worlds_dir()?.join(format!("{name}.toml")))
}

fn new_world(name: &str) -> Option<NewWorld> {
    toml::from_str(&fs::read_to_string(new_world_path(name).ok()?).ok()?).ok()
}

fn last_used_path(name: &str) -> Result<PathBuf> {
    Ok(state_dir()?.join("last-used").join(format!("{name}.toml")))
}

pub fn last_used(name: &str) -> Option<LastUsed> {
    toml::from_str(&fs::read_to_string(last_used_path(name).ok()?).ok()?).ok()
}

pub fn set_last_used(name: &str, used: &LastUsed) -> Result<()> {
    write_file(&last_used_path(name)?, &toml::to_string(used)?)
}

/// Whether a name is free, ignoring case because some computers do too.
pub fn is_free(name: &str) -> Result<bool> {
    let same = |other: &String| other.trim_end_matches(".toml").eq_ignore_ascii_case(name);
    Ok(!folder_names(&worlds_dir()?).iter().any(same)
        && !folder_names(&new_worlds_dir()?).iter().any(same)
        && !folder_names(&crate::server::backups_dir()?).iter().any(same))
}

pub fn create(world: &NewWorld) -> Result<()> {
    check_name(&world.name)?;
    ensure!(is_free(&world.name)?, "there already is a world named \"{}\", or backups of one", world.name);
    ensure!(world.seed.chars().count() <= 100, "the seed is too long");
    write_file(&new_world_path(&world.name)?, &toml::to_string(world)?)
}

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

/// Deletes a world but keeps its backups.
pub fn delete(name: &str, active: bool) -> Result<()> {
    ensure!(check_name(name).is_ok() || folders(name)?.iter().any(|path| path.is_dir()), "there is no such world");
    // Moved out of the way first, so a half-deleted world never shows up in the list
    let staging = archive::new_staging("delete")?;
    for folder in folders(name)? {
        let target = staging.join(folder.file_name().unwrap_or_default());
        fs::rename(&folder, target).context("could not remove the world")?;
    }
    fs::remove_dir_all(&staging).ok();
    for path in [new_world_path(name)?, last_used_path(name)?] {
        fs::remove_file(path).ok();
    }
    if active {
        // Starting over gives a fresh world, not one with the previous world's seed
        write_file(&new_world_path(name)?, &toml::to_string(&NewWorld::named(name))?)?;
    }
    Ok(())
}

/// Moves a finished import or restored backup into the worlds folder, replacing what's there.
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

/// Gets the active world ready, and returns the options it needs in server.properties.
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
    let Some(new) = new_world(name) else { return Ok(vec![]) };
    let kind = if WorldKind::available(released).contains(&new.kind) { new.kind } else { WorldKind::Normal };
    Ok(vec![
        ("level-seed", new.seed),
        ("level-type", kind.property(released).into()),
        ("generator-settings", String::new()),
        ("generate-structures", new.structures.to_string()),
        ("hardcore", new.hardcore.to_string()),
    ])
}

/// Vanilla and Fabric look for the Nether and End inside the world, so put them back there.
/// Paper does the opposite by itself.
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
                continue; // both were used, leave them for the user to sort out
            }
            fs::remove_dir_all(&to)?;
        }
        fs::rename(&from, &to).context("could not move a dimension into the world")?;
        fs::remove_dir_all(&part).ok();
    }
    Ok(())
}

/// Since version 26, Paper gives every dimension its own copy of what others keep once per world.
/// Without the seed among them, vanilla doesn't even start.
const SHARED: [&str; 6] = [
    "world_gen_settings.dat", "game_rules.dat", "scheduled_events.dat", "weather.dat", "wandering_trader.dat",
    "world_clocks.dat",
];
const DATA: &str = "data/minecraft";
const OVERWORLD: &str = "dimensions/minecraft/overworld";

/// Moves those settings back to where vanilla and Fabric look. Paper does the opposite by itself.
fn share_settings(world: &Path) -> Result<()> {
    if !has_split_settings(world) {
        return Ok(());
    }
    fs::create_dir_all(world.join(DATA))?;
    // The seed goes last, so if this gets interrupted the next start picks it up again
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

/// The same for a download, given the names in it: where a file belongs, or `None` to leave it out.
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

/// Whether a world's settings are the way Paper keeps them.
pub fn has_split_settings(world: &Path) -> bool {
    world.join(OVERWORLD).join(DATA).join(SHARED[0]).is_file()
}

/// Whether a world is laid out the way only Paper does it.
pub fn looks_like_paper(name: &str) -> bool {
    worlds_dir().is_ok_and(|dir| {
        has_split_settings(&dir.join(name))
            || PARTS.iter().any(|(suffix, dimension)| dir.join(format!("{name}{suffix}")).join(dimension).is_dir())
    })
}

fn has_chunks(dimension: &Path) -> bool {
    fs::read_dir(dimension.join("region")).is_ok_and(|mut files| files.next().is_some())
}

/// 1.2.5 can't be told where worlds are kept, so give it a link that leads there.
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
