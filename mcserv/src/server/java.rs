//! Finding an installed Java version.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

/// The folder that contains the installed JDKs.
const JVM_DIR: &str = "/usr/lib/jvm";

/// Finds the oldest installed JDK that has at least the `required` version.
///
/// Returns its version and the path of its `java` program.
///
/// # Errors
///
/// Returns an error if the folder with the JDKs cannot be read, or none of them is new enough.
pub fn find_java(required: u32) -> Result<(u32, PathBuf)> {
    let installed: Vec<(u32, PathBuf)> = fs::read_dir(JVM_DIR)
        .with_context(|| format!("could not look for Java in {JVM_DIR}"))?
        .flatten()
        .filter_map(|entry| {
            let version = jdk_version(entry.file_name().to_str()?)?;
            let java = entry.path().join("bin/java");
            java.is_file().then_some((version, java))
        })
        .collect();
    let versions: Vec<u32> = installed.iter().map(|(version, _)| *version).collect();
    let version = pick_version(&versions, required).with_context(|| {
        format!("this Minecraft version needs Java {required} or newer, but only {versions:?} is installed")
    })?;
    installed
        .into_iter()
        .find(|(installed_version, _)| *installed_version == version)
        .context("no matching Java found")
}

/// Reads the version from a folder name such as `temurin-21-jdk-amd64` or `java-21-openjdk-armhf`.
fn jdk_version(folder: &str) -> Option<u32> {
    let version = folder.strip_prefix("temurin-").or_else(|| folder.strip_prefix("java-"))?;
    version.split('-').next()?.parse().ok()
}

/// Returns the lowest installed version that is at least the required one.
fn pick_version(installed: &[u32], required: u32) -> Option<u32> {
    installed.iter().copied().filter(|version| *version >= required).min()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_oldest_java_that_is_new_enough() {
        let installed = [25, 8, 21, 17];
        assert_eq!(pick_version(&installed, 8), Some(8));
        assert_eq!(pick_version(&installed, 16), Some(17));
        assert_eq!(pick_version(&installed, 25), Some(25));
        assert_eq!(pick_version(&installed, 26), None);
    }

    #[test]
    fn reads_jdk_folder_names() {
        assert_eq!(jdk_version("temurin-21-jdk-amd64"), Some(21));
        assert_eq!(jdk_version("java-21-openjdk-armhf"), Some(21));
        assert_eq!(jdk_version("java-1.21.0-openjdk-armhf"), None); // a link to the one above
        assert_eq!(jdk_version(".temurin-21-jdk-amd64.jinfo"), None);
    }
}
