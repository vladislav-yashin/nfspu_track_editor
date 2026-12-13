//! Ordered packing for imported static visuals. The render method alone does
//! not establish opacity, so even triangles in the same material keep order.
use super::{
    DRAWS_PER_ARTICLE, NewPart, Primitive, PrimitiveBindings, primitive_parts, sort_parts,
    write_floats, write_u32,
};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use nfs_formats::crp::{prim_type, stream_kind, tags};
use std::collections::HashMap;

// A full window fits both independent u8 index spaces and whole doubled faces.
// The spans are locality targets in metres, not clipping distances. Always
// finish dispersed geometry, rather than producing a draw per long triangle.
const MAX_CORNERS: usize = 252;
const MIN_LOCAL_CORNERS: usize = 72;
const DRAW_SPAN: f32 = 256.;
const ARTICLE_SPAN: f32 = 512.;
const PADDING: f32 = 2.;

#[derive(Clone, Copy)]
struct Bounds {
    lo: Vec3,
    hi: Vec3,
}

impl Bounds {
    const EMPTY: Self = Self {
        lo: Vec3::splat(f32::INFINITY),
        hi: Vec3::splat(f32::NEG_INFINITY),
    };

    fn union(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    fn span(self) -> f32 {
        let size = self.hi - self.lo;
        size.x.max(size.z)
    }

    fn sphere(self) -> [f32; 4] {
        let center = self.lo * 0.5 + self.hi * 0.5;
        let c = center.as_dvec3();
        let r = (self.hi.as_dvec3() - c)
            .max(c - self.lo.as_dvec3())
            .length();
        let radius = r as f32;
        let radius = if f64::from(radius) < r {
            radius.next_up()
        } else {
            radius
        };
        center.extend(radius).to_array()
    }

    fn write(self, source: &[u8]) -> Result<Vec<u8>> {
        ensure!(source.len() >= 72, "Truncated visual Base");
        let mut base = source.to_vec();
        let padded = Self {
            lo: self.lo - Vec3::splat(PADDING),
            hi: self.hi + Vec3::splat(PADDING),
        };
        let [x, y, z, radius] = padded.sphere();
        write_u32(&mut base, 0, crate::circuit::VISUAL_FLAGS);
        write_floats(&mut base, 20, padded.lo.to_array())?;
        write_floats(&mut base, 32, padded.hi.to_array())?;
        write_floats(&mut base, 44, [x, y, z])?;
        write_floats(&mut base, 60, [radius])?;
        write_u32(&mut base, 68, 0);
        Ok(base)
    }
}

// Deduplicate exact serialized values, not approximate spatial neighbours.
// The lookup is never iterated; indices remain deterministic first-use order.
fn intern<const N: usize>(
    values: &mut Vec<[f32; N]>,
    index: &mut HashMap<[u32; N], u8>,
    value: [f32; N],
) -> u8 {
    *index.entry(value.map(f32::to_bits)).or_insert_with(|| {
        let i = values.len() as u8; // No more than MAX_CORNERS per stream.
        values.push(value);
        i
    })
}

struct Draw {
    bounds: Bounds,
    data: Primitive,
}

impl Draw {
    fn new(source: &Primitive) -> Self {
        Self {
            bounds: Bounds::EMPTY,
            data: Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: source.flags,
                material: source.material,
                key_hi: source.key_hi,
                sphere: [0.; 4],
                // As before, static circuit visuals bake positions, UVs and
                // optional per-corner diffuse; no normal stream is generated.
                normals: Vec::new(),
                vt_first: 0,
                positions: Vec::new(),
                uvs: Vec::new(),
                colors: Vec::new(),
                vertex_indices: Vec::new(),
                uv_indices: Vec::new(),
            },
        }
    }

    fn accepts(&self, p: &Primitive, next: Bounds, n: usize) -> bool {
        let d = &self.data;
        let used = d.vertex_indices.len();
        d.material == p.material
            && d.flags == p.flags
            && d.key_hi == p.key_hi
            && d.colors.is_empty() == p.colors.is_empty()
            && used + n <= MAX_CORNERS
            && (used < MIN_LOCAL_CORNERS
                || self.bounds.span() > DRAW_SPAN
                || self.bounds.union(next).span() <= DRAW_SPAN)
    }
}

// GLB import writes double-sided triangles as [a,b,c][a,c,b]. A spatial
// split must not separate the two faces, even at the last available slot.
fn face_corners(indices: &[u8]) -> usize {
    match indices {
        [a, b, c, d, e, f, ..] if a == d && b == f && c == e => 6,
        _ => 3,
    }
}

