use super::*;
use anyhow::Context;
use nfs_assets::{GamePaths, texture::decode_pack};
use nfs_formats::{
    fsh::Fsh,
    sky::{SkyFile, SkyKind},
};
use std::{fs, path::Path};

fn pixel(data: &[u8], width: usize, x: usize, y: usize) -> &[u8] {
    let i = (y * width + x) * 4;
    &data[i..i + 4]
}

#[test]
fn procedural_sky_has_native_names_sizes_layers_and_colour_endpoints() -> Result<()> {
    let options = Options::default();
    let (fsh, bin, txt) = build(options)?;
    assert_eq!(build(options)?, (fsh.clone(), bin, txt.clone()));
    let archive = Fsh::parse(&fsh)?;
    assert_eq!(archive.directory_id, *b"GIMX");
    assert_eq!(archive.declared_size as usize, fsh.len());
    assert_eq!(fsh.len(), 263_392);
    let textures = decode_pack(Path::new("sky.fsh"), &fsh)?;
    assert_eq!(textures.len(), 3);
    for (i, (name, width, height)) in [("st1a", 16, 16), ("hzcl", 16, 2), ("horz", 256, 256)]
        .into_iter()
        .enumerate()
    {
        let t = &textures[i];
        assert_eq!((t.name.as_str(), t.width, t.height), (name, width, height));
        assert_eq!(t.code, 0x7d);
        let entry = &archive.entries[i];
        assert_eq!(entry.offset % 16, 0);
        assert_eq!(entry.blocks.len(), 1);
        assert_eq!(entry.blocks[0].mip_levels(), 1);
    }
    let dome = &textures[0].mips[0];
    assert!(!textures[0].has_alpha);
    for y in [7, 8] {
        for x in [7, 8] {
            assert_eq!(pixel(dome, 16, x, y), &[69, 124, 193, 255]);
        }
    }
    assert_eq!(pixel(dome, 16, 0, 0), &[192, 220, 241, 255]);
    assert!(pixel(dome, 16, 5, 8)[0] > 69 && pixel(dome, 16, 5, 8)[0] < 192);
    assert_eq!(pixel(dome, 16, 5, 8), pixel(dome, 16, 8, 10));
    assert_eq!(textures[1].mips[0], [255; 16 * 2 * 4]);
    let rim = &textures[2].mips[0];
    assert_eq!(rim[..128 * 256 * 4], rim[128 * 256 * 4..]);
    for x in 0..256 {
        assert_eq!(pixel(rim, 256, x, 1)[3], 0);
        assert_eq!(pixel(rim, 256, x, 68), &[192, 220, 241, 255]);
        assert_eq!(pixel(rim, 256, x, 125)[3], 255);
        assert!(pixel(rim, 256, x, 125)[0] < 192);
        assert_eq!(pixel(rim, 256, x, 32), pixel(rim, 256, 0, 32));
    }
    let layers = SkyFile::parse(std::str::from_utf8(&txt)?)?;
    assert_eq!(layers.blocks.len(), 2);
    assert!(layers.for_level(0).is_empty(), "LOW/off must stay off");
    for detail in [1, 2] {
        let blocks = layers.for_level(detail);
        assert_eq!(blocks.len(), 1);
        let block = blocks[0];
        assert_eq!(block.kind, SkyKind::Basic { water: false });
        assert!(!block.blocks_sun);
        assert_eq!(block.regions[0], block.regions[1]);
        let region = &block.regions[0];
        assert_eq!(region.cloud.as_deref(), Some("flat"));
        assert_eq!(region.layers.len(), 1);
        assert_eq!(region.layers[0].map.as_deref(), Some("st1a"));
        assert_eq!(region.layers[0].alpha_map, None);
        assert_eq!(region.layers[0].scale, [1.0; 2]);
        assert_eq!(region.move_ratio, 0.0);
    }
    Ok(())
}

