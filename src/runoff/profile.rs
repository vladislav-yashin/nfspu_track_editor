//! Intersect the actual shoulder rather than extrapolating asphalt width.
use super::{
    source::{Cut, Grid},
    xz,
};
use anyhow::Result;
use glam::{Vec2, Vec3};

const SEARCH: f32 = 36.;
const SEAM: f32 = 0.65;
const HEIGHT_ERROR: f32 = 0.055;

#[derive(Clone, Copy, Debug)]
struct Knot {
    d: f32,
    h: f32,
    // Surface between the preceding knot and this one.
    kind: u8,
}

#[derive(Clone, Debug)]
pub(super) struct Profile {
    pub edge: Vec3,
    pub unit: Vec3,
    pub wall: Option<u8>,
    pub supported: bool,
    nodes: Vec<Knot>,
}

impl Profile {
    pub fn width(&self) -> f32 {
        self.nodes.last().unwrap().d
    }
    pub fn at(&self, index: usize) -> Vec3 {
        let p = self.nodes[index];
        self.edge + self.unit * p.d + Vec3::Y * p.h
    }
    pub fn end(&self) -> Vec3 {
        self.at(self.nodes.len() - 1)
    }

    fn height(&self, d: f32) -> f32 {
        for pair in self.nodes.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            if b.d >= d {
                return a.h + (b.h - a.h) * ((d - a.d) / (b.d - a.d)).max(0.);
            }
        }
        self.nodes.last().unwrap().h
    }

    pub fn clip(&mut self, width: f32) {
        let w = if width < 0.015 { 0. } else { width };
        let h = self.height(w);
        let mut i = 1;
        while i < self.nodes.len() && self.nodes[i].d < w - 0.01 {
            i += 1;
        }
        let kind = self.nodes[i.min(self.nodes.len() - 1)].kind;
        self.nodes.truncate(i);
        if w > 0. {
            self.nodes.push(Knot { d: w, h, kind });
        }
    }

    /// Keep a knot at every change of material and wherever linear height
    /// interpolation would leave the source cross-section by over 5.5 cm.
    fn simplify(&mut self) {
        let mut start = 0;
        let mut out = vec![self.nodes[0]];
        while start + 1 < self.nodes.len() {
            let a = self.nodes[start];
            let mut end = start + 1;
            while end + 1 < self.nodes.len() {
                let b = self.nodes[end + 1];
                if b.kind != self.nodes[end].kind
                    || self.nodes[start + 1..=end].iter().any(|k| {
                        let t = (k.d - a.d) / (b.d - a.d);
                        (k.h - a.h - (b.h - a.h) * t).abs() > HEIGHT_ERROR
                    })
                {
                    break;
                }
                end += 1;
            }
            out.push(self.nodes[end]);
            start = end;
        }
        self.nodes = out;
    }

    /// A kerb or a small mismatch between authored lane and HAT can
    /// otherwise produce a near-vertical, millimetre-wide launch ramp.
    /// Meet the profile as soon as possible without moving the lane or
    /// spreading the correction over the full width of a flat verge.
    fn weld(&mut self) {
        let mut out = vec![self.nodes[0]];
        for pair in self.nodes.windows(2) {
            let [a, mut b] = [pair[0], pair[1]];
            let start = out.last().unwrap().h;
            let delta = b.d - a.d;
            let grade = if a.d < 0.5 { 0.55 } else { 1.10 };
            let offset = a.h - start;
            if offset.abs() > 0.001 {
                let ramp = grade * offset.signum();
                let slope = (b.h - a.h) / delta;
                let t = offset / (ramp - slope);
                if t > 0.005 && t < delta - 0.005 {
                    out.push(Knot {
                        d: a.d + t,
                        h: start + t * ramp,
                        kind: b.kind,
                    });
                }
            }
            let last = *out.last().unwrap();
            let dh = grade * (b.d - last.d);
            b.h = b.h.clamp(last.h - dh, last.h + dh);
            out.push(b);
        }
        self.nodes = out;
    }

    pub fn sample(grid: &Grid, edge: Vec3, unit: Vec3, work: &mut usize) -> Result<Self> {
        let mut cuts = grid.intersect(edge, unit, SEARCH, work)?;
        let mut walls = Vec::new();
        cuts.retain(|c| {
            if c.kind >= 0x10 {
                walls.push(*c);
                false
            } else {
                true
            }
        });
        // At an overpass only the continuous sheet extending from this
        // road edge is eligible. Never jump to the highest terrain.
        let mut profile = Self {
            edge,
            unit,
            wall: None,
            supported: false,
            nodes: vec![Knot {
                d: 0.,
                h: 0.,
                kind: 0,
            }],
        };
        while profile.width() < SEARCH {
            *work = work
                .checked_sub(cuts.len())
                .ok_or_else(|| anyhow::anyhow!("Collision profile work budget exceeded"))?;
            let a = *profile.nodes.last().unwrap();
            let mut best = None;
            let mut score = f32::INFINITY;
            for cut in &cuts {
                if cut.b.x < a.d + 0.002 || cut.a.x > a.d + SEAM {
                    continue;
                }
                let gap = (cut.a.x - a.d).max(0.);
                let rise = (cut.at(a.d) - a.h).abs();
                let tolerance = if a.d == 0. { 0.65 } else { 0.23 };
                if rise > tolerance + gap * 0.65 {
                    continue;
                }
                let cost = gap * 2. + rise;
                if cost < score {
                    best = Some(*cut);
                    score = cost;
                }
            }
            let Some(cut) = best else {
                break;
            };
            profile.supported = true;
            let d = cut.b.x.min(SEARCH);
            if d - a.d < 0.002 {
                break;
            }
            if a.d == 0. && d > 0.01 && cut.at(0.).abs() > HEIGHT_ERROR {
                // Retain the source intercept for welding even when a
                // single wide triangle spans the entire shoulder.
                profile.nodes.push(Knot {
                    d: 0.002,
                    h: cut.at(0.002),
                    kind: cut.kind,
                });
            }
            profile.nodes.push(Knot {
                d,
                h: cut.at(d),
                kind: cut.kind,
            });
        }
        let mut nearest = None;
        let mut distance = profile.width() + SEAM;
        for Cut { a, b, kind } in walls {
            if a.x > distance || b.x < -0.20 {
                continue;
            }
            let h = profile.height(((a.x + b.x) * 0.5).max(0.));
            // Reject elevated signage, decks and barriers on another level.
            if a.y.max(b.y) < h + 0.035 || a.y.min(b.y) > h + 1.50 {
                continue;
            }
            let t = if (b.y - a.y).abs() > 0.001 {
                ((h + 0.40 - a.y) / (b.y - a.y)).clamp(0., 1.)
            } else {
                0.5
            };
            let d = a.x + (b.x - a.x) * t;
            if d >= -0.20 && d < distance && (profile.supported || d <= 0.05) {
                distance = d.max(0.);
                nearest = Some(kind);
            }
        }
        if let Some(word) = nearest {
            profile.wall = Some(word);
            profile.clip(if profile.supported { distance } else { 0. });
        } else {
            profile.clip(profile.width());
        }
        profile.weld();
        profile.simplify();
        anyhow::ensure!(
            profile.nodes.len() <= 64,
            "Collision side profile is too complex"
        );
        Ok(profile)
    }

    /// Join two independently sampled sections. A naive fan can create a
    /// nearly vertical triangle when one section has a kerb break and the
    /// next one does not. Choose the sequence of diagonals that minimizes
    /// the worst grade, then the total grade. The two boundary polylines
    /// (and therefore the EDG contact edge) stay fixed.
    fn strip(&self, other: &Self) -> (f32, Vec<([Vec3; 3], u8)>) {
        let (m, n) = (self.nodes.len(), other.nodes.len());
        let points = |p: &Self| (0..p.nodes.len()).map(|i| p.at(i)).collect::<Vec<_>>();
        let (a, b) = (points(self), points(other));
        let mut paths = vec![(0f32, 0f32, false); m * n];
        // At (i,j) the shared edge is a[i]--b[j].
        for i in 0..m {
            for j in 0..n {
                let idx = i * n + j;
                let score = |p: Vec3, q: Vec3, r: Vec3, prev: usize, stepped_a: bool| {
                    let normal = (q - p).cross(r - p);
                    let grade = xz(normal).length() / normal.y.abs().max(1e-6);
                    let (peak, total, _) = paths[prev];
                    (
                        peak.max(grade),
                        total + grade * grade + 0.0001 * p.distance_squared(q),
                        stepped_a,
                    )
                };
                let mut best = (f32::INFINITY, f32::INFINITY, false);
                if i > 0 {
                    best = score(a[i - 1], b[j], a[i], idx - n, true);
                }
                if j > 0 {
                    let candidate = score(a[i], b[j - 1], b[j], idx - 1, false);
                    if candidate < best {
                        best = candidate;
                    }
                }
                if idx != 0 {
                    paths[idx] = best;
                }
            }
        }
        let mut out = Vec::with_capacity(m + n - 2);
        let (mut i, mut j) = (m - 1, n - 1);
        while i + j > 0 {
            let (r, kind) = if paths[i * n + j].2 {
                i -= 1;
                (a[i + 1], self.nodes[i + 1].kind)
            } else {
                j -= 1;
                (b[j + 1], other.nodes[j + 1].kind)
            };
            let (p, q) = (a[i], b[j]);
            let winding = (q - p).cross(r - p).y;
            if winding.abs() > 1e-5 {
                out.push((if winding < 0. { [p, q, r] } else { [p, r, q] }, kind));
            }
        }
        (paths[m * n - 1].0, out)
    }

    /// Insert collinear knots at the other profile's break distances.
    /// No new ground or change to the cross-section shape is introduced.
    fn matched(&self, other: &Self) -> Self {
        let mut p = self.clone();
        for point in &other.nodes[1..] {
            let d = point.d;
            let i = p.nodes.partition_point(|k| k.d < d);
            if i > 0 && i < p.nodes.len() && p.nodes[i].d - d > 0.01 && d - p.nodes[i - 1].d > 0.01
            {
                p.nodes.insert(
                    i,
                    Knot {
                        d,
                        h: self.height(d),
                        kind: p.nodes[i].kind,
                    },
                );
            }
        }
        p
    }

    pub fn bridge(&self, other: &Self, mut emit: impl FnMut([Vec3; 3], u8)) {
        let (mut peak, mut selected) = self.strip(other);
        if peak > 1.0 {
            let (improved, matched) = self.matched(other).strip(&other.matched(self));
            if improved < peak {
                peak = improved;
                selected = matched;
            }
        }
        // A terminal ray can see a distant second barrier through a
        // narrow opening. Do not span the unsupported difference with
        // a long, near-vertical triangle. Preserve both true wall ends:
        // trim only this open interval, never an EDG-backed interval.
        if peak > 1.25 && !self.continuous(other) {
            let common = self.width().min(other.width());
            let span = xz(self.edge - other.edge).length();
            if common > 0. && self.width().max(other.width()) > common + span {
                let mut a = self.clone();
                let mut b = other.clone();
                a.clip(common);
                b.clip(common);
                let (improved, trimmed) = a.matched(&b).strip(&b.matched(&a));
                if improved < peak {
                    selected = trimmed;
                }
            }
        }
        for (points, kind) in selected {
            emit(points, kind);
        }
    }

    pub fn deviation(&self, a: &Self, b: &Self) -> f32 {
        let t = self.edge.distance(a.edge) / a.edge.distance(b.edge).max(1e-5);
        let mut error = self.end().distance(a.end().lerp(b.end(), t));
        for fraction in [0.25, 0.5, 0.75] {
            let mid = self.height(self.width() * fraction);
            let a_mid = a.height(a.width() * fraction);
            let b_mid = b.height(b.width() * fraction);
            error = error.max((mid - (a_mid + (b_mid - a_mid) * t)).abs());
        }
        error
    }

    pub fn continuous(&self, b: &Self) -> bool {
        let span = xz(self.edge).distance(xz(b.edge));
        let delta = xz(b.end() - self.end());
        let outward = xz(self.unit + b.unit).normalize_or_zero();
        let tangent = Vec2::new(-outward.y, outward.x);
        let forward = xz(b.edge - self.edge).dot(tangent);
        self.wall.is_some()
            && b.wall.is_some()
            && (self.wall == b.wall || delta.dot(outward).abs() < 0.15)
            && delta.dot(tangent) * forward > 0.
            && delta.length_squared() > 1e-6
            && delta.length() <= span * 2. + 0.20
            && (b.end().y - self.end().y).abs() <= 0.45 + span * 0.75
    }
}
