//! What the list of recent projects shows of a project file: its picture,
//! read from the archive, and the time of its last change.

use std::path::Path;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::platform;

/// Maximum accepted edge length of a preview picture in pixels.
const MAX_EDGE: u32 = 2048;

/// Names of the archive parts that may hold the preview picture, in order of
/// preference: our own projects first, then the cover picture and the first
/// plate of Orca Slicer / Bambu Studio.
const PART_NAMES: [&str; 3] = [
    "Metadata/thumbnail.png",
    "Auxiliaries/.thumbnails/thumbnail_3mf.png",
    "Metadata/plate_1.png",
];

/// One recent project as the Home tab shows it.
pub struct RecentEntry {
    /// The picture stored in the file, if it has a usable one.
    pub picture: Option<TextureHandle>,
    /// When the file was changed last, in local time.
    pub date: Option<String>,
    /// Whether the file was there when it was read.
    pub exists: bool,
}

/// Reads what the Home tab shows of the project at `path`.
pub fn read(ctx: &egui::Context, path: &Path) -> RecentEntry {
    let metadata = std::fs::metadata(path);
    RecentEntry {
        picture: load(ctx, path),
        date: metadata
            .as_ref()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .map(local_time),
        exists: metadata.is_ok(),
    }
}

/// `time` as `2026-12-16 14:30:00` in the local time zone.
#[cfg(not(target_arch = "wasm32"))]
fn local_time(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// The browser has no files with dates, and lists no recent projects.
#[cfg(target_arch = "wasm32")]
fn local_time(_time: std::time::SystemTime) -> String {
    String::new()
}

/// Loads the picture of the project at `path` as a texture: the first part
/// of [`PART_NAMES`] that is a usable picture. `None` if there is none.
fn load(ctx: &egui::Context, path: &Path) -> Option<TextureHandle> {
    let bytes = platform::read(path).ok()?;
    let image = PART_NAMES.iter().find_map(|name| {
        let part = slicer_formats::read_file(&bytes, name).ok().flatten()?;
        decode(&part)
    })?;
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
