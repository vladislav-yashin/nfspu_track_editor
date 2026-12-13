//! Optional, export-only collision data. The lane (including SimD / SimT),
//! the display geometry, the LSP files and the active revision are immutable.
mod pack;
mod profile;
mod source;

use crate::{
    circuit::{Circuit, Slice},
    collision_edges,
};
use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use nfs_formats::edg::EdgeFile;
use profile::Profile;
use serde::{Deserialize, Serialize};
use source::Grid;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Placement from the sidecar's own published coordinates to game space.
/// Reflect before rotating. No implicit GLB or source-axis conversion.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// Local track_export.collision v1 JSON, in metres (maximum 64 MiB).
    pub sidecar_path: PathBuf,
    #[serde(default)]
    pub reflect_x: bool,
    #[serde(default)]
    pub yaw_degrees: f32,
    #[serde(default)]
    pub translation: [f32; 3],
}

#[derive(Default, Serialize, Debug)]
pub struct Stats {
    ignored_triggers: usize,
    ignored_boundary_triangles: usize,
    sampled_sides: usize,
    ground_supported: usize,
    wall_hits: usize,
    over_one_metre: usize,
    open_spans: usize,
    wall_segments: usize,
    median_wall_distance_m: f32,
    max_wall_distance_m: f32,
    shoulder_triangles: usize,
    max_shoulder_grade: f32,
    collision_articles: usize,
    added_positions: usize,
}

#[derive(Clone, Copy)]
struct Patch {
    points: [Vec3; 3],
    kind: u8,
    section: usize,
}

#[derive(Default)]
struct Bake {
    triangles: Vec<Patch>,
    edges: Vec<u8>,
    stats: Stats,
}

fn xz(p: Vec3) -> Vec2 {
    Vec2::new(p.x, p.z)
}

impl Bake {
    fn wall(&mut self, a: &Profile, b: &Profile, material: u8) -> Result<()> {
        let (mut p, mut q) = (a.end(), b.end());
        // The game's contact normal is (-dz,dx). It must point from the
        // barrier onto the road for both directions of travel.
        let d = xz(q - p);
        let outward = xz(a.unit + b.unit);
        if Vec2::new(-d.y, d.x).dot(outward) > 0. {
            std::mem::swap(&mut p, &mut q);
        }
        collision_edges::validate_endpoints(p.to_array(), q.to_array())?;
        ensure!(
            self.stats.wall_segments < collision_edges::MAX_RECORDS,
            "Too many collision wall records"
        );
        self.edges.extend(u32::from(material).to_le_bytes());
        self.edges.extend(crate::crp_export::floats(
            p.to_array().into_iter().chain(q.to_array()),
        ));
        self.stats.wall_segments += 1;
        Ok(())
    }

    fn span(&mut self, section: usize, cuts: &[Profile], gap: bool) -> Result<()> {
        let a = &cuts[0];
        let b = cuts.last().unwrap();
        let last = cuts.len() - 1;
        let continuous = cuts.windows(2).all(|p| p[0].continuous(&p[1]));
        let has_wall = cuts.iter().any(|c| c.wall.is_some());
        // Only coalesce intervals if the sampled contour stays within 9 cm
        // of the chord. A missing ray must not be hidden by line fitting.
        if last > 1
            && ((has_wall && !continuous)
                || cuts.iter().any(|c| c.wall != a.wall)
                || cuts[1..last].iter().any(|c| c.deviation(a, b) > 0.09))
        {
            self.span(section, &cuts[..=last / 2], gap)?;
            return self.span(section, &cuts[last / 2..], gap);
        }
        let base = self.triangles.len();
        a.bridge(b, |points, kind| {
            self.triangles.push(Patch {
                points,
                kind,
                section,
            })
        });
        ensure!(
            self.triangles.len() <= 250_000,
            "Runoff exceeds the collision triangle budget"
        );
        ensure!(
            self.triangles[base..]
                .iter()
                .all(|p| (1..=15).contains(&p.kind)),
            "Non-drivable material in runoff"
        );
        if !gap && continuous {
            self.wall(a, b, a.wall.unwrap())?;
        } else {
            self.stats.open_spans += 1;
        }
        Ok(())
    }
}

const SUBDIVISIONS: usize = 16;

fn edge(slice: Slice, left: bool) -> Vec3 {
    if left {
        slice.left_edge
    } else {
        slice.right_edge
    }
}

/// Follow a gap as far as the sampled ground allows without letting a
/// single missing barrier extend a needle across the scenery. At a hairpin
/// stop open profiles before neighbouring cross-section rays cross.
fn limit_open_profiles(cuts: &mut [Profile]) {
    let count = cuts.len();
    let mut limits: Vec<_> = cuts.iter().map(Profile::width).collect();
    for i in 0..count {
        let j = (i + 1) % count;
        let a = &cuts[i];
        let b = &cuts[j];
        let separation = xz(b.edge - a.edge);
        let (u, v) = (xz(a.unit), xz(b.unit));
        let det = u.perp_dot(v);
        if det.abs() < 1e-6 {
            continue;
        }
        let da = separation.perp_dot(v) / det;
        let db = separation.perp_dot(u) / det;
        if da > 0. && db > 0. {
            limits[i] = limits[i].min(da * 0.90);
            limits[j] = limits[j].min(db * 0.90);
        }
    }
    for (i, p) in cuts.iter().enumerate() {
        if p.wall.is_some() {
            limits[i] = p.width();
        }
    }
    // Two laps in each direction propagate the bound through the seam.
    for backward in [false, true] {
        for k in 0..2 * count {
            let i = if backward {
                count - 1 - k % count
            } else {
                k % count
            };
            let j = if backward {
                (i + count - 1) % count
            } else {
                (i + 1) % count
            };
            if cuts[j].wall.is_none() {
                let step = xz(cuts[i].edge - cuts[j].edge).length();
                limits[j] = limits[j].min(limits[i] + 1.25 * step);
            }
        }
    }
    for (p, limit) in cuts.iter_mut().zip(limits) {
        if limit < p.width() {
            p.clip(limit);
        }
    }
}

