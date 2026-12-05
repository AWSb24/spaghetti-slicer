//! The print file of the Anycubic Photon Mono X (`.pwmx`), worked out from
//! print files that Anycubic Photon Workshop wrote for the user's printer
//! (see `docs/pwmx-format.md`). No description by Anycubic or anyone else
//! and no other program's source code was used.
//!
//! Little-endian throughout. The file starts with a table of where its four
//! parts lie, then the parts follow one after another: `HEADER` (the print
//! settings), `PREVIEW` (a small picture), `LAYERDEF` (one record per layer)
//! and the layer images, each run-length encoded with 4-bit grey levels.

use slicer_core::Mesh;
use slicer_core::thumbnail::{Style, render};

use crate::{SlaError, SlaPrint};

/// Size of the preview picture in pixels.
const PREVIEW: (u32, u32) = (224, 168);

/// Grams per millilitre written as the resin weight; the files examined
/// all use this ratio of weight to volume.
const RESIN_DENSITY: f64 = 1.1;

/// Longest run of the darkest or brightest grey level in one code.
const LONG_RUN: usize = 0xfff;

/// Longest run of any other grey level in one code.
const SHORT_RUN: usize = 0xf;

/// Writes `print` as a `.pwmx` file, with a preview of `mesh`. The same
/// print always gives the same bytes.
pub fn write_pwmx(print: &SlaPrint, mesh: &Mesh) -> Result<Vec<u8>, SlaError> {
    let settings = &print.settings;
    let (width, height) = (settings.resolution_x, settings.resolution_y);
    let layers: Vec<Vec<u8>> = print
        .layers
        .iter()
        .map(|layer| {
            let pixels = crate::raster::decode_png(&layer.png)
                .ok_or_else(|| SlaError::Output("a layer image cannot be read".into()))?;
            Ok(encode_layer(&pixels))
        })
        .collect::<Result<_, SlaError>>()?;

    let header_at = 0x30u32;
    let preview_at = header_at + 16 + 80;
    let preview_len = 12 + PREVIEW.0 * PREVIEW.1 * 2;
    let layerdef_at = preview_at + 16 + preview_len;
    let count = u32::try_from(layers.len()).map_err(|e| SlaError::Output(e.to_string()))?;
    let images_at = layerdef_at + 16 + 4 + 32 * count;

    let mut out = Vec::new();
    name(&mut out, "ANYCUBIC");
    for value in [1, 4, header_at, 0, preview_at, 0, layerdef_at, 0, images_at] {
        u32le(&mut out, value);
    }

    // HEADER: 80 bytes of settings.
    name(&mut out, "HEADER");
    u32le(&mut out, 80);
    let [pixel, _] = settings.pixel_size();
    let volume = print.stats.resin_volume_ml;
    for value in [
        pixel * 1000.0,
        settings.layer_height,
        settings.exposure_time,
        settings.light_off_delay,
        settings.bottom_exposure_time,
        f64::from(settings.bottom_layers),
        settings.lift_height,
        settings.lift_speed,
        settings.retract_speed,
        volume,
    ] {
        f32le(&mut out, value);
    }
    u32le(&mut out, settings.antialiasing);
    u32le(&mut out, width);
    u32le(&mut out, height);
    f32le(&mut out, volume * RESIN_DENSITY);
    f32le(&mut out, 0.0); // price
    u32le(&mut out, u32::from(b'$')); // currency sign
    u32le(&mut out, 0); // no settings per layer
    let seconds = print
        .stats
        .print_time_s
        .round()
        .clamp(0.0, f64::from(u32::MAX));
    u32le(&mut out, seconds as u32);
    u32le(&mut out, 0); // transition layers
    u32le(&mut out, 0);

    // PREVIEW: RGB565, rows from the top.
    name(&mut out, "PREVIEW");
    u32le(&mut out, preview_len);
    u32le(&mut out, PREVIEW.0);
    u32le(&mut out, 42); // as in every file examined
    u32le(&mut out, PREVIEW.1);
    let style = Style {
        background: [50, 50, 50, 255],
        ..Style::default()
    };
    for rgba in render(std::slice::from_ref(mesh), PREVIEW.0, PREVIEW.1, &style).chunks(4) {
        let [r, g, b] = [rgba[0], rgba[1], rgba[2]].map(u16::from);
        let rgb565 = (r >> 3) << 11 | (g >> 2) << 5 | b >> 3;
        out.extend_from_slice(&rgb565.to_le_bytes());
    }

    // LAYERDEF: where every image lies, and the motion and exposure of the
    // layer.
    name(&mut out, "LAYERDEF");
    u32le(&mut out, 4 + 32 * count);
    u32le(&mut out, count);
    let mut at = images_at;
    for (layer, image) in print.layers.iter().zip(&layers) {
        let len = u32::try_from(image.len()).map_err(|e| SlaError::Output(e.to_string()))?;
        u32le(&mut out, at);
        u32le(&mut out, len);
        f32le(&mut out, settings.lift_height);
        f32le(&mut out, settings.lift_speed);
        f32le(&mut out, layer.exposure_time);
        f32le(&mut out, settings.layer_height);
        u32le(&mut out, 0);
        u32le(&mut out, 0);
        at = at
            .checked_add(len)
            .ok_or_else(|| SlaError::Output("the print file would be larger than 4 GB".into()))?;
    }
    debug_assert_eq!(out.len(), images_at as usize);
    for image in layers {
        out.extend_from_slice(&image);
    }
    Ok(out)
}

