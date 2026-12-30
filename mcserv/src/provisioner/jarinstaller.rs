//! Downloading and replacing the server jar.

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

/// The name of the server jar in the server folder.
pub const JAR_NAME: &str = "server.jar";
/// The name of the record of the installed jar in the state folder.
const INSTALLED_NAME: &str = "installed.toml";

/// The record of the jar in the server folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledJar {
    /// The Minecraft version of the jar.
    pub version: String,
    /// The kind of server software.
    pub jar_type: JarType,
    /// The lowest Java version that can run the jar.
    pub java_version: u32,
    /// The release date of the version.
    pub released: String,
    /// The build of the version, or an empty string for Vanilla.
    #[serde(default)]
    pub build: String,
}

/// Returns the record of the installed jar, or `None` if the jar or a valid record is missing.
pub fn installed_jar(server_dir: &Path) -> Option<InstalledJar> {
    if !server_dir.join(JAR_NAME).is_file() {
        return None;
    }
    let text = fs::read_to_string(server_dir.join(STATE_DIR).join(INSTALLED_NAME)).ok()?;
    toml::from_str(&text).ok()
}

/// Downloads a jar and puts it in the place of the current one.
///
/// The current jar stays in place until the download is complete and its checksum matches. Without
/// a checksum, the download has to be a readable zip archive.
///
/// `on_progress` receives the number of bytes downloaded and the total, which is 0 if it is not
/// known. An error from it cancels the download.
///
/// # Errors
///
/// Returns an error if the download fails, is cancelled or is damaged, or a file cannot be written.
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
        on_progress(downloaded, total)?; // an error from here cancels the download
    }
    file.sync_all()?;

    let intact = match &download.checksum {
        Checksum::Sha1(expected) => hex(&sha1.finalize()) == *expected,
        Checksum::Sha256(expected) => hex(&sha256.finalize()) == *expected,
        // A zip archive has its index at the end, so a partial jar cannot be opened
        Checksum::None => zip::ZipArchive::new(File::open(&part_path)?).is_ok(),
    };
    if !intact {
        fs::remove_file(&part_path).ok();
        bail!("the downloaded jar is damaged, try again");
    }

    // Without a record the jar is downloaded again, so a crash between these steps is harmless
    let installed_path = state_dir.join(INSTALLED_NAME);
    if installed_path.exists() {
        fs::remove_file(&installed_path)?;
    }
    fs::rename(&part_path, server_dir.join(JAR_NAME))?;
    fs::write(&installed_path, toml::to_string_pretty(installed)?)?;
    Ok(())
}

/// Formats bytes as lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