#[test]
fn fresh_v9_sky_is_dry_and_has_the_selected_backdrop_in_both_views() -> Result<()> {
    let options = Options {
        zenith: [255, 0, 1],
        horizon: [17, 0, 255],
        horizon_png: None,
    };
    let (fsh, bin, _) = build(options)?;
    let cap = Fsh::parse(&fsh)?.decode(&fsh, 0)?;
    assert_eq!(pixel(&cap.rgba, 16, 7, 8), [255, 0, 1, 255]);
    assert_eq!(pixel(&cap.rgba, 16, 15, 15), [17, 0, 255, 255]);
    assert_eq!(bin.len(), 0x71dc);
    let sky = SkyBin::parse(&bin)?;
    assert_eq!(sky.version, 9);
    assert_eq!((sky.tile_cols, sky.tile_rows), (4, 2));
    assert_eq!((sky.ring_turn, sky.colour_rotation), (0.0, 0));
    assert!(sky.height_pair[0] < 0.0 && sky.height_pair.iter().sum::<f32>() > 0.0);
    assert!(sky.rings[0].radius > 0.0 && sky.scalar_ce4 > 0.0);
    assert!(!sky.sun_active());
    assert_eq!(sky.track_a, [(0, 0.0), (4, 0.0)]);
    assert_eq!(sky.track_b, [(0, [0.0; 11]), (4, [0.0; 11])]);
    assert_eq!(sky.track_c, [(0, 0), (4, 0)]);
    for slice in [0, 2, 4, 100, 3466] {
        for view in 0..=1 {
            for detail in 0..=2 {
                let rgb = sky.background_at(detail, view, slice, 3467).unwrap();
                assert_eq!(rgb.map(|c| (c * 255.0).round() as u8), [17, 0, 254]);
            }
        }
        assert!(sky.fog_at(false, slice, 3467).is_none());
        assert!(sky.fog_at(true, slice, 3467).is_none());
    }
    Ok(())
}

fn png_fixture(
    width: u32,
    height: u32,
    format: ColorType,
    data: &[u8],
    configure: impl FnOnce(&mut png::Encoder<'_, &mut Vec<u8>>),
) -> Vec<u8> {
    let mut bytes = vec![];
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(format);
        configure(&mut encoder);
        let mut writer = encoder.write_header().unwrap();
        if !data.is_empty() {
            writer.write_image_data(data).unwrap();
        }
    }
    bytes
}

#[test]
fn rgba_atlas_preserves_each_pixel_and_visits_all_eight_tiles_twice_without_a_flip() -> Result<()> {
    let mut pixels = vec![];
    for y in 0..=255u8 {
        for x in 0..=255u8 {
            let tile = x / 64 + 4 * (y / 128);
            pixels.extend([x, y, tile, x ^ y]);
        }
    }
    let png = png_fixture(256, 256, ColorType::Rgba, &pixels, |_| {});
    let (fsh, bin, _) = build(Options {
        horizon_png: Some(&png),
        ..Options::default()
    })?;
    let tex = &decode_pack(Path::new("sky.fsh"), &fsh)?[2];
    assert_eq!(tex.mips[0], pixels);
    let sky = SkyBin::parse(&bin)?;
    for segment in 0..16 {
        let [left, right, top, bottom] = sky.segment_uv(segment);
        let tile = segment % 8;
        let x = (tile % 4) * 64;
        let y = (tile / 4) * 128;
        assert_eq!((left * 256.0) as usize, x);
        assert_eq!((right * 256.0) as usize, x + 64);
        assert_eq!((top * 256.0) as usize, y + 1);
        assert_eq!((bottom * 256.0) as usize, y + 125);
        assert_eq!(pixel(&tex.mips[0], 256, x + 32, y + 64)[2], tile as u8);
        assert_eq!(sky.segment_colour(segment), [segment, (segment + 1) % 16]);
    }
    Ok(())
}

#[test]
fn opaque_rgb_atlas_is_not_recoloured_or_premultiplied() -> Result<()> {
    let png = png_fixture(
        256,
        256,
        ColorType::Rgb,
        &[8, 79, 239].repeat(65536),
        |_| {},
    );
    let (fsh, _, _) = build(Options {
        horizon_png: Some(&png),
        ..Options::default()
    })?;
    let tex = &decode_pack(Path::new("sky.fsh"), &fsh)?[2];
    assert_eq!(tex.mips[0], [8, 79, 239, 255].repeat(65536));
    assert!(!tex.has_alpha);
    Ok(())
}

