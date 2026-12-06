//! A decoder for baseline JPEG images (ITU-T T.81: sequential DCT,
//! Huffman coding, 8 bits per sample), as 3MF textures use them. It works
//! in integer arithmetic only, with a fixed table of cosines, so that every
//! platform decodes exactly the same pixels: decoders that compute with
//! floating point or tune their rounding to the processor may give a pixel
//! another colour, and with it a triangle another extruder.
//!
//! Greyscale (one component) and YCbCr (three components, as JFIF has
//! them) are read, with any sampling factors from 1 to 4; chroma is
//! upsampled by repeating samples. Progressive, lossless, arithmetic-coded
//! and 12-bit images, and four components (CMYK), are refused.

/// Natural order of the coefficients in zig-zag order.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// `cos(k π / 16)` for k from 0 to 8, times 4096 and rounded; the first is
/// further divided by √2, the factor of the constant term in the IDCT.
const COS: [i64; 9] = [2896, 4017, 3784, 3406, 2896, 2276, 1567, 799, 0];

/// A decoded image: width, height and RGB pixels row by row from the top.
pub(crate) type Decoded = (usize, usize, Vec<[u8; 3]>);

/// A Huffman table as T.81 F.2.2.3 decodes with it.
#[derive(Debug, Clone, Default)]
struct Huffman {
    /// For every code length from 1 to 16: the largest code (-1 for none),
    /// the first code and the index of its value.
    max: [i32; 17],
    min: [i32; 17],
    first: [usize; 17],
    values: Vec<u8>,
}

impl Huffman {
    fn new(counts: &[u8; 16], values: Vec<u8>) -> Result<Self, String> {
        let mut table = Self {
            max: [-1; 17],
            values,
            ..Self::default()
        };
        let (mut code, mut index) = (0i32, 0usize);
        for length in 1..=16 {
            let count = usize::from(counts[length - 1]);
            table.first[length] = index;
            table.min[length] = code;
            if count > 0 {
                code += count as i32;
                index += count;
                table.max[length] = code - 1;
            }
            if code > 1 << length {
                return Err("a Huffman table has too many codes".to_string());
            }
            code <<= 1;
        }
        Ok(table)
    }
}

/// One component of the frame.
#[derive(Debug, Clone)]
struct Component {
    id: u8,
    h: usize,
    v: usize,
    table: usize,
    /// Samples, `stride` wide, padded to whole MCUs.
    samples: Vec<u8>,
    stride: usize,
    /// DC prediction in a scan.
    dc: i32,
}

/// Reads the entropy-coded data of a scan, without the stuffed zero bytes,
/// up to the next marker.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buffer: u32,
    count: u32,
}

impl Bits<'_> {
    fn bit(&mut self) -> u32 {
        if self.count == 0 {
            let mut byte = 0;
            if let Some(&b) = self.data.get(self.at) {
                if b != 0xFF {
                    byte = b;
                    self.at += 1;
                } else if self.data.get(self.at + 1) == Some(&0) {
                    byte = 0xFF;
                    self.at += 2;
                }
                // A marker: zeros from here on, the marker stays.
            }
            self.buffer = u32::from(byte);
            self.count = 8;
        }
        self.count -= 1;
        (self.buffer >> self.count) & 1
    }

    fn bits(&mut self, n: u32) -> i32 {
        let mut value = 0;
        for _ in 0..n {
            value = (value << 1) | self.bit() as i32;
        }
        value
    }

    fn decode(&mut self, table: &Huffman) -> Result<u8, String> {
        let mut code = 0i32;
        for length in 1..=16 {
            code = (code << 1) | self.bit() as i32;
            if code <= table.max[length] {
                let index = table.first[length] + (code - table.min[length]) as usize;
                return table
                    .values
                    .get(index)
                    .copied()
                    .ok_or_else(|| "a Huffman code has no value".to_string());
            }
        }
        Err("a Huffman code is not in its table".to_string())
    }

    /// The value of `size` bits (T.81 F.2.2.1, EXTEND).
    fn receive(&mut self, size: u8) -> i32 {
        if size == 0 {
            return 0;
        }
        let size = u32::from(size.min(16));
        let value = self.bits(size);
        if value < 1 << (size - 1) {
            value - (1 << size) + 1
        } else {
            value
        }
    }

    /// Goes past the restart marker that should come next.
    fn restart(&mut self) {
        self.count = 0;
        while let Some(&b) = self.data.get(self.at) {
            self.at += 1;
            if b == 0xFF
                && let Some(&m) = self.data.get(self.at)
                && (0xD0..=0xD7).contains(&m)
            {
                self.at += 1;
                return;
            }
        }
    }
}

