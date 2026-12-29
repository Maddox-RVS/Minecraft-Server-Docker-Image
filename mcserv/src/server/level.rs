//! Reads what a world's level.dat says about it. See https://minecraft.wiki/w/Java_Edition_level_format

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;

const MAX_SIZE: u64 = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 512;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Level {
    /// The Minecraft version that last saved the world, which it only records since 1.9.
    pub version: Option<String>,
    pub hardcore: bool,
}

pub fn read(world: &Path) -> Result<Level> {
    let path = world.join("level.dat");
    let file = File::open(&path).with_context(|| format!("could not open {}", path.display()))?;
    let mut bytes = vec![];
    GzDecoder::new(file)
        .take(MAX_SIZE)
        .read_to_end(&mut bytes)
        .context("level.dat isn't from a Java Edition world, or it's damaged")?;
    parse(&bytes).context("level.dat is damaged")
}

fn parse(bytes: &[u8]) -> Result<Level> {
    let mut reader = Reader { bytes };
    ensure!(reader.byte()? == 10, "it doesn't start with a compound tag");
    reader.text()?;
    let root = reader.value(10, 0)?;
    let data = root.get("Data").context("it has no world data")?;
    let hardcore = data.get("difficulty_settings").and_then(|settings| settings.get("hardcore")).or(data.get("hardcore"));
    Ok(Level {
        version: data.get("Version").and_then(|version| version.get("Name")).and_then(Tag::text).map(String::from),
        hardcore: matches!(hardcore, Some(Tag::Number(number)) if *number != 0),
    })
}

/// Only keeps the kinds of values that are used, the rest is skipped.
enum Tag {
    Number(i64),
    Text(String),
    Compound(HashMap<String, Tag>),
    Other,
}

impl Tag {
    fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(tags) => tags.get(key),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Tag::Text(text) => Some(text),
            _ => None,
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.bytes.split_at_checked(count).context("it ends too early")?;
        self.bytes = rest;
        Ok(taken)
    }

    fn number(&mut self, size: usize) -> Result<i64> {
        let bytes = self.take(size)?;
        let start = if bytes[0] & 0x80 != 0 { -1 } else { 0 };
        Ok(bytes.iter().fold(start, |value, byte| value << 8 | i64::from(*byte)))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn length(&mut self) -> Result<usize> {
        usize::try_from(self.number(4)?).context("a list has a negative length")
    }

    fn text(&mut self) -> Result<String> {
        let length = self.number(2)? as u16;
        Ok(String::from_utf8_lossy(self.take(length.into())?).into_owned())
    }

    fn value(&mut self, kind: u8, depth: usize) -> Result<Tag> {
        ensure!(depth < MAX_DEPTH, "it's nested too deeply");
        Ok(match kind {
            1 => Tag::Number(self.number(1)?),
            2 => Tag::Number(self.number(2)?),
            3 => Tag::Number(self.number(4)?),
            4 => Tag::Number(self.number(8)?),
            5 => self.skip(4)?,
            6 => self.skip(8)?,
            7 => self.skip_list(1)?,
            8 => Tag::Text(self.text()?),
            9 => {
                let kind = self.byte()?;
                let length = self.length()?;
                ensure!(kind != 0 || length == 0, "a list has no type");
                for _ in 0..length {
                    self.value(kind, depth + 1)?;
                }
                Tag::Other
            }
            10 => {
                let mut tags = HashMap::new();
                loop {
                    match self.byte()? {
                        0 => break Tag::Compound(tags),
                        kind => {
                            let name = self.text()?;
                            tags.insert(name, self.value(kind, depth + 1)?);
                        }
                    }
                }
            }
            11 => self.skip_list(4)?,
            12 => self.skip_list(8)?,
            _ => bail!("it has an unknown kind of tag"),
        })
    }

    fn skip(&mut self, count: usize) -> Result<Tag> {
        self.take(count)?;
        Ok(Tag::Other)
    }

    fn skip_list(&mut self, item: usize) -> Result<Tag> {
        let length = self.length()?;
        self.skip(length.checked_mul(item).context("a list is too long")?)
    }
}

/// Builds a minimal level.dat for tests.
#[cfg(test)]
pub fn sample(version: Option<&str>, hardcore: bool) -> Vec<u8> {
    use std::io::Write;
    let text = |value: &str| [&(value.len() as u16).to_be_bytes(), value.as_bytes()].concat();
    let mut bytes = [vec![10], text(""), vec![10], text("Data")].concat();
    bytes.extend([vec![1], text("hardcore"), vec![u8::from(hardcore)]].concat());
    if let Some(version) = version {
        bytes.extend([vec![10], text("Version"), vec![8], text("Name"), text(version), vec![0]].concat());
    }
    bytes.extend([0, 0]);
    let mut encoder = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
    encoder.write_all(&bytes).unwrap();
    encoder.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpacked(version: Option<&str>, hardcore: bool) -> Vec<u8> {
        let mut bytes = vec![];
        GzDecoder::new(&sample(version, hardcore)[..]).read_to_end(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn reads_version_and_hardcore() {
        let level = parse(&unpacked(Some("1.21.11"), true)).unwrap();
        assert_eq!(level, Level { version: Some("1.21.11".into()), hardcore: true });
        assert_eq!(parse(&unpacked(None, false)).unwrap(), Level::default());
    }

    #[test]
    fn damaged_files_are_errors_not_crashes() {
        let bytes = unpacked(Some("1.21.11"), false);
        for end in 0..bytes.len() {
            assert!(parse(&bytes[..end]).is_err());
        }
        // A list claiming two billion entries, and lists nested without end
        assert!(parse(&[10, 0, 0, 9, 0, 1, b'a', 1, 0x7f, 0xff, 0xff, 0xff]).is_err());
        let nested = [vec![10, 0, 0, 9, 0, 1, b'a'], [9, 0, 0, 0, 1].repeat(10_000)].concat();
        assert!(parse(&nested).is_err());
    }
}
