use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::cfgmaker::JarType;
use super::jarfinder::JarDownload;

pub const JAR_NAME: &str = "server.jar";
const INSTALLED_NAME: &str = ".mcserv.toml";

/// Records which jar is in the server directory, so it's only downloaded when it changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledJar {
    pub version: String,
    pub jar_type: JarType,
    pub java_version: u32,
    /// When this version came out, which decides how old servers need to be handled.
    pub released: String,
}

/// Returns the installed jar, or `None` if there isn't a usable one.
pub fn installed_jar(server_dir: &Path) -> Option<InstalledJar> {
    if !server_dir.join(JAR_NAME).is_file() {
        return None;
    }
    let text = fs::read_to_string(server_dir.join(INSTALLED_NAME)).ok()?;
    toml::from_str(&text).ok()
}

/// Downloads and verifies a jar. The current jar is only replaced once the new one checks out.
pub fn install_jar(
    server_dir: &Path,
    download: &JarDownload,
    installed: &InstalledJar,
    mut on_progress: impl FnMut(u64),
) -> Result<()> {
    let part_path = server_dir.join("server.jar.part");
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(None) // the default would abort slow downloads after 30 seconds
        .build()?;
    let mut response = client.get(&download.url).send()?.error_for_status()?;
    let mut file = File::create(&part_path)
        .with_context(|| format!("could not create {}", part_path.display()))?;

    let mut hasher = Sha1::new();
    let mut downloaded = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = response.read(&mut buffer).context("the download was interrupted")?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])?;
        hasher.update(&buffer[..count]);
        downloaded += count as u64;
        on_progress(downloaded);
    }
    file.sync_all()?;

    let sha1: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if sha1 != download.sha1 {
        fs::remove_file(&part_path).ok();
        bail!("the downloaded jar is corrupt (its checksum doesn't match Mojang's), try again");
    }

    // Drop the old record first, so a crash in between means a fresh download, not a wrong version
    let installed_path = server_dir.join(INSTALLED_NAME);
    if installed_path.exists() {
        fs::remove_file(&installed_path)?;
    }
    fs::rename(&part_path, server_dir.join(JAR_NAME))?;
    fs::write(&installed_path, toml::to_string_pretty(installed)?)?;
    Ok(())
}
