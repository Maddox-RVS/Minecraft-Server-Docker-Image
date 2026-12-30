//! The picture that players see next to the server in their list.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};

use super::server_dir;
use crate::provisioner::http;

/// The width and height that Minecraft needs.
const SIZE: u32 = 64;
/// The maximum size of a picture's file in bytes.
const MAX_FILE: u64 = 20 * 1024 * 1024;
/// The maximum width and height of a picture.
const MAX_SIDE: u32 = 12_000;
/// The maximum memory for reading a picture, in bytes.
const MAX_MEMORY: u64 = 256 * 1024 * 1024;
/// The release date of Minecraft 1.7.2, the first version with icons.
pub const FIRST_RELEASE: &str = "2013-10-22";

/// A picture that was made into an icon.
pub struct Icon {
    /// The icon as a PNG file.
    png: Vec<u8>,
    /// The width and height of the original picture.
    pub original: (u32, u32),
}

impl Icon {
    /// Makes an icon from the content of a picture's file.
    ///
    /// A picture that is not square gets transparent edges.
    ///
    /// # Errors
    ///
    /// Returns an error if the content is not a supported picture, is damaged, or is too big.
    pub fn new(content: &[u8]) -> Result<Self> {
        let mut reader = ImageReader::new(Cursor::new(content)).with_guessed_format()?;
        ensure!(reader.format().is_some(), "this isn't a picture that mcserv can read, use a PNG, JPG, WebP, GIF or BMP file");
        let mut limits = Limits::default();
        (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(MAX_SIDE), Some(MAX_SIDE), Some(MAX_MEMORY));
        reader.limits(limits);
        let read = || -> image::ImageResult<DynamicImage> {
            let mut decoder = reader.into_decoder()?;
            // Phones store photos sideways with a note on how to turn them
            let orientation = decoder.orientation()?;
            let mut picture = DynamicImage::from_decoder(decoder)?;
            picture.apply_orientation(orientation);
            Ok(picture)
        };
        let picture = read().map_err(|error| match error {
            image::ImageError::Limits(_) => anyhow::anyhow!("the picture is too big, use a smaller one"),
            _ => anyhow::anyhow!("the picture is damaged or incomplete"),
        })?;
        let original = (picture.width(), picture.height());
        // Small pictures are mostly pixel art, which has to stay sharp
        let filter = if original.0.max(original.1) < SIZE { FilterType::Nearest } else { FilterType::Lanczos3 };
        let small = picture.resize(SIZE, SIZE, filter).into_rgba8();
        let mut icon = RgbaImage::new(SIZE, SIZE);
        imageops::replace(&mut icon, &small, ((SIZE - small.width()) / 2).into(), ((SIZE - small.height()) / 2).into());
        let mut png = Cursor::new(vec![]);
        icon.write_to(&mut png, ImageFormat::Png)?;
        Ok(Self { png: png.into_inner(), original })
    }

    /// Makes an icon from a picture's file.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read, or in the same cases as [`Self::new`].
    pub fn open(file: &Path) -> Result<Self> {
        let metadata = fs::symlink_metadata(file).context("the upload is gone")?;
        ensure!(metadata.is_file(), "this isn't a picture, upload the picture itself");
        ensure!(metadata.len() <= MAX_FILE, "the picture is bigger than 20 MB, use a smaller one");
        Self::new(&fs::read(file)?)
    }

    /// Downloads a picture and makes an icon from it.
    ///
    /// # Errors
    ///
    /// Returns an error if the link is not valid or does not lead to a picture, or the download
    /// fails.
    pub fn download(link: &str) -> Result<Self> {
        let url = check_link(link)?;
        let Ok(reply) = http::client()?.get(url).send() else { bail!("the link can't be reached, check it for mistakes") };
        ensure!(reply.status().is_success(), "the link doesn't work, the website answered with {}", reply.status());
        let kind = reply.headers().get("content-type").and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        ensure!(!kind.starts_with("text/html"), "the link leads to a web page, right-click the picture there and copy its own address");
        let mut content = vec![];
        reply.take(MAX_FILE + 1).read_to_end(&mut content).context("the download was interrupted, try again")?;
        ensure!(content.len() as u64 <= MAX_FILE, "the picture is bigger than 20 MB, use a smaller one");
        Self::new(&content)
    }

    /// Puts the icon where Minecraft reads it when it starts.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be written.
    pub fn install(&self) -> Result<()> {
        let path = path()?;
        let new = path.with_extension("png.new");
        fs::write(&new, &self.png).and_then(|()| fs::rename(&new, &path)).context("could not save the icon")
    }
}

/// Checks that a text is a link to something on the web.
///
/// # Errors
///
/// Returns an error that tells how a link starts.
pub fn check_link(link: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(link).ok().filter(|url| matches!(url.scheme(), "http" | "https"));
    url.context("enter a link that starts with https://")
}

/// Returns the path of the icon.
///
/// # Errors
///
/// Returns an error if `HOME` is not set.
fn path() -> Result<PathBuf> {
    Ok(server_dir()?.join("server-icon.png"))
}

/// Returns whether the server has an icon.
pub fn exists() -> bool {
    path().is_ok_and(|path| path.is_file())
}

/// Deletes the icon.
///
/// # Errors
///
/// Returns an error if there is none or it cannot be deleted.
pub fn remove() -> Result<()> {
    fs::remove_file(path()?).context("could not remove the icon")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// Returns a red picture as a file of this format.
    fn picture(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let picture = DynamicImage::from(RgbaImage::from_pixel(width, height, Rgba([255, 0, 0, 255])));
        let mut file = Cursor::new(vec![]);
        DynamicImage::from(picture.into_rgb8()).write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    #[test]
    fn every_picture_becomes_a_small_square() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP, ImageFormat::Gif, ImageFormat::Bmp] {
            for (width, height) in [(64, 64), (300, 100), (16, 16), (5, 900), (2000, 1)] {
                let icon = Icon::new(&picture(width, height, format)).unwrap();
                assert_eq!(icon.original, (width, height));
                let result = image::load_from_memory_with_format(&icon.png, ImageFormat::Png).unwrap().into_rgba8();
                assert_eq!(result.dimensions(), (SIZE, SIZE), "{format:?} {width}x{height}");
                assert!(result.get_pixel(31, 31)[0] > 240, "{format:?} {width}x{height}");
                assert_eq!(result.get_pixel(0, 0)[3] == 255, width == height);
            }
        }
    }

    #[test]
    fn other_files_are_refused() {
        let error = |content: &[u8]| Icon::new(content).err().unwrap().to_string();
        assert!(error(b"hello").contains("isn't a picture"));
        assert!(error(b"").contains("isn't a picture"));
        let png = picture(200, 200, ImageFormat::Png);
        assert!(error(&png[..png.len() / 2]).contains("damaged"));
        assert!(error(&picture(MAX_SIDE + 1, 1, ImageFormat::Png)).contains("too big"));
        assert!(check_link("example.com/a.png").is_err() && check_link("file:///etc/passwd").is_err());
        assert!(check_link("https://example.com/a.png").is_ok());
    }
}
