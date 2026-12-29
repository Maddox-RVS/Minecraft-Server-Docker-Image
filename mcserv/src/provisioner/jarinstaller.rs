use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use super::cfgmaker::JarType;
use super::http;
use super::jarfinder::{Checksum, JarDownload};
use crate::server::STATE_DIR;

pub const JAR_NAME: &str = "server.jar";
const INSTALLED_NAME: &str = "installed.toml";

/// Records which jar is in the server directory, so it's only downloaded when it changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledJar {
    pub version: String,
    pub jar_type: JarType,
    pub java_version: u32,
    /// When this version came out, which decides how old servers need to be handled.
    pub released: String,
    #[serde(default)]
    pub build: String,
}

/// Returns the installed jar, or `None` if there isn't a usable one.
pub fn installed_jar(server_dir: &Path) -> Option<InstalledJar> {
    if !server_dir.join(JAR_NAME).is_file() {
        return None;
    }
    let text = fs::read_to_string(server_dir.join(STATE_DIR).join(INSTALLED_NAME)).ok()?;
    toml::from_str(&text).ok()
}

/// Downloads and verifies a jar. The current jar is only replaced once the new one checks out.
pub fn install_jar(
    server_dir: &Path,
    download: &JarDownload,
    installed: &InstalledJar,
    mut on_progress: impl FnMut(u64, u64) -> Result<()>,
) -> Result<()> {
    let state_dir = server_dir.join(STATE_DIR);
    let part_path = state_dir.join("server.jar.part");
    let mut response = http::download_client()?.get(&download.url).send()?.error_for_status()?;
    let total = if download.size > 0 { download.size } else { response.content_length().unwrap_or(0) };
    let mut file = File::create(&part_path)
        .with_context(|| format!("could not create {}", part_path.display()))?;

    let (mut sha1, mut sha256) = (Sha1::new(), Sha256::new());
    let mut downloaded = 0;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = response.read(&mut buffer).context("the download was interrupted")?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])?;
        sha1.update(&buffer[..count]);
        sha256.update(&buffer[..count]);
        downloaded += count as u64;
        on_progress(downloaded, total)?; // which is also how it gets cancelled
    }
    file.sync_all()?;

    let intact = match &download.checksum {
        Checksum::Sha1(expected) => hex(&sha1.finalize()) == *expected,
        Checksum::Sha256(expected) => hex(&sha256.finalize()) == *expected,
        // Without a checksum, at least make sure it's a whole jar
        Checksum::None => zip::ZipArchive::new(File::open(&part_path)?).is_ok(),
    };
    if !intact {
        fs::remove_file(&part_path).ok();
        bail!("the downloaded jar is damaged, try again");
    }

    // Drop the old record first, so a crash in between means a fresh download, not a wrong version
    let installed_path = state_dir.join(INSTALLED_NAME);
    if installed_path.exists() {
        fs::remove_file(&installed_path)?;
    }
    fs::rename(&part_path, server_dir.join(JAR_NAME))?;
    fs::write(&installed_path, toml::to_string_pretty(installed)?)?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
