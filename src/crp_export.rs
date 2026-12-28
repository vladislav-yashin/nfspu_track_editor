use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3};
use nfs_formats::{
    crp::{
        ArticleGeometry, Base, Crp, CrpEntry, Material, Primitive, prim_type, stream_kind, tags,
    },
    refpack::maybe_decompress,
};

use crate::stream_binding::{PrimitiveBindings, SourceBindings, StreamBindings};
use crate::{circuit::Slice, circuit_gameplay::GameplayError};
use crate::{
    object_import::{AlphaMode, Asset},
    objects::{MeshKey, Object},
};
use std::collections::{BTreeMap, BTreeSet};

mod spatial;
use spatial::static_runs;

const IMPORTED_BASE_FLAGS: u32 = 0x8650;
const STATIC_VISUAL_NAME: &str = "Circuit model ";
const GENERATED_VISUAL_NAME: &str = "Circuit surface ";
const CORNERS_PER_DRAW: usize = 96;
const DRAWS_PER_ARTICLE: usize = 8;

/// Replace generated runs and simulation data while keeping authored article
/// indices and material bindings stable for existing document objects.
pub(crate) fn replace_circuit_road(
    original: &[u8],
    road: &[u8],
    current_slices: &[Slice],
    objects: &[Object],
    surface_overrides: &BTreeMap<PrimitiveId, u8>,
    imported_road: bool,
) -> Result<Vec<u8>> {
    let original = maybe_decompress(original)?;
    let source = Crp::parse(&original)?;
    let rebuilt = Crp::parse(road)?;
    let mut articles = Vec::new();
    let mut replacement = rebuilt.articles(road)?.into_iter();
    let mut found_sections = vec![false; current_slices.len()];
    for (id, article) in source.articles(&original)?.into_iter().enumerate() {
        let geometry = source.article_geometry(&original, &article)?;
        let collision = geometry
            .base
            .as_ref()
            .is_some_and(|base| crate::circuit::is_generated_road(&geometry.name, base.tag_u32()));
        let generated = is_generated_article(&geometry);
        let article_error = |code, reason: &str| GameplayError {
            article_id: Some(id),
            ..GameplayError::new(code, format!("Article {id} ({}) {reason}", geometry.name))
        };
        if generated {
            if let Some((&(_, primitive), &surface)) =
                surface_overrides.range((id, 0)..=(id, usize::MAX)).next()
            {
                return Err(GameplayError {
                    primitive_id: Some(Box::new(primitive)),
                    surface_type: Some(i64::from(surface)),
                    ..article_error(
                        "circuit_primitive_surface_override",
                        &format!(
                            "has a surface override on primitive {primitive}; use a route section surface assignment instead"
                        ),
                    )
                }
                .into());
            }
            ensure!(
                !objects
                    .iter()
                    .any(|object| object.source == MeshKey::Crp(id) && object.changed()),
                article_error(
                    "circuit_mesh_override",
                    "has a direct road mesh edit; revert the edit before replacing the route"
                )
            );
            if collision
                && let Err((section, primitive_id)) =
                    matches_circuit_collision(&geometry, current_slices, &mut found_sections)
            {
                let location = match (section, primitive_id) {
                    (Some(section), Some(primitive)) => {
                        format!(" at section {section}, primitive {primitive}")
                    }
                    (Some(section), None) => format!(" starting at section {section}"),
                    (None, _) => {
                        " (article has an invalid or outside-route section range)".to_owned()
                    }
                };
                return Err(GameplayError {
                    section,
                    primitive_id: primitive_id.map(Box::new),
                    ..article_error(
                        "circuit_mesh_override",
                        &format!(
                            "does not match the current route ribbon{location}; restore the generated collision mesh before replacing the route"
                        ),
                    )
                }
                .into());
            }
            if let Some(article) = replacement.next() {
                articles.push(replacement_parts(
                    &rebuilt,
                    road,
                    &article.parts,
                    imported_road,
                )?);
            }
        } else {
            ensure!(
                articles.len() == id,
                article_error(
                    "circuit_article_id_conflict",
                    "would change ID after shrinking the road; keep enough generated articles before this article"
                )
            );
            articles.push(copy_parts(&source, &original, &article.parts)?);
        }
    }
    if let Some(section) = found_sections.iter().position(|&found| !found) {
        return Err(GameplayError {
            section: Some(section),
            ..GameplayError::new(
                "circuit_road_missing",
                format!(
                    "The active CRP is missing generated road section {section}; restore the generated collision mesh"
                ),
            )
        }
        .into());
    }
    for article in replacement {
        articles.push(replacement_parts(
            &rebuilt,
            road,
            &article.parts,
            imported_road,
        )?);
    }
    let simulation = |entry: &CrpEntry| entry.is_level(b"SimD") || entry.is_level(b"SimT");
    let mut levels = copy_parts(
        &source,
        &original,
        source
            .level
            .iter()
            .filter(|entry| !entry.is_level(tags::ARTI) && !simulation(entry)),
    )?;
    for entry in rebuilt
        .level
        .iter()
        .filter(|entry| simulation(entry))
        .chain(&rebuilt.material_entries)
    {
        levels.push(NewPart::copy(&rebuilt, road, entry)?);
    }
    write_circuit(articles, levels)
}

pub(crate) fn is_generated_article(geometry: &ArticleGeometry) -> bool {
    geometry.base.as_ref().is_some_and(|base| {
        crate::circuit::is_generated_road(&geometry.name, base.tag_u32())
            || (base.flags == crate::circuit::VISUAL_FLAGS
                && geometry.name.starts_with(GENERATED_VISUAL_NAME))
    })
}

fn replacement_parts(
    crp: &Crp,
    bytes: &[u8],
    entries: &[CrpEntry],
    imported_road: bool,
) -> Result<Vec<NewPart>> {
    let mut parts = copy_parts(crp, bytes, entries)?;
    if imported_road {
        for (entry, part) in entries.iter().zip(&mut parts) {
            if entry.is_part(tags::PR) {
                let flags = u16::from_le_bytes(part.data[2..4].try_into()?);
                part.data[2..4]
                    .copy_from_slice(&(flags & !crate::circuit::ROAD_DRAW_FLAGS).to_le_bytes());
            }
        }
    }
    Ok(parts)
}

fn matches_circuit_collision(
    article: &ArticleGeometry,
    slices: &[Slice],
    found_sections: &mut [bool],
) -> std::result::Result<(), (Option<usize>, Option<usize>)> {
    let Some(start) = article
        .name
        .strip_prefix("Road ")
        .and_then(|start| start.parse::<usize>().ok())
    else {
        return Err((None, None));
    };
    if start.saturating_add(article.primitives.len()) > slices.len() {
        return Err((None, None));
    }
    if article.transform.is_some() || article.primitives.is_empty() {
        return Err(((start < slices.len()).then_some(start), None));
    }
    for (primitive_id, primitive) in article.primitives.iter().enumerate() {
        let section = start + primitive_id;
        let a = slices[section];
        let b = slices[(section + 1) % slices.len()];
        let corners = [a.left_edge, b.left_edge, a.right_edge, b.right_edge];
        if found_sections[section]
            || primitive.positions.len() != corners.len()
            || !corners.iter().all(|corner| {
                primitive
                    .positions
                    .iter()
                    .any(|&position| corner.distance_squared(Vec3::from_array(position)) <= 1e-6)
            })
        {
            return Err((Some(section), Some(primitive_id)));
        }
        found_sections[section] = true;
    }
    Ok(())
}

pub(crate) fn copy_parts<'a>(
    crp: &Crp,
    bytes: &[u8],
    parts: impl IntoIterator<Item = &'a CrpEntry>,
) -> Result<Vec<NewPart>> {
    parts
        .into_iter()
        .map(|entry| NewPart::copy(crp, bytes, entry))
        .collect()
}