#[test]
fn invalid_atlases_never_fall_back_to_a_procedural_sky() {
    let invalid = |png: &[u8], message: &str| {
        let err = build(Options {
            horizon_png: Some(png),
            ..Options::default()
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains(message), "{err:#}");
    };
    invalid(&vec![0; MAX_PNG_BYTES + 1], "1 MiB");
    invalid(b"not an image", "Invalid horizon atlas");
    // Header only: not even an IDAT is needed to reject these dimensions.
    for (width, height) in [(255, 256), (256, 257), (100_000, 100_000)] {
        invalid(
            &png_fixture(width, height, ColorType::Rgb, &[], |_| {}),
            "256x256",
        );
    }
    invalid(
        &png_fixture(256, 256, ColorType::Grayscale, &[], |_| {}),
        "8-bit RGB",
    );
    invalid(
        &png_fixture(256, 256, ColorType::Indexed, &[], |e| {
            e.set_palette([0u8; 3].as_slice())
        }),
        "8-bit RGB",
    );
    invalid(
        &png_fixture(256, 256, ColorType::Rgb, &[], |e| {
            e.set_depth(BitDepth::Sixteen)
        }),
        "8-bit RGB",
    );
    let rgb = vec![0; 256 * 256 * 3];
    invalid(
        &png_fixture(256, 256, ColorType::Rgb, &rgb, |e| {
            e.set_trns([0u8; 6].as_slice())
        }),
        "colour-key",
    );
    invalid(
        &png_fixture(256, 256, ColorType::Rgb, &rgb, |e| {
            e.set_animated(1, 0).unwrap()
        }),
        "Animated",
    );
    let mut valid = png_fixture(256, 256, ColorType::Rgb, &rgb, |_| {});
    invalid(&valid[..valid.len() - 12], "Invalid horizon atlas");
    valid[29] ^= 1; // corrupt IHDR CRC
    invalid(&valid, "Invalid horizon atlas");
}

#[test]
#[ignore = "read-only comparison with TRACK_EDITOR_TEST_INSTALLATION"]
fn installed_canyon_geometry_layers_and_alps_maps_match() -> Result<()> {
    let root =
        std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").context("No test installation")?;
    let dir = Path::new(&root).join("GameData/Track/Sky");
    let read = |name| -> Result<_> {
        Ok(fs::read(
            GamePaths::find_file(&dir, name).context("Missing stock sky file")?,
        )?)
    };
    let (fsh, bin, txt) = build(Options::default())?;
    let generated = SkyBin::parse(&bin)?;
    let canyon = SkyBin::parse(&read("Canyon.bin")?)?;
    assert_eq!(generated.version, canyon.version);
    assert_eq!(generated.rings, canyon.rings);
    assert_eq!(generated.segments, canyon.segments);
    assert_eq!(generated.height_pair, canyon.height_pair);
    assert_eq!(generated.scalar_ce4, canyon.scalar_ce4);
    assert_eq!(generated.sun_position(), canyon.sun_position());
    for k in 0..16 {
        assert_eq!(generated.segment_uv(k), canyon.segment_uv(k));
    }
    let stock = read("Canyon.txt")?;
    assert_eq!(
        SkyFile::parse(std::str::from_utf8(&txt)?)?,
        SkyFile::parse(std::str::from_utf8(&stock)?)?
    );
    let alps = read("Alps.fsh")?;
    let stock = Fsh::parse(&alps)?;
    for entry in Fsh::parse(&fsh)?.entries {
        let other = stock.entries.iter().find(|e| e.name == entry.name).unwrap();
        let a = entry.offset as usize;
        let b = other.offset as usize;
        assert_eq!(fsh[a..a + 16], alps[b..b + 16]);
    }
    Ok(())
}