/// The 8×8 samples of a block of coefficients in natural order: the
/// inverse DCT in integers, level-shifted and clamped.
fn idct(coefficients: &[i64; 64]) -> [u8; 64] {
    let cos = |x: usize, u: usize| -> i64 {
        let a = ((2 * x + 1) * u) % 32;
        match a {
            0 if u == 0 => COS[0],
            0..=8 => COS[a],
            9..=16 => -COS[16 - a],
            17..=24 => -COS[a - 16],
            _ => COS[32 - a],
        }
    };
    // Columns first, kept at 4096 times their value.
    let mut columns = [0i64; 64];
    for x in 0..8 {
        for y in 0..8 {
            columns[y * 8 + x] = (0..8).map(|v| coefficients[v * 8 + x] * cos(y, v)).sum();
        }
    }
    let mut out = [0u8; 64];
    for y in 0..8 {
        for x in 0..8 {
            let sum: i64 = (0..8).map(|u| columns[y * 8 + u] * cos(x, u)).sum();
            // Both passes scaled by 4096, and the 1/4 of the 2D IDCT.
            let value = ((sum + (1 << 25)) >> 26) + 128;
            out[y * 8 + x] = value.clamp(0, 255) as u8;
        }
    }
    out
}

/// Reads a big-endian u16 at `at`.
fn word(bytes: &[u8], at: usize) -> Result<usize, String> {
    match bytes.get(at..at + 2) {
        Some(&[a, b]) => Ok(usize::from(a) << 8 | usize::from(b)),
        _ => Err("the image data is incomplete".to_string()),
    }
}

