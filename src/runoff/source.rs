//! A collision sidecar is untrusted local data. File names inside the JSON are
//! labels only; never resolve/reopen the source game's paths.
use super::{Options, Stats, xz};
use anyhow::{Context, Result, ensure};
use glam::{IVec2, Vec2, Vec3};
use serde::Deserialize;
use std::{collections::HashMap, fs::File, io::Read};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TRIANGLES: usize = 750_000;
const MAX_REFERENCES: usize = 4_000_000;
const CELL: f32 = 12.;

#[derive(Deserialize)]
struct FileData {
    format: String,
    version: u32,
    units: String,
    surfaces: Vec<Mesh>,
    barriers: Vec<Mesh>,
}

#[derive(Deserialize)]
struct Mesh {
    source_mesh: String,
    #[serde(default)]
    source_objects: Vec<String>,
    source_flags: Flags,
    #[serde(default, alias = "Response", alias = "source_response")]
    response: String,
    #[serde(default)]
    surface_type: String,
    #[serde(default)]
    barrier_type: String,
    vertex_count: usize,
    triangle_count: usize,
    positions: Vec<f32>,
    indices: Vec<usize>,
}

#[derive(Deserialize)]
struct Flags {
    collision: bool,
    hat: bool,
    #[serde(default)]
    render: Option<bool>,
    #[serde(default, alias = "Response")]
    response: String,
}