pub fn static_circuit(
    original: &[u8],
    binding_source: &[u8],
    id: &str,
    objects: &[Object],
    imported_road: bool,
) -> Result<(Vec<u8>, BTreeSet<u32>)> {
    let source = maybe_decompress(original)?;
    let bindings_source = maybe_decompress(binding_source)?;
    let bindings_crp = Crp::parse(&bindings_source)?;
    let crp = Crp::parse(&source)?;
    let imported = imported_asset_tags(&crp, &source)?;
    let mut placements = BTreeMap::<u32, Vec<Mat4>>::new();
    for object in objects.iter().filter(|object| !object.deleted) {
        if let MeshKey::Scn(tag) = object.source
            && imported.contains(&tag)
        {
            placements.entry(tag).or_default().push(object.model());
        }
    }
    let mut runs = Vec::new();
    let mut visuals = Vec::new();
    let mut road_display_material = None;
    let materials = crp.materials(&source)?;
    // The display material of a generated road is a clone of the opaque
    // template appended after the source table, so reserve its row when the
    // table exists. A track without an opaque material only fails later if a
    // road actually needs the display material.
    let mut packed_materials = SourceBindings::from_materials(
        StreamBindings::resolve(&bindings_crp, &bindings_source)?,
        materials.clone(),
    );
    if let Ok(template) = opaque_material_index(&materials) {
        let mut display = materials[template].clone();
        display.flags = materials[template].flags & !0xf;
        packed_materials.push(display);
    }
    let table = packed_materials.table();
    let mut baked_visual = false;
    let mut road_found = false;
    // Staged indices of the articles whose primitives this call repacks; the
    // copied articles keep descriptors this export did not write.
    let mut rebuilt = Vec::new();
    // Staged indices of the generated-road articles copied unchanged. Their
    // descriptors were written by `road_crp` from the `Opaque` template, so
    // they are verified like the rebuilt ones instead of shipping unchecked.
    let mut copied_roads = Vec::new();
    for article in crp.articles(&source)? {
        let geometry = crp.article_geometry(&source, &article)?;
        let Some(base) = geometry.base else {
            anyhow::bail!("Circuit CRP article has no Base record");
        };
        let tag = base.tag_u32();
        if let Some(transforms) = placements.get(&tag) {
            let base_entry = article
                .level(tags::BASE)
                .context("Missing imported Base record")?;
            for &transform in transforms {
                static_runs(
                    crp.entry_data(&source, base_entry)?,
                    &format!("{STATIC_VISUAL_NAME}{}", geometry.name),
                    &geometry.primitives,
                    transform,
                    &table,
                    &mut visuals,
                )?;
            }
            continue;
        }
        let staged_index = runs.len();
        let road = crate::circuit::is_generated_road(&geometry.name, tag);
        road_found |= road;
        let mut road_primitives = geometry.primitives;
        if road && tag != 0 {
            for primitive in &mut road_primitives {
                ensure!(
                    primitive.prim_type == prim_type::STRIP
                        && primitive.vertex_indices.len() == 4
                        && primitive.uv_indices.len() == 4
                        && primitive.colors.len() == 4,
                    "Legacy circuit does not contain the expected indexed road strip"
                );
                primitive.prim_type = prim_type::LIST;
                let order = [2, 0, 1, 2, 1, 3];
                primitive.vertex_indices = order.map(|i| primitive.vertex_indices[i]).to_vec();
                primitive.uv_indices = order.map(|i| primitive.uv_indices[i]).to_vec();
                primitive.colors = order.map(|i| primitive.colors[i]).to_vec();
            }
        }
        if road
            && !imported_road
            && road_primitives
                .iter()
                .any(|primitive| primitive.flags & crate::circuit::ROAD_DRAW_FLAGS != 0)
        {
            let collision_material = road_primitives[0].material;
            let display_index =
                u16::try_from(materials.len()).context("Circuit material table is full")?;
            let entry = materials
                .get(usize::from(collision_material))
                .context("Missing road material")?;
            if let Some(texture) = road_display_material {
                ensure!(
                    texture == entry.texture,
                    "Generated road uses unexpected material bindings"
                );
            }
            road_display_material = Some(entry.texture);
            let mut display = road_primitives.clone();
            for primitive in &mut display {
                ensure!(
                    materials
                        .get(usize::from(primitive.material))
                        .is_some_and(|material| material.texture == entry.texture),
                    "Generated road uses unexpected material bindings"
                );
                primitive.material = display_index;
            }
            let base_entry = article
                .level(tags::BASE)
                .context("Missing generated road Base record")?;
            generated_surface_runs(
                crp.entry_data(&source, base_entry)?,
                &format!("{GENERATED_VISUAL_NAME}{}", geometry.name),
                &display,
                Mat4::IDENTITY,
                &table,
                &mut visuals,
            )?;
        }
        baked_visual |= base.flags == crate::circuit::VISUAL_FLAGS
            && geometry.name.starts_with(STATIC_VISUAL_NAME)
            && !road_primitives.is_empty();
        let mut parts = Vec::new();
        for entry in &article.parts {
            let mut part = NewPart::copy(&crp, &source, entry)?;
            if road && entry.is_level(tags::BASE) {
                write_u32(&mut part.data, 0, crate::circuit::ROAD_FLAGS);
                write_u32(&mut part.data, 68, 0);
            }
            if road && entry.is_part(tags::PR) && tag != 0 {
                continue;
            }
            if road && entry.is_part(tags::PR) {
                let flags = u16::from_le_bytes(part.data[2..4].try_into()?);
                part.data[2..4]
                    .copy_from_slice(&(flags & !crate::circuit::ROAD_DRAW_FLAGS).to_le_bytes());
            }
            parts.push(part);
        }
        if road && tag != 0 {
            parts.retain(|part| {
                ![tags::VT, tags::NM, tags::UV, tags::DF]
                    .iter()
                    .any(|tag| part.tag[2..] == [tag[1], tag[0]])
            });
            for primitive in &mut road_primitives {
                primitive.flags &= !crate::circuit::ROAD_DRAW_FLAGS;
            }
            parts.extend(primitive_parts(&road_primitives, &table)?);
            sort_parts(&mut parts[2..]);
            rebuilt.push(staged_index);
        } else if road {
            copied_roads.push(staged_index);
        }
        runs.push(parts);
    }
    ensure!(road_found, "Circuit CRP has no generated road");
    ensure!(
        !imported_road || baked_visual || !visuals.is_empty(),
        "Import and place the visual road as GLB before staging this circuit"
    );
    let (visual_runs, expected_visuals): (Vec<_>, Vec<_>) = visuals.into_iter().unzip();
    let first_visual = runs.len();
    runs.extend(visual_runs);
    let mut level = Vec::new();
    for entry in crp.level.iter().filter(|entry| !entry.is_level(tags::ARTI)) {
        let mut part = NewPart::copy(&crp, &source, entry)?;
        if entry.is_level(b"SimD") || entry.is_level(b"SimT") {
            part.kind = 0xfa;
        }
        level.push(part);
    }
    for entry in crp
        .material_entries
        .iter()
        .filter(|entry| !entry.is_part(tags::SN))
    {
        level.push(NewPart::copy(&crp, &source, entry)?);
    }
    if let Some(texture) = road_display_material {
        let template = opaque_material_index(&materials)?;
        let entry = crp
            .material_entries
            .iter()
            .filter(|entry| entry.is_part(tags::MT))
            .nth(template)
            .context("Missing opaque road display material")?;
        let mut data = crp.entry_data(&source, entry)?.to_vec();
        write_u32(&mut data, 0, materials[template].flags & !0xf);
        data[40..44].copy_from_slice(&texture);
        level.push(
            NewPart::part(tags::MT, u16::try_from(materials.len())?, entry.b(), data)
                .with_metadata(entry.kind_byte(), entry.b()),
        );
    }
    let mut texture = NewPart::copy(
        &crp,
        &source,
        crp.material_entries
            .iter()
            .find(|entry| entry.is_part(tags::SN))
            .context("Circuit CRP has no FSH reference")?,
    )?;
    texture.data = format!("{id}.fsh\0").into_bytes();
    level.push(texture);
    let output = write_circuit(runs, level)?;
    let staged = Crp::parse(&output)?;
    let articles = staged.articles(&output)?;
    ensure!(
        articles.len() == first_visual + expected_visuals.len()
            && staged.texture_file_name(&output)?.as_deref() == Some(&format!("{id}.fsh")),
        "Circuit CRP article table or FSH reference did not round-trip"
    );
    for (article, expected) in articles[first_visual..].iter().zip(expected_visuals) {
        let decoded = staged.article_geometry(&output, article)?;
        ensure!(
            decoded.transform.is_none()
                && decoded
                    .base
                    .is_some_and(|base| base.flags == crate::circuit::VISUAL_FLAGS)
                && decoded.primitives.len() == expected.len(),
            "Static circuit geometry or material bindings did not round-trip"
        );
        for (index, (actual, expected)) in decoded.primitives.iter().zip(&expected).enumerate() {
            let streams = table.resolve(expected, index)?;
            ensure!(
                actual.material == expected.material
                    && actual.positions == expected.positions
                    && actual.uvs == expected.uvs
                    && if streams.bound(nfs_formats::crp::stream_kind::DF) {
                        actual.colors == expected.colors
                    } else {
                        actual.colors.is_empty()
                    }
                    && actual.vertex_indices == expected.vertex_indices
                    && actual.uv_indices == expected.uv_indices,
                "Static circuit geometry or material bindings did not round-trip"
            );
        }
    }
    table.verify_staged_streams(
        &staged,
        &output,
        rebuilt
            .into_iter()
            .chain(copied_roads)
            .chain(first_visual..articles.len())
            .map(|index| (index, &articles[index])),
    )?;
    Ok((output, placements.into_keys().collect()))
}

