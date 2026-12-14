//! Build a static, dry native sky in memory. See SKY_BUILDER.md for the atlas
//! layout, capability levels and provenance of the v9 parameters.

use crate::{
    fsh_export,
    textures::{MAX_PNG_BYTES, TexturePixels},
};
use anyhow::{Result, anyhow, ensure};
use nfs_formats::sky::SkyBin;
use png::{BitDepth, ColorType};
use std::io::Cursor;

#[cfg(test)]
mod tests;

/// RGB8 colours and an optional native 4-by-2 horizon atlas, *not* a panorama.
#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub zenith: [u8; 3],
    pub horizon: [u8; 3],
    pub horizon_png: Option<&'a [u8]>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            zenith: [69, 124, 193],
            horizon: [192, 220, 241],
            horizon_png: None,
        }
    }
}

const SIDE: usize = 256;
const BIN_BYTES: usize = SkyBin::TRACK_C_AT + SkyBin::MAX_KEYS * 8;
// The Canyon v9 cap and ring dimensions. A separate, unrotated start angle
// and neutral tint give the supplied pixels a well-defined heading and colour.
const RIM_BOTTOM: f32 = -168.965_52;
const RIM_HEIGHT: f32 = 366.646_58;
const DOME_SIDE: f32 = 965.517_3;
const CURVATURE: f32 = 0.0002;
const DOME_HEIGHT: f32 = 48.275_864;

/// Returns (FSH textures, BIN configuration, TXT layers). Does not read
/// templates, resolve paths or touch the current track.
pub fn build(options: Options<'_>) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let rim = match options.horizon_png {
        Some(png) => decode_atlas(png).map_err(|e| anyhow!("Invalid horizon atlas: {e}"))?,
        None => procedural_rim(options),
    };

    // SHPI/GIMX with no directory entries yet. Each named native map is a
    // single, uncompressed 0x7d block; the sky reads st1a and hzcl as dwords.
    // append_entries also decodes the result and checks every RGBA pixel.
    const EMPTY: &[u8] = b"SHPI\x10\0\0\0\0\0\0\0GIMX";
    let map = TexturePixels::new(16, 16, cap(options), 1);
    let tint = TexturePixels::new(16, 2, vec![255; 16 * 2 * 4], 1);
    let atlas = TexturePixels::new(SIDE as u32, SIDE as u32, rim, 1);
    let fsh = fsh_export::append_entries(
        EMPTY,
        [(b"st1a", &map), (b"hzcl", &tint), (b"horz", &atlas)],
    )?;
    Ok((fsh, geometry(options.horizon), layers()))
}

fn decode_atlas(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(bytes.len() <= MAX_PNG_BYTES, "PNG exceeds 1 MiB");
    let mut decoder =
        png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: 1024 * 1024 });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    // Inspect IHDR *before* read_info creates scanline/decompression buffers.
    let header = decoder.read_header_info()?;
    ensure!(
        (header.width, header.height) == (SIDE as u32, SIDE as u32),
        "Expected a 256x256 PNG atlas, got {}x{}",
        header.width,
        header.height
    );
    ensure!(
        header.bit_depth == BitDepth::Eight
            && matches!(header.color_type, ColorType::Rgb | ColorType::Rgba),
        "Expected an 8-bit RGB or RGBA PNG"
    );
    let channels = header.color_type.samples();
    let mut reader = decoder.read_info()?;
    ensure!(
        reader.info().animation_control.is_none() && reader.info().frame_control.is_none(),
        "Animated PNG is not a single horizon atlas"
    );
    ensure!(
        reader.info().trns.is_none(),
        "Use RGBA instead of PNG colour-key transparency"
    );
    let len = SIDE * SIDE * channels;
    ensure!(
        reader.output_buffer_size() == Some(len),
        "Unexpected PNG layout"
    );
    let mut pixels = vec![0; len];
    let frame = reader.next_frame(&mut pixels)?;
    ensure!(
        frame.buffer_size() == len && frame.width == SIDE as u32 && frame.height == SIDE as u32,
        "Expected a complete 256x256 PNG frame"
    );
    reader.finish()?;
    if channels == 4 {
        return Ok(pixels);
    }
    Ok(pixels
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
        .collect())
}

fn blend(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| {
        let start = f32::from(a[i]);
        (start + (f32::from(b[i]) - start) * t).round() as u8
    })
}

// A BASIC layer's map colours the cap's 16x16 *vertices*. It is not a
// rectangular photograph. The middle four vertices straddle the zenith.
fn cap(options: Options<'_>) -> Vec<u8> {
    let step = DOME_SIDE / 15.0;
    let elevation = |r_sq: f32| {
        let h = (DOME_HEIGHT - CURVATURE * r_sq).max(0.0);
        h / (r_sq + h * h).sqrt()
    };
    let peak = elevation(0.5 * step * step);
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let t = elevation((dx * dx + dy * dy) * step * step) / peak;
            pixels.extend(blend(options.horizon, options.zenith, t));
            pixels.push(255);
        }
    }
    pixels
}