fn trigger_name(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    [
        "xcorner", "xsector", "xfinish", "xpitin", "xpitout", "xstart", "xturn", "xsplit",
        "xcheck", "xtrigger",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

fn trigger_response(value: &str) -> bool {
    value.split([',', '=', ';']).map(str::trim).any(|word| {
        ["corner", "timing", "pitstop", "trigger"]
            .iter()
            .any(|s| word.eq_ignore_ascii_case(s))
    })
}

// Use native surface nibbles, never the material's slot number. Cast kerbs
// and concrete as hard pavement; grass/earth and gravel have distinct grip.
fn surface(name: &str) -> u8 {
    match name {
        "asphalt" | "concrete" | "kerb" | "curb" | "pavement" => 1,
        "gravel" | "sand" | "dirt" => 2,
        "grass" | "terrain" | "earth" => 3,
        "wood" => 7,
        "ice" => 8,
        "snow" => 9,
        _ => 0,
    }
}

fn barrier(name: &str) -> u8 {
    match name {
        "armco" | "fence" | "metal" | "sign" => 0x10,
        "wood" => 0x20,
        "earth" | "tyrewall" | "tirewall" => 0x50,
        _ => 0x60,
    }
}

struct Face {
    points: [Vec3; 3],
    kind: u8,
    first: IVec2,
}

#[derive(Default)]
pub(super) struct Grid {
    faces: Vec<Face>,
    cells: HashMap<IVec2, Vec<usize>>,
    references: usize,
}

fn cell(p: Vec3) -> IVec2 {
    (xz(p) / CELL).floor().as_ivec2()
}

impl Grid {
    pub fn read(opts: &Options, stats: &mut Stats) -> Result<Self> {
        let file = File::open(&opts.sidecar_path).context("Cannot open collision sidecar")?;
        ensure!(
            file.metadata()?.is_file(),
            "Expected an ordinary collision sidecar file"
        );
        let mut bytes = vec![];
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "Collision sidecar exceeds 64 MiB"
        );
        let data: FileData = serde_json::from_slice(&bytes).context("Invalid collision sidecar")?;
        ensure!(
            data.format == "track_export.collision" && data.version == 1 && data.units == "metres",
            "Expected track_export.collision version 1 in metres"
        );
        ensure!(
            opts.yaw_degrees.is_finite() && Vec3::from(opts.translation).is_finite(),
            "Invalid collision sidecar placement"
        );
        let yaw = glam::Quat::from_rotation_y(opts.yaw_degrees.to_radians());
        let mut grid = Self::default();
        let mut total = 0;
        for (meshes, wall) in [(data.surfaces, false), (data.barriers, true)] {
            for mesh in meshes {
                ensure!(
                    mesh.positions.len().is_multiple_of(3)
                        && mesh.indices.len().is_multiple_of(3)
                        && mesh.vertex_count == mesh.positions.len() / 3
                        && mesh.triangle_count == mesh.indices.len() / 3
                        && mesh.indices.iter().all(|i| *i < mesh.vertex_count),
                    "Malformed collision geometry in {}",
                    mesh.source_mesh
                );
                total += mesh.triangle_count;
                ensure!(total <= MAX_TRIANGLES, "Too many collision triangles");
                if trigger_name(&mesh.source_mesh)
                    || mesh.source_objects.iter().any(|s| trigger_name(s))
                    || trigger_response(&mesh.response)
                    || trigger_response(&mesh.source_flags.response)
                    || mesh.barrier_type == "trigger"
                {
                    stats.ignored_triggers += 1;
                    continue;
                }
                if !mesh.source_flags.collision || mesh.source_flags.hat == wall {
                    continue;
                }
                let kind = if wall {
                    barrier(&mesh.barrier_type)
                } else {
                    surface(&mesh.surface_type)
                };
                if kind == 0 {
                    continue;
                }
                let mut pts = Vec::with_capacity(mesh.vertex_count);
                for xyz in mesh.positions.as_chunks::<3>().0 {
                    let mut p = Vec3::from(*xyz);
                    if opts.reflect_x {
                        p.x = -p.x;
                    }
                    p = yaw * p + Vec3::from(opts.translation);
                    ensure!(
                        p.is_finite() && p.abs().max_element() <= 50_000.,
                        "Invalid collision position in {}",
                        mesh.source_mesh
                    );
                    pts.push(p);
                }
                for indices in mesh.indices.as_chunks::<3>().0 {
                    let [a, b, c] = indices.map(|i| pts[i]);
                    // A non-rendered, world-height containment curtain is
                    // not a roadside object. Do not silently close a gate
                    // with it. Ordinary invisible collider proxies survive.
                    if wall
                        && mesh.source_flags.render == Some(false)
                        && a.y.max(b.y).max(c.y) - a.y.min(b.y).min(c.y) > 100.
                    {
                        stats.ignored_boundary_triangles += 1;
                        continue;
                    }
                    grid.insert([a, b, c], kind)?;
                }
            }
        }
        Ok(grid)
    }

    pub(super) fn insert(&mut self, points: [Vec3; 3], kind: u8) -> Result<()> {
        let [a, b, c] = points;
        let normal = (b - a).cross(c - a);
        if normal.length_squared() < 1e-12
            || (normal.y.abs() < 0.6 * normal.length()) != (kind >= 0x10)
        {
            return Ok(());
        }
        let first = cell(a.min(b).min(c));
        let end = cell(a.max(b).max(c));
        let span = end - first + IVec2::ONE;
        let refs = (span.x as usize) * (span.y as usize);
        ensure!(
            refs <= 16384 && self.references + refs <= MAX_REFERENCES,
            "Collision geometry exceeds spatial index budget"
        );
        self.references += refs;
        let index = self.faces.len();
        self.faces.push(Face {
            points,
            kind,
            first,
        });
        for z in first.y..=end.y {
            for x in first.x..=end.x {
                self.cells.entry(IVec2::new(x, z)).or_default().push(index);
            }
        }
        Ok(())
    }

    /// Intersect a lateral vertical plane with the nearby faces. A face can
    /// span several index cells: visit its first overlapping cell only.
    pub fn intersect(
        &self,
        origin: Vec3,
        unit: Vec3,
        limit: f32,
        work: &mut usize,
    ) -> Result<Vec<Cut>> {
        let a = cell(origin - unit);
        let b = cell(origin + unit * limit);
        let lo = a.min(b);
        let hi = a.max(b);
        let mut hits = Vec::new();
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let key = IVec2::new(x, z);
                let Some(ids) = self.cells.get(&key) else {
                    continue;
                };
                *work = work
                    .checked_sub(ids.len())
                    .context("Collision cross-section work budget exceeded")?;
                for &id in ids {
                    let face = &self.faces[id];
                    if lo.max(face.first) != key {
                        continue;
                    }
                    let p = face.points.map(|p| p - origin);
                    let d = p.map(|q| unit.z * q.x - unit.x * q.z);
                    if d.iter().all(|v| *v >= 0.) || d.iter().all(|v| *v < 0.) {
                        continue;
                    }
                    let mut points = [Vec2::ZERO; 2];
                    let mut n = 0;
                    for i in 0..3 {
                        let j = (i + 1) % 3;
                        if (d[i] < 0.) != (d[j] < 0.) {
                            let q = p[i].lerp(p[j], d[i] / (d[i] - d[j]));
                            points[n] = Vec2::new(q.dot(unit), q.y);
                            n += 1;
                        }
                    }
                    if points[0].x > points[1].x {
                        points.swap(0, 1)
                    }
                    let [a, b] = points;
                    if b.x >= -0.3 && a.x <= limit && (face.kind >= 0x10 || b.x - a.x > 1e-5) {
                        ensure!(hits.len() < 4096, "Collision cross-section is too dense");
                        hits.push(Cut {
                            a,
                            b,
                            kind: face.kind,
                        });
                    }
                }
            }
        }
        Ok(hits)
    }
}

/// X is distance out from the authored asphalt edge; Y is relative height.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cut {
    pub a: Vec2,
    pub b: Vec2,
    pub kind: u8,
}

impl Cut {
    pub fn at(self, x: f32) -> f32 {
        self.a.y + (self.b.y - self.a.y) * ((x - self.a.x) / (self.b.x - self.a.x)).clamp(0., 1.)
    }
}