fn generated_surface_runs(
    source_base: &[u8],
    asset_name: &str,
    primitives: &[Primitive],
    transform: Mat4,
    bindings: &PrimitiveBindings<'_>,
    runs: &mut Vec<(Vec<NewPart>, Vec<Primitive>)>,
) -> Result<()> {
    let mut base = source_base.to_vec();
    write_u32(&mut base, 0, crate::circuit::VISUAL_FLAGS);
    write_u32(&mut base, 68, 0);
    transform_bounds(&mut base, transform)?;
    let mut draws = Vec::new();
    for (index, primitive) in primitives.iter().enumerate() {
        let streams = bindings.resolve(primitive, index)?;
        ensure!(
            primitive.prim_type == prim_type::LIST
                && !primitive.vertex_indices.is_empty()
                && primitive.vertex_indices.len().is_multiple_of(3)
                && primitive.vertex_indices.len() == primitive.uv_indices.len()
                && (primitive.vertex_indices.len() == primitive.colors.len()
                    || (primitive.colors.is_empty()
                        && streams.stream_slot(stream_kind::DF)?.is_none())),
            "Circuit model {asset_name:?} has unsupported triangle streams"
        );
        for start in (0..primitive.vertex_indices.len()).step_by(CORNERS_PER_DRAW) {
            let end = (start + CORNERS_PER_DRAW).min(primitive.vertex_indices.len());
            let mut positions = Vec::with_capacity(end - start);
            let mut uvs = Vec::with_capacity(end - start);
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            for i in start..end {
                let point = primitive
                    .positions
                    .get(usize::from(primitive.vertex_indices[i]))
                    .context("Circuit position index outside stream")?;
                let point = transform.transform_point3(Vec3::from_array(*point));
                ensure!(
                    point.is_finite(),
                    "Circuit model {asset_name:?} has a non-finite position"
                );
                min = min.min(point);
                max = max.max(point);
                positions.push(point.to_array());
                uvs.push(
                    *primitive
                        .uvs
                        .get(usize::from(primitive.uv_indices[i]))
                        .context("Circuit UV index outside stream")?,
                );
            }
            let centre = (min + max) * 0.5;
            let indices: Vec<_> = (0..u8::try_from(end - start)?).collect();
            draws.push(Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: primitive.flags,
                material: primitive.material,
                key_hi: primitive.key_hi,
                sphere: [centre.x, centre.y, centre.z, max.distance(centre)],
                positions,
                uvs,
                normals: Vec::new(),
                colors: if primitive.colors.is_empty() {
                    Vec::new()
                } else {
                    primitive.colors[start..end].to_vec()
                },
                vertex_indices: indices.clone(),
                uv_indices: indices,
                vt_first: 0,
            });
        }
    }
    for group in draws.chunks(DRAWS_PER_ARTICLE) {
        let mut parts = vec![
            NewPart::level(tags::BASE, base.clone()),
            NewPart::level(tags::NAME, format!("{asset_name}\0").into_bytes()),
        ];
        parts.extend(primitive_parts(group, bindings)?);
        sort_parts(&mut parts[2..]);
        runs.push((parts, group.to_vec()));
    }
    Ok(())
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
            if object.deleted
                && (entry.is_part(tags::PR)
                    || object.native_knockable.is_some() && is_transform(entry))
            {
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
                    if object.native_knockable.is_some() {
                        part[68..72].fill(0);
                    }
                }
            } else if is_transform(entry) {
                let matrix =
                    Mat4::from_cols_array(&std::array::from_fn(|axis| number(&part, axis * 4)));
                write_floats(&mut part, 0, (transform * matrix).to_cols_array())?;
            } else if entry.is_level(tags::ANQT) {
                let rotation = Quat::from_mat3(&object.transform.rotation());
                for frame in part
                    .as_chunks_mut::<52>()
                    .0
                    .iter_mut()
                    .take(entry.b() as usize)
                {
                    let base =
                        Quat::from_array(std::array::from_fn(|axis| number(frame, axis * 4)));
                    if object.rotated() {
                        write_floats(frame, 0, (rotation * base).to_array())?;
                    }
                    transform_vector(frame, 16, |point| transform.transform_point3(point))?;
                }
            } else if !placed && !animated {
                if entry.is_part(tags::VT) {
                    for vertex in part.as_chunks_mut::<16>().0.iter_mut() {
                        transform_vector(vertex, 0, |point| transform.transform_point3(point))?;
                    }
                } else if entry.is_part(tags::NM) && object.rotated() {
                    for normal in part.as_chunks_mut::<16>().0.iter_mut() {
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
            MeshKey::Scn(_) | MeshKey::Knockable(_) | MeshKey::Retired => None,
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
        .filter(is_imported_base)
        .map(|base| base.tag_u32())
        .collect())
}

fn is_imported_base(base: &Base) -> bool {
    base.flags == IMPORTED_BASE_FLAGS
        && base.tag[0] == b'I'
        && base.tag[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub(crate) fn is_decorative(base: &Base, name: &str) -> bool {
    is_imported_base(base)
        || (base.flags == crate::circuit::VISUAL_FLAGS
            && (name.starts_with(STATIC_VISUAL_NAME) || name.starts_with(GENERATED_VISUAL_NAME)))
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

pub fn check_import_profile(
    original: &[u8],
    modes: impl IntoIterator<Item = AlphaMode>,
) -> Result<()> {
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let materials = crp.materials(&source)?;
    let modes: BTreeSet<_> = modes.into_iter().collect();
    import_material_templates(&crp, &source, &materials, modes)?;
    Ok(())
}

fn import_material_templates(
    crp: &Crp,
    source: &[u8],
    materials: &[Material],
    modes: BTreeSet<AlphaMode>,
) -> Result<BTreeMap<AlphaMode, usize>> {
    let mut templates = BTreeMap::new();
    if modes.contains(&AlphaMode::Opaque) {
        templates.insert(AlphaMode::Opaque, opaque_material_index(materials)?);
    }
    if modes.contains(&AlphaMode::Blend) {
        let methods = crp.render_methods(source)?;
        let bindings = StreamBindings::resolve(crp, source)?;
        // Do not guess from texture opacity, method name or the MASK template.
        // A regular, culled, straight-alpha pass is required: GLB double-sided
        // faces are already paired in geometry. Reject a biased/additive,
        // non-culling or multi-pass fallback rather than doubling opacity.
        let index = materials
            .iter()
            .enumerate()
            .filter(|(_, material)| {
                material.texture.iter().all(u8::is_ascii_graphic)
                    && crate::import::crp_alpha_mode(&methods,material) == AlphaMode::Blend
                    && bindings.slots(&material.render_method).is_ok()
            })
            .min_by_key(|(_, m)| m.render_method != "FullAmbient")
            .map(|(index, _)| index)
            .context("Track has no compatible single-pass straight-alpha BLEND material with proven streams")?;
        templates.insert(AlphaMode::Blend, index);
    }
    if modes.contains(&AlphaMode::Mask) {
        let methods = crp.render_methods(source)?;
        // The track renderer enables alpha testing for these texture passes.
        // Exclude shadow-biased and multi-pass sorting profiles.
        let index = materials
            .iter()
            .position(|material| {
                material.class == 4
                    && matches!(
                        material.render_method.as_str(),
                        "Normal" | "FullAmbient" | "NormMatState"
                    )
                    && material.texture.iter().all(u8::is_ascii_graphic)
                    && nfs_assets::track::render_states(&methods, material)
                        .is_some_and(|states| states[1] == 2 && states[2] == 0 && states[4] == 0)
            })
            .context("Track has no compatible cutout material")?;
        templates.insert(AlphaMode::Mask, index);
    }
    Ok(templates)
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

#[derive(Clone)]
pub(crate) struct NewPart {
    tag: [u8; 4],
    kind: u8,
    count: u32,
    data: Vec<u8>,
}

pub(crate) struct SurfaceMaterial {
    pub index: u16,
    pub part: Option<NewPart>,
}

pub(crate) fn surface_materials(
    assignments: impl IntoIterator<Item = (usize, u8)>,
    parts: &[NewPart],
    materials: &[Material],
) -> Result<BTreeMap<(usize, u8), SurfaceMaterial>> {
    let mut result = BTreeMap::new();
    let mut next = materials.len();
    for (source, surface) in assignments.into_iter().collect::<BTreeSet<_>>() {
        let material = materials
            .get(source)
            .context("Missing original surface material")?;
        let (index, part) = if material.flags & 0xf == u32::from(surface) {
            (u16::try_from(source)?, None)
        } else {
            let index = u16::try_from(next)?;
            next += 1;
            let mut part = parts
                .get(source)
                .context("Missing original material record")?
                .clone();
            part.tag[..2].copy_from_slice(&index.to_le_bytes());
            write_u32(
                &mut part.data,
                0,
                (material.flags & !0xf) | u32::from(surface),
            );
            (index, Some(part))
        };
        result.insert((source, surface), SurfaceMaterial { index, part });
    }
    Ok(result)
}

impl NewPart {
    pub(crate) fn copy(crp: &Crp, source: &[u8], entry: &CrpEntry) -> Result<Self> {
        let offset = table_offset(entry);
        Ok(Self {
            tag: source[offset..offset + 4].try_into()?,
            kind: entry.kind_byte(),
            count: entry.b(),
            data: crp.entry_data(source, entry)?.to_vec(),
        })
    }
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

    pub(crate) fn vertex_payload(&self) -> Option<&[u8]> {
        (self.tag[2..] == *b"tv").then_some(&self.data)
    }

    pub(crate) fn payload_mut(&mut self) -> &mut [u8] {
        &mut self.data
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

pub(crate) fn write_circuit(articles: Vec<Vec<NewPart>>, level: Vec<NewPart>) -> Result<Vec<u8>> {
    ensure!(
        articles.len() <= usize::from(u16::MAX),
        "Circuit CRP exceeds 65,535 articles"
    );
    let mut run = 16 + (articles.len() + level.len()) * 16;
    let mut output = vec![0; run + articles.iter().map(Vec::len).sum::<usize>() * 16];
    output[..4].copy_from_slice(b"karT");
    write_u32(&mut output, 4, (u32::try_from(articles.len())? << 5) | 26);
    write_u32(&mut output, 8, u32::try_from(level.len())?);
    write_u32(&mut output, 12, 1);
    let mut entry = 16;
    for parts in articles {
        output[entry..entry + 4].copy_from_slice(b"itrA");
        write_u32(&mut output, entry + 4, 26);
        write_u32(&mut output, entry + 8, u32::try_from(parts.len())?);
        write_u32(&mut output, entry + 12, u32::try_from((run - entry) / 16)?);
        for part in parts {
            part.write(&mut output, run)?;
            run += 16;
        }
        entry += 16;
    }
    for part in level {
        part.write(&mut output, entry)?;
        entry += 16;
    }
    Ok(output)
}

pub(crate) type PrimitiveId = (usize, usize);

pub(crate) fn rotate_circuit_slices(
    original: Vec<u8>,
    from: usize,
    to: usize,
    count: usize,
) -> Result<Vec<u8>> {
    if from == to {
        return Ok(original);
    }
    const SLICE_BYTES: usize = 80;
    let source = maybe_decompress(&original)?;
    let crp = Crp::parse(&source)?;
    let entry = crp
        .level
        .iter()
        .find(|entry| entry.is_level(b"SimD"))
        .context("Circuit CRP is missing SimD")?;
    let data = crp.entry_data(&source, entry)?;
    let length = count
        .checked_mul(SLICE_BYTES)
        .context("Circuit slice table is too large")?;
    ensure!(
        entry.b() as usize == count && data.len() == length && from < count && to < count,
        "Circuit slice table does not match the route"
    );
    let shift = (count + to - from) % count * SLICE_BYTES;
    let mut output = source.to_vec();
    let offset = output.len().next_multiple_of(16);
    let slot = table_offset(entry);
    output.resize(offset, 0);
    output.extend_from_slice(&data[shift..]);
    output.extend_from_slice(&data[..shift]);
    for (index, slice) in output[offset..]
        .as_chunks_mut::<SLICE_BYTES>()
        .0
        .iter_mut()
        .enumerate()
    {
        write_u32(slice, 0, u32::try_from(index)?);
    }
    write_u32(&mut output, slot + 12, u32::try_from(offset - slot)?);
    Ok(output)
}

pub(crate) fn write_surfaces(
    original: &[u8],
    assignments: &BTreeMap<PrimitiveId, u8>,
) -> Result<Vec<u8>> {
    if assignments.is_empty() {
        return Ok(original.to_vec());
    }
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let articles = crp.articles(&source)?;
    let materials = crp.materials(&source)?;
    let material_parts = crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
        .map(|entry| NewPart::copy(&crp, &source, entry))
        .collect::<Result<Vec<_>>>()?;
    let primitive_entry = |article: usize, primitive: usize| {
        articles
            .get(article)
            .and_then(|article| {
                article
                    .parts
                    .iter()
                    .filter(|entry| entry.is_part(tags::PR))
                    .nth(primitive)
            })
            .context("Missing source CRP primitive")
    };
    let mut edits = Vec::new();
    for (&(article, primitive), &surface) in assignments {
        let entry = primitive_entry(article, primitive)?;
        let bytes = crp.entry_data(&source, entry)?;
        let material = usize::from(u16::from_le_bytes(
            bytes
                .get(4..6)
                .context("Missing primitive material")?
                .try_into()?,
        ));
        edits.push((entry, material, surface));
    }
    let selected = surface_materials(
        edits
            .iter()
            .map(|&(_, material, surface)| (material, surface)),
        &material_parts,
        &materials,
    )?;
    let growth = selected
        .values()
        .filter(|material| material.part.is_some())
        .count()
        * 16;
    let (mut output, materials_end, _) =
        grow_tables(&source, &crp, &articles, (0, None), (growth, None), 0)?;
    write_u32(
        &mut output,
        8,
        crp.header_b
            .checked_add(u32::try_from(growth / 16)?)
            .context("Too many CRP materials")?,
    );
    for (index, part) in selected
        .values()
        .filter_map(|material| material.part.clone())
        .enumerate()
    {
        part.write(&mut output, materials_end + index * 16)?;
    }
    for (entry, material, surface) in edits {
        let index = selected[&(material, surface)].index;
        if usize::from(index) != material {
            let slot = table_offset(entry) + growth;
            let offset = output.len().next_multiple_of(16);
            output.resize(offset, 0);
            let mut bytes = crp.entry_data(&source, entry)?.to_vec();
            bytes[4..6].copy_from_slice(&index.to_le_bytes());
            output.extend_from_slice(&bytes);
            write_u32(&mut output, slot + 12, u32::try_from(offset - slot)?);
        }
    }
    let staged = Crp::parse(&output)?;
    let materials = staged.materials(&output)?;
    let articles = staged.articles(&output)?;
    for (&(article, primitive), &surface) in assignments {
        let entry = articles[article]
            .parts
            .iter()
            .filter(|entry| entry.is_part(tags::PR))
            .nth(primitive)
            .context("Staged surface primitive is missing")?;
        let bytes = staged.entry_data(&output, entry)?;
        let material = usize::from(u16::from_le_bytes(bytes[4..6].try_into()?));
        ensure!(
            materials
                .get(material)
                .is_some_and(|material| material.flags & 0xf == u32::from(surface)),
            "Staged surface did not round-trip"
        );
    }
    Ok(output)
}

fn grow_tables(
    source: &[u8],
    crp: &Crp,
    articles: &[nfs_formats::crp::Article],
    level_growth: (usize, Option<usize>),
    material_growth: (usize, Option<usize>),
    part_growth: usize,
) -> Result<(Vec<u8>, usize, usize)> {
    let old_entries: Vec<_> = crp
        .level
        .iter()
        .chain(&crp.material_entries)
        .chain(articles.iter().flat_map(|article| &article.parts))
        .collect();
    let level_end = 16 + crp.level.len() * 16;
    let (level_growth, insertion_offset) = level_growth;
    let insertion_offset = insertion_offset.unwrap_or(level_end);
    ensure!(
        (16..=level_end).contains(&insertion_offset) && insertion_offset % 16 == 0,
        "Invalid CRP level insertion offset"
    );
    let materials_end = level_end + crp.material_entries.len() * 16;
    let (material_growth, material_offset) = material_growth;
    let material_offset = material_offset.unwrap_or(materials_end);
    ensure!(
        (level_end..=materials_end).contains(&material_offset) && material_offset % 16 == 0,
        "Invalid CRP material insertion offset"
    );
    let table_end = old_entries
        .iter()
        .map(|entry| table_offset(entry) + 16)
        .max()
        .unwrap();
    // Some packages append another native part table after earlier payloads.
    // That is valid: rebase every address, but never cut through an existing
    // payload at one of the insertion boundaries.
    for entry in old_entries
        .iter()
        .filter(|entry| !entry.is_level(tags::ARTI))
    {
        let start = entry.data_offset();
        let end = start
            .checked_add(entry.data_len())
            .context("CRP part length overflow")?;
        ensure!(
            [
                (insertion_offset, level_growth),
                (material_offset, material_growth),
                (table_end, part_growth)
            ]
            .iter()
            .all(|&(at, growth)| growth == 0 || !(start < at && at < end)),
            "CRP growth would split an existing payload"
        );
    }

    let mut output = source[..insertion_offset].to_vec();
    output.resize(insertion_offset + level_growth, 0);
    output.extend_from_slice(&source[insertion_offset..material_offset]);
    output.resize(material_offset + level_growth + material_growth, 0);
    output.extend_from_slice(&source[material_offset..table_end]);
    output.resize(table_end + level_growth + material_growth + part_growth, 0);
    output.extend_from_slice(&source[table_end..]);
    let relocate = |offset| {
        offset
            + if offset >= insertion_offset {
                level_growth
            } else {
                0
            }
            + if offset >= material_offset {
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
    Ok((output, materials_end, table_end))
}

// Native PC lookup at 0x59F5E0 searches unsigned 32-bit raw tags; its
// caller 0x59F700 gives the non-article sibling region, including materials.
fn native_intro_slot(source: &[u8], crp: &Crp) -> Option<usize> {
    let count = crp.header_b as usize;
    let start = (crp.header_c as usize)
        .checked_add((crp.header_a >> 5) as usize)?
        .checked_mul(16)?;
    let table = source.get(start..start.checked_add(count.checked_mul(16)?)?)?;
    let tag = |slot: usize| {
        let start = slot * 16;
        u32::from_le_bytes(table[start..start + 4].try_into().unwrap())
    };
    let wanted = u32::from_le_bytes(*b"nAmC");
    let (mut lo, mut hi) = (0, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if tag(mid) < wanted {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo < count && tag(lo) == wanted).then_some(start + lo * 16)
}

pub(crate) fn write_intro_cameras(
    original: Vec<u8>,
    edits: &BTreeMap<usize, Vec<u8>>,
) -> Result<Vec<u8>> {
    if edits.is_empty() {
        return Ok(original);
    }
    let source = maybe_decompress(&original)?;
    let crp = Crp::parse(&source)?;
    let slots: Vec<_> = crp.level.iter().filter(|e| e.is_level(b"CmAn")).collect();
    ensure!(
        if slots.is_empty() {
            edits.len() == 1 && edits.contains_key(&0)
        } else {
            edits.keys().all(|index| *index < slots.len())
        },
        "Intro camera slot does not exist"
    );
    // Porsche.exe searches non-article root siblings by unsigned raw u32 tag,
    // not by decoded FourCC and not by a linear scan. Insert at the native
    // ordering boundary and never sort or otherwise reorder unrelated records.
    let first_sibling = (crp.header_c as usize + (crp.header_a >> 5) as usize) * 16;
    let level_end = 16 + crp.level.len() * 16;
    let native_tag = u32::from_le_bytes(*b"nAmC");
    let insertion_offset = if slots.is_empty() {
        ensure!(
            (16..=level_end).contains(&first_sibling),
            "Invalid CRP article count"
        );
        (first_sibling..level_end)
            .step_by(16)
            .find(|&at| u32::from_le_bytes(source[at..at + 4].try_into().unwrap()) >= native_tag)
            .unwrap_or(level_end)
    } else {
        level_end
    };
    let mut output = if slots.is_empty() {
        let articles = crp.articles(&source)?;
        let (mut output, _, _) = grow_tables(
            &source,
            &crp,
            &articles,
            (16, Some(insertion_offset)),
            (0, None),
            0,
        )?;
        write_u32(
            &mut output,
            8,
            crp.header_b
                .checked_add(1)
                .context("Too many level entries")?,
        );
        output
    } else {
        source.to_vec()
    };
    for (&index, data) in edits {
        let (offset, kind, count) = slots
            .get(index)
            .map_or((insertion_offset, 0xea, 1), |entry| {
                (table_offset(entry), entry.kind_byte(), entry.b())
            });
        NewPart::level(b"CmAn", data.clone())
            .with_metadata(kind, count)
            .write(&mut output, offset)?;
    }
    if slots.is_empty() {
        let written_crp = Crp::parse(&output)?;
        ensure!(
            native_intro_slot(&output, &written_crp) == Some(insertion_offset),
            "Opening camera cannot be found by the native PC root lookup"
        );
    }
    let written = read_intro_cameras(&output)?;
    for (&index, expected) in edits {
        ensure!(
            written.get(index) == Some(expected),
            "Intro camera did not round-trip"
        );
    }
    Ok(output)
}

pub(crate) fn read_intro_cameras(original: &[u8]) -> Result<Vec<Vec<u8>>> {
    if original.is_empty() {
        return Ok(Vec::new());
    }
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    crp.level
        .iter()
        .filter(|e| e.is_level(b"CmAn"))
        .map(|entry| Ok(crp.entry_data(&source, entry)?.to_vec()))
        .collect()
}

pub fn append_assets(original: &[u8], assets: &[impl AsRef<Asset>]) -> Result<Vec<u8>> {
    if assets.is_empty() {
        return Ok(original.to_vec());
    }
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let articles = crp.articles(&source)?;
    let materials = crp.materials(&source)?;
    let modes = assets
        .iter()
        .map(AsRef::as_ref)
        .flat_map(|asset| asset.materials.values().map(|material| material.alpha_mode))
        .collect();
    let templates = import_material_templates(&crp, &source, &materials, modes)?;
    let material_entries: Vec<_> = crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
        .collect();

    // The staged material rows continue the source table; each one keeps the
    // render method of the template it was cloned from, so its stream binding
    // resolves through that template's method.
    let mut packed_materials = SourceBindings::resolve(&crp, &source)?;
    let mut new_materials = Vec::new();
    let mut indices = Vec::with_capacity(assets.len());
    for asset in assets.iter().map(AsRef::as_ref) {
        let offset = materials.len() + new_materials.len();
        let mut assigned = std::collections::BTreeMap::new();
        for (&slot, material) in &asset.materials {
            let index =
                u16::try_from(offset + assigned.len()).context("Track material table is full")?;
            assigned.insert(slot, index);
            let template_index = templates[&material.alpha_mode];
            let template = &materials[template_index];
            let material_entry = material_entries[template_index];
            let mut data = crp.entry_data(&source, material_entry)?.to_vec();
            write_u32(&mut data, 0, template.flags & !0xF);
            data[40..44].copy_from_slice(&material.texture);
            write_u32(&mut data, 68, material.address[0]);
            write_u32(&mut data, 72, material.address[1]);
            let mut entry = NewPart::part(tags::MT, index, material_entry.b(), data);
            entry.kind = material_entry.kind_byte();
            new_materials.push(entry);
            let mut staged = template.clone();
            staged.flags = template.flags & !0xF;
            staged.texture = material.texture;
            staged.address = material.address;
            packed_materials.push(staged);
        }
        indices.push(assigned);
    }
    let table = packed_materials.table();
    let mut new_parts = Vec::with_capacity(assets.len());
    for (asset, indices) in assets.iter().map(AsRef::as_ref).zip(&indices) {
        new_parts.push(build_parts(asset, |slot| indices[&slot], &table)?);
    }

    let (article_at, material_at) = append_offsets(&crp);
    let level_growth = assets.len() * 16;
    let material_growth = new_materials.len() * 16;
    let part_growth = new_parts.iter().map(Vec::len).sum::<usize>() * 16;
    let (mut output, _, table_end) = grow_tables(
        &source,
        &crp,
        &articles,
        (level_growth, Some(article_at)),
        (material_growth, Some(material_at)),
        part_growth,
    )?;
    let count = crp
        .header_a
        .checked_add(
            u32::try_from(new_parts.len())?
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
        mat.write(&mut output, material_at + level_growth + i * 16)?;
    }
    let mut run = table_end + level_growth + material_growth;
    for (i, parts) in new_parts.into_iter().enumerate() {
        let offset = article_at + i * 16;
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
                && geometry.primitives.len() == asset.parts().len()
                && geometry
                    .primitives
                    .iter()
                    .zip(asset.parts())
                    .all(|(p, expected)| {
                        staged_materials
                            .get(usize::from(p.material))
                            .is_some_and(|m| {
                                let assigned = &asset.materials[&expected.material];
                                let template = &materials[templates[&assigned.alpha_mode]];
                                let flags = template.flags & !0xF;
                                m.texture == assigned.texture
                                    && m.address == assigned.address
                                    && m.flags == flags
                                    && m.render_method == template.render_method
                            })
                            && p.vertex_indices == expected.indices
                            && p.positions.len() == expected.vertices.len()
                    }),
            "Imported CRP geometry or materials did not round-trip"
        );
    }
    table.verify_staged_streams(
        &staged,
        &output,
        staged_articles.iter().enumerate().skip(articles.len()),
    )?;
    Ok(output)
}

/// Builds one private library article from edited mesh geometry.
///
/// The article reuses the source material slots, so appending it needs no
/// material or texture rows. Its Base record mirrors an imported visual:
/// library flag, imported-base flags, the allocated tag, drawable bounds and
/// one LOD. The caller owns tag uniqueness and the article-count budget.
pub(crate) fn private_article_parts(
    tag: u32,
    name: &str,
    geometry: &ArticleGeometry,
    bindings: &PrimitiveBindings<'_>,
) -> Result<Vec<NewPart>> {
    ensure!(
        !geometry.primitives.is_empty(),
        "A private mesh article needs at least one primitive"
    );
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for position in geometry
        .primitives
        .iter()
        .flat_map(|primitive| &primitive.positions)
    {
        let point = Vec3::from_array(*position);
        ensure!(point.is_finite(), "Private mesh has a non-finite position");
        min = min.min(point);
        max = max.max(point);
    }
    let centre = (min + max) * 0.5;
    let mut base = vec![0; 112];
    write_u32(&mut base, 0, IMPORTED_BASE_FLAGS);
    write_u32(&mut base, 12, 1);
    write_u32(&mut base, 16, 1);
    write_floats(&mut base, 20, min.to_array())?;
    write_floats(&mut base, 32, max.to_array())?;
    write_floats(&mut base, 44, centre.to_array())?;
    write_floats(&mut base, 56, [1.0, max.distance(centre), 1.0])?;
    write_u32(&mut base, 68, tag);
    write_u32(&mut base, 100, 1);
    base[106..108].copy_from_slice(&0x0fffu16.to_le_bytes());
    base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());

    let name = name.trim_end_matches('\0');
    let mut name = name.as_bytes().to_vec();
    name.push(0);
    let mut parts = vec![
        NewPart::level(tags::BASE, base),
        NewPart::level(tags::NAME, name),
        NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
    ];
    parts.extend(primitive_parts(&geometry.primitives, bindings)?);
    sort_parts(&mut parts[2..]);
    Ok(parts)
}

pub(crate) fn append_articles(
    original: &[u8],
    articles: Vec<Vec<NewPart>>,
    bindings: &PrimitiveBindings<'_>,
) -> Result<Vec<u8>> {
    append_articles_and_materials(original, articles, Vec::new(), bindings)
}

/// Appends private library articles and the material records they reference.
///
/// Existing article and material payloads are copied unchanged; only the entry
/// tables and following data move. New material slots continue the current
/// table, so a shared source record is never rewritten. Both budgets are
/// checked before the output is assembled, and every appended article and
/// material is decoded again, with its stream descriptors verified against the
/// render-method bindings the articles were packed with, before the result is
/// returned.
pub(crate) fn append_articles_and_materials(
    original: &[u8],
    articles: Vec<Vec<NewPart>>,
    materials: Vec<NewPart>,
    bindings: &PrimitiveBindings<'_>,
) -> Result<Vec<u8>> {
    append_articles_impl(original, articles, materials, bindings, false)
}

pub(crate) fn append_knockables(
    original: &[u8],
    prefab: &crate::knockable::Prefab,
    texture_key: [u8; 4],
    placements: impl Iterator<Item = crate::objects::Transform>,
) -> Result<Vec<u8>> {
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let materials = crp.materials(&source)?;
    let mut bindings = SourceBindings::resolve(&crp, &source)?;
    let mut donor = prefab.material.clone();
    donor.data[40..44].copy_from_slice(&texture_key);
    let expected = Material::parse(&donor.data, 0)?;
    let same = crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
        .position(|entry| {
            crp.entry_data(&source, entry)
                .is_ok_and(|bytes| bytes == donor.data)
        });
    let slot = u16::try_from(same.unwrap_or(materials.len()))
        .context("Track has no free material slot for the cone")?;
    let new_materials = if same.is_some() {
        Vec::new()
    } else {
        donor.tag[..2].copy_from_slice(&slot.to_le_bytes());
        bindings.push(expected);
        vec![donor]
    };
    let shape = prefab.shape(original)?;
    let articles = (shape == crate::knockable::ConeShape::NewLibrary)
        .then(|| prefab.library(slot))
        .into_iter()
        .chain(placements.map(|transform| prefab.placed(transform, slot, shape)))
        .collect();
    append_articles_impl(original, articles, new_materials, &bindings.table(), true)
}

// Keep native siblings after all articles and new mt rows before sn/sf. Older
// non-contiguous tables are preserved instead of silently reordering articles;
// when appending, place each new article after the last existing one.
fn append_offsets(crp: &Crp) -> (usize, usize) {
    let root_end = 16 + crp.level.len() * 16;
    let article_at = crp
        .level
        .iter()
        .rfind(|entry| entry.is_level(tags::ARTI))
        .map_or(16, |entry| table_offset(entry) + 16);
    let material_at = crp
        .material_entries
        .iter()
        .rfind(|entry| entry.is_part(tags::MT))
        .map_or(root_end, |entry| table_offset(entry) + 16);
    (article_at, material_at)
}
fn append_articles_impl(
    original: &[u8],
    articles: Vec<Vec<NewPart>>,
    materials: Vec<NewPart>,
    bindings: &PrimitiveBindings<'_>,
    native_dynamic: bool,
) -> Result<Vec<u8>> {
    if articles.is_empty() && materials.is_empty() {
        return Ok(original.to_vec());
    }
    let source = maybe_decompress(original)?;
    let crp = Crp::parse(&source)?;
    let existing = crp.articles(&source)?;
    ensure!(
        existing.len() + articles.len() <= usize::from(u16::MAX),
        "Track CRP exceeds 65,535 articles"
    );
    let material_count = crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
        .count();
    ensure!(
        material_count + materials.len() <= usize::from(u16::MAX) + 1,
        "Track CRP exceeds 65,536 materials"
    );
    let level_growth = articles.len() * 16;
    let material_growth = materials.len() * 16;
    let part_growth = articles.iter().map(Vec::len).sum::<usize>() * 16;
    let (article_at, material_at) = append_offsets(&crp);
    let (mut output, _, table_end) = grow_tables(
        &source,
        &crp,
        &existing,
        (level_growth, Some(article_at)),
        (material_growth, Some(material_at)),
        part_growth,
    )?;
    let count = crp
        .header_a
        .checked_add(
            u32::try_from(articles.len())?
                .checked_mul(32)
                .context("Too many CRP articles")?,
        )
        .context("Too many CRP articles")?;
    write_u32(&mut output, 4, count);
    let material_header = crp
        .header_b
        .checked_add(u32::try_from(materials.len())?)
        .context("Too many CRP materials")?;
    write_u32(&mut output, 8, material_header);
    for (index, material) in materials.into_iter().enumerate() {
        material.write(&mut output, material_at + level_growth + index * 16)?;
    }
    let mut run = table_end + level_growth + material_growth;
    for (index, parts) in articles.into_iter().enumerate() {
        let offset = article_at + index * 16;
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
    let staged = Crp::parse(&output).context("Cannot reparse appended CRP articles")?;
    let staged_articles = staged.articles(&output)?;
    ensure!(
        staged_articles.len() == existing.len() + level_growth / 16,
        "Appended CRP articles did not round-trip"
    );
    let staged_materials = staged.materials(&output)?;
    ensure!(
        staged_materials.len() == material_count + material_growth / 16,
        "Appended CRP materials did not round-trip"
    );
    for article in &staged_articles[existing.len()..] {
        let geometry = staged.article_geometry(&output, article)?;
        ensure!(
            geometry.base.as_ref().is_some_and(|base| (base.is_library()
                || native_dynamic && base.tag_u32() == crate::knockable::CONE)
                && base.tag_u32() != 0)
                && !geometry.primitives.is_empty(),
            "An appended CRP article lost its asset identity"
        );
    }
    bindings.verify_staged_streams(
        &staged,
        &output,
        staged_articles.iter().enumerate().skip(existing.len()),
    )?;
    Ok(output)
}

fn build_parts(
    asset: &Asset,
    material_index: impl Fn(usize) -> u16,
    bindings: &PrimitiveBindings<'_>,
) -> Result<Vec<NewPart>> {
    let geometry = asset.geometry(material_index);
    let min = Vec3::from(asset.bounds.min);
    let max = Vec3::from(asset.bounds.max);
    let mut base = vec![0; 112];
    write_u32(&mut base, 0, IMPORTED_BASE_FLAGS);
    write_u32(&mut base, 12, 1);
    write_u32(&mut base, 16, 1);
    write_floats(&mut base, 20, asset.bounds.min)?;
    write_floats(&mut base, 32, asset.bounds.max)?;
    let centre = (min + max) * 0.5;
    write_floats(&mut base, 44, centre.to_array())?;
    write_floats(&mut base, 56, [1.0, max.distance(centre), 1.0])?;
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
    parts.extend(primitive_parts(&geometry.primitives, bindings)?);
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

pub(crate) fn primitive_parts(
    primitives: &[Primitive],
    bindings: &PrimitiveBindings<'_>,
) -> Result<Vec<NewPart>> {
    let mut parts = Vec::new();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut colors = Vec::new();
    for (index, primitive) in primitives.iter().enumerate() {
        let streams = bindings.resolve(primitive, index)?;
        let offsets = [colors.len(), uvs.len(), positions.len(), normals.len()];
        let mut slots = [None; 4];
        for (at, kind) in [
            stream_kind::DF,
            stream_kind::UV,
            stream_kind::VT,
            stream_kind::NM,
        ]
        .into_iter()
        .enumerate()
        {
            let has_data = match kind {
                stream_kind::DF => !primitive.colors.is_empty(),
                stream_kind::UV => !primitive.uvs.is_empty(),
                stream_kind::VT => !primitive.positions.is_empty(),
                _ => !primitive.normals.is_empty(),
            };
            if has_data {
                slots[at] = streams.stream_slot(kind)?;
            }
        }
        // A stream the method does not bind is omitted from the shared buffer
        // too, so the next primitive's windows stay aligned with the parts that
        // are actually written.
        if slots[0].is_some() {
            colors.extend(primitive.colors.iter().flat_map(|v| v.to_le_bytes()));
        }
        if slots[1].is_some() {
            uvs.extend(
                primitive
                    .uvs
                    .iter()
                    .flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes())),
            );
        }
        if slots[2].is_some() {
            positions.extend(
                primitive
                    .positions
                    .iter()
                    .flat_map(|v| v.iter().copied().chain([1.0]).flat_map(f32::to_le_bytes)),
            );
        }
        if slots[3].is_some() {
            normals.extend(
                primitive
                    .normals
                    .iter()
                    .flat_map(|v| v.iter().copied().chain([0.0]).flat_map(f32::to_le_bytes)),
            );
        }
        parts.push(NewPart::part(
            tags::PR,
            u16::try_from(index)?,
            primitive.vertex_indices.len() as u32,
            primitive_bytes(primitive, offsets, slots)?,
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

/// One packed `pr` record. `offsets` and `slots` index the streams in
/// descriptor order: DF, UV, VT, NM.
fn primitive_bytes(
    primitive: &Primitive,
    offsets: [usize; 4],
    slots: [Option<u32>; 4],
) -> Result<Vec<u8>> {
    let mut data = vec![0; 48];
    data[..2].copy_from_slice(&primitive.prim_type.to_le_bytes());
    data[2..4].copy_from_slice(&primitive.flags.to_le_bytes());
    data[4..6].copy_from_slice(&primitive.material.to_le_bytes());
    data[6..8].copy_from_slice(&primitive.key_hi.to_le_bytes());
    write_floats(&mut data, 8, primitive.sphere)?;
    let streams = [
        (
            slots[0],
            offsets[0],
            primitive.colors.len() * 4,
            stream_kind::DF,
            0xffffu16,
        ),
        (
            slots[1],
            offsets[1],
            primitive.uvs.len() * 8,
            stream_kind::UV,
            1,
        ),
        (
            slots[2],
            offsets[2],
            primitive.positions.len() * 16,
            stream_kind::VT,
            0,
        ),
        (
            slots[3],
            offsets[3],
            primitive.normals.len() * 16,
            stream_kind::NM,
            0,
        ),
    ];
    let stream_count = streams
        .iter()
        .filter(|(slot, _, size, ..)| slot.is_some() && *size != 0)
        .count() as u32;
    write_u32(&mut data, 40, stream_count);
    write_u32(&mut data, 44, 2);
    for (slot, offset, size, kind, format) in streams
        .into_iter()
        .filter(|(slot, _, size, ..)| slot.is_some() && *size != 0)
    {
        data.extend(slot.expect("filtered to bound streams").to_le_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_binding::{SourceBindings, fixtures};
    use nfs_formats::crp::{PrimitiveRecord, layer_class};

    fn private_article(tag: &[u8; 4]) -> Vec<NewPart> {
        let geometry = ArticleGeometry {
            name: "Cap fixture".into(),
            base: None,
            transform: Some(Mat4::IDENTITY.to_cols_array()),
            transforms: Vec::new(),
            primitives: vec![Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: 0x0202,
                material: 0,
                key_hi: 0x8000,
                sphere: [0.5, 0.0, 0.5, 1.0],
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
                normals: Vec::new(),
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                colors: vec![u32::MAX; 3],
                vertex_indices: vec![0, 1, 2],
                uv_indices: vec![0, 1, 2],
                vt_first: 0,
            }],
        };
        let bindings = crate::stream_binding::fixtures::opaque_bindings();
        private_article_parts(
            u32::from_le_bytes(*tag),
            &geometry.name,
            &geometry,
            &bindings.table(),
        )
        .unwrap()
    }

    #[test]
    fn append_cap_accepts_the_last_article_and_rejects_the_next() {
        const MAX_ARTICLES: usize = u16::MAX as usize;
        let fixture = write_circuit(
            vec![Vec::new(); MAX_ARTICLES - 1],
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                fixtures::material(0, "Opaque", 0),
            ],
        )
        .unwrap();
        // `Crp::parse` ties `header_a` to the parsed article table, so the
        // `checked_add` guard cannot overflow once this cap holds: the cap is
        // the reachable boundary.
        let appended = append_articles(
            &fixture,
            vec![private_article(b"i900")],
            &fixtures::opaque_bindings().table(),
        )
        .unwrap();
        let crp = Crp::parse(&appended).unwrap();
        assert_eq!(crp.articles(&appended).unwrap().len(), MAX_ARTICLES);
        assert_eq!(crp.header_a >> 5, MAX_ARTICLES as u32);

        let error = append_articles(
            &appended,
            vec![private_article(b"i901")],
            &fixtures::opaque_bindings().table(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("65,535 articles"), "{error}");
        assert_eq!(
            Crp::parse(&appended).unwrap().header_a >> 5,
            MAX_ARTICLES as u32
        );

        // `Crp::parse` rejects a `header_a` that disagrees with the article
        // table, so a count large enough to overflow `checked_add` cannot
        // reach `append_articles` through a parsed track.
        let mut tampered = fixture;
        tampered[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Crp::parse(&tampered).is_err());
    }

    /// The `pr` bytes the exporter wrote before the binding change: fixed
    /// `Opaque` slots for a first primitive with all four streams at offset 0.
    fn opaque_expected_primitive_bytes(primitive: &Primitive) -> Vec<u8> {
        let mut data = vec![0; 48];
        data[..2].copy_from_slice(&primitive.prim_type.to_le_bytes());
        data[2..4].copy_from_slice(&primitive.flags.to_le_bytes());
        data[4..6].copy_from_slice(&primitive.material.to_le_bytes());
        data[6..8].copy_from_slice(&primitive.key_hi.to_le_bytes());
        for (index, value) in primitive.sphere.into_iter().enumerate() {
            data[8 + index * 4..12 + index * 4].copy_from_slice(&value.to_le_bytes());
        }
        write_u32(&mut data, 40, 4);
        write_u32(&mut data, 44, 2);
        for (slot, offset, size, kind, format) in [
            (9u32, 0u32, 12u16, 3u16, 0xffffu16),
            (10, 0, 24, 2, 1),
            (11, 0, 48, 0, 0),
            (8, 0, 48, 1, 0),
        ] {
            data.extend(slot.to_le_bytes());
            data.extend(offset.to_le_bytes());
            data.extend(size.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(format.to_le_bytes());
        }
        data.extend(b"\x01\x00vI\0\0\0\0");
        data.extend(b"\x01\x00uI");
        data.extend(
            u32::try_from(primitive.vertex_indices.len())
                .unwrap()
                .to_le_bytes(),
        );
        data.extend_from_slice(&primitive.vertex_indices);
        data.extend_from_slice(&primitive.uv_indices);
        data
    }

    fn streams(record: &PrimitiveRecord) -> Vec<(u16, u32, u32)> {
        record
            .streams
            .iter()
            .map(|stream| (stream.kind, stream.slot, stream.byte_offset))
            .collect()
    }

    fn packed_streams(part: &NewPart) -> Vec<(u16, u32, u32)> {
        streams(&PrimitiveRecord::parse(&part.data, 0).unwrap())
    }

    #[test]
    fn opaque_articles_keep_the_previous_fixed_layout() {
        let primitive = fixtures::opaque_primitive(0);
        let bindings = fixtures::opaque_bindings();
        let parts = primitive_parts(std::slice::from_ref(&primitive), &bindings.table()).unwrap();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0].tag, [0, 0, b'r', b'p']);
        assert_eq!(parts[0].data, opaque_expected_primitive_bytes(&primitive));
        assert_eq!(
            packed_streams(&parts[0]),
            [
                (stream_kind::DF, 9, 0),
                (stream_kind::UV, 10, 0),
                (stream_kind::VT, 11, 0),
                (stream_kind::NM, 8, 0),
            ]
        );
        assert_eq!(parts[1].tag, [0, 0, b't', b'v']);
        assert_eq!(parts[1].count, 3);
        assert_eq!(
            parts[1].data,
            floats(
                primitive
                    .positions
                    .iter()
                    .flat_map(|v| v.iter().copied().chain([1.0]))
            )
        );
        assert_eq!(parts[2].tag, [0, 0, b'm', b'n']);
        assert_eq!(parts[2].count, 3);
        assert_eq!(
            parts[2].data,
            floats(
                primitive
                    .normals
                    .iter()
                    .flat_map(|v| v.iter().copied().chain([0.0]))
            )
        );
        assert_eq!(parts[3].tag, [0, 0, b'v', b'u']);
        assert_eq!(parts[3].count, 3);
        assert_eq!(
            parts[3].data,
            floats(primitive.uvs.iter().flat_map(|v| v.iter().copied()))
        );
        assert_eq!(parts[4].tag, [0, 0, b'f', b'd']);
        assert_eq!(parts[4].count, 3);
        assert_eq!(
            parts[4].data,
            primitive
                .colors
                .iter()
                .flat_map(|color| color.to_le_bytes())
                .collect::<Vec<_>>()
        );
    }

    fn full_ambient_method() -> NewPart {
        fixtures::method(
            "FullAmbient",
            &fixtures::plain_ops(&fixtures::FULL_AMBIENT_KEYS),
        )
    }

    /// A method with the cutout key table, a `STATE` data block for every op
    /// and the `Opaque` DF-key op built only with `df_mask`.
    fn cutout_method(name: &str, keys: &[u32], df_mask: u32) -> NewPart {
        let count = keys.len();
        let ops_at = 0x1C + 16;
        let blocks_at = ops_at + count * 16;
        let data_at = blocks_at + count * 16;
        let mut data = vec![0; data_at + count * 24];
        data[..name.len()].copy_from_slice(name.as_bytes());
        fixtures::write_u32(&mut data, 0x10, 1);
        fixtures::write_u32(&mut data, 0x14, u32::try_from(count).unwrap());
        fixtures::write_u32(&mut data, 0x18, u32::try_from(count).unwrap());
        fixtures::write_u32(&mut data, 0x1C, 0);
        fixtures::write_u32(&mut data, 0x20, u32::try_from(count).unwrap());
        for (index, &key) in keys.iter().enumerate() {
            let at = ops_at + index * 16;
            let mask = if key == fixtures::OPAQUE_DF_KEY {
                df_mask
            } else if key == fixtures::OPAQUE_NM_KEY {
                0x200
            } else {
                0
            };
            fixtures::write_u32(&mut data, at, key);
            fixtures::write_u32(&mut data, at + 4, layer_class::STATE);
            fixtures::write_u32(&mut data, at + 8, 0);
            fixtures::write_u32(&mut data, at + 12, mask);
            let block = blocks_at + index * 16;
            fixtures::write_u32(&mut data, block, key);
            fixtures::write_u32(&mut data, block + 4, u32::try_from(index * 24).unwrap());
            fixtures::write_u32(&mut data, block + 8, 24);
            fixtures::write_u32(&mut data, block + 12, 0);
            for (value_index, value) in [1i32, 2, 0, 1, 0, -1].into_iter().enumerate() {
                fixtures::write_u32(
                    &mut data,
                    data_at + index * 24 + value_index * 4,
                    value as u32,
                );
            }
        }
        NewPart::level(tags::RMTH, data)
    }

    /// A track whose mask template is `method` and whose native primitives bind
    /// it, next to the `Opaque` evidence that teaches the DF key.
    fn cutout_track(method: &str, template_op_mask: u32) -> Vec<u8> {
        let method_part = if method == "FullAmbient" {
            cutout_method("FullAmbient", &fixtures::FULL_AMBIENT_KEYS, 0)
        } else {
            cutout_method(method, &fixtures::CUTOUT_KEYS, 0x100)
        };
        let native = if method == "FullAmbient" {
            fixtures::FULL_AMBIENT_STREAMS.to_vec()
        } else {
            vec![(stream_kind::UV, 8), (stream_kind::VT, 9)]
        };
        fixtures::circuit(
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                method_part,
            ],
            vec![
                fixtures::material(0, "Opaque", 0),
                fixtures::textured_material(1, method, template_op_mask, b"cutx"),
            ],
            vec![
                vec![fixtures::native_primitive(0, &fixtures::OPAQUE_STREAMS)],
                vec![fixtures::native_primitive(1, &native)],
            ],
        )
    }

    /// A `MASK` GLB asset with positions, UVs, normals and vertex colours.
    fn masked_asset() -> std::sync::Arc<crate::object_import::Asset> {
        alpha_asset("MASK")
    }

    fn alpha_asset(mode: &str) -> std::sync::Arc<crate::object_import::Asset> {
        use crate::object_import::{
            Bindings, Prepared,
            tests::{fixture, with_texture},
        };
        use std::sync::Arc;

        let bytes = fixture(|document, bin| {
            with_texture(document, bin, 3, [10, 20, 30, 255]);
            document["materials"][0]["alphaMode"] = serde_json::json!(mode);
            let start = bin.len();
            for _ in 0..3 {
                bin.extend([0.0f32, 1.0, 0.0].into_iter().flat_map(f32::to_le_bytes));
            }
            document["buffers"][0]["byteLength"] = serde_json::json!(bin.len());
            let view = document["bufferViews"].as_array().unwrap().len();
            document["bufferViews"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"buffer":0,"byteOffset":start,"byteLength":36}));
            let accessor = document["accessors"].as_array().unwrap().len();
            document["accessors"].as_array_mut().unwrap().push(
                serde_json::json!({"bufferView":view,"count":3,"componentType":5126,"type":"VEC3"}),
            );
            document["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] =
                serde_json::json!(accessor);
        });
        Arc::new(
            Arc::new(Prepared::new(&bytes).unwrap())
                .assign(*b"i900", &Bindings::new(), &mut Default::default())
                .unwrap(),
        )
    }

    /// The staged material row and primitive of one appended asset article.
    fn staged_asset(
        output: &[u8],
        existing_articles: usize,
    ) -> (
        Crp,
        Vec<nfs_formats::crp::Article>,
        Vec<Material>,
        ArticleGeometry,
    ) {
        let crp = Crp::parse(output).unwrap();
        let articles = crp.articles(output).unwrap();
        let materials = crp.materials(output).unwrap();
        let geometry = crp
            .article_geometry(output, &articles[existing_articles])
            .unwrap();
        (crp, articles, materials, geometry)
    }

    #[test]
    fn first_cutout_on_an_opaque_only_track_bakes_without_a_diffuse_stream() {
        let source = fixtures::circuit(
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                cutout_method("FullAmbient", &fixtures::FULL_AMBIENT_KEYS, 0),
            ],
            vec![
                fixtures::material(0, "Opaque", 0),
                fixtures::textured_material(1, "FullAmbient", 0, b"cutx"),
            ],
            vec![vec![fixtures::native_primitive(
                0,
                &fixtures::OPAQUE_STREAMS,
            )]],
        );
        let output = append_assets(&source, &[masked_asset()]).unwrap();
        let (crp, articles, _, geometry) = staged_asset(&output, 1);
        let bindings = SourceBindings::resolve(&crp, &output).unwrap();
        let mut runs = Vec::new();
        static_runs(
            crp.entry_data(&output, articles[1].level(tags::BASE).unwrap())
                .unwrap(),
            "Circuit model mask",
            &geometry.primitives,
            Mat4::IDENTITY,
            &bindings.table(),
            &mut runs,
        )
        .unwrap();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].1.iter().all(|draw| draw.colors.is_empty()));
        assert!(runs[0].0.iter().all(|part| part.tag[2..] != *b"fd"));
    }

    #[test]
    fn first_blend_uses_declared_slots_and_rejects_nonstandard_passes() {
        let keys = &fixtures::FULL_AMBIENT_KEYS;
        let mut method = cutout_method("FullAmbient", keys, 0);
        // One active STATE and one texture op, not merely a method with a familiar name.
        for i in 1..keys.len() {
            fixtures::write_u32(
                &mut method.data,
                44 + i * 16 + 4,
                if i == 1 { 4 } else { 3 },
            );
        }
        let source = |method| {
            fixtures::circuit(
                vec![fixtures::method("Opaque", &fixtures::OPAQUE_OPS), method],
                vec![
                    fixtures::material(0, "Opaque", 0),
                    fixtures::textured_material(1, "FullAmbient", 0, b"cutx"),
                ],
                vec![vec![fixtures::native_primitive(
                    0,
                    &fixtures::OPAQUE_STREAMS,
                )]],
            )
        };
        let asset = alpha_asset("BLEND");
        let output = append_assets(&source(method.clone()), std::slice::from_ref(&asset)).unwrap();
        let (crp, _, materials, geometry) = staged_asset(&output, 1);
        SourceBindings::resolve(&crp, &output).unwrap();
        assert!(!geometry.primitives.is_empty());
        for primitive in geometry.primitives {
            assert_eq!(
                materials[usize::from(primitive.material)].render_method,
                "FullAmbient"
            );
            assert!(!primitive.positions.is_empty() && !primitive.uvs.is_empty());
            assert!(primitive.colors.is_empty());
        }
        let mut untextured = method.clone();
        fixtures::write_u32(&mut untextured.data, 44 + 16 + 4, 3);
        fixtures::write_u32(&mut method.data, 44 + keys.len() * 32 + 8, 1);
        for bad in [method, untextured] {
            let err = append_assets(&source(bad), std::slice::from_ref(&asset)).unwrap_err();
            assert!(
                format!("{err:#}").contains("straight-alpha BLEND"),
                "{err:#}"
            );
        }
    }

    #[test]
    fn mask_assets_write_the_cutout_methods_slots_without_df() {
        let asset = masked_asset();
        let parts = asset.parts().len();
        let bytes = cutout_track("FullAmbient", 0);
        let output = append_assets(&bytes, &[asset]).unwrap();
        let (crp, articles, materials, geometry) = staged_asset(&output, 2);
        assert_eq!(geometry.primitives.len(), parts);
        assert!(
            geometry
                .primitives
                .iter()
                .all(|primitive| primitive.colors.is_empty())
        );
        let primitive = &geometry.primitives[0];
        assert!(!primitive.positions.is_empty());
        assert!(!primitive.uvs.is_empty());
        assert!(!primitive.normals.is_empty());
        let material = &materials[usize::from(primitive.material)];
        assert_eq!(material.render_method, "FullAmbient");
        let pr = articles[2]
            .parts
            .iter()
            .find(|entry| entry.is_part(tags::PR))
            .unwrap();
        let record = PrimitiveRecord::parse(crp.entry_data(&output, pr).unwrap(), 0).unwrap();
        assert_eq!(
            streams(&record),
            [
                (stream_kind::UV, 8, 0),
                (stream_kind::VT, 9, 0),
                (stream_kind::NM, 7, 0),
            ]
        );
        assert!(
            !articles[2]
                .parts
                .iter()
                .any(|entry| entry.is_part(tags::DF)),
            "the cutout method does not bind DF and the material does not consume it"
        );
    }

    #[test]
    fn an_incompatible_material_and_stream_pair_is_rejected() {
        let bytes = cutout_track("NormMatState", 0x100);
        let error = append_assets(&bytes, &[masked_asset()]).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("Primitive 0"), "{message}");
        assert!(message.contains("material 2"), "{message}");
        assert!(message.contains("NormMatState"), "{message}");
        assert!(message.contains("DF"), "{message}");
        assert!(message.contains("consume"), "{message}");
    }

    #[test]
    fn an_unconsumed_stream_is_omitted() {
        let bytes = cutout_track("NormMatState", 0);
        let output = append_assets(&bytes, &[masked_asset()]).unwrap();
        let (crp, articles, materials, geometry) = staged_asset(&output, 2);
        assert!(
            geometry
                .primitives
                .iter()
                .all(|primitive| primitive.colors.is_empty())
        );
        assert!(!geometry.primitives[0].positions.is_empty());
        assert_eq!(
            materials[usize::from(geometry.primitives[0].material)].render_method,
            "NormMatState"
        );
        let pr = articles[2]
            .parts
            .iter()
            .find(|entry| entry.is_part(tags::PR))
            .unwrap();
        let record = PrimitiveRecord::parse(crp.entry_data(&output, pr).unwrap(), 0).unwrap();
        assert_eq!(
            streams(&record),
            [(stream_kind::UV, 8, 0), (stream_kind::VT, 9, 0)]
        );
        assert!(
            !articles[2]
                .parts
                .iter()
                .any(|entry| entry.is_part(tags::DF))
        );
    }

    /// The track and article shape the exporter shipped before the binding
    /// change: a native `Opaque` and `FullAmbient` evidence pair and an
    /// imported-style article whose material is index 1.
    fn stream_package(primitive: NewPart) -> Vec<u8> {
        fixtures::circuit(
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                full_ambient_method(),
            ],
            vec![
                fixtures::material(0, "Opaque", 0),
                fixtures::material(1, "FullAmbient", 0),
            ],
            vec![
                fixtures::native_opaque_article("Native fixture"),
                vec![
                    fixtures::base_part(0x8000, b"nats"),
                    fixtures::native_primitive(1, &fixtures::FULL_AMBIENT_STREAMS),
                ],
                vec![
                    fixtures::base_part(0x8650, b"I001"),
                    NewPart::level(tags::NAME, b"Imported fixture\0".to_vec()),
                    primitive,
                ],
            ],
        )
    }

    /// The pre-fix `pr` record of a `FullAmbient` primitive: the old
    /// `primitive_bytes` wrote the fixed `Opaque` slots on every material.
    fn pre_fix_primitive(material: u16) -> NewPart {
        let primitive = fixtures::opaque_primitive(material);
        NewPart::part(
            tags::PR,
            0,
            u32::try_from(primitive.vertex_indices.len()).unwrap(),
            opaque_expected_primitive_bytes(&primitive),
        )
    }

    /// A `pr` record with one non-empty descriptor per `(kind, slot)`, the
    /// shape any writer that emits a stream produces.
    fn descriptor_primitive(material: u16, streams: &[(u16, u32)]) -> NewPart {
        let mut data = vec![0; 48];
        data[..2].copy_from_slice(&prim_type::LIST.to_le_bytes());
        data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
        data[4..6].copy_from_slice(&material.to_le_bytes());
        data[6..8].copy_from_slice(&0x8000u16.to_le_bytes());
        write_u32(&mut data, 40, u32::try_from(streams.len()).unwrap());
        write_u32(&mut data, 44, 2);
        for &(kind, slot) in streams {
            let len = match kind {
                stream_kind::DF => 12u16,
                stream_kind::UV => 24,
                _ => 48,
            };
            data.extend(slot.to_le_bytes());
            data.extend(0u32.to_le_bytes());
            data.extend(len.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(0u16.to_le_bytes());
        }
        data.extend(b"\x01\x00vI\x03\0\0\0");
        data.extend(b"\x01\x00uI\x03\0\0\0");
        data.extend_from_slice(&[0, 1, 2]);
        data.extend_from_slice(&[0, 1, 2]);
        NewPart::part(tags::PR, 0, 3, data)
    }

    #[test]
    fn the_verification_rejects_the_pre_fix_fixed_opaque_slots() {
        let bytes = stream_package(pre_fix_primitive(1));
        let crp = Crp::parse(&bytes).unwrap();
        let articles = crp.articles(&bytes).unwrap();
        let pr = articles[2]
            .parts
            .iter()
            .find(|entry| entry.is_part(tags::PR))
            .unwrap();
        let record = PrimitiveRecord::parse(crp.entry_data(&bytes, pr).unwrap(), 0).unwrap();
        assert_eq!(
            streams(&record),
            [
                (stream_kind::DF, 9, 0),
                (stream_kind::UV, 10, 0),
                (stream_kind::VT, 11, 0),
                (stream_kind::NM, 8, 0),
            ],
            "the fixture is the old exporter's fixed Opaque layout"
        );
        let reject = |primitive: NewPart| {
            let bytes = stream_package(primitive);
            let crp = Crp::parse(&bytes).unwrap();
            let articles = crp.articles(&bytes).unwrap();
            let bindings = SourceBindings::resolve(&crp, &bytes).unwrap();
            format!(
                "{:#}",
                bindings
                    .table()
                    .verify_staged_streams(&crp, &bytes, [(2, &articles[2])])
                    .unwrap_err()
            )
        };
        // `FullAmbient` has ten keys and binds neither DF nor NM, so the first
        // fixed descriptor already fails.
        let message = reject(pre_fix_primitive(1));
        assert!(
            message.contains("Staged article 2 primitive 0"),
            "{message}"
        );
        assert!(message.contains("material 1"), "{message}");
        assert!(message.contains("FullAmbient"), "{message}");
        assert!(message.contains("DF"), "{message}");
        assert!(message.contains("slot 9"), "{message}");
        assert!(message.contains("binds no DF stream"), "{message}");
        // A pre-fix primitive without colours fails on the out-of-range UV
        // slot, and one without colours or UVs on the wrong in-range NM slot.
        let message = reject(descriptor_primitive(
            1,
            &[(stream_kind::UV, 10), (stream_kind::VT, 11)],
        ));
        assert!(message.contains("UV"), "{message}");
        assert!(message.contains("slot 10"), "{message}");
        assert!(message.contains("10-key table"), "{message}");
        let message = reject(descriptor_primitive(1, &[(stream_kind::NM, 8)]));
        assert!(message.contains("NM"), "{message}");
        assert!(
            message.contains("binds the NM stream to slot 7"),
            "{message}"
        );
        // A descriptor with no bytes names a stream the packing omitted.
        let message = reject(fixtures::native_primitive(1, &[(stream_kind::NM, 7)]));
        assert!(message.contains("length 0"), "{message}");
        assert!(message.contains("should have omitted"), "{message}");
        // A descriptor that names no slot fails before the table lookup.
        let message = reject(descriptor_primitive(
            1,
            &[(stream_kind::UV, nfs_formats::crp::NO_SLOT)],
        ));
        assert!(message.contains("UV"), "{message}");
        assert!(message.contains("names no slot"), "{message}");
        // A stream kind the exporter never binds is rejected as well.
        let message = reject(descriptor_primitive(1, &[(0x9000, 0)]));
        assert!(message.contains("stream kind 0x9000"), "{message}");
        assert!(message.contains("does not bind"), "{message}");
    }

    #[test]
    fn copied_generated_road_streams_are_verified() {
        use crate::circuit::tests::{oval, raw_road_geometry, road_template};
        let route = oval();
        let template = road_template();
        let road = raw_road_geometry(&route);
        static_circuit(&road, &template, &route.id, &[], false)
            .expect("the generator's own road descriptors stage");
        // `static_circuit` copies the tag-0 "Road N" articles of a generated
        // circuit unchanged, so their descriptors are only checked if the
        // copied articles are part of the verified set. Point one copied VT
        // descriptor at another in-range slot: staging must reject it instead
        // of shipping it unchecked.
        let crp = Crp::parse(&road).unwrap();
        let articles = crp.articles(&road).unwrap();
        let pr = articles[0]
            .parts
            .iter()
            .find(|entry| entry.is_part(tags::PR))
            .unwrap();
        let record =
            PrimitiveRecord::parse(crp.entry_data(&road, pr).unwrap(), pr.data_offset()).unwrap();
        let stream = record
            .streams
            .iter()
            .position(|stream| stream.kind == stream_kind::VT)
            .unwrap();
        let mut corrupted = road.clone();
        write_u32(&mut corrupted, pr.data_offset() + 48 + stream * 16, 10);
        let error = format!(
            "{:#}",
            static_circuit(&corrupted, &template, &route.id, &[], false).unwrap_err()
        );
        assert!(error.contains("Staged article 0 primitive 0"), "{error}");
        assert!(error.contains("binds the VT stream to slot 11"), "{error}");
    }

    #[test]
    fn the_verification_accepts_the_methods_own_slots() {
        // Pack a `FullAmbient` primitive with the exporter, then verify the
        // staged article bytes exactly as the export wrote them.
        let source = cutout_track("FullAmbient", 0);
        let crp = Crp::parse(&source).unwrap();
        let bindings = SourceBindings::resolve(&crp, &source).unwrap();
        let mut parts =
            primitive_parts(&[fixtures::opaque_primitive(1)], &bindings.table()).unwrap();
        let primitive = parts.remove(0);
        let bytes = stream_package(primitive);
        let crp = Crp::parse(&bytes).unwrap();
        let articles = crp.articles(&bytes).unwrap();
        let bindings = SourceBindings::resolve(&crp, &bytes).unwrap();
        bindings
            .table()
            .verify_staged_streams(&crp, &bytes, [(2, &articles[2])])
            .unwrap();
    }

    #[test]
    fn nm_omission_keeps_the_shared_buffers_aligned() {
        // Primitive 0 binds the cutout method, which has no NM stream and does
        // not consume one; its normals are omitted. Primitive 1 binds `Opaque`
        // and its NM window must therefore start at zero, not after a stream
        // nobody wrote.
        let bytes = cutout_track("NormMatState", 0);
        let crp = Crp::parse(&bytes).unwrap();
        let bindings = SourceBindings::resolve(&crp, &bytes).unwrap();
        let primitives = [fixtures::opaque_primitive(1), fixtures::opaque_primitive(0)];
        let parts = primitive_parts(&primitives, &bindings.table()).unwrap();
        assert_eq!(parts.len(), 6);
        assert_eq!(
            packed_streams(&parts[0]),
            [(stream_kind::UV, 8, 0), (stream_kind::VT, 9, 0)]
        );
        assert_eq!(
            packed_streams(&parts[1]),
            [
                (stream_kind::DF, 9, 0),
                (stream_kind::UV, 10, 24),
                (stream_kind::VT, 11, 48),
                (stream_kind::NM, 8, 0),
            ]
        );
        assert_eq!(parts[2].tag, [0, 0, b't', b'v']);
        assert_eq!(parts[2].count, 6);
        assert_eq!(parts[3].tag, [0, 0, b'm', b'n']);
        assert_eq!(parts[3].count, 3);
        assert_eq!(
            parts[3].data,
            floats(
                primitives[1]
                    .normals
                    .iter()
                    .flat_map(|v| v.iter().copied().chain([0.0]))
            )
        );
        assert_eq!(parts[4].tag, [0, 0, b'v', b'u']);
        assert_eq!(parts[4].count, 6);
        assert_eq!(parts[5].tag, [0, 0, b'f', b'd']);
        assert_eq!(parts[5].count, 3);
    }

    #[test]
    fn mixed_methods_bind_each_primitive_and_keep_the_buffers_aligned() {
        let bytes = fixtures::circuit(
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                full_ambient_method(),
            ],
            vec![
                fixtures::material(0, "Opaque", 0),
                fixtures::material(1, "FullAmbient", 0),
            ],
            vec![
                vec![fixtures::native_primitive(0, &fixtures::OPAQUE_STREAMS)],
                vec![fixtures::native_primitive(
                    1,
                    &fixtures::FULL_AMBIENT_STREAMS,
                )],
            ],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let bindings = SourceBindings::resolve(&crp, &bytes).unwrap();
        let primitives = [fixtures::opaque_primitive(0), fixtures::opaque_primitive(1)];
        let parts = primitive_parts(&primitives, &bindings.table()).unwrap();
        assert_eq!(parts.len(), 6);
        assert_eq!(
            packed_streams(&parts[0]),
            [
                (stream_kind::DF, 9, 0),
                (stream_kind::UV, 10, 0),
                (stream_kind::VT, 11, 0),
                (stream_kind::NM, 8, 0),
            ]
        );
        assert_eq!(
            packed_streams(&parts[1]),
            [
                (stream_kind::UV, 8, 24),
                (stream_kind::VT, 9, 48),
                (stream_kind::NM, 7, 48),
            ]
        );
        assert_eq!(parts[2].tag, [0, 0, b't', b'v']);
        assert_eq!(parts[2].count, 6);
        assert_eq!(parts[2].data.len(), 6 * 16);
        assert_eq!(parts[3].tag, [0, 0, b'm', b'n']);
        assert_eq!(parts[3].count, 6);
        assert_eq!(parts[3].data.len(), 6 * 16);
        assert_eq!(parts[4].tag, [0, 0, b'v', b'u']);
        assert_eq!(parts[4].count, 6);
        assert_eq!(parts[4].data.len(), 6 * 8);
        assert_eq!(parts[5].tag, [0, 0, b'f', b'd']);
        assert_eq!(parts[5].count, 3);
        assert_eq!(parts[5].data.len(), 3 * 4);
    }
}

#[cfg(test)]
mod intro_camera_tests {
    use super::*;
    use crate::intro_camera::{IntroClip, IntroKeyframe};

    fn sample() -> Vec<u8> {
        let start = IntroKeyframe::new([2.0, 3.0, 4.0], [0.0, 0.0, 0.0, 1.0]);
        let end = IntroKeyframe::new([1.0, 2.0, 3.0], [0.0, 0.0, 0.0, 1.0]);
        IntroClip::from_two_poses("camera00".to_owned(), 4.25, start, end)
            .unwrap()
            .encode()
            .unwrap()
    }

    #[test]
    fn only_intro_payloads_change_on_create_or_replace() {
        let source = crate::document::tests::minimal_crp();
        assert_eq!(
            write_intro_cameras(source.clone(), &BTreeMap::new()).unwrap(),
            source
        );
        let payload = sample();
        let authored =
            write_intro_cameras(source.clone(), &BTreeMap::from([(0, payload.clone())])).unwrap();
        assert_eq!(
            read_intro_cameras(&authored).unwrap().as_slice(),
            std::slice::from_ref(&payload)
        );
        let mut clip = IntroClip::decode(&payload).unwrap();
        clip.frames[0].position[0] = 40.;
        let replacement = clip.encode().unwrap();
        let updated =
            write_intro_cameras(authored, &BTreeMap::from([(0, replacement.clone())])).unwrap();
        assert_eq!(read_intro_cameras(&updated).unwrap(), [replacement]);
        let parsed = Crp::parse(&updated).unwrap();
        let previous = Crp::parse(&source).unwrap();
        assert_eq!(parsed.header_b, previous.header_b + 1);
        assert_eq!(parsed.header_a, previous.header_a);
        for (old, new) in previous
            .material_entries
            .iter()
            .zip(&parsed.material_entries)
        {
            assert_eq!(
                previous.entry_data(&source, old).unwrap(),
                parsed.entry_data(&updated, new).unwrap()
            );
        }
    }

    #[test]
    #[ignore = "requires an external CRP fixture and isolated output path"]
    fn export_intro_camera_to_external_crp_fixture() {
        use sha2::{Digest, Sha256};
        use std::path::PathBuf;
        let path = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_INTRO_CRP").unwrap());
        let target = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_INTRO_OUT").unwrap());
        assert_ne!(path, target);
        let source = std::fs::read(&path).unwrap();
        let decoded = maybe_decompress(&source).unwrap();
        let old = Crp::parse(&decoded).unwrap();
        let old_cameras = read_intro_cameras(&source).unwrap();
        let preset = crate::app::opening_camera_preset().unwrap();
        let first = &preset.frames[0];
        let last = &preset.frames[preset.frames.len() - 3];
        assert_ne!(first.position, last.position);
        assert_ne!(first.rotation, last.rotation);
        assert_eq!(preset.frames.len(), 121);
        let payload = preset.encode().unwrap();
        let updated =
            write_intro_cameras(source.clone(), &BTreeMap::from([(0, payload.clone())])).unwrap();
        let parsed = Crp::parse(&updated).unwrap();
        assert_eq!(old.header_a, parsed.header_a);
        assert_eq!(
            parsed.header_b,
            old.header_b + u32::from(old_cameras.is_empty())
        );
        assert_eq!(
            parsed.articles(&updated).unwrap().len(),
            old.articles(&decoded).unwrap().len()
        );
        let native_offset =
            native_intro_slot(&updated, &parsed).expect("PC lookup must find the first CmAn");
        let siblings_start = (parsed.header_c as usize + (parsed.header_a >> 5) as usize) * 16;
        let first = parsed
            .level
            .iter()
            .find(|entry| entry.is_level(b"CmAn"))
            .unwrap();
        assert_eq!(native_offset, table_offset(first));
        if old_cameras.is_empty() {
            assert_eq!(native_intro_slot(&decoded, &old), None);
            let late_offset = (16 + old.level.len() * 16).max(native_offset);
            if late_offset > native_offset {
                // Recreate the rejected old tag order without touching payloads:
                // native membership depends only on the root table tags.
                let mut late = updated.clone();
                late[native_offset..late_offset + 16].rotate_left(16);
                assert_eq!(native_intro_slot(&late, &parsed), None);
            }
        } else {
            assert_eq!(native_intro_slot(&decoded, &old), Some(native_offset));
        }
        assert!(native_offset >= siblings_start);
        let actual = read_intro_cameras(&updated).unwrap();
        assert_eq!(actual[0], payload);
        for index in 0..actual.len() {
            let at = native_offset + 16 * index;
            assert_eq!(&updated[at..at + 4], b"nAmC");
        }
        if !old_cameras.is_empty() {
            assert_eq!(actual[1..], old_cameras[1..]);
        }
        let untouched = |crp: &Crp, data: &[u8]| {
            crp.level
                .iter()
                .chain(&crp.material_entries)
                .filter(|entry| !entry.is_level(b"CmAn") && !entry.is_level(tags::ARTI))
                .map(|entry| {
                    (
                        entry.tag_str(),
                        Sha256::digest(crp.entry_data(data, entry).unwrap()),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(untouched(&old, &decoded), untouched(&parsed, &updated));
        std::fs::write(&target, updated).unwrap();
        crate::enhanced_export::preserve_geometry_markers_from_snapshot(
            &path,
            &std::fs::read(&path).unwrap(),
            &target,
            true,
        )
        .unwrap();
        println!(
            "External intro CRP: {} -> {}; {} opening shot(s)",
            path.display(),
            target.display(),
            actual.len()
        );
    }
}
