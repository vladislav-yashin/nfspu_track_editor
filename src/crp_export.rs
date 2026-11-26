use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3};
use nfs_formats::{
    crp::{Base, Crp, CrpEntry, Material, Primitive, tags},
    refpack::maybe_decompress,
};

use crate::{
    object_import::Asset,
    objects::{MeshKey, Object},
};
use std::collections::BTreeSet;

const IMPORTED_BASE_FLAGS: u32 = 0x8650;

pub fn use_imported_road(
    mut bytes: Vec<u8>,
    objects: impl Iterator<Item = u32>,
) -> Result<Vec<u8>> {
    let crp = Crp::parse(&bytes)?;
    let tags = imported_asset_tags(&crp, &bytes)?;
    ensure!(
        objects.into_iter().any(|tag| tags.contains(&tag)),
        "Import and place the visual road as GLB before staging this circuit"
    );
    let mut road_parts = BTreeSet::new();
    for article in crp.articles(&bytes)? {
        let Some(base) = article.level(tags::BASE) else {
            continue;
        };
        let data = crp.entry_data(&bytes, base)?;
        if Base::parse(data, base.data_offset())?.tag == crate::circuit::ROAD_TAG {
            for part in article.parts.iter().filter(|part| part.is_part(tags::PR)) {
                ensure!(part.data_len() >= 4, "Invalid generated road primitive");
                road_parts.insert(part.data_offset() + 2);
            }
        }
    }
    ensure!(
        !road_parts.is_empty(),
        "The generated circuit has no road collision geometry"
    );
    for offset in road_parts {
        let flags = u16::from_le_bytes(bytes[offset..offset + 2].try_into()?);
        bytes[offset..offset + 2]
            .copy_from_slice(&(flags & !crate::circuit::ROAD_DRAW_FLAGS).to_le_bytes());
    }
    Ok(bytes)
}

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

pub fn asset_tags(original: &[u8]) -> Result<BTreeSet<u32>> {
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    Ok(article_bases(&crp, &source)?
        .into_iter()
        .map(|base| base.tag_u32())
        .collect())
}