/// Decodes a baseline JPEG image of at most `max_pixels` pixels to RGB.
pub(crate) fn decode(bytes: &[u8], max_pixels: u64) -> Result<Decoded, String> {
    if bytes.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err("not a JPEG image".to_string());
    }
    let incomplete = || "the image data is incomplete".to_string();
    let mut quant = [[0i64; 64]; 4];
    let mut dc_tables: [Option<Huffman>; 4] = Default::default();
    let mut ac_tables: [Option<Huffman>; 4] = Default::default();
    let mut components: Vec<Component> = Vec::new();
    let (mut width, mut height) = (0usize, 0usize);
    let (mut hmax, mut vmax) = (1usize, 1usize);
    let mut restart = 0usize;
    let mut at = 2;
    loop {
        // Fill bytes before a marker are allowed.
        while bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        if bytes.get(at) != Some(&0xFF) {
            return Err(incomplete());
        }
        let marker = *bytes.get(at + 1).ok_or_else(incomplete)?;
        at += 2;
        if marker == 0xD9 {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        let length = word(bytes, at)?;
        let segment = bytes.get(at + 2..at + length).ok_or_else(incomplete)?;
        if length < 2 {
            return Err(incomplete());
        }
        match marker {
            // DQT
            0xDB => {
                let mut s = segment;
                while let Some((&pq, rest)) = s.split_first() {
                    let (precision, table) = (pq >> 4, usize::from(pq & 15));
                    let size = if precision == 0 { 64 } else { 128 };
                    let values = rest.get(..size).ok_or_else(incomplete)?;
                    let target = quant.get_mut(table).ok_or("bad table")?;
                    for k in 0..64 {
                        target[k] = if precision == 0 {
                            i64::from(values[k])
                        } else {
                            i64::from(values[2 * k]) << 8 | i64::from(values[2 * k + 1])
                        };
                    }
                    s = &rest[size..];
                }
            }
            // DHT
            0xC4 => {
                let mut s = segment;
                while let Some((&tc, rest)) = s.split_first() {
                    let counts: [u8; 16] = rest
                        .get(..16)
                        .and_then(|c| c.try_into().ok())
                        .ok_or_else(incomplete)?;
                    let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
                    let values = rest.get(16..16 + total).ok_or_else(incomplete)?.to_vec();
                    let table = Huffman::new(&counts, values)?;
                    let slot = usize::from(tc & 15);
                    let tables = if tc >> 4 == 0 {
                        &mut dc_tables
                    } else {
                        &mut ac_tables
                    };
                    *tables.get_mut(slot).ok_or("bad table")? = Some(table);
                    s = &rest[16 + total..];
                }
            }
            // DRI
            0xDD => restart = word(segment, 0)?,
            // SOF0 and SOF1: baseline and extended sequential, Huffman.
            0xC0 | 0xC1 => {
                if segment.first() != Some(&8) {
                    return Err("only 8-bit JPEG images are read".to_string());
                }
                height = word(segment, 1)?;
                width = word(segment, 3)?;
                let count = usize::from(*segment.get(5).ok_or_else(incomplete)?);
                if width == 0 || height == 0 {
                    return Err("an image without pixels or with its height later".to_string());
                }
                if (width as u64) * (height as u64) > max_pixels {
                    return Err(format!("{width} x {height} pixels, more than {max_pixels}"));
                }
                if count != 1 && count != 3 {
                    return Err(format!("JPEG images with {count} components are not read"));
                }
                for c in 0..count {
                    let s = segment.get(6 + 3 * c..9 + 3 * c).ok_or_else(incomplete)?;
                    let (h, v) = (usize::from(s[1] >> 4), usize::from(s[1] & 15));
                    if !(1..=4).contains(&h) || !(1..=4).contains(&v) || s[2] > 3 {
                        return Err("bad sampling factors".to_string());
                    }
                    components.push(Component {
                        id: s[0],
                        h,
                        v,
                        table: usize::from(s[2]),
                        samples: Vec::new(),
                        stride: 0,
                        dc: 0,
                    });
                }
                hmax = components.iter().map(|c| c.h).max().unwrap_or(1);
                vmax = components.iter().map(|c| c.v).max().unwrap_or(1);
                let (mcus_x, mcus_y) = (width.div_ceil(8 * hmax), height.div_ceil(8 * vmax));
                for c in &mut components {
                    c.stride = mcus_x * c.h * 8;
                    c.samples = vec![0; c.stride * mcus_y * c.v * 8];
                }
            }
            0xC2 | 0xC6 | 0xCA | 0xCE => {
                return Err("progressive JPEG images are not read".to_string());
            }
            0xC3 | 0xC5 | 0xC7 | 0xC9 | 0xCB | 0xCD | 0xCF => {
                return Err("only baseline JPEG images are read".to_string());
            }
            // SOS
            0xDA => {
                if components.is_empty() {
                    return Err("a scan before the frame".to_string());
                }
                let count = usize::from(*segment.first().ok_or_else(incomplete)?);
                let mut scan = Vec::new();
                for k in 0..count {
                    let s = segment.get(1 + 2 * k..3 + 2 * k).ok_or_else(incomplete)?;
                    let index = components
                        .iter()
                        .position(|c| c.id == s[0])
                        .ok_or("a scan names no component of the frame")?;
                    let dc = dc_tables[usize::from(s[1] >> 4) & 3].clone();
                    let ac = ac_tables[usize::from(s[1] & 15) & 3].clone();
                    match (dc, ac) {
                        (Some(dc), Some(ac)) => scan.push((index, dc, ac)),
                        _ => return Err("a scan uses a Huffman table not given".to_string()),
                    }
                }
                if scan.is_empty() {
                    return Err("a scan without components".to_string());
                }
                let mut bits = Bits {
                    data: bytes.get(at + length..).ok_or_else(incomplete)?,
                    at: 0,
                    buffer: 0,
                    count: 0,
                };
                decode_scan(
                    &mut bits,
                    &mut components,
                    &scan,
                    &quant,
                    (width, height, hmax, vmax),
                    restart,
                )?;
                at += length + bits.at;
                // On to the next marker.
                while at + 1 < bytes.len()
                    && !(bytes[at] == 0xFF
                        && bytes[at + 1] != 0
                        && !(0xD0..=0xD7).contains(&bytes[at + 1]))
                {
                    at += 1;
                }
                continue;
            }
            _ => {}
        }
        at += length;
    }
    if components.is_empty() {
        return Err("a JPEG image without a frame".to_string());
    }
    // Every pixel takes each component at its centre, between the samples
    // around it (linearly, in integers), as T.81 A.1.1 places them.
    let sample = |c: &Component, x: usize, y: usize| -> u8 {
        let axis = |at: usize, own: usize, most: usize, size: usize| {
            // In units of 1 / (2 most) of a sample.
            let position = ((2 * at + 1) * own) as i64 - most as i64;
            let unit = 2 * most as i64;
            let low = position.div_euclid(unit);
            let weight = position - low * unit;
            let last = (size * own).div_ceil(most).max(1) as i64 - 1;
            let (low, high) = (low.clamp(0, last), (low + 1).clamp(0, last));
            (low as usize, high as usize, weight, unit)
        };
        let (x0, x1, wx, ux) = axis(x, c.h, hmax, width);
        let (y0, y1, wy, uy) = axis(y, c.v, vmax, height);
        let at = |x: usize, y: usize| i64::from(c.samples[y * c.stride + x]);
        let row = |y: usize| at(x0, y) * (ux - wx) + at(x1, y) * wx;
        let sum = row(y0) * (uy - wy) + row(y1) * wy;
        ((sum + ux * uy / 2) / (ux * uy)) as u8
    };
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            pixels.push(match components.as_slice() {
                [grey] => [sample(grey, x, y); 3],
                [luma, cb, cr] => {
                    let l = i64::from(sample(luma, x, y)) << 16;
                    let b = i64::from(sample(cb, x, y)) - 128;
                    let r = i64::from(sample(cr, x, y)) - 128;
                    let channel = |v: i64| ((v + 32768) >> 16).clamp(0, 255) as u8;
                    [
                        channel(l + 91881 * r),
                        channel(l - 22554 * b - 46802 * r),
                        channel(l + 116130 * b),
                    ]
                }
                _ => [0; 3],
            });
        }
    }
    Ok((width, height, pixels))
}

