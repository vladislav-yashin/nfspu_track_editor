use anyhow::{Context, Result, ensure};
use nfs_formats::{
    fsh::{Fsh, FshBlock, FshEntry, PixelFormat, block_code},
    refpack::maybe_decompress,
};
use std::{collections::BTreeMap, ops::Range};

use crate::textures::{Replacements, TexturePixels};

pub(crate) const MAX_BLOCK_SIZE: u64 = 0xFF_FFFF;
pub(crate) const MAX_FSH_DIMENSION: u32 = 2048;
pub(crate) const CIRCUIT_TEXTURE_COMFORT_DIMENSION: u32 = 256;
pub(crate) const CIRCUIT_TEXTURE_BUDGET: u64 = 64 * 1024 * 1024;
/// Largest track texture archive the compatible loader accepts.
pub(crate) const ENHANCED_MAX_ARCHIVE_SIZE: u64 = 1024 * 1024 * 1024;
/// Largest number of FSH entries the compatible loader accepts.
pub(crate) const ENHANCED_MAX_TEXTURES: usize = 8192;
/// Largest texture side the compatible loader converts to a native view.
pub(crate) const ENHANCED_MAX_DIMENSION: u32 = 4096;

/// Check the hard resource limits shared by saving and staging.
pub fn validate_archive(source: &[u8]) -> Result<()> {
    let bytes = maybe_decompress(source)?;
    let archive = Fsh::parse(&bytes).context("Cannot parse FSH archive")?;
    let mut total = 0;
    for entry in &archive.entries {
        let Some(image) = entry.blocks.first() else {
            continue;
        };
        let (width, height) = (u32::from(image.width), u32::from(image.height));
        if width == 0 || height == 0 {
            continue;
        }
        ensure!(
            width.max(height) <= MAX_FSH_DIMENSION,
            "Texture {} is {width}×{height}; the maximum supported dimension is {MAX_FSH_DIMENSION} pixels",
            entry.name
        );
        let levels = image.mip_levels().max(1);
        let (mut w, mut h) = (width, height);
        for _ in 0..levels {
            total += u64::from(w) * u64::from(h) * 4;
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        ensure!(
            total <= CIRCUIT_TEXTURE_BUDGET,
            "Decoded textures exceed the 64 MiB budget at {}",
            entry.name
        );
        check_image_block_size(width, height, levels)
            .with_context(|| format!("Texture {}", entry.name))?;
    }
    Ok(())
}

/// Check the compatible loader's archive contract without applying the native
/// decoded-texture budget.
///
/// The loader reads the SHPI directory directly, serves the original archive to
/// the accelerated renderer and builds a bounded native view for the game. Its
/// contract is the file size, entry count, tile placement and per-tile image
/// format. The FSH format's own image-block limit still applies because an
/// image block that carries attachments stores its length in 24 bits.
pub fn validate_enhanced_archive(source: &[u8]) -> Result<()> {
    let bytes = maybe_decompress(source)?;
    let length = bytes.len() as u64;
    ensure!(length >= 16, "FSH archive is too small");
    ensure!(
        length <= ENHANCED_MAX_ARCHIVE_SIZE,
        "Track texture archive is {} MiB; the loader limit is {} MiB",
        length.div_ceil(1024 * 1024),
        ENHANCED_MAX_ARCHIVE_SIZE / (1024 * 1024)
    );
    ensure!(
        bytes.get(..4) == Some(b"SHPI"),
        "Track texture archive is not an SHPI file"
    );
    let declared = u32::from_le_bytes(bytes[4..8].try_into()?);
    ensure!(
        u64::from(declared) == length,
        "FSH declares {declared} bytes but the archive is {length} bytes"
    );
    let count = u32::from_le_bytes(bytes[8..12].try_into()?) as usize;
    ensure!(
        (1..=ENHANCED_MAX_TEXTURES).contains(&count),
        "FSH has {count} textures; the loader supports 1-{ENHANCED_MAX_TEXTURES}"
    );
    let directory_end = 16 + count * 8;
    ensure!(
        directory_end <= bytes.len(),
        "FSH directory exceeds the archive"
    );
    let archive = Fsh::parse(&bytes).context("Cannot parse FSH archive")?;

    let mut offsets = Vec::with_capacity(archive.entries.len());
    for entry in &archive.entries {
        let offset = entry.offset as usize;
        ensure!(
            offset >= directory_end,
            "Texture {} overlaps the FSH directory",
            entry.name
        );
        offsets.push(offset);
    }
    offsets.sort_unstable();
    for pair in offsets.windows(2) {
        // Duplicate offsets are directory aliases, which the editor preserves;
        // a shorter gap means two payloads share a tile.
        ensure!(
            pair[1] == pair[0] || pair[1] - pair[0] >= 16,
            "FSH textures overlap"
        );
    }
    ensure!(
        bytes
            .len()
            .saturating_sub(*offsets.last().unwrap_or(&directory_end))
            >= 16,
        "FSH textures overlap"
    );

    for entry in &archive.entries {
        let image = entry
            .blocks
            .first()
            .context("FSH entry has no image block")?;
        let (width, height) = (u32::from(image.width), u32::from(image.height));
        ensure!(
            width > 0 && height > 0,
            "Texture {} is {width}×{height}",
            entry.name
        );
        ensure!(
            width.max(height) <= ENHANCED_MAX_DIMENSION,
            "Texture {} is {width}×{height}; the loader limit is {ENHANCED_MAX_DIMENSION} pixels",
            entry.name
        );
        let levels = image.mip_levels();
        ensure!(
            levels <= width.max(height).ilog2() + 1,
            "Texture {} has {levels} mip levels; {width}×{height} supports at most {}",
            entry.name,
            width.max(height).ilog2() + 1
        );
        check_image_block_size(width, height, levels)
            .with_context(|| format!("Texture {}", entry.name))?;
        if image.is_compressed() {
            continue;
        }
        let bpp =
            PixelFormat::from_code(image.format_code()).map_or(4, PixelFormat::bytes_per_pixel);
        let mut chain = 16u64;
        let (mut w, mut h) = (width, height);
        for _ in 0..levels {
            chain += u64::from(w) * u64::from(h) * bpp as u64;
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        let offset = entry.offset as usize;
        let end = offsets
            .iter()
            .copied()
            .find(|&next| next > offset)
            .unwrap_or(bytes.len());
        ensure!(
            u64::try_from(end - offset)? >= chain,
            "Texture {} mip chain extends past its tile",
            entry.name
        );
    }
    Ok(())
}

pub fn attachments(entry: &FshEntry) -> impl Iterator<Item = &FshBlock> {
    entry.blocks.iter().skip(1).filter(|block| {
        // Indexed palettes belong to the original encoding.
        !matches!(
            block.code,
            block_code::PALETTE_ARGB8888
                | block_code::PALETTE_RGB565
                | block_code::PALETTE_ARGB1555
                | block_code::PALETTE_RGB888
        )
    })
}

pub fn check_image_block_size(mut width: u32, mut height: u32, levels: u32) -> Result<()> {
    let mut size = 16;
    for _ in 0..levels {
        size += u64::from(width) * u64::from(height) * 4;
        width = (width / 2).max(1);
        height = (height / 2).max(1);
    }
    ensure!(
        size <= MAX_BLOCK_SIZE,
        "FSH image block exceeds the 16 MiB block limit"
    );
    Ok(())
}

pub fn write(original: &[u8], replacements: &Replacements) -> Result<Vec<u8>> {
    write_archive(original, replacements)
}

fn write_archive(original: &[u8], replacements: &Replacements) -> Result<Vec<u8>> {
    if replacements.is_empty() {
        return Ok(original.to_vec());
    }
    let source = maybe_decompress(original)?;
    let fsh = Fsh::parse(&source).context("Cannot parse source FSH")?;
    let directory_end = 16 + fsh.entries.len() * 8;
    let ranges = entry_ranges(&fsh, source.len());
    let first = *ranges.keys().next().context("FSH has no entries")?;
    ensure!(first >= directory_end, "FSH payload overlaps its directory");
    let mut output = source[..first].to_vec();

    // Copy each untouched payload once, including every directory alias to that payload.
    let mut surviving = BTreeMap::<_, Vec<_>>::new();
    for (index, entry) in fsh.entries.iter().enumerate() {
        if !replacements.contains_key(&index) {
            surviving
                .entry(entry.offset as usize)
                .or_default()
                .push(index);
        }
    }
    for (offset, indices) in surviving {
        for index in indices {
            set_entry_offset(&mut output, index)?;
        }
        output.extend_from_slice(&source[ranges[&offset].clone()]);
    }

    for (&index, image) in replacements {
        let entry = fsh.entries.get(index).context("Missing source FSH entry")?;
        output.resize(output.len().next_multiple_of(16), 0);
        set_entry_offset(&mut output, index)?;
        let end = ranges[&(entry.offset as usize)].end;
        write_entry(&mut output, &source, entry, end, image)?;
    }
    output.resize(output.len().next_multiple_of(16), 0);
    let size = u32::try_from(output.len())?;
    output[4..8].copy_from_slice(&size.to_le_bytes());
    verify(&source, &fsh, &output, replacements, &ranges)?;
    Ok(output)
}

fn entry_ranges(fsh: &Fsh, end: usize) -> BTreeMap<usize, Range<usize>> {
    let mut offsets: Vec<_> = fsh
        .entries
        .iter()
        .map(|entry| entry.offset as usize)
        .collect();
    offsets.sort_unstable();
    offsets.dedup();
    offsets.push(end);
    offsets
        .windows(2)
        .map(|range| (range[0], range[0]..range[1]))
        .collect()
}

fn set_entry_offset(output: &mut [u8], index: usize) -> Result<()> {
    let field = 20 + index * 8;
    let offset = u32::try_from(output.len())?;
    output[field..field + 4].copy_from_slice(&offset.to_le_bytes());
    Ok(())
}

pub fn append_entries<'a>(
    source: &[u8],
    images: impl IntoIterator<Item = (&'a [u8; 4], &'a TexturePixels)>,
) -> Result<Vec<u8>> {
    let images: Vec<_> = images.into_iter().collect();
    if images.is_empty() {
        return Ok(source.to_vec());
    }
    let source = maybe_decompress(source)?;
    let fsh = Fsh::parse(&source)?;
    let count = fsh.entries.len();
    let directory_end = 16 + count * 8;
    let shift = (images.len() * 8).next_multiple_of(16);
    let mut names: std::collections::BTreeSet<_> = fsh
        .entries
        .iter()
        .map(|entry| entry.name.as_bytes())
        .collect();
    // Reserve the aligned archive once. Growing geometrically on a large import
    // otherwise temporarily retains both the old and new allocations.
    let length = images
        .iter()
        .try_fold(
            (source.len() + shift).next_multiple_of(16),
            |total, (_, image)| {
                image
                    .mips
                    .iter()
                    .try_fold(total.checked_add(16)?, |bytes, mip| {
                        bytes.checked_add(mip.len())
                    })?
                    .checked_next_multiple_of(16)
            },
        )
        .context("Imported FSH size overflow")?;
    u32::try_from(length).context("Imported FSH exceeds the archive size field")?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(length)
        .context("Cannot reserve imported FSH output")?;
    output.extend_from_slice(&source[..directory_end]);
    output.resize(directory_end + shift, 0);
    output.extend_from_slice(&source[directory_end..]);
    for (index, entry) in fsh.entries.iter().enumerate() {
        ensure!(
            entry.offset as usize >= directory_end,
            "FSH payload overlaps its directory"
        );
        let field = 20 + index * 8;
        output[field..field + 4]
            .copy_from_slice(&u32::try_from(entry.offset as usize + shift)?.to_le_bytes());
    }
    for (i, (name, image)) in images.iter().enumerate() {
        ensure!(
            names.insert(&name[..]),
            "Imported FSH name is already in use"
        );
        let field = directory_end + i * 8;
        output[field..field + 4].copy_from_slice(&name[..]);
        output.resize(output.len().next_multiple_of(16), 0);
        set_entry_offset(&mut output, count + i)?;
        let mut header = [0; 16];
        header[0] = block_code::ARGB8888;
        header[4..6].copy_from_slice(&u16::try_from(image.width)?.to_le_bytes());
        header[6..8].copy_from_slice(&u16::try_from(image.height)?.to_le_bytes());
        let extra_mips = u16::try_from(
            image
                .mips
                .len()
                .checked_sub(1)
                .context("Missing image pixels")?,
        )?;
        ensure!(extra_mips <= 15, "Too many imported mip levels");
        header[14..16].copy_from_slice(&(extra_mips << 12).to_le_bytes());
        output.extend(header);
        for mip in &image.mips {
            for pixel in mip.as_chunks::<4>().0.iter() {
                output.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
    }
    output.resize(output.len().next_multiple_of(16), 0);
    debug_assert_eq!(length, output.len());
    let size = u32::try_from(output.len())?;
    output[4..8].copy_from_slice(&size.to_le_bytes());
    output[8..12].copy_from_slice(&u32::try_from(count + images.len())?.to_le_bytes());
    let staged = Fsh::parse(&output)?;
    for (i, (name, image)) in images.iter().enumerate() {
        let idx = count + i;
        ensure!(
            staged.entries[idx].name.as_bytes() == &name[..],
            "Imported FSH name did not round-trip"
        );
        let decoded = staged.decode_levels(&output, idx, image.mips.len() as u32)?;
        ensure!(
            decoded[0].width == image.width
                && decoded[0].height == image.height
                && decoded
                    .iter()
                    .map(|level| &level.rgba)
                    .eq(image.mips.iter()),
            "Imported FSH pixels did not round-trip"
        );
    }
    Ok(output)
}

fn write_entry(
    output: &mut Vec<u8>,
    source: &[u8],
    entry: &FshEntry,
    end: usize,
    image: &TexturePixels,
) -> Result<()> {
    let header = &entry.blocks[0];
    let offset = output.len();
    output.extend_from_slice(&source[header.offset..header.offset + 16]);
    output[offset] = block_code::ARGB8888;
    output[offset + 1..offset + 4].fill(0);
    output[offset + 4..offset + 6].copy_from_slice(&u16::try_from(image.width)?.to_le_bytes());
    output[offset + 6..offset + 8].copy_from_slice(&u16::try_from(image.height)?.to_le_bytes());
    let levels = u16::try_from(image.mips.len())?;
    ensure!(
        (1..=16).contains(&levels),
        "Invalid mip count for {}",
        entry.name
    );
    let properties = u16::from_le_bytes(output[offset + 14..offset + 16].try_into()?);
    output[offset + 14..offset + 16]
        .copy_from_slice(&((properties & 0x0fff) | ((levels - 1) << 12)).to_le_bytes());
    for mip in &image.mips {
        for pixel in mip.as_chunks::<4>().0.iter() {
            output.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }

    let mut previous = offset;
    for block in attachments(entry) {
        let block_end = if block.size == 0 {
            end
        } else {
            block.offset + block.size as usize
        };
        ensure!(
            block.offset + 4 <= block_end && block_end <= end,
            "Invalid FSH attachment for {}",
            entry.name
        );
        let start = output.len();
        let distance = start - previous;
        ensure!(distance as u64 <= MAX_BLOCK_SIZE, "FSH block is too large");
        output[previous + 1..previous + 4].copy_from_slice(&(distance as u32).to_le_bytes()[..3]);
        output.extend_from_slice(&source[block.offset..block_end]);
        output[start + 1..start + 4].fill(0);
        previous = start;
    }
    Ok(())
}

fn verify(
    source: &[u8],
    original: &Fsh,
    output: &[u8],
    replacements: &Replacements,
    ranges: &BTreeMap<usize, Range<usize>>,
) -> Result<()> {
    let staged = Fsh::parse(output).context("Cannot reparse staged FSH")?;
    ensure!(
        staged.directory_id == original.directory_id
            && staged
                .entries
                .iter()
                .map(|entry| &entry.name)
                .eq(original.entries.iter().map(|entry| &entry.name)),
        "Staged FSH directory changed"
    );
    let staged_ranges = entry_ranges(&staged, output.len());
    for (index, (before, after)) in original.entries.iter().zip(&staged.entries).enumerate() {
        if let Some(image) = replacements.get(&index) {
            let levels = staged
                .decode_levels(output, index, image.mips.len() as u32)
                .with_context(|| format!("Cannot decode staged texture {}", before.name))?;
            ensure!(
                levels.first().is_some_and(|base| {
                    (base.width, base.height) == (image.width, image.height)
                }) && levels.iter().map(|level| &level.rgba).eq(&image.mips),
                "Staged texture {} did not round-trip",
                before.name
            );
        } else {
            let a = ranges[&(before.offset as usize)].clone();
            let b = staged_ranges[&(after.offset as usize)].clone();
            let source_payload = &source[a];
            let staged_payload = &output[b];
            ensure!(
                source_payload == staged_payload
                    || staged_payload
                        .strip_prefix(source_payload)
                        .is_some_and(
                            |padding| padding.len() <= 15 && padding.iter().all(|&byte| byte == 0)
                        ),
                "Unrelated texture {} changed",
                before.name
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::track_fixture, textures::test_support::*};
    use std::fs;

    #[test]
    fn preflight_enforces_dimension_block_and_budget_limits() {
        let dimension = archive_headers(&[(b"wide", 2049, 1, 0)]);
        let error = validate_archive(&dimension).unwrap_err().to_string();
        assert!(error.contains("2048"), "{error}");

        let block = archive_headers(&[(b"big!", 2048, 2048, 1)]);
        let error = format!("{:#}", validate_archive(&block).unwrap_err());
        assert!(error.contains("16 MiB"), "{error}");

        let entries: Vec<_> = (0..9).map(|_| (b"tile", 2048, 1024, 0)).collect();
        let budget = archive_headers(&entries);
        let error = validate_archive(&budget).unwrap_err().to_string();
        assert!(error.contains("64 MiB"), "{error}");
    }

    #[test]
    fn preflight_accepts_full_resolution_textures() {
        let archive = archive_headers(&[(b"1024", 1024, 1024, 9)]);
        validate_archive(&archive).unwrap();
    }

    #[test]
    fn enhanced_preflight_accepts_archives_above_the_native_budget() {
        let archive = large_archive();
        let error = validate_archive(&archive).unwrap_err().to_string();
        assert!(error.contains("64 MiB"), "{error}");
        validate_enhanced_archive(&archive).unwrap();
    }

    #[test]
    fn enhanced_preflight_rejects_loader_contract_violations() {
        let mut declared = sized_archive(64, 64);
        declared[4..8].copy_from_slice(&1u32.to_le_bytes());
        let error = validate_enhanced_archive(&declared)
            .unwrap_err()
            .to_string();
        assert!(error.contains("declares"), "{error}");

        let error = validate_enhanced_archive(&archive_headers(&[(b"wide", 4097, 1, 0)]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("4096"), "{error}");

        let error = validate_enhanced_archive(&archive_headers(&[(b"mips", 4, 4, 1)]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("mip chain"), "{error}");

        let mut overlapping = archive_headers(&[(b"aaaa", 1, 1, 0), (b"bbbb", 1, 1, 0)]);
        let first = u32::from_le_bytes(overlapping[20..24].try_into().unwrap());
        overlapping[28..32].copy_from_slice(&(first + 8).to_le_bytes());
        let error = validate_enhanced_archive(&overlapping)
            .unwrap_err()
            .to_string();
        assert!(error.contains("overlap"), "{error}");

        let mut too_many = b"SHPI".to_vec();
        too_many.extend(16u32.to_le_bytes());
        too_many.extend(8193u32.to_le_bytes());
        too_many.extend(b"GIMX");
        let error = validate_enhanced_archive(&too_many)
            .unwrap_err()
            .to_string();
        assert!(error.contains("8192"), "{error}");
    }

    fn archive_headers(entries: &[(&[u8; 4], u16, u16, u16)]) -> Vec<u8> {
        let first = (16 + 8 * entries.len()) as u32;
        let mut data = b"SHPI".to_vec();
        data.extend((first + 16 * entries.len() as u32).to_le_bytes());
        data.extend((entries.len() as u32).to_le_bytes());
        data.extend(b"GIMX");
        for (index, (name, _, _, _)) in entries.iter().enumerate() {
            data.extend(*name);
            data.extend((first + 16 * index as u32).to_le_bytes());
        }
        for (_, width, height, extra_mips) in entries {
            data.push(block_code::ARGB8888);
            data.extend([0, 0, 0]);
            data.extend(width.to_le_bytes());
            data.extend(height.to_le_bytes());
            data.extend([0, 0, 0, 0, 0, 0]);
            data.extend((extra_mips << 12).to_le_bytes());
        }
        data
    }

    #[test]
    fn write_aligns_replacements_and_preserves_untouched_mip_chains() {
        let source = archive();
        let mut document = document(std::path::Path::new(""));
        let png = encode_png(4, 4, [150, 60, 20, 129]);
        document.replace_texture("othr", &png).unwrap();
        let output = write(&source, document.replacements()).unwrap();
        let new = Fsh::parse(&output).unwrap();
        assert_eq!(new.entries[1].offset % 16, 0);
        let original = Fsh::parse(&source).unwrap();
        for index in [0, 2, 3, 4] {
            assert_eq!(
                new.entries[index].blocks[0].mip_levels(),
                original.entries[index].blocks[0].mip_levels()
            );
        }
        let levels = new.decode_levels(&output, 1, 3).unwrap();
        assert_eq!((levels[0].width, levels[0].height), (4, 4));
        assert_eq!((levels[1].width, levels[1].height), (2, 2));
        assert_eq!((levels[2].width, levels[2].height), (1, 1));
    }

    #[test]
    fn export_preserves_untouched_payload_aliases_and_round_trips_mips() {
        let source = archive();
        let mut document = document(std::path::Path::new(""));
        let png = encode_png(4, 4, [150, 60, 20, 129]);
        document.replace_texture("othr", &png).unwrap();
        let output = write(&source, document.replacements()).unwrap();
        let old = Fsh::parse(&source).unwrap();
        let new = Fsh::parse(&output).unwrap();
        assert_eq!(new.declared_size as usize, output.len());
        assert_ne!(new.entries[1].offset, new.entries[2].offset);
        assert_eq!(new.entries[2].offset, new.entries[3].offset);
        assert_eq!(new.entries[3].offset, new.entries[4].offset);
        for index in [0, 2, 3, 4] {
            assert_eq!(
                old.decode(&source, index).unwrap().rgba,
                new.decode(&output, index).unwrap().rgba,
            );
        }
        let levels = new.decode_levels(&output, 1, 2).unwrap();
        assert_eq!((levels[0].width, levels[0].height), (4, 4));
        assert_eq!(levels[0].rgba, [150, 60, 20, 129].repeat(16));
        assert_eq!((levels[1].width, levels[1].height), (2, 2));
        assert_eq!(levels[1].rgba, [150, 60, 20, 129].repeat(4));
    }

    #[test]
    fn export_and_undo_create_separate_snapshots_and_leave_installation_intact() {
        let installation = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let path = installation.path().join(track_fixture().fsh);
        let original = archive();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &original).unwrap();
        let mut document = document(installation.path());
        let png = encode_png(2, 2, [150, 60, 20, 129]);
        document.replace_texture("base", &png).unwrap();
        assert!(document.has_pending_textures());
        assert!(document.has_unsaved_changes());
        assert!(document.export_textures(installation.path()).is_err());
        assert!(
            document
                .export_textures(&staging.path().join("missing"))
                .is_err()
        );
        assert!(document.has_pending_textures());
        let first = document.export_textures(staging.path()).unwrap();
        assert!(first.ends_with(track_fixture().fsh));
        assert!(!document.has_pending_textures());
        assert!(document.has_unsaved_changes());
        document.undo();
        assert!(document.has_pending_textures());
        let second = document.export_textures(staging.path()).unwrap();
        assert_ne!(first, second);
        assert_ne!(fs::read(first).unwrap(), original);
        assert_eq!(fs::read(second).unwrap(), original);
        assert_eq!(fs::read(path).unwrap(), original);
        assert!(!document.has_pending_textures());
        assert!(document.can_redo());
    }
}