pub fn imported_asset_tags(crp: &Crp, source: &[u8]) -> Result<BTreeSet<u32>> {
    Ok(article_bases(crp, source)?
        .into_iter()
        .filter(|base| {
            base.flags == IMPORTED_BASE_FLAGS
                && base.tag[0] == b'I'
                && base.tag[1..]
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        .map(|base| base.tag_u32())
        .collect())
}

fn article_bases(crp: &Crp, source: &[u8]) -> Result<Vec<Base>> {
    crp.articles(source)?
        .iter()
        .filter_map(|article| article.level(tags::BASE))
        .map(|entry| {
            Ok(Base::parse(
                crp.entry_data(source, entry)?,
                entry.data_offset(),
            )?)
        })
        .collect()
}

pub fn check_import_profile(original: &[u8]) -> Result<()> {
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    opaque_material_index(&crp.materials(&source)?).map(|_| ())
}

fn opaque_material_index(materials: &[Material]) -> Result<usize> {
    materials
        .iter()
        .position(|material| {
            material.class == 4
                && material.render_method == "Opaque"
                && material.texture.iter().all(u8::is_ascii_graphic)
        })
        .context("Track has no compatible opaque material")
}

pub(crate) struct NewPart {
    tag: [u8; 4],
    kind: u8,
    count: u32,
    data: Vec<u8>,
}

impl NewPart {
    pub(crate) fn part(tag: &[u8; 2], index: u16, count: u32, data: Vec<u8>) -> Self {
        let [lo, hi] = index.to_le_bytes();
        Self {
            tag: [lo, hi, tag[1], tag[0]],
            kind: 3,
            count,
            data,
        }
    }

    pub(crate) fn level(tag: &[u8; 4], data: Vec<u8>) -> Self {
        Self {
            tag: [tag[3], tag[2], tag[1], tag[0]],
            kind: 0xea,
            count: 0,
            data,
        }
    }

    pub(crate) fn with_metadata(mut self, kind: u8, count: u32) -> Self {
        self.kind = kind;
        self.count = count;
        self
    }

    pub(crate) fn write(self, output: &mut Vec<u8>, offset: usize) -> Result<()> {
        let data_len = u32::try_from(self.data.len())?;
        ensure!(data_len <= 0xff_ffff, "CRP part exceeds the format limit");
        let start = output.len().next_multiple_of(16);
        output.resize(start, 0);
        output.extend(self.data);
        output[offset..offset + 4].copy_from_slice(&self.tag);
        write_u32(output, offset + 4, (data_len << 8) | u32::from(self.kind));
        write_u32(output, offset + 8, self.count);
        write_u32(output, offset + 12, u32::try_from(start - offset)?);
        Ok(())
    }
}

pub fn append_assets(original: &[u8], assets: &[impl AsRef<Asset>]) -> Result<Vec<u8>> {
    if assets.is_empty() {
        return Ok(original.to_vec());
    }
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let articles = crp.articles(&source)?;
    let materials = crp.materials(&source)?;
    let template_index = opaque_material_index(&materials)?;
    let material_entry = crp
        .material_entries
        .iter()
        .filter(|e| e.is_part(tags::MT))
        .nth(template_index)
        .unwrap();
    let material_template = crp.entry_data(&source, material_entry)?;

    let mut new_parts = Vec::new();
    let mut new_materials = Vec::new();
    for asset in assets.iter().map(AsRef::as_ref) {
        let offset = materials.len() + new_materials.len();
        let mut indices = std::collections::BTreeMap::new();
        for (&slot, material) in &asset.materials {
            let index =
                u16::try_from(offset + indices.len()).context("Track material table is full")?;
            indices.insert(slot, index);
            let mut data = material_template.to_vec();
            write_u32(&mut data, 0, materials[template_index].flags & !0xF);
            data[40..44].copy_from_slice(&material.texture);
            write_u32(&mut data, 68, material.address[0]);
            write_u32(&mut data, 72, material.address[1]);
            let mut entry = NewPart::part(tags::MT, index, material_entry.b(), data);
            entry.kind = material_entry.kind_byte();
            new_materials.push(entry);
        }
        new_parts.push(build_parts(asset, |slot| indices[&slot])?);
    }

    let old_entries: Vec<_> = crp
        .level
        .iter()
        .chain(&crp.material_entries)
        .chain(articles.iter().flat_map(|article| &article.parts))
        .collect();
    let level_end = 16 + crp.level.len() * 16;
    let materials_end = level_end + crp.material_entries.len() * 16;
    let table_end = old_entries
        .iter()
        .map(|entry| table_offset(entry) + 16)
        .max()
        .unwrap();
    ensure!(
        old_entries
            .iter()
            .filter(|entry| !entry.is_level(tags::ARTI))
            .all(|entry| entry.data_offset() >= table_end),
        "Track CRP data overlaps its entry table"
    );

    let level_growth = assets.len() * 16;
    let material_growth = new_materials.len() * 16;
    let part_growth = new_parts.iter().map(Vec::len).sum::<usize>() * 16;
    let mut output = source[..level_end].to_vec();
    output.resize(level_end + level_growth, 0);
    output.extend_from_slice(&source[level_end..materials_end]);
    output.resize(materials_end + level_growth + material_growth, 0);
    output.extend_from_slice(&source[materials_end..table_end]);
    output.resize(table_end + level_growth + material_growth + part_growth, 0);
    output.extend_from_slice(&source[table_end..]);
    let relocate = |offset| {
        offset
            + if offset >= level_end { level_growth } else { 0 }
            + if offset >= materials_end {
                material_growth
            } else {
                0
            }
            + if offset >= table_end { part_growth } else { 0 }
    };
    for entry in old_entries {
        let old = table_offset(entry);
        let index = relocate(old);
        let old_relative = u32::from_le_bytes(source[old + 12..old + 16].try_into()?) as usize;
        let relative = if entry.is_level(tags::ARTI) {
            (relocate(old + old_relative * 16) - index) / 16
        } else {
            relocate(entry.data_offset()) - index
        };
        write_u32(&mut output, index + 12, u32::try_from(relative)?);
    }
    let count = crp
        .header_a
        .checked_add(
            u32::try_from(assets.len())?
                .checked_mul(32)
                .context("Too many CRP articles")?,
        )
        .context("Too many CRP articles")?;
    write_u32(&mut output, 4, count);
    let material_count = crp
        .header_b
        .checked_add(u32::try_from(new_materials.len())?)
        .context("Too many CRP materials")?;
    write_u32(&mut output, 8, material_count);

    for (i, mat) in new_materials.into_iter().enumerate() {
        mat.write(&mut output, materials_end + level_growth + i * 16)?;
    }
    let mut run = table_end + level_growth + material_growth;
    for (i, parts) in new_parts.into_iter().enumerate() {
        let offset = level_end + i * 16;
        output[offset..offset + 4].copy_from_slice(b"itrA");
        write_u32(&mut output, offset + 4, 26);
        write_u32(&mut output, offset + 8, u32::try_from(parts.len())?);
        write_u32(
            &mut output,
            offset + 12,
            u32::try_from((run - offset) / 16)?,
        );
        for part in parts {
            part.write(&mut output, run)?;
            run += 16;
        }
    }
    let staged = Crp::parse(&output)?;
    let staged_articles = staged.articles(&output)?;
    let staged_materials = staged.materials(&output)?;
    ensure!(
        staged_articles.len() == articles.len() + assets.len(),
        "Imported CRP articles did not round-trip"
    );
    for (asset, article) in assets
        .iter()
        .map(AsRef::as_ref)
        .zip(&staged_articles[articles.len()..])
    {
        let geometry = staged.article_geometry(&output, article)?;
        let base = geometry.base.context("Missing imported CRP Base")?;
        ensure!(
            base.tag_u32() == asset.library.tag
                && base.flags & 0x8040 == 0x8040
                && geometry.primitives.len() == asset.prepared.model.parts.len()
                && geometry
                    .primitives
                    .iter()
                    .zip(&asset.prepared.model.parts)
                    .all(|(p, expected)| {
                        staged_materials
                            .get(usize::from(p.material))
                            .is_some_and(|m| {
                                m.texture == asset.materials[&expected.material].texture
                            })
                            && p.vertex_indices == expected.indices
                            && p.positions.len() == expected.vertices.len()
                    }),
            "Imported CRP geometry or materials did not round-trip"
        );
    }
    Ok(output)
}

fn build_parts(asset: &Asset, material_index: impl Fn(usize) -> u16) -> Result<Vec<NewPart>> {
    let geometry = asset.geometry(material_index);
    let model = &asset.prepared.model;
    let mut base = vec![0; 112];
    write_u32(&mut base, 0, IMPORTED_BASE_FLAGS);
    write_u32(&mut base, 12, 1);
    write_u32(&mut base, 16, 1);
    write_floats(&mut base, 20, model.min.to_array())?;
    write_floats(&mut base, 32, model.max.to_array())?;
    let centre = (model.min + model.max) * 0.5;
    write_floats(&mut base, 44, centre.to_array())?;
    write_floats(&mut base, 56, [1.0, model.max.distance(centre), 1.0])?;
    write_u32(&mut base, 68, asset.library.tag);
    write_u32(&mut base, 100, 1);
    base[106..108].copy_from_slice(&0x0fffu16.to_le_bytes());
    base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());

    let mut name = geometry.name.into_bytes();
    name.push(0);
    let mut parts = vec![
        NewPart::level(tags::BASE, base),
        NewPart::level(tags::NAME, name),
    ];
    parts.push(NewPart::part(
        tags::TR,
        0,
        1,
        floats(Mat4::IDENTITY.to_cols_array()),
    ));
    parts.extend(primitive_parts(&geometry.primitives)?);
    sort_parts(&mut parts[2..]);
    Ok(parts)
}

pub(crate) fn floats(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}

pub(crate) fn sort_parts(parts: &mut [NewPart]) {
    parts.sort_by_key(|part| {
        (
            part.tag[3],
            part.tag[2],
            u16::from_le_bytes([part.tag[0], part.tag[1]]),
        )
    });
}

pub(crate) fn primitive_parts(primitives: &[Primitive]) -> Result<Vec<NewPart>> {
    let mut parts = Vec::new();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut colors = Vec::new();
    for (index, primitive) in primitives.iter().enumerate() {
        let offsets = [colors.len(), uvs.len(), positions.len(), normals.len()];
        colors.extend(primitive.colors.iter().flat_map(|v| v.to_le_bytes()));
        uvs.extend(
            primitive
                .uvs
                .iter()
                .flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes())),
        );
        positions.extend(
            primitive
                .positions
                .iter()
                .flat_map(|v| v.iter().copied().chain([1.0]).flat_map(f32::to_le_bytes)),
        );
        normals.extend(
            primitive
                .normals
                .iter()
                .flat_map(|v| v.iter().copied().chain([0.0]).flat_map(f32::to_le_bytes)),
        );
        parts.push(NewPart::part(
            tags::PR,
            u16::try_from(index)?,
            primitive.vertex_indices.len() as u32,
            primitive_bytes(primitive, offsets)?,
        ));
    }
    for (tag, bytes, stride) in [
        (tags::VT, positions, 16),
        (tags::NM, normals, 16),
        (tags::UV, uvs, 8),
        (tags::DF, colors, 4),
    ] {
        if !bytes.is_empty() {
            parts.push(NewPart::part(tag, 0, (bytes.len() / stride) as u32, bytes));
        }
    }
    Ok(parts)
}

