use anyhow::{Context, Result, ensure};
use nfs_formats::{
    fsh::{Fsh, FshBlock, FshEntry, block_code},
    refpack::maybe_decompress,
};
use std::{collections::BTreeMap, ops::Range};

use crate::textures::{Replacements, TexturePixels};

pub(crate) const MAX_BLOCK_SIZE: u64 = 0xFF_FFFF;
pub(crate) const CIRCUIT_TEXTURE_DIMENSION: u32 = 256;
pub(crate) const CIRCUIT_TEXTURE_BUDGET: u64 = 64 * 1024 * 1024;

pub fn circuit_archive(source: &[u8]) -> Result<Vec<u8>> {
    let bytes = maybe_decompress(source)?;
    let archive = Fsh::parse(&bytes).context("Cannot parse circuit FSH")?;
    let mut replacements = Replacements::new();
    let mut total = 0;
    for (index, entry) in archive.entries.iter().enumerate() {
        let image = entry
            .blocks
            .first()
            .context("Circuit FSH entry has no payload")?;
        let (mut width, mut height) = (u32::from(image.width), u32::from(image.height));
        if width == 0 || height == 0 {
            continue;
        }
        let mut reduction = 0;
        while width.max(height) > CIRCUIT_TEXTURE_DIMENSION {
            reduction += 1;
            width = (width / 2).max(1);
            height = (height / 2).max(1);
        }
        let levels = if reduction > 0 {
            width.max(height).ilog2() + 1
        } else {
            image.mip_levels()
        };
        let (mut w, mut h) = (width, height);
        for _ in 0..levels {
            total += u64::from(w) * u64::from(h) * 4;
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        ensure!(
            total <= CIRCUIT_TEXTURE_BUDGET,
            "Circuit FSH exceeds the 64 MiB decoded texture budget at {}",
            entry.name
        );
        if reduction > 0 {
            ensure!(
                u32::from(image.width).max(u32::from(image.height)) <= 2048,
                "Circuit texture {} exceeds the 2048 px resampling input limit",
                entry.name
            );
            let first = archive
                .decode_levels(&bytes, index, 1)
                .with_context(|| format!("Cannot resample circuit texture {}", entry.name))?
                .remove(0);
            let pixels = TexturePixels::new(first.width, first.height, first.rgba, reduction + 1);
            let rgba = pixels.mips.into_iter().last().unwrap();
            replacements.insert(
                index,
                std::sync::Arc::new(TexturePixels::new(width, height, rgba, levels)),
            );
        }
    }
    write_archive(&bytes, &replacements, true)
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
        "FSH image block is too large to retain its attachments"
    );
    Ok(())
}

pub fn write(original: &[u8], replacements: &Replacements) -> Result<Vec<u8>> {
    write_archive(original, replacements, false)
}

fn write_archive(
    original: &[u8],
    replacements: &Replacements,
    align_replacements: bool,
) -> Result<Vec<u8>> {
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
        if align_replacements {
            output.resize(output.len().next_multiple_of(16), 0);
        }
        set_entry_offset(&mut output, index)?;
        let end = ranges[&(entry.offset as usize)].end;
        write_entry(&mut output, &source, entry, end, image)?;
    }
    if align_replacements {
        output.resize(output.len().next_multiple_of(16), 0);
    }
    let size = u32::try_from(output.len())?;
    output[4..8].copy_from_slice(&size.to_le_bytes());
    verify(
        &source,
        &fsh,
        &output,
        replacements,
        &ranges,
        align_replacements,
    )?;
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
    let mut output = source[..directory_end].to_vec();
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
            for pixel in mip.chunks_exact(4) {
                output.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
    }
    output.resize(output.len().next_multiple_of(16), 0);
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
        for pixel in mip.chunks_exact(4) {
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
    allow_padding: bool,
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
                    || (allow_padding
                        && staged_payload
                            .strip_prefix(source_payload)
                            .is_some_and(|padding| padding.len() <= 15
                                && padding.iter().all(|&byte| byte == 0))),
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
    fn circuit_textures_fit_stock_dimensions_and_keep_a_complete_mip_chain() {
        let rgba = [40, 80, 120, 255];
        let source = archive();
        let large = TexturePixels::new(1024, 512, rgba.repeat(1024 * 512), 1);
        let source = append_entries(&source, [(b"test", &large)]).unwrap();
        let output = circuit_archive(&source).unwrap();
        let parsed = Fsh::parse(&output).unwrap();
        let index = parsed.entries.len() - 1;
        let levels = parsed.decode_levels(&output, index, 9).unwrap();
        assert_eq!(parsed.entries[index].offset % 16, 0);
        assert_eq!((levels[0].width, levels[0].height), (256, 128));
        assert_eq!(levels[0].rgba, rgba.repeat(256 * 128));
        assert_eq!(levels[8].rgba, rgba);
        assert_eq!(circuit_archive(&output).unwrap(), output);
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