/// Run-length codes of a layer image (8-bit grey, rows one after another;
/// runs go on across rows). The grey level is cut to 4 bits; a run of the
/// darkest or brightest level takes two bytes (level in the top 4 bits,
/// length in the other 12), a run of any other level one byte (level, then
/// a length of up to 15).
pub fn encode_layer(pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < pixels.len() {
        let level = level(pixels[i]);
        let longest = if level == 0 || level == 15 {
            LONG_RUN
        } else {
            SHORT_RUN
        };
        let mut run = 1;
        while i + run < pixels.len() && run < longest && self::level(pixels[i + run]) == level {
            run += 1;
        }
        if longest == LONG_RUN {
            out.push(level << 4 | (run >> 8) as u8);
            out.push((run & 0xff) as u8);
        } else {
            out.push(level << 4 | run as u8);
        }
        i += run;
    }
    out
}

/// The 4-bit level of an 8-bit grey value, rounded.
fn level(grey: u8) -> u8 {
    ((u16::from(grey) * 15 + 127) / 255) as u8
}

/// Writes `text` padded with zeros to 12 bytes.
fn name(out: &mut Vec<u8>, text: &str) {
    let mut field = [0u8; 12];
    field[..text.len()].copy_from_slice(text.as_bytes());
    out.extend_from_slice(&field);
}

fn u32le(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn f32le(out: &mut Vec<u8>, value: f64) {
    out.extend_from_slice(&(value as f32).to_le_bytes());
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Grey levels (0 to 15) of the layer image at `index` of a `.pwmx`
    /// file, with its width and height.
    pub(crate) fn read_layer(file: &[u8], index: usize) -> (u32, u32, Vec<u8>) {
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        let (width, height) = (u32_at(0x6c), u32_at(0x70));
        let layerdef = u32_at(0x24) as usize;
        let record = layerdef + 20 + 32 * index;
        let (at, len) = (u32_at(record) as usize, u32_at(record + 4) as usize);
        let data = &file[at..at + len];
        let mut levels = Vec::new();
        let mut i = 0;
        while i < data.len() {
            let level = data[i] >> 4;
            let run = if level == 0 || level == 15 {
                i += 2;
                usize::from(data[i - 2] & 0xf) << 8 | usize::from(data[i - 1])
            } else {
                i += 1;
                usize::from(data[i - 1] & 0xf)
            };
            levels.extend(std::iter::repeat_n(level, run));
        }
        (width, height, levels)
    }

    #[test]
    fn layers_round_trip_through_the_run_length_codes() {
        let mut pixels = vec![0u8; 5000];
        pixels.extend(std::iter::repeat_n(255, 9000));
        pixels.extend((0..=255).cycle().take(700));
        pixels.extend([128; 40]);
        let mut file = vec![0u8; 0x200];
        let codes = encode_layer(&pixels);
        // A minimal file around the codes: sizes and one layer record.
        file[0x24..0x28].copy_from_slice(&0x100u32.to_le_bytes());
        file[0x6c..0x70].copy_from_slice(&(pixels.len() as u32).to_le_bytes());
        file[0x70..0x74].copy_from_slice(&1u32.to_le_bytes());
        file[0x114..0x118].copy_from_slice(&0x200u32.to_le_bytes());
        file[0x118..0x11c].copy_from_slice(&(codes.len() as u32).to_le_bytes());
        file.extend_from_slice(&codes);
        let (_, _, levels) = read_layer(&file, 0);
        let expected: Vec<u8> = pixels.iter().map(|&p| level(p)).collect();
        assert_eq!(levels, expected);
        // Long dark and bright runs take two bytes per 4095 pixels.
        assert_eq!(&codes[..4], &[0x0f, 0xff, 0x03, 0x89]);
    }
}
