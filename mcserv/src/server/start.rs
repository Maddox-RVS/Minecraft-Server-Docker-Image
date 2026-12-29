use std::fs::{self, File};
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::log::{self, LogFollower};
use super::{files, java, log4shell, server_dir, session};
use crate::provisioner::cfgmaker::{self, Config};
use crate::provisioner::jarinstaller::{self, InstalledJar};
use crate::provisioner::{get_jar_download_from_jar_info_url, get_jar_versions};

/// Minecraft logs this once players can join.
pub const READY_TEXT: &str = "Done (";
const LAUNCHED_NAME: &str = ".mcserv-launched.toml";
const LOCK_NAME: &str = ".mcserv.lock";

#[derive(Debug)]
pub enum Progress {
    ConfigCreated(Config),
    Message(String),
    Download { done: u64, total: u64 },
    /// From here on the server keeps going on its own.
    Launched,
    Log(String),
}

/// Prepares the server and starts it in the background, returning once it's ready for players.
pub fn start(report: impl Fn(Progress)) -> Result<()> {
    let dir = server_dir()?;
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;

    // Held until the server is ready, so two logins can't start it at the same time
    let lock = File::create(dir.join(LOCK_NAME))?;
    if lock.try_lock().is_err() {
        bail!("the server is already being started from another login");
    }
    if session::is_running()? {
        bail!("the server is already running");
    }

    let config = match cfgmaker::load_config()? {
        Some(config) => config,
        None => {
            let versions = get_jar_versions().context("could not get the version list from Mojang")?;
            let config = cfgmaker::generate_config(&versions)?;
            report(Progress::ConfigCreated(config.clone()));
            config
        }
    };

    let jar = match jarinstaller::installed_jar(&dir) {
        Some(jar) if jar.version == config.server.version && jar.jar_type == config.server.jar_type => jar,
        _ => download_jar(&dir, &config, &report)?,
    };
    let (java_version, java) = java::find_java(jar.java_version)?;

    // With these in place Minecraft doesn't need a separate first run to generate them
    files::accept_eula(&dir)?;
    files::apply_gameplay(&dir, &config.gameplay, &jar.released)?;

    let (world, world_exists) = files::world(&dir)?;
    let action = if world_exists { "Loading" } else { "Creating" };
    report(Progress::Message(format!("{action} world \"{world}\" with Java {java_version}")));

    files::link_world(&dir, &world, &jar.released)?;
    let mut log = LogFollower::new(log::path(&dir, &jar.released));
    session::launch(&dir, &java, &log4shell::protect(&dir, &jar.released)?)?;
    fs::write(dir.join(LAUNCHED_NAME), toml::to_string_pretty(&config)?)?;
    report(Progress::Launched);
    wait_until_ready(&dir, &mut log, &report)
}

pub fn launched_config(server_dir: &Path) -> Option<Config> {
    toml::from_str(&fs::read_to_string(server_dir.join(LAUNCHED_NAME)).ok()?).ok()
}

fn wait_until_ready(dir: &Path, log: &mut LogFollower, report: &impl Fn(Progress)) -> Result<()> {
    loop {
        // Checked before reading, so the last lines of a crashed server aren't missed
        let running = session::is_running()?;
        for line in log.new_lines() {
            let ready = line.contains(READY_TEXT);
            report(Progress::Log(line));
            if ready {
                return Ok(());
            }
        }
        if !running {
            let errors = fs::read_to_string(dir.join(session::ERROR_LOG)).unwrap_or_default();
            errors.lines().for_each(|line| report(Progress::Log(line.into())));
            bail!("the server stopped while starting");
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn download_jar(dir: &Path, config: &Config, report: &impl Fn(Progress)) -> Result<InstalledJar> {
    let version = &config.server.version;
    report(Progress::Message(format!("Downloading Minecraft {version}")));
    let versions = get_jar_versions().context("could not get the version list from Mojang")?;
    let found = versions
        .iter()
        .find(|candidate| candidate.version_id == *version)
        .with_context(|| format!("Minecraft version \"{version}\" doesn't exist"))?;
    let download = get_jar_download_from_jar_info_url(&found.jar_info_url)
        .with_context(|| format!("could not get the download for {version}"))?;
    java::find_java(download.java_version)?; // don't download a jar that can't run here

    let jar = InstalledJar {
        version: version.clone(),
        jar_type: config.server.jar_type,
        java_version: download.java_version,
        released: found.released.clone(),
    };
    jarinstaller::install_jar(dir, &download, &jar, |done| {
        report(Progress::Download { done, total: download.size });
    })?;
    Ok(jar)
}