fn pack_draws(
    primitives: &[Primitive],
    transform: Mat4,
    bindings: &PrimitiveBindings<'_>,
) -> Result<Vec<Draw>> {
    let mut draws: Vec<Draw> = Vec::new();
    let mut positions = HashMap::new();
    let mut uvs = HashMap::new();
    for (index, p) in primitives.iter().enumerate() {
        let streams = bindings.resolve(p, index)?;
        let count = p.vertex_indices.len();
        ensure!(
            p.lod == 0
                && p.prim_type == prim_type::LIST
                && count > 0
                && count.is_multiple_of(3)
                && p.uv_indices.len() == count
                && (p.colors.len() == count
                    || (p.colors.is_empty() && streams.stream_slot(stream_kind::DF)?.is_none())),
            "Unsupported static triangle streams in primitive {index}"
        );
        let mut at = 0;
        while at < count {
            let n = face_corners(&p.vertex_indices[at..]);
            let mut xyz = [[0.; 3]; 6];
            let mut bounds = Bounds::EMPTY;
            for (slot, &i) in xyz.iter_mut().zip(&p.vertex_indices[at..at + n]) {
                let point = p
                    .positions
                    .get(usize::from(i))
                    .context("Circuit position index outside stream")?;
                let v = transform.transform_point3(Vec3::from_array(*point));
                ensure!(v.is_finite(), "Non-finite transformed circuit position");
                *slot = v.to_array();
                bounds = bounds.union(Bounds { lo: v, hi: v });
            }
            if draws.last().is_none_or(|d| !d.accepts(p, bounds, n)) {
                positions.clear();
                uvs.clear();
                draws.push(Draw::new(p));
            }
            let draw = draws.last_mut().expect("started a draw");
            draw.bounds = draw.bounds.union(bounds);
            let d = &mut draw.data;
            for (i, &point) in (at..at + n).zip(&xyz) {
                let uv = *p
                    .uvs
                    .get(usize::from(p.uv_indices[i]))
                    .context("Circuit UV index outside stream")?;
                d.vertex_indices
                    .push(intern(&mut d.positions, &mut positions, point));
                d.uv_indices.push(intern(&mut d.uvs, &mut uvs, uv));
            }
            if !p.colors.is_empty() {
                d.colors.extend_from_slice(&p.colors[at..at + n]);
            }
            at += n;
        }
    }
    Ok(draws)
}

fn adjacent(bounds: Bounds, next: Bounds) -> bool {
    if bounds.span() > ARTICLE_SPAN {
        next.span() > ARTICLE_SPAN
    } else {
        bounds.union(next).span() <= ARTICLE_SPAN
    }
}

