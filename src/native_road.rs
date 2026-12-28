//! Conservative native world-road editing. Move no existing payload: retarget only
//! the selected pr records, their private article streams, and an expanded Base.
use anyhow::{Context, Result, ensure};
use nfs_formats::{
    crp::{Article, Base, Crp, CrpEntry, CrpKind, tags},
    refpack::maybe_decompress,
};
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type Id = (usize, usize);
pub const MAX_BATCH: usize = 128;
pub const MAX_TOTAL: usize = 512;
pub const MAX_CORNERS: usize = 96;
const MAX_DELTA: f32 = 5.0;
const EPS: f32 = 0.001;
const MAX_GROWTH: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct GridEdit {
    pub article_id: usize,
    pub primitive_id: usize,
    /// Strictly increasing fractions [0..1] from start to end.
    pub along: Vec<f32>,
    /// Strictly increasing fractions [0..1] from left edge to right edge.
    pub across: Vec<f32>,
    /// Absolute world Y in metres, row-major: along rows, across columns.
    pub heights: Vec<f32>,
}
#[derive(Clone, Serialize)]
pub struct Grid {
    pub along: Vec<f32>,
    pub across: Vec<f32>,
    pub vertices: Vec<[f32; 3]>,
}
impl Grid {
    fn row(&self, r: usize) -> &[[f32; 3]] {
        let n = self.across.len();
        &self.vertices[r * n..(r + 1) * n]
    }
    fn corners(&self) -> [[f32; 3]; 4] {
        let a = self.row(0);
        let b = self.row(self.along.len() - 1);
        [a[0], b[0], a[a.len() - 1], b[b.len() - 1]]
    }
    fn edges(&self) -> [Edge; 4] {
        let last = self.along.len() - 1;
        [
            (self.across.clone(), self.row(0).to_vec()),
            (self.across.clone(), self.row(last).to_vec()),
            (
                self.along.clone(),
                (0..=last).map(|r| self.row(r)[0]).collect(),
            ),
            (
                self.along.clone(),
                (0..=last)
                    .map(|r| self.row(r)[self.across.len() - 1])
                    .collect(),
            ),
        ]
    }
}
type Edge = (Vec<f32>, Vec<[f32; 3]>);
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    if t == 0. {
        a
    } else if t == 1. {
        b
    } else {
        ((1. - f64::from(t)) * f64::from(a) + f64::from(t) * f64::from(b)) as f32
    }
}
fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| lerp(a[i], b[i], t))
}
fn at(edge: &Edge, t: f32) -> [f32; 3] {
    let i = edge
        .0
        .partition_point(|v| *v < t)
        .clamp(1, edge.0.len() - 1);
    mix(
        edge.1[i - 1],
        edge.1[i],
        (t - edge.0[i - 1]) / (edge.0[i] - edge.0[i - 1]),
    )
}
fn near(a: [f32; 3], b: [f32; 3]) -> bool {
    a.into_iter().zip(b).all(|(a, b)| (a - b).abs() <= EPS)
}
fn on_segment(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> bool {
    if (0..3).any(|i| p[i] < a[i].min(b[i]) - EPS || p[i] > a[i].max(b[i]) + EPS) {
        return false;
    }
    let dx = b[0] - a[0];
    let dz = b[2] - a[2];
    let length = dx * dx + dz * dz;
    length > 0.
        && near(
            p,
            mix(
                a,
                b,
                (((p[0] - a[0]) * dx + (p[2] - a[2]) * dz) / length).clamp(0., 1.),
            ),
        )
}
fn same_edge(a: &Edge, b: &Edge, reverse: bool) -> bool {
    a.0.iter()
        .all(|&t| near(at(a, t), at(b, if reverse { 1. - t } else { t })))
        && b.0
            .iter()
            .all(|&t| near(at(b, t), at(a, if reverse { 1. - t } else { t })))
}
fn axis(v: &[f32]) -> Result<()> {
    ensure!(
        (2..=17).contains(&v.len())
            && v.first() == Some(&0.)
            && v.last() == Some(&1.)
            && v.windows(2).all(|w| w[1] - w[0] >= 1.0e-5),
        "grid axes must contain 2..17 strictly increasing finite fractions from 0 to 1"
    );
    Ok(())
}
fn topology(n: usize, m: usize) -> Vec<u8> {
    let mut idx = Vec::new();
    for r in 0..m - 1 {
        for c in 0..n - 1 {
            let a = (r * n + c) as u8;
            let b = a + n as u8;
            idx.extend([b, a, a + 1, b, a + 1, b + 1]);
        }
    }
    idx
}
fn validate_grid(grid: &Grid) -> Result<()> {
    axis(&grid.across)?;
    axis(&grid.along)?;
    ensure!(
        (grid.across.len() - 1) * (grid.along.len() - 1) * 6 <= MAX_CORNERS,
        "grid exceeds {MAX_CORNERS} native draw corners"
    );
    ensure!(
        grid.vertices.len() == grid.across.len() * grid.along.len()
            && grid.vertices.iter().flatten().all(|v| v.is_finite()),
        "invalid grid positions"
    );
    let mut sign = 0.;
    let idx = topology(grid.across.len(), grid.along.len());
    for tri in idx.as_chunks::<3>().0.iter() {
        let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| grid.vertices[i as usize].map(f64::from));
        let area = (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0]);
        ensure!(
            area.abs() > 1.0e-7 && (sign == 0. || area.signum() == sign),
            "degenerate or folded road grid in XZ"
        );
        sign = area.signum();
    }
    Ok(())
}
fn proposed(edit: &GridEdit, src: &Grid) -> Result<Grid> {
    axis(&edit.along)?;
    axis(&edit.across)?;
    ensure!(
        edit.heights.len() == edit.along.len() * edit.across.len(),
        "heights count does not match axes"
    );
    let [a, b, c, d] = src.corners();
    let mut vertices = Vec::with_capacity(edit.heights.len());
    for &t in &edit.along {
        for &s in &edit.across {
            let mut p = mix(mix(a, b, t), mix(c, d, t), s);
            let y = edit.heights[vertices.len()];
            ensure!(
                y.is_finite() && (y - p[1]).abs() <= MAX_DELTA,
                "height exceeds +/-{MAX_DELTA} m from reference ribbon"
            );
            p[1] = y;
            vertices.push(p);
        }
    }
    let grid = Grid {
        along: edit.along.clone(),
        across: edit.across.clone(),
        vertices,
    };
    validate_grid(&grid)?;
    ensure!(
        src.corners() == grid.corners(),
        "original four corners must be preserved"
    );
    Ok(grid)
}
fn u16at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
}
fn u32at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn f(b: &[u8], i: usize) -> f32 {
    f32::from_bits(u32at(b, i))
}
fn vec3(b: &[u8], i: usize) -> [f32; 3] {
    [f(b, i), f(b, i + 4), f(b, i + 8)]
}
fn putf(b: &mut [u8], i: usize, v: f32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

struct Source<'a> {
    record: &'a CrpEntry,
    raw: &'a [u8],
    grid: Grid,
    streams: Vec<(&'a CrpEntry, usize)>,
    normals: Vec<[f32; 3]>,
    color: [u8; 4],
    base: &'a CrpEntry,
}
const TAGS: [&[u8; 2]; 4] = [tags::VT, tags::UV, tags::DF, tags::NM];
const STRIDES: [usize; 4] = [16, 8, 4, 16];

fn decode<'a>(crp: &Crp, data: &'a [u8], art: &'a Article, id: usize) -> Result<Source<'a>> {
    let name = crp.entry_string(data, art.level(tags::NAME).context("missing Road name")?)?;
    let base = art.level(tags::BASE).context("Road has no Base")?;
    let info = Base::parse(crp.entry_data(data, base)?, base.data_offset())?;
    ensure!(
        info.flags == crate::circuit::ROAD_FLAGS
            && crate::circuit::is_generated_road(&name, info.tag_u32())
            && !art.parts.iter().any(|e| e.is_part(tags::TR)),
        "unsupported: expected untransformed world Road article"
    );
    let record = art
        .parts
        .iter()
        .filter(|e| e.is_part(tags::PR))
        .nth(id)
        .context("primitive_id out of range")?;
    let raw = crp.entry_data(data, record)?;
    ensure!(
        raw.len() >= 112
            && u16at(raw, 0) == 3
            && u16at(raw, 2) & crate::circuit::ROAD_DRAW_FLAGS == 0
            && u16at(raw, 2) & 0x0200 != 0
            && record.lod() == 0,
        "unsupported: primitive must be a collision-only LOD0 triangle list (visible meshes cannot be edited)"
    );
    let count = u32at(raw, 40) as usize;
    ensure!(
        (3..=4).contains(&count),
        "unsupported primitive stream count"
    );
    let iat = 48 + 16 * count;
    let arr = iat + 16;
    ensure!(
        raw.len() >= arr
            && u32at(raw, 44) == 2
            && raw[iat..iat + 8] == [1, 0, b'v', b'I', 0, 0, 0, 0]
            && raw[iat + 8..iat + 12] == [1, 0, b'u', b'I'],
        "unsupported primitive stream/index layout"
    );
    let n = u32at(raw, arr - 4) as usize;
    ensure!(
        (6..=MAX_CORNERS).contains(&n)
            && raw.len() == arr + 2 * n
            && raw[arr..arr + n] == raw[arr + n..]
            && record.b() as usize == n,
        "unsupported position/UV corner arrays"
    );
    let mut streams = vec![(base, 0); count];
    let mut windows = [&[][..]; 4];
    let mut seen = [false; 4];
    for off in (48..iat).step_by(16) {
        let kind = match u16at(raw, off + 10) {
            0 => 0,
            1 if count == 4 => 3,
            2 => 1,
            3 => 2,
            _ => anyhow::bail!("unsupported stream kind"),
        };
        ensure!(
            !seen[kind]
                && u16at(raw, off + 12) == 0
                && u16at(raw, off + 14) == [0, 1, 0xffff, 0][kind]
                && u32at(raw, off) != u32::MAX,
            "unsupported or duplicate stream binding"
        );
        seen[kind] = true;
        let mut matching = art
            .parts
            .iter()
            .filter(|e| e.is_part(TAGS[kind]) && e.part_index() == 0);
        let entry = matching.next().context("missing article stream")?;
        ensure!(matching.next().is_none(), "ambiguous article stream");
        let p = u32at(raw, off + 4) as usize;
        let sz = u16at(raw, off + 8) as usize;
        ensure!(
            p.is_multiple_of(STRIDES[kind])
                && sz.is_multiple_of(STRIDES[kind])
                && entry.b() as usize * STRIDES[kind] == entry.data_len(),
            "unaligned stream"
        );
        windows[kind] = crp
            .entry_data(data, entry)?
            .get(p..p + sz)
            .context("invalid stream window")?;
        streams[kind] = (entry, off);
    }
    let verts: Vec<_> = windows[0]
        .as_chunks::<16>()
        .0
        .iter()
        .map(|v| {
            ensure!(f(v, 12) == 1., "unsupported homogeneous coordinate");
            Ok(vec3(v, 0))
        })
        .collect::<Result<_>>()?;
    let uv: Vec<_> = windows[1]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|v| [f(v, 0), f(v, 4)])
        .collect();
    ensure!(
        uv.len() == verts.len()
            && verts.len() >= 4
            && verts.len() <= MAX_CORNERS
            && windows[2].len() == 4 * n,
        "unexpected stream counts"
    );
    let color: [u8; 4] = windows[2][..4].try_into()?;
    ensure!(
        windows[2].as_chunks::<4>().0.iter().all(|v| *v == color),
        "non-uniform per-corner colour not supported"
    );
    let mut normals = windows[3]
        .as_chunks::<16>()
        .0
        .iter()
        .map(|v| {
            let n = vec3(v, 0);
            ensure!(
                f(v, 12) == 0. && n.iter().all(|v| v.is_finite()),
                "unsupported normal"
            );
            Ok(n)
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        count == 3 || normals.len() == verts.len(),
        "unsupported indexed normals"
    );
    let grid = if raw[arr..arr + n] == [1, 0, 2, 1, 2, 3]
        && uv == [[0., 0.], [1., 0.], [0., 1.], [1., 1.]]
    {
        if count == 4 {
            normals.swap(1, 2);
        }
        Grid {
            along: vec![0., 1.],
            across: vec![0., 1.],
            vertices: vec![verts[0], verts[2], verts[1], verts[3]],
        }
    } else {
        let cols = uv.iter().take_while(|v| v[0] == 0.).count();
        ensure!(
            (2..=17).contains(&cols) && uv.len().is_multiple_of(cols) && uv.len() / cols >= 2,
            "unsupported grid layout"
        );
        let along: Vec<_> = uv.chunks_exact(cols).map(|x| x[0][0]).collect();
        let across: Vec<_> = uv[..cols].iter().map(|x| x[1]).collect();
        ensure!(
            uv.iter()
                .enumerate()
                .all(|(i, uv)| *uv == [along[i / cols], across[i % cols]])
                && raw[arr..arr + n] == topology(cols, along.len()),
            "unsupported grid topology/UV mapping"
        );
        Grid {
            along,
            across,
            vertices: verts,
        }
    };
    validate_grid(&grid)?;
    let [a, b, c, d] = grid.corners();
    ensure!(
        grid.vertices.iter().enumerate().all(|(i, p)| {
            let t = grid.along[i / grid.across.len()];
            let s = grid.across[i % grid.across.len()];
            let q = mix(mix(a, b, t), mix(c, d, t), s);
            (p[0] - q[0]).abs() <= EPS && (p[2] - q[2]).abs() <= EPS
        }),
        "unsupported non-bilinear XZ ribbon"
    );
    Ok(Source {
        record,
        raw,
        normals,
        grid,
        streams,
        color,
        base,
    })
}
#[derive(Serialize)]
pub struct Inspection {
    pub article_id: usize,
    pub primitive_id: usize,
    pub material_id: u16,
    pub flags: u16,
    pub grid: Grid,
}
pub fn inspect(source: &[u8], (a, p): Id) -> Result<Inspection> {
    let data = maybe_decompress(source)?;
    let crp = Crp::parse(&data)?;
    ensure!(crp.kind == CrpKind::Track, "not a track CRP");
    let arts = crp.articles(&data)?;
    let src = decode(
        &crp,
        &data,
        arts.get(a).context("article_id out of range")?,
        p,
    )?;
    Ok(Inspection {
        article_id: a,
        primitive_id: p,
        material_id: u16at(src.raw, 4),
        flags: u16at(src.raw, 2),
        grid: src.grid,
    })
}

/// Append an aligned replacement payload and retarget exactly its table row.
fn append(out: &mut Vec<u8>, e: &CrpEntry, data: &[u8], count: u32, budget: usize) -> Result<()> {
    let start = out.len().next_multiple_of(16);
    ensure!(
        data.len() <= 0xffffff && start + data.len() <= budget,
        "native patch exceeds payload budget"
    );
    let row = 16 + 16 * e.entry_index() as usize;
    let offset = u32::try_from(start.checked_sub(row).context("invalid CRP table offset")?)?;
    ensure!(row + 16 <= out.len(), "invalid CRP table offset");
    out[row + 4..row + 8]
        .copy_from_slice(&((data.len() as u32) << 8 | u32::from(e.kind_byte())).to_le_bytes());
    out[row + 8..row + 12].copy_from_slice(&count.to_le_bytes());
    out[row + 12..row + 16].copy_from_slice(&offset.to_le_bytes());
    out.resize(start, 0);
    out.extend(data);
    Ok(())
}

fn write_grid(
    out: &mut Vec<u8>,
    src: &Source<'_>,
    next: &Grid,
    pools: &mut [Vec<u8>; 4],
    budget: usize,
) -> Result<()> {
    let arr = 64 + 16 * src.streams.len();
    let mut raw = src.raw[..arr].to_vec();
    let idx = topology(next.across.len(), next.along.len());
    let sizes = [
        next.vertices.len() * 16,
        next.vertices.len() * 8,
        idx.len() * 4,
        next.vertices.len() * 16,
    ];
    for k in 0..src.streams.len() {
        let at = src.streams[k].1;
        ensure!(
            pools[k].len() + sizes[k] <= 0xffffff,
            "article stream exceeds CRP limit"
        );
        raw[at + 4..at + 8].copy_from_slice(&u32::try_from(pools[k].len())?.to_le_bytes());
        raw[at + 8..at + 10].copy_from_slice(&u16::try_from(sizes[k])?.to_le_bytes());
    }
    let center = vec3(&raw, 8);
    let mut radius = f(&raw, 20);
    ensure!(
        radius.is_finite() && radius >= 0. && center.iter().all(|v| v.is_finite()),
        "invalid primitive bounds"
    );
    for (i, p) in next.vertices.iter().enumerate() {
        for val in [p[0], p[1], p[2], 1.] {
            pools[0].extend(val.to_le_bytes());
        }
        for v in [
            next.along[i / next.across.len()],
            next.across[i % next.across.len()],
        ] {
            pools[1].extend(v.to_le_bytes());
        }
        if !src.normals.is_empty() {
            let segment = |axis: &[f32], t: f32| {
                let k = axis.partition_point(|v| *v < t).clamp(1, axis.len() - 1);
                (k - 1, (t - axis[k - 1]) / (axis[k] - axis[k - 1]))
            };
            let (r, t) = segment(&src.grid.along, next.along[i / next.across.len()]);
            let (c, s) = segment(&src.grid.across, next.across[i % next.across.len()]);
            let n = src.grid.across.len();
            let v = &src.normals;
            let normal = mix(
                mix(v[r * n + c], v[(r + 1) * n + c], t),
                mix(v[r * n + c + 1], v[(r + 1) * n + c + 1], t),
                s,
            );
            for k in normal.into_iter().chain([0.]) {
                pools[3].extend(k.to_le_bytes());
            }
        }
        let dist = glam::Vec3::from_array(center).distance(glam::Vec3::from_array(*p));
        radius = radius.max(dist);
    }
    ensure!(radius.is_finite(), "invalid refined primitive bounds");
    putf(&mut raw, 20, radius);
    for _ in &idx {
        pools[2].extend(src.color);
    }
    raw[arr - 4..arr].copy_from_slice(&(idx.len() as u32).to_le_bytes());
    raw.extend(&idx);
    raw.extend(&idx);
    append(out, src.record, &raw, idx.len() as u32, budget)
}

/// Canonicalise back to baseline without appending duplicate binary payloads.
pub fn drop_unchanged(source: &[u8], edits: &mut BTreeMap<Id, GridEdit>) -> Result<()> {
    let data = maybe_decompress(source)?;
    let crp = Crp::parse(&data)?;
    ensure!(crp.kind == CrpKind::Track, "not a track CRP");
    let arts = crp.articles(&data)?;
    let mut baseline = Vec::new();
    for (&(a, p), e) in edits.iter() {
        let src = decode(
            &crp,
            &data,
            arts.get(a).context("article_id out of range")?,
            p,
        )?;
        if src.grid.along == e.along
            && src.grid.across == e.across
            && src
                .grid
                .vertices
                .iter()
                .map(|p| p[1])
                .eq(e.heights.iter().copied())
        {
            baseline.push((a, p));
        }
    }
    for k in baseline {
        edits.remove(&k);
    }
    Ok(())
}

pub fn write(source: &[u8], edits: &BTreeMap<Id, GridEdit>) -> Result<Vec<u8>> {
    if edits.is_empty() {
        return Ok(source.to_vec());
    }
    ensure!(
        edits.len() <= MAX_TOTAL,
        "too many edited native primitives"
    );
    let data = maybe_decompress(source)?;
    let crp = Crp::parse(&data)?;
    ensure!(crp.kind == CrpKind::Track, "not a track CRP");
    let articles = crp.articles(&data)?;
    let mut grouped: BTreeMap<usize, Vec<(Source<'_>, Grid)>> = BTreeMap::new();
    let mut edges = Vec::new();
    for (&(a, p), e) in edits {
        let src = decode(
            &crp,
            &data,
            articles.get(a).context("article_id out of range")?,
            p,
        )
        .with_context(|| format!("Road target ({a},{p})"))?;
        let next = proposed(e, &src.grid).with_context(|| format!("Road target ({a},{p})"))?;
        for (old, new) in src.grid.edges().into_iter().zip(next.edges()) {
            let changed = !same_edge(&old, &new, false);
            edges.push(((a, p), changed, old, new));
        }
        grouped.entry(a).or_default().push((src, next));
    }
    for (id, _, old, new) in edges.iter().filter(|e| e.1) {
        let peers: Vec<_> = edges
            .iter()
            .filter(|e| {
                e.0 != *id
                    && ((near(old.1[0], e.2.1[0])
                        && near(*old.1.last().unwrap(), *e.2.1.last().unwrap()))
                        || (near(old.1[0], *e.2.1.last().unwrap())
                            && near(*old.1.last().unwrap(), e.2.1[0])))
            })
            .collect();
        ensure!(
            peers.len() == 1
                && ((same_edge(old, &peers[0].2, false) && same_edge(new, &peers[0].3, false))
                    || (same_edge(old, &peers[0].2, true) && same_edge(new, &peers[0].3, true))),
            "unmatched changed edge at ({},{}); include its neighbour with the same edge profile, or preserve the source boundary",
            id.0,
            id.1
        );
    }
    // Do not validate only the submitted pair: an overlapping third untouched
    // ribbon (including one with an unsupported subdivision) would be torn.
    let changed_edges: Vec<_> = edges.iter().filter(|e| e.1).map(|e| &e.2).collect();
    if !changed_edges.is_empty() {
        for (a, art) in articles.iter().enumerate() {
            let (Some(base), Some(name)) = (art.level(tags::BASE), art.level(tags::NAME)) else {
                continue;
            };
            let info = Base::parse(crp.entry_data(&data, base)?, base.data_offset())?;
            if info.flags != crate::circuit::ROAD_FLAGS
                || !crate::circuit::is_generated_road(
                    &crp.entry_string(&data, name)?,
                    info.tag_u32(),
                )
            {
                continue;
            }
            ensure!(
                !art.parts.iter().any(|e| e.is_part(tags::TR)),
                "cannot certify seams with transformed Road articles"
            );
            for (p, pr) in crp
                .article_geometry(&data, art)?
                .primitives
                .into_iter()
                .enumerate()
            {
                if edits.contains_key(&(a, p))
                    || pr.lod != 0
                    || pr.flags & crate::circuit::ROAD_DRAW_FLAGS != 0
                {
                    continue;
                }
                for edge in &changed_edges {
                    let mut first = None;
                    for &v in &pr.positions {
                        if !edge.1.windows(2).any(|s| on_segment(v, s[0], s[1])) {
                            continue;
                        }
                        if let Some(other) = first {
                            ensure!(
                                near(v, other),
                                "changed edge also meets unedited Road ({a},{p}); include its neighbour or retain the original edge"
                            )
                        } else {
                            first = Some(v);
                        }
                    }
                }
            }
        }
    }
    // A duplicated article run would alias another target, even though its payload is appended.
    let mut owners = BTreeSet::new();
    for art in &articles {
        for e in &art.parts {
            ensure!(
                owners.insert(e.entry_index()),
                "aliased article descriptor table"
            );
        }
    }
    let budget = data
        .len()
        .checked_add(MAX_GROWTH)
        .context("source too large")?;
    let mut out = data.to_vec();
    for rows in grouped.values() {
        let first = &rows.iter().max_by_key(|r| r.0.streams.len()).unwrap().0;
        let entries: Vec<_> = first.streams.iter().map(|s| s.0).collect();
        let mut pools: [Vec<u8>; 4] = Default::default();
        for k in 0..entries.len() {
            pools[k] = crp.entry_data(&data, entries[k])?.to_vec();
        }
        let mut bounds = crp.entry_data(&data, first.base)?.to_vec();
        let initial_min = vec3(&bounds, 20);
        let initial_max = vec3(&bounds, 32);
        ensure!(
            initial_min
                .iter()
                .zip(initial_max)
                .all(|(&x, y)| x.is_finite() && y.is_finite() && x <= y),
            "invalid article bounds"
        );
        let (mut min, mut max) = (initial_min, initial_max);
        for (src, grid) in rows {
            write_grid(&mut out, src, grid, &mut pools, budget)?;
            for v in &grid.vertices {
                for k in 0..3 {
                    min[k] = min[k].min(v[k]);
                    max[k] = max[k].max(v[k]);
                }
            }
        }
        for k in 0..entries.len() {
            append(
                &mut out,
                entries[k],
                &pools[k],
                u32::try_from(pools[k].len() / STRIDES[k])?,
                budget,
            )?;
        }
        if min != initial_min || max != initial_max {
            let center = mix(min, max, 0.5);
            for k in 0..3 {
                putf(&mut bounds, 20 + 4 * k, min[k]);
                putf(&mut bounds, 32 + 4 * k, max[k]);
                putf(&mut bounds, 44 + 4 * k, center[k]);
            }
            let radius = f(&bounds, 60)
                .max(glam::Vec3::from_array(center).distance(glam::Vec3::from_array(max)));
            ensure!(radius.is_finite(), "invalid article radius");
            putf(&mut bounds, 60, radius);
            append(&mut out, first.base, &bounds, first.base.b(), budget)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "native_road_tests.rs"]
pub(crate) mod tests;
