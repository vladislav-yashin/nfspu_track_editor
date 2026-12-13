//! Pack hidden world meshes independently of visual LODs and SimD road
//! widths. Preserve all existing payloads and references in their old order.
use super::{Patch, Stats};
use crate::{
    circuit::ROAD_FLAGS,
    crp_export::{
        NewPart, copy_parts, floats, primitive_parts, sort_parts, surface_materials, write_circuit,
    },
    stream_binding::{PrimitiveBindings, SourceBindings},
};
use anyhow::{Context, Result, ensure};
use glam::Vec3;
use nfs_formats::crp::{Crp, Primitive, prim_type, tags};
use std::collections::{BTreeMap, HashMap};

const NAME: &str = "Collision verge ";
const TRIANGLES_PER_PRIMITIVE: usize = 80; // Three independent u8 indices per triangle.
const DRAWS: usize = 8;

fn draw(triangles: &[&Patch], material: u16) -> Primitive {
    let mut positions = Vec::new();
    let mut seen = HashMap::new();
    let mut indices = Vec::new();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for tri in triangles {
        for p in tri.points {
            lo = lo.min(p);
            hi = hi.max(p);
            let ix = *seen
                .entry(p.to_array().map(f32::to_bits))
                .or_insert_with(|| {
                    let ix = positions.len() as u8;
                    positions.push(p.to_array());
                    ix
                });
            indices.push(ix);
        }
    }
    let center = lo.midpoint(hi);
    Primitive {
        prim_type: prim_type::LIST,
        lod: 0,
        flags: 0x0200,
        key_hi: 0x8000,
        material,
        sphere: center.extend(center.distance(hi) + 0.01).to_array(),
        normals: vec![[0., 1., 0.]; positions.len()],
        positions,
        uvs: vec![[0., 0.]],
        colors: vec![0xffff_ffff; indices.len()],
        uv_indices: vec![0; indices.len()],
        vertex_indices: indices,
        vt_first: 0,
    }
}

fn article(draws: &[Primitive], table: &PrimitiveBindings<'_>, id: usize) -> Result<Vec<NewPart>> {
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for p in draws.iter().flat_map(|d| &d.positions) {
        lo = lo.min(Vec3::from(*p));
        hi = hi.max(Vec3::from(*p));
    }
    let center = lo.midpoint(hi);
    let mut base = vec![0; 112];
    base[..4].copy_from_slice(&ROAD_FLAGS.to_le_bytes());
    base[12..16].copy_from_slice(&1u32.to_le_bytes());
    base[16..20].copy_from_slice(&1u32.to_le_bytes());
    base[20..68].copy_from_slice(&floats(
        [lo, hi, center]
            .into_iter()
            .flat_map(|p| p.to_array())
            .chain([1., center.distance(hi) + 0.01, 1.]),
    ));
    base[100..104].copy_from_slice(&1u32.to_le_bytes());
    base[106..108].copy_from_slice(&0xfffu16.to_le_bytes());
    base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());
    let mut parts = vec![
        NewPart::level(tags::BASE, base),
        NewPart::level(tags::NAME, format!("{NAME}{id}\0").into_bytes()),
    ];
    parts.extend(primitive_parts(draws, table)?);
    sort_parts(&mut parts[2..]);
    Ok(parts)
}

pub(super) fn append(bytes: &[u8], triangles: &[Patch], stats: &mut Stats) -> Result<Vec<u8>> {
    let source = nfs_formats::refpack::maybe_decompress(bytes)?;
    let crp = Crp::parse(&source)?;
    let materials = crp.materials(&source)?;
    let road = materials
        .iter()
        .position(|m| m.class == 4 && m.flags & 15 == 1 && m.render_method == "Opaque")
        .context("No opaque asphalt template for shoulder patches")?;
    let mut records = copy_parts(
        &crp,
        &source,
        crp.material_entries.iter().filter(|e| e.is_part(tags::MT)),
    )?;
    let variants = surface_materials(
        triangles.iter().map(|p| (road, p.kind)),
        &records,
        &materials,
    )?;
    let mut bindings = SourceBindings::resolve(&crp, &source)?;
    for (&(template, kind), variant) in &variants {
        if let Some(record) = &variant.part {
            let mut m = materials[template].clone();
            m.flags = (m.flags & !15) | u32::from(kind);
            bindings.push(m);
            records.push(record.clone());
        }
    }
    let table = bindings.table();
    let mut levels = copy_parts(
        &crp,
        &source,
        crp.level.iter().filter(|e| !e.is_level(tags::ARTI)),
    )?;
    levels.extend(records);
    levels.extend(copy_parts(
        &crp,
        &source,
        crp.material_entries.iter().filter(|e| !e.is_part(tags::MT)),
    )?);
    let mut articles = Vec::new();
    for art in crp.articles(&source)? {
        if let Some(entry) = art.level(tags::NAME) {
            ensure!(
                !crp.entry_data(&source, entry)?.starts_with(NAME.as_bytes()),
                "Circuit already has collision shoulders"
            );
        }
        articles.push(copy_parts(&crp, &source, &art.parts)?);
    }
    let first = articles.len();
    let mut runs = BTreeMap::<usize, BTreeMap<u8, Vec<&Patch>>>::new();
    for p in triangles {
        runs.entry(p.section / 24)
            .or_default()
            .entry(p.kind)
            .or_default()
            .push(p);
    }
    for by_kind in runs.values() {
        let mut draws = Vec::new();
        for (&kind, batch) in by_kind {
            for group in batch.chunks(TRIANGLES_PER_PRIMITIVE) {
                let d = draw(group, variants[&(road, kind)].index);
                stats.added_positions += d.positions.len();
                draws.push(d);
            }
        }
        for group in draws.chunks(DRAWS) {
            articles.push(article(group, &table, articles.len() - first)?);
        }
    }
    stats.collision_articles = articles.len() - first;
    let bytes = write_circuit(articles, levels)?;
    let parsed = Crp::parse(&bytes)?;
    let replay = parsed.articles(&bytes)?;
    table.verify_staged_streams(&parsed, &bytes, replay.iter().enumerate().skip(first))?;
    let mut count = 0;
    for art in &replay[first..] {
        let geom = parsed.article_geometry(&bytes, art)?;
        ensure!(
            geom.base.is_some_and(|b| b.flags == ROAD_FLAGS) && geom.name.starts_with(NAME),
            "Shoulder article lost its collision identity"
        );
        for pr in geom.primitives {
            ensure!(
                pr.flags & crate::circuit::ROAD_DRAW_FLAGS == 0,
                "A shoulder draw is visible"
            );
            count += pr.vertex_indices.len() / 3;
        }
    }
    ensure!(
        count == triangles.len(),
        "Shoulder patches did not round-trip"
    );
    Ok(bytes)
}
