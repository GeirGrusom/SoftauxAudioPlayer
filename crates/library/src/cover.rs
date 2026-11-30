//! Cover art: which picture is used for a track, and decoding it.
//!
//! Pictures come out of files and are untrusted. They are decoded here, by
//! a memory-safe decoder, with limits on their dimensions.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{ImageReader, Limits};

use crate::tags::RawPicture;

/// A picture wider or taller than this is not decoded.
pub const MAX_DIMENSION: u32 = 10_000;

/// The most memory decoding one picture may take.
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;

/// An image file in a track's folder larger than this is not read.
pub const MAX_FOLDER_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// The names, without extension, an image in a track's folder is found by.
const FOLDER_NAMES: [&str; 3] = ["cover", "folder", "front"];
const FOLDER_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];

/// A decoded picture: rows of pixels from the top, four bytes each, red,
/// green, blue and alpha.
#[derive(Clone, PartialEq, Eq)]
pub struct CoverImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for CoverImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "CoverImage({}x{})", self.width, self.height)
    }
}

/// The picture used among those stored in a file: the front cover, or else
/// the first of the others.
pub fn choose(pictures: &[RawPicture]) -> Option<&RawPicture> {
    pictures
        .iter()
        .find(|picture| picture.front_cover)
        .or_else(|| pictures.first())
}

/// The image file in a folder that serves as cover for the tracks in it:
/// one named `cover`, `folder` or `front`, in that order, whatever the case
/// of its name.
pub fn folder_image(folder: &Path) -> Option<PathBuf> {
    let files: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    FOLDER_NAMES.iter().find_map(|wanted| {
        files
            .iter()
            .find(|file| {
                let stem = file.file_stem().and_then(|stem| stem.to_str());
                let extension = file.extension().and_then(|extension| extension.to_str());
                stem.is_some_and(|stem| stem.eq_ignore_ascii_case(wanted))
                    && extension.is_some_and(|extension| {
                        FOLDER_EXTENSIONS
                            .iter()
                            .any(|known| extension.eq_ignore_ascii_case(known))
                    })
            })
            .cloned()
    })
}

/// Decodes an encoded picture and scales it to fit a square of `size`
/// pixels, keeping its shape. A picture smaller than that is left as it is.
/// `None` for what cannot be decoded, or is larger than the limits.
pub fn decode(data: &[u8], size: u32) -> Option<CoverImage> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let size = size.max(1);
    let image = if image.width() > size || image.height() > size {
        image.resize(size, size, FilterType::Triangle)
    } else {
        image
    };
    let image = image.into_rgba8();
    Some(CoverImage {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use image::{ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;

    /// An encoded picture of one colour.
    pub fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        RgbaImage::from_pixel(width, height, Rgba(colour))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn picture(front_cover: bool, marker: u8) -> RawPicture {
        RawPicture {
            front_cover,
            data: vec![marker],
        }
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn front_cover_is_chosen_over_a_picture_stored_before_it() {
        let pictures = [picture(false, 1), picture(true, 2), picture(false, 3)];

        assert_eq!(choose(&pictures), Some(&pictures[1]));
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn first_picture_is_chosen_when_none_is_a_front_cover() {
        let pictures = [picture(false, 1), picture(false, 2)];

        assert_eq!(choose(&pictures), Some(&pictures[0]));
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn folder_image_named_cover_is_found_before_one_named_front() {
        let directory = TempDir::new().unwrap();
        for name in ["front.jpg", "Cover.PNG", "booklet.png"] {
            std::fs::write(directory.path().join(name), b"").unwrap();
        }

        assert_eq!(
            folder_image(directory.path()),
            Some(directory.path().join("Cover.PNG"))
        );
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn folder_without_an_image_by_one_of_the_names_has_no_folder_image() {
        let directory = TempDir::new().unwrap();
        std::fs::write(directory.path().join("booklet.png"), b"").unwrap();

        assert_eq!(folder_image(directory.path()), None);
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn picture_is_scaled_to_fit_the_size_asked_for_keeping_its_shape() {
        let image = decode(&png(400, 200, [10, 20, 30, 255]), 100).unwrap();

        assert_eq!((image.width, image.height), (100, 50));
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn picture_smaller_than_the_size_asked_for_keeps_its_size() {
        let image = decode(&png(40, 20, [10, 20, 30, 255]), 100).unwrap();

        assert_eq!((image.width, image.height), (40, 20));
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn decoded_picture_holds_the_pictures_pixels() {
        let image = decode(&png(2, 1, [10, 20, 30, 255]), 100).unwrap();

        assert_eq!(image.rgba, [10, 20, 30, 255, 10, 20, 30, 255]);
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn picture_wider_than_the_limit_is_not_decoded() {
        let wide = png(MAX_DIMENSION + 1, 1, [0, 0, 0, 255]);

        assert_eq!(decode(&wide, 100), None);
    }

    // nornheim: SOFT-25/AC6
    #[test]
    fn bytes_that_are_not_a_picture_are_not_decoded() {
        assert_eq!(decode(b"this is not an image", 100), None);
    }
}