/// Decodes one scan of `scan` (the components with their DC and AC
/// tables) into the samples of the components.
fn decode_scan(
    bits: &mut Bits,
    components: &mut [Component],
    scan: &[(usize, Huffman, Huffman)],
    quant: &[[i64; 64]; 4],
    (width, height, hmax, vmax): (usize, usize, usize, usize),
    restart: usize,
) -> Result<(), String> {
    for (index, _, _) in scan {
        components[*index].dc = 0;
    }
    // One component alone goes block by block over its own size;
    // several go MCU by MCU.
    let (mcus_x, mcus_y, single) = match scan {
        [(index, _, _)] => {
            let c = &components[*index];
            let w = (width * c.h).div_ceil(hmax);
            let h = (height * c.v).div_ceil(vmax);
            (w.div_ceil(8), h.div_ceil(8), true)
        }
        _ => (width.div_ceil(8 * hmax), height.div_ceil(8 * vmax), false),
    };
    let mut coefficients = [0i64; 64];
    let mut done = 0usize;
    for my in 0..mcus_y {
        for mx in 0..mcus_x {
            if restart > 0 && done > 0 && done.is_multiple_of(restart) {
                bits.restart();
                for (index, _, _) in scan {
                    components[*index].dc = 0;
                }
            }
            done += 1;
            for (index, dc, ac) in scan {
                let c = &mut components[*index];
                let (bh, bv) = if single { (1, 1) } else { (c.h, c.v) };
                let q = &quant[c.table];
                for by in 0..bv {
                    for bx in 0..bh {
                        coefficients.fill(0);
                        let size = bits.decode(dc)?;
                        c.dc = c.dc.wrapping_add(bits.receive(size));
                        coefficients[0] = i64::from(c.dc) * q[0];
                        let mut k = 1;
                        while k < 64 {
                            let rs = bits.decode(ac)?;
                            let (run, size) = (usize::from(rs >> 4), rs & 15);
                            if size == 0 {
                                if run == 15 {
                                    k += 16;
                                    continue;
                                }
                                break;
                            }
                            k += run;
                            if k > 63 {
                                return Err("a block has too many coefficients".to_string());
                            }
                            coefficients[ZIGZAG[k]] = i64::from(bits.receive(size)) * q[k];
                            k += 1;
                        }
                        let block = idct(&coefficients);
                        let (x0, y0) = if single {
                            (mx * 8, my * 8)
                        } else {
                            ((mx * c.h + bx) * 8, (my * c.v + by) * 8)
                        };
                        for (row, line) in block.as_chunks::<8>().0.iter().enumerate() {
                            let start = (y0 + row) * c.stride + x0;
                            if let Some(target) = c.samples.get_mut(start..start + 8) {
                                target.copy_from_slice(line);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Decodes a test image and compares it with the pixels libjpeg (by
    /// way of Pillow) decodes from it: no channel more than 4 apart.
    fn close_to_reference(name: &str, jpeg: &[u8], reference: &[u8]) -> Vec<u8> {
        let (_, _, pixels) = decode(jpeg, 1 << 24).unwrap();
        let flat: Vec<u8> = pixels.iter().flatten().copied().collect();
        assert_eq!(flat.len(), reference.len(), "{name}");
        let worst = flat
            .iter()
            .zip(reference)
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(worst.unwrap() <= 4, "{name}: {worst:?}");
        flat
    }

    #[test]
    fn images_decode_as_libjpeg_decodes_them() {
        let cases: [(&str, &[u8], &[u8]); 3] = [
            (
                "4:2:0",
                include_bytes!("testdata/gradient-420.jpg"),
                include_bytes!("testdata/gradient-420.rgb"),
            ),
            (
                "4:2:2, restarts, optimised tables",
                include_bytes!("testdata/gradient-422-restart.jpg"),
                include_bytes!("testdata/gradient-422-restart.rgb"),
            ),
            (
                "grey, restarts",
                include_bytes!("testdata/grey-restart.jpg"),
                include_bytes!("testdata/grey-restart.rgb"),
            ),
        ];
        for (name, jpeg, reference) in cases {
            close_to_reference(name, jpeg, reference);
        }
        // Exactly the same pixels on every platform.
        let flat = close_to_reference(
            "4:2:0",
            include_bytes!("testdata/gradient-420.jpg"),
            include_bytes!("testdata/gradient-420.rgb"),
        );
        let hash = flat.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        assert_eq!(hash, 566_679_761_222_459_695);
    }

    #[test]
    fn other_jpeg_images_are_refused() {
        let progressive = include_bytes!("testdata/progressive.jpg");
        let error = decode(progressive, 1 << 24).unwrap_err();
        assert_eq!(error, "progressive JPEG images are not read");
        let gradient = include_bytes!("testdata/gradient-420.jpg");
        assert!(decode(gradient, 100).unwrap_err().contains("more than 100"));
        assert!(decode(&gradient[..300], 1 << 24).is_err());
        // Broken images never panic.
        let mut state = 0x2545_f491_4f6c_dd1d;
        for _ in 0..500 {
            let _ = decode(&crate::mutate(gradient, &mut state), 1 << 24);
        }
    }

    #[test]
    fn the_inverse_dct_of_a_constant_block_is_flat() {
        // A DC coefficient of 8 * 50 is a block of 50 above the mid grey.
        let mut block = [0i64; 64];
        block[0] = 400;
        assert!(idct(&block).iter().all(|&s| s == 178));
        // One horizontal cosine: the columns are equal, the rows swing.
        block[1] = 200;
        let out = idct(&block);
        assert!((0..8).all(|y| out[y * 8..y * 8 + 8] == out[..8]));
        assert!(out[0] > out[7]);
    }
}
