//! Preview picture stored inside a 3MF project file.
//!
//! Used for the list of recent projects: the thumbnail is read from the
//! project archive, decoded and uploaded as an egui texture.

use std::path::Path;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::platform;

/// Maximum accepted edge length of a preview picture in pixels.
const MAX_EDGE: u32 = 2048;

/// Names of the archive parts that may hold the preview picture, in order of
/// preference: our own projects first, then Orca Slicer / Bambu Studio.
const PART_NAMES: [&str; 2] = ["Metadata/thumbnail.png", "Metadata/plate_1.png"];

/// Loads the preview picture of the project at `path` as a texture.
///
/// Reads the file, takes the first available thumbnail part from the archive,
/// decodes it and uploads it as a texture named after the path. Returns `None`
/// if anything fails.
pub fn load(ctx: &egui::Context, path: &Path) -> Option<TextureHandle> {
    let bytes = platform::read(path).ok()?;
    let part = PART_NAMES
        .iter()
        .find_map(|name| slicer_formats::read_file(&bytes, name).ok().flatten())?;
    let image = decode(&part)?;
    Some(ctx.load_texture(
        path.to_string_lossy().into_owned(),
        image,
        TextureOptions::LINEAR,
    ))
}

/// Decodes PNG bytes into an RGBA color image.
///
/// Returns `None` if the data is not a PNG, if the picture is larger than
/// [`MAX_EDGE`] pixels in either direction, or if the color type is not
/// supported.
fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;

    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if width > MAX_EDGE || height > MAX_EDGE {
        return None;
    }

    let size = reader.output_buffer_size()?;
    let mut buffer = vec![0; size];
    let info = reader.next_frame(&mut buffer).ok()?;
    let data = &buffer[..info.buffer_size()];

    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::GrayscaleAlpha => {
            let mut expanded = Vec::with_capacity(data.len() / 2 * 4);
            for &[gray, alpha] in data.as_chunks::<2>().0 {
                expanded.extend_from_slice(&[gray, gray, gray, alpha]);
            }
            expanded
        }
        _ => return None,
    };

    Some(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &rgba,
    ))
}

#[cfg(test)]
mod tests {
    use super::decode;

    /// Data that is not a PNG must be rejected instead of panicking.
    #[test]
    fn rejects_what_is_not_a_picture() {
        assert!(decode(b"not a png").is_none());
    }
}
