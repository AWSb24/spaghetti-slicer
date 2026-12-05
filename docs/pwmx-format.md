# The `.pwmx` print file of the Anycubic Photon Mono X

`slice-sla … -o model.pwmx` writes the file the Photon Mono X prints from.
This description was worked out only from six print files that Anycubic
Photon Workshop wrote for the user's printer (in `corpus/`, not in the
repository). No description by Anycubic or anyone else and no other
program's source code was used. Fields marked *unknown* are written as in
every file examined.

All numbers are little-endian; `u32` is an unsigned 32-bit integer, `f32` a
32-bit float. A *name* is ASCII text padded with zero bytes to 12 bytes.

## Layout

| Offset | Type | Content |
|---|---|---|
| 0x00 | name | `ANYCUBIC` |
| 0x0C | u32 | 1 (version) |
| 0x10 | u32 | 4 (number of parts) |
| 0x14 | u32 | offset of `HEADER` (0x30) |
| 0x18 | u32 | 0 |
| 0x1C | u32 | offset of `PREVIEW` (0x90) |
| 0x20 | u32 | 0 |
| 0x24 | u32 | offset of `LAYERDEF` |
| 0x28 | u32 | 0 |
| 0x2C | u32 | offset of the first layer image |

The parts follow one another without gaps, and the file ends with the last
layer image. Every part except the layer images starts with its name and a
`u32` length of what follows.

## `HEADER` (80 bytes)

| Offset in part | Type | Content |
|---|---|---|
| 0 | f32 | pixel size in µm (50) |
| 4 | f32 | layer height in mm |
| 8 | f32 | exposure of a normal layer in s |
| 12 | f32 | light-off delay in s (`light_off_delay`) |
| 16 | f32 | exposure of a bottom layer in s |
| 20 | f32 | number of bottom layers |
| 24 | f32 | lift height in mm |
| 28 | f32 | lift speed in mm/s |
| 32 | f32 | retract speed in mm/s |
| 36 | f32 | resin volume in ml |
| 40 | u32 | anti-aliasing (4 in every file) |
| 44 | u32 | screen width in pixels (3840) |
| 48 | u32 | screen height in pixels (2400) |
| 52 | f32 | resin weight in g (written as 1.1 × volume, the ratio in every file) |
| 56 | f32 | price (written as 0) |
| 60 | u32 | currency sign (`$`) |
| 64 | u32 | settings per layer (0 in every file) |
| 68 | u32 | print time in s |
| 72 | u32 | *unknown*, 0 |
| 76 | u32 | *unknown*, 0 |

## `PREVIEW`

Width (`u32`, 224), an *unknown* `u32` (42 in every file), height (`u32`,
168), then the picture in RGB565, two bytes per pixel, rows from the top.

## `LAYERDEF`

The number of layers (`u32`), then 32 bytes per layer from the build plate
up: offset of its image (`u32`), length of its image (`u32`), lift height
(`f32`), lift speed (`f32`), exposure (`f32`), layer height (`f32`) and two
`u32` that are 0 in every file.

## Layer images

Each image is a stream of runs over the whole screen, rows from the top,
each row from the left; a run goes on across rows. The first byte of a run
holds the grey level in its top four bits (0 dark, 15 fully lit):

- level 0 or 15: the run length is the low four bits of this byte and the
  next byte, 12 bits, up to 4095 pixels;
- any other level: the run length is the low four bits of this byte, up to
  15 pixels.

Decoded this way every layer of all six files covers exactly 3840 × 2400
pixels. Whether the printer shows the image mirrored has not been checked
on the device.