pub(super) fn static_runs(
    source_base: &[u8],
    asset_name: &str,
    primitives: &[Primitive],
    transform: Mat4,
    bindings: &PrimitiveBindings<'_>,
    runs: &mut Vec<(Vec<NewPart>, Vec<Primitive>)>,
) -> Result<()> {
    let draws = pack_draws(primitives, transform, bindings)
        .with_context(|| format!("Circuit model {asset_name:?}"))?;
    let mut pending = draws.into_iter().peekable();
    while pending.peek().is_some() {
        let mut bounds = Bounds::EMPTY;
        let mut group = Vec::with_capacity(DRAWS_PER_ARTICLE);
        while group.len() < DRAWS_PER_ARTICLE
            && let Some(mut draw) =
                pending.next_if(|d| group.is_empty() || adjacent(bounds, d.bounds))
        {
            bounds = bounds.union(draw.bounds);
            draw.data.sphere = draw.bounds.sphere();
            group.push(draw.data);
        }
        let mut parts = vec![
            NewPart::level(tags::BASE, bounds.write(source_base)?),
            NewPart::level(tags::NAME, format!("{asset_name}\0").into_bytes()),
        ];
        parts.extend(primitive_parts(&group, bindings)?);
        sort_parts(&mut parts[2..]);
        runs.push((parts, group));
        ensure!(
            runs.len() <= usize::from(u16::MAX),
            "Circuit CRP exceeds 65,535 articles"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crp_export::vector, stream_binding::fixtures::opaque_bindings};

    fn patch_at(x: f32, count: usize) -> Primitive {
        let vi: Vec<u8> = [0, 1, 2, 0, 2, 1].into_iter().cycle().take(count).collect();
        let uv: Vec<u8> = [0, 1, 2, 3, 2, 1].into_iter().cycle().take(count).collect();
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x202,
            key_hi: 0x8000,
            material: 0,
            sphere: [0.; 4],
            positions: vec![[x, 0., 0.], [x + 10., 0., 0.], [x, 4., 5.], [90_000.; 3]],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]],
            normals: vec![],
            vertex_indices: vi,
            uv_indices: uv,
            colors: (0..count as u32).collect(),
            vt_first: 0,
        }
    }

    type Corner = ([f32; 3], [f32; 2], u32, u16, u16);
    fn corners<'a>(primitives: impl Iterator<Item = &'a Primitive>) -> Vec<Corner> {
        primitives
            .flat_map(|p| {
                p.vertex_indices.iter().enumerate().map(|(i, &v)| {
                    (
                        p.positions[usize::from(v)],
                        p.uvs[usize::from(p.uv_indices[i])],
                        p.colors[i],
                        p.flags,
                        p.key_hi,
                    )
                })
            })
            .collect()
    }

    #[test]
    fn bounded_windows_preserve_corner_sequence_and_seams() {
        let mut ps = vec![
            patch_at(0., 249),
            patch_at(0., 12),
            patch_at(0., 6),
            patch_at(0., 6),
        ];
        ps[2].flags = 0x203;
        ps[3].key_hi = 1;
        let bindings = opaque_bindings();
        let packed = pack_draws(&ps, Mat4::IDENTITY, &bindings.table()).unwrap();
        assert_eq!(packed.len(), 4);
        assert_eq!(packed[0].data.vertex_indices.len(), 249);
        assert_eq!(packed[1].data.vertex_indices.len(), 12);
        assert_eq!(packed[0].data.positions.len(), 3);
        assert_eq!(packed[0].data.uvs.len(), 4);
        assert_eq!(corners(ps.iter()), corners(packed.iter().map(|d| &d.data)));
    }

    #[test]
    fn local_bounds_use_emitted_transformed_geometry_not_source_envelope() {
        let mut src = patch_at(0., 72);
        src.positions
            .extend_from_slice(&patch_at(3000., 6).positions);
        src.vertex_indices.extend([4, 5, 6, 4, 6, 5]);
        src.uv_indices.extend([0, 1, 2, 3, 2, 1]);
        src.colors.extend(0..6);
        let bindings = opaque_bindings();
        let mut runs = vec![];
        let offset = Vec3::new(1., -5., 3.);
        let xf = Mat4::from_translation(offset) * Mat4::from_scale(Vec3::splat(2.));
        static_runs(&[0; 112], "Test", &[src], xf, &bindings.table(), &mut runs).unwrap();
        assert_eq!(runs.len(), 2);
        for (i, (parts, draws)) in runs.iter().enumerate() {
            let base = &parts[0].data;
            let lo = vector(base, 20);
            let hi = vector(base, 32);
            let center = vector(base, 44);
            let radius = f32::from_le_bytes(base[60..64].try_into().unwrap());
            let expected = offset + Vec3::X * (i as f32 * 6000.);
            assert_eq!(lo, expected - Vec3::splat(2.));
            assert_eq!(hi, expected + Vec3::new(22., 10., 12.));
            assert_eq!(center, (lo + hi) * 0.5);
            assert!(f64::from(radius) >= center.as_dvec3().distance(hi.as_dvec3()));
            assert_eq!(draws.len(), 1);
            assert_eq!(draws[0].positions.len(), 3);
            assert!(draws[0].sphere[3] < radius);
        }
    }

    #[test]
    fn dispersed_input_is_bounded_and_invalid_indices_fail() {
        let mut p = patch_at(0., 42 * MAX_CORNERS);
        p.positions[1][0] = 2000.;
        let bindings = opaque_bindings();
        let mut runs = vec![];
        static_runs(
            &[0; 112],
            "Test",
            std::slice::from_ref(&p),
            Mat4::IDENTITY,
            &bindings.table(),
            &mut runs,
        )
        .unwrap();
        assert_eq!(runs.len(), 6);
        assert!(runs.iter().all(|(_, g)| g.len() <= DRAWS_PER_ARTICLE));
        assert!(
            runs.iter()
                .flat_map(|(_, g)| g)
                .all(|p| p.vertex_indices.len() == MAX_CORNERS)
        );
        p.uv_indices[1] = 99;
        assert!(pack_draws(&[p.clone()], Mat4::IDENTITY, &bindings.table()).is_err());
        p.uv_indices[1] = 1;
        p.vertex_indices[5] = 99;
        assert!(pack_draws(&[p], Mat4::IDENTITY, &bindings.table()).is_err());
    }
}
