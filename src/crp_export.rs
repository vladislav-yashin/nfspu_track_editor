use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3};
use nfs_formats::{
    crp::{Crp, CrpEntry, tags},
    refpack::maybe_decompress,
};

use crate::objects::{MeshKey, Object};

pub fn write(original: &[u8], objects: &[Object]) -> Result<Vec<u8>> {
    let edits = objects.iter().filter_map(|object| match object.source {
        MeshKey::Crp(index) if object.changed() => Some((index, object)),
        _ => None,
    });
    if edits.clone().next().is_none() {
        return Ok(original.to_vec());
    }
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let articles = crp.articles(&source)?;
    let mut output = source.to_vec();
    for (index, object) in edits {
        let article = articles.get(index).context("Missing source CRP article")?;
        let transform = object.world_edit();
        let placed = article.parts.iter().any(is_transform);
        let animated = article.level(tags::ANQT).is_some();
        let mut kept = 0;
        for (slot, entry) in article.parts.iter().enumerate() {
            if object.deleted && entry.is_part(tags::PR) {
                continue;
            }
            let entry_offset = table_offset(entry);
            let target = entry_offset - 16 * (slot - kept);
            output[target..target + 16].copy_from_slice(&source[entry_offset..entry_offset + 16]);
            kept += 1;
            let original_part = crp.entry_data(&source, entry)?;
            let mut part = original_part.to_vec();
            if object.deleted {
                if entry.is_level(tags::BASE) {
                    part[12..16].fill(0);
                }
            } else if is_transform(entry) {
                let matrix =
                    Mat4::from_cols_array(&std::array::from_fn(|axis| number(&part, axis * 4)));
                write_floats(&mut part, 0, (transform * matrix).to_cols_array())?;
            } else if entry.is_level(tags::ANQT) {
                let rotation = Quat::from_mat3(&object.transform.rotation());
                for frame in part.chunks_exact_mut(52).take(entry.b() as usize) {
                    let base =
                        Quat::from_array(std::array::from_fn(|axis| number(frame, axis * 4)));
                    if object.rotated() {
                        write_floats(frame, 0, (rotation * base).to_array())?;
                    }
                    transform_vector(frame, 16, |point| transform.transform_point3(point))?;
                }
            } else if !placed && !animated {
                if entry.is_part(tags::VT) {
                    for vertex in part.chunks_exact_mut(16) {
                        transform_vector(vertex, 0, |point| transform.transform_point3(point))?;
                    }
                } else if entry.is_part(tags::NM) && object.rotated() {
                    for normal in part.chunks_exact_mut(16) {
                        transform_vector(normal, 0, |vector| transform.transform_vector3(vector))?;
                    }
                } else if entry.is_part(tags::PR) {
                    transform_vector(&mut part, 8, |point| transform.transform_point3(point))?;
                } else if entry.is_level(tags::BASE) {
                    transform_bounds(&mut part, transform)?;
                }
            }
            let data_offset = if part == original_part {
                entry.data_offset()
            } else {
                // Keep the source blob free for any other entry that aliases it.
                let offset = output.len().next_multiple_of(16);
                output.resize(offset, 0);
                output.extend_from_slice(&part);
                offset
            };
            write_u32(
                &mut output,
                target + 12,
                u32::try_from(data_offset - target)?,
            );
        }
        if object.deleted {
            let offset = table_offset(&crp.level[article.level_index]);
            write_u32(&mut output, offset + 8, u32::try_from(kept)?);
        }
    }
    let exported = Crp::parse(&output).context("Cannot reparse staged CRP")?;
    let staged_articles = exported.articles(&output)?;
    ensure!(
        articles.len() == staged_articles.len(),
        "Staged CRP article indices changed"
    );
    for (index, object) in objects
        .iter()
        .filter(|object| object.changed())
        .filter_map(|object| match object.source {
            MeshKey::Crp(index) => Some((index, object)),
            MeshKey::Scn(_) => None,
        })
    {
        let geometry = exported.article_geometry(&output, &staged_articles[index])?;
        ensure!(
            object.deleted == geometry.primitives.is_empty(),
            "Staged CRP article did not round-trip"
        );
    }
    Ok(output)
}

fn is_transform(entry: &CrpEntry) -> bool {
    entry.is_part(tags::TR) && entry.data_len() >= 64
}

fn table_offset(entry: &CrpEntry) -> usize {
    16 + 16 * entry.entry_index() as usize
}

fn number(data: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn vector(data: &[u8], offset: usize) -> Vec3 {
    Vec3::from_array(std::array::from_fn(|axis| number(data, offset + axis * 4)))
}

fn write_u32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_floats<const N: usize>(data: &mut [u8], offset: usize, values: [f32; N]) -> Result<()> {
    for (axis, value) in values.into_iter().enumerate() {
        ensure!(
            value.is_finite(),
            "Object transform exceeds CRP coordinate limits"
        );
        write_u32(data, offset + axis * 4, value.to_bits());
    }
    Ok(())
}

fn transform_vector(
    data: &mut [u8],
    offset: usize,
    transform: impl FnOnce(Vec3) -> Vec3,
) -> Result<()> {
    let value = transform(vector(data, offset));
    write_floats(data, offset, value.to_array())
}

fn transform_bounds(base: &mut [u8], transform: Mat4) -> Result<()> {
    let min = vector(base, 20);
    let max = vector(base, 32);
    let mut transformed_min = Vec3::splat(f32::INFINITY);
    let mut transformed_max = Vec3::splat(f32::NEG_INFINITY);
    for x in [min.x, max.x] {
        for y in [min.y, max.y] {
            for z in [min.z, max.z] {
                let point = transform.transform_point3(Vec3::new(x, y, z));
                transformed_min = transformed_min.min(point);
                transformed_max = transformed_max.max(point);
            }
        }
    }
    write_floats(base, 20, transformed_min.to_array())?;
    write_floats(base, 32, transformed_max.to_array())?;
    transform_vector(base, 44, |point| transform.transform_point3(point))
}