fn primitive_bytes(primitive: &Primitive, offsets: [usize; 4]) -> Result<Vec<u8>> {
    let mut data = vec![0; 48];
    data[..2].copy_from_slice(&primitive.prim_type.to_le_bytes());
    data[2..4].copy_from_slice(&primitive.flags.to_le_bytes());
    data[4..6].copy_from_slice(&primitive.material.to_le_bytes());
    data[6..8].copy_from_slice(&primitive.key_hi.to_le_bytes());
    write_floats(&mut data, 8, primitive.sphere)?;
    let streams = [
        (
            9u32,
            offsets[0],
            primitive.colors.len() * 4,
            3u16,
            0xffffu16,
        ),
        (10, offsets[1], primitive.uvs.len() * 8, 2, 1),
        (11, offsets[2], primitive.positions.len() * 16, 0, 0),
        (8, offsets[3], primitive.normals.len() * 16, 1, 0),
    ];
    let stream_count = streams.iter().filter(|stream| stream.2 != 0).count() as u32;
    write_u32(&mut data, 40, stream_count);
    write_u32(&mut data, 44, 2);
    for (slot, offset, size, kind, format) in streams.into_iter().filter(|stream| stream.2 != 0) {
        data.extend(slot.to_le_bytes());
        data.extend(u32::try_from(offset)?.to_le_bytes());
        data.extend(u16::try_from(size)?.to_le_bytes());
        data.extend(kind.to_le_bytes());
        data.extend(0u16.to_le_bytes());
        data.extend(format.to_le_bytes());
    }
    data.extend(b"\x01\x00vI\0\0\0\0");
    data.extend(b"\x01\x00uI");
    data.extend(u32::try_from(primitive.vertex_indices.len())?.to_le_bytes());
    data.extend_from_slice(&primitive.vertex_indices);
    data.extend_from_slice(&primitive.uv_indices);
    Ok(data)
}