/// Only spend extra samples at a barrier end. Never interpolate a contact
/// across a missing cross-section or an unrelated barrier.
fn refine(
    grid: &Grid,
    input: Vec<Profile>,
    work: &mut usize,
) -> Result<(Vec<Profile>, Vec<usize>)> {
    let mut starts = Vec::new();
    let mut out = Vec::with_capacity(input.len() + 1);
    for (i, a) in input.iter().enumerate() {
        if i % SUBDIVISIONS == 0 {
            starts.push(out.len());
        }
        out.push(a.clone());
        let b = &input[(i + 1) % input.len()];
        if a.wall.is_some() != b.wall.is_some() && a.edge.distance(b.edge) > 0.12 {
            for f in [0.25, 0.5, 0.75] {
                let unit = a
                    .unit
                    .lerp(b.unit, f)
                    .try_normalize()
                    .context("Opposed lateral directions")?;
                out.push(Profile::sample(grid, a.edge.lerp(b.edge, f), unit, work)?);
            }
        }
    }
    starts.push(out.len());
    limit_open_profiles(&mut out);
    out.push(out[0].clone());
    Ok((out, starts))
}

fn generate(grid: &Grid, circuit: &Circuit, stats: Stats) -> Result<Bake> {
    let slices = circuit.slices()?;
    let count = slices.len();
    let mut bake = Bake {
        edges: 29087u32.to_le_bytes().to_vec(),
        stats,
        ..Default::default()
    };
    let mut work = 400_000_000;
    let mut widths = Vec::new();
    let (left_gaps, right_gaps) = circuit.gameplay.barrier_gaps();
    for (left, gaps) in [(true, left_gaps), (false, right_gaps)] {
        let mut open = vec![false; count];
        for range in gaps {
            ensure!(
                range.first_section < range.end_section && range.end_section <= count,
                "Invalid barrier gap"
            );
            open[range.first_section..range.end_section].fill(true);
        }
        let units: Vec<_> = slices
            .iter()
            .map(|s| {
                let v = edge(*s, left) - edge(*s, !left);
                Vec3::new(v.x, 0., v.z).normalize()
            })
            .collect();
        let mut profiles = Vec::with_capacity(count * SUBDIVISIONS + 1);
        for i in 0..count {
            let j = (i + 1) % count;
            for k in 0..SUBDIVISIONS {
                let t = k as f32 / SUBDIVISIONS as f32;
                let origin = edge(slices[i], left).lerp(edge(slices[j], left), t);
                let unit = units[i]
                    .lerp(units[j], t)
                    .try_normalize()
                    .context("Opposed lateral directions")?;
                let cut = Profile::sample(grid, origin, unit, &mut work)?;
                if k == 0 {
                    bake.stats.sampled_sides += 1;
                    bake.stats.ground_supported += usize::from(cut.supported);
                    if cut.wall.is_some() {
                        bake.stats.wall_hits += 1;
                        bake.stats.over_one_metre += usize::from(cut.width() > 1.);
                        widths.push(cut.width());
                    }
                }
                profiles.push(cut);
            }
        }
        let (profiles, starts) = refine(grid, profiles, &mut work)?;
        for (i, &gap) in open.iter().enumerate() {
            bake.span(i, &profiles[starts[i]..=starts[i + 1]], gap)?;
        }
    }
    let stats = &mut bake.stats;
    ensure!(
        stats.ground_supported * 10 >= stats.sampled_sides * 9,
        "Collision sidecar is misaligned: ground at only {} of {} road sides",
        stats.ground_supported,
        stats.sampled_sides
    );
    ensure!(
        !bake.triangles.is_empty() && stats.wall_segments > 0 && !widths.is_empty(),
        "No reachable ground and barriers in collision sidecar"
    );
    widths.sort_by(f32::total_cmp);
    stats.median_wall_distance_m = widths[widths.len() / 2];
    stats.max_wall_distance_m = *widths.last().unwrap();
    stats.shoulder_triangles = bake.triangles.len();
    stats.max_shoulder_grade = bake
        .triangles
        .iter()
        .map(|p| {
            let [a, b, c] = p.points;
            let n = (b - a).cross(c - a);
            xz(n).length() / n.y.abs()
        })
        .fold(0., f32::max);
    ensure!(
        stats.max_shoulder_grade <= 1.75,
        "Collision profile contains an unsafe near-vertical ramp; check the alignment and HAT continuity"
    );
    ensure!(
        EdgeFile::parse(&bake.edges)?.segments.len() == stats.wall_segments,
        "Collision wall records did not round-trip"
    );
    Ok(bake)
}

/// Only called on a fresh output snapshot, before validation and publication.
pub fn stage(root: &Path, circuit: &Circuit, options: &Options) -> Result<Stats> {
    let mut stats = Stats::default();
    let grid = Grid::read(options, &mut stats)?;
    let mut bake = generate(&grid, circuit, stats)?;
    let base = root.join("GameData/Track").join(&circuit.id);
    let path = base.with_extension("crp");
    let bytes = pack::append(&fs::read(&path)?, &bake.triangles, &mut bake.stats)?;
    fs::write(path, bytes)?;
    fs::write(base.with_extension("edg"), bake.edges)?;
    Ok(bake.stats)
}

#[cfg(test)]
pub(crate) mod tests;