// A soft haze band fading into the cap at the top. Repeat the same row
// profile in both banks of the atlas so even the wrap between 7 and 0 joins.
fn procedural_rim(options: Options<'_>) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(SIDE * SIDE * 4);
    let top = RIM_BOTTOM + RIM_HEIGHT;
    for row in 0..SIDE {
        let tile_height = SIDE / 2;
        let v = ((row % tile_height) as f32 + 0.5) / tile_height as f32;
        // The native ring samples from 0.01 to 0.98 within a tile.
        let y = top - RIM_HEIGHT * ((v - 0.01) / 0.97).clamp(0.0, 1.0);
        let t = (y / top).clamp(0.0, 1.0);
        let colour = if y > 0.0 {
            blend(options.horizon, options.zenith, t * 0.5)
        } else {
            blend(options.horizon, [0; 3], (y / RIM_BOTTOM) * 0.18)
        };
        let alpha = (255.0 * (1.0 - t * t * (3.0 - 2.0 * t))).round() as u8;
        let [r, g, b] = colour;
        for _ in 0..SIDE {
            pixels.extend([r, g, b, alpha]);
        }
    }
    pixels
}

fn geometry(horizon: [u8; 3]) -> Vec<u8> {
    let mut bin = vec![0; BIN_BYTES];
    let put = |dst: &mut [u8], at: usize, bytes: [u8; 4]| {
        dst[at..at + 4].copy_from_slice(&bytes);
    };
    put(&mut bin, 0, 9u32.to_le_bytes());
    put(&mut bin, SkyBin::TILE_COLS_AT, 4u32.to_le_bytes());
    put(&mut bin, SkyBin::TILE_ROWS_AT, 2u32.to_le_bytes());
    put(&mut bin, SkyBin::HEIGHT_PAIR_AT, RIM_BOTTOM.to_le_bytes());
    put(
        &mut bin,
        SkyBin::HEIGHT_PAIR_AT + 4,
        RIM_HEIGHT.to_le_bytes(),
    );
    // Ring starts at +Z, then towards +X. Each tile covers 1/16 turn.
    for segment in 0..16 {
        bin[SkyBin::SEGMENTS_AT + 2 * segment] = (segment % 8) as u8;
    }
    for (at, ring) in [
        (
            SkyBin::RING_0_AT,
            [0.586_206_9, DOME_SIDE, CURVATURE, DOME_HEIGHT],
        ),
        (SkyBin::RING_1_AT, [0.0, 1000.0, -CURVATURE, -75.0]),
    ] {
        for (i, field) in ring.into_iter().enumerate() {
            put(&mut bin, at + 4 * i, field.to_le_bytes());
        }
    }
    // A nonzero scale is also needed on an overcast/no-flare sky.
    put(&mut bin, SkyBin::SCALAR_CE4_AT, 1.5f32.to_le_bytes());
    put(&mut bin, SkyBin::SUN_READBACK_AT, 1u32.to_le_bytes());

    // Record 0 is the clear colour fallback at every detail level. Both
    // weather endpoints of both views are equal; "gradient" would instead
    // select the colour track (not a vertical gradient).
    let record = SkyBin::COLOURS_AT;
    put(&mut bin, record, 1u32.to_le_bytes());
    for start in [8, 20, 36, 48] {
        for (i, channel) in horizon.into_iter().enumerate() {
            let value = f32::from(channel.min(254));
            put(&mut bin, record + start + 4 * i, value.to_le_bytes());
        }
    }

    // Neutral interpolation, fog, precipitation, lightning and flags.
    // Slices 0 and 4 are the native two-key fallback. Terminate each table
    // explicitly, including the 50-slot compatibility copies in the prefix.
    for (at, stride) in [
        (0x4c, 8),
        (0x1dc, 48),
        (0xb4c, 8),
        (SkyBin::TRACK_A_AT, 8),
        (SkyBin::TRACK_B_AT, 48),
        (SkyBin::TRACK_C_AT, 8),
    ] {
        put(&mut bin, at + stride, 4i32.to_le_bytes());
        put(&mut bin, at + 2 * stride, (-1i32).to_le_bytes());
    }
    bin
}

fn layers() -> Vec<u8> {
    // Match the static BASIC dialect: map, alpha, cloud, U/V scale,
    // movement, wind speed/direction, warp speed/amount. "flat" binds no
    // cloud texture. LOW/off remains the native clear colour + horizon.
    const REGION: &str =
        "\tst1a\r\n\tnone\r\n\tflat\r\n\t1.0\r\n\t1.0\r\n\t0\r\n\t0\r\n\t90\r\n\t0\r\n\t0\r\n";
    let mut text = String::new();
    for level in ["HIGH", "MEDIUM"] {
        text.push_str(&format!("BEGIN\r\n\t{level}\r\n\tbasic\r\nNO\r\n"));
        text.push_str(REGION);
        text.push_str(REGION);
        text.push_str("END\r\n");
    }
    text.into_bytes()
}
