use anyhow::{Context, Result, ensure};
use glam::Vec2;
use nfs_formats::edg::{EdgeFile, EdgeSegment};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::Path,
};

use crate::document::Position;

const HEADER_SIZE: usize = 4;
const RECORD_SIZE: usize = 28;

pub const MATERIALS: [(u8, &str); 6] = [
    (0x10, "Metal"),
    (0x20, "Wood"),
    (0x30, "Snow"),
    (0x40, "Ice"),
    (0x50, "Earth"),
    (0x60, "Rock"),
];

pub fn material_name(word: u8) -> &'static str {
    match word {
        0x10 => "Metal",
        0x20 => "Wood",
        0x30 => "Snow",
        0x40 => "Ice",
        0x50 => "Earth",
        0x60 => "Rock",
        _ => "Rock (fallback)",
    }
}

pub struct EffectiveEdge {
    pub endpoints: [Position; 2],
    pub collapsed: bool,
    pub filtered: bool,
}

impl EffectiveEdge {
    pub fn new(edge: EdgeSegment) -> Self {
        let (p1, p2, _) = edge.loaded();
        Self {
            endpoints: [p1, p2],
            collapsed: exceeds_extent(edge.p1, edge.p2),
            filtered: !has_direction(p1, p2),
        }
    }
}

#[derive(Clone)]
pub struct CollisionEdges {
    bytes: Vec<u8>,
    source: EdgeFile,
    edits: BTreeMap<usize, EdgeSegment>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct EdgeReplacement {
    pub id: usize,
    pub endpoints: Option<[Position; 2]>,
    pub material: Option<u8>,
}

#[derive(Debug, Serialize)]
pub struct EdgeEditError {
    pub edge_id: usize,
    pub message: String,
}

impl fmt::Display for EdgeEditError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Edge {}: {}", self.edge_id, self.message)
    }
}

impl std::error::Error for EdgeEditError {}

pub struct EdgeChange {
    pub id: usize,
    before: EdgeSegment,
    after: EdgeSegment,
}

impl CollisionEdges {
    pub fn load(root: &Path, relative: Option<&Path>) -> Result<Option<Self>> {
        relative
            .map(|path| {
                let bytes = fs::read(root.join(path))?;
                Self::parse(bytes).with_context(|| format!("Invalid EDG {}", path.display()))
            })
            .transpose()
    }

    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        let source = EdgeFile::parse(&bytes)?;
        Ok(Self {
            bytes,
            source,
            edits: BTreeMap::new(),
        })
    }

    pub fn get(&self, id: usize) -> Option<EdgeSegment> {
        self.edits
            .get(&id)
            .or_else(|| self.source.segments.get(id))
            .copied()
    }

    pub fn len(&self) -> usize {
        self.source.segments.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, EdgeSegment)> + '_ {
        self.source
            .segments
            .iter()
            .enumerate()
            .map(|(id, source)| (id, self.edits.get(&id).copied().unwrap_or(*source)))
    }

    pub fn changed(&self) -> bool {
        !self.edits.is_empty()
    }

    fn set(&mut self, id: usize, edge: EdgeSegment) {
        if record_eq(edge, self.source.segments[id]) {
            self.edits.remove(&id);
        } else {
            self.edits.insert(id, edge);
        }
    }

    pub fn prepare_many(&self, replacements: &[EdgeReplacement]) -> Result<Vec<EdgeChange>> {
        let mut changes = Vec::new();
        let mut seen = BTreeSet::new();
        for replacement in replacements {
            let id = replacement.id;
            let invalid = |message: &str| EdgeEditError {
                edge_id: id,
                message: message.to_owned(),
            };
            ensure!(seen.insert(id), invalid("Duplicate replacement ID"));
            let before = self
                .get(id)
                .ok_or_else(|| invalid("Only existing records can be replaced"))?;
            if let Some([p1, p2]) = replacement.endpoints {
                validate_endpoints(p1, p2).map_err(|error| invalid(&error.to_string()))?;
            }
            let after = edited_edge(
                before,
                replacement.endpoints.unwrap_or([before.p1, before.p2]),
                replacement.material,
            )
            .map_err(|error| invalid(&error.to_string()))?;
            if !record_eq(before, after) {
                changes.push(EdgeChange { id, before, after });
            }
        }
        Ok(changes)
    }

    pub fn set_many(&mut self, changes: &[EdgeChange], forward: bool) {
        for change in changes {
            self.set(
                change.id,
                if forward { change.after } else { change.before },
            );
        }
    }

    pub fn serialize(&self) -> Result<Vec<u8>> {
        let mut bytes = self.bytes.clone();
        for (&id, edge) in &self.edits {
            let source = self.source.segments[id];
            let offset = HEADER_SIZE + id * RECORD_SIZE;
            bytes[offset] = edge.tag as u8;
            for (axis, (new, old)) in coords(*edge).zip(coords(source)).enumerate() {
                if new.to_bits() != old.to_bits() {
                    let start = offset + 4 + axis * 4;
                    bytes[start..start + 4].copy_from_slice(&new.to_le_bytes());
                }
            }
        }
        let parsed = EdgeFile::parse(&bytes).context("Cannot reparse staged EDG")?;
        ensure!(
            parsed.header == self.source.header
                && parsed.segments.len() == self.len()
                && parsed
                    .segments
                    .into_iter()
                    .zip(self.iter())
                    .all(|(parsed, (_, current))| record_eq(parsed, current)),
            "EDG records did not round-trip"
        );
        Ok(bytes)
    }
}

fn edited_edge(
    before: EdgeSegment,
    [p1, p2]: [Position; 2],
    material: Option<u8>,
) -> Result<EdgeSegment> {
    let mut after = EdgeSegment { p1, p2, ..before };
    if endpoints_differ(before, [p1, p2]) {
        // Keep the original bits of numerically unchanged coordinates, including signed zero.
        for (new, old) in after.p1.iter_mut().chain(&mut after.p2).zip(coords(before)) {
            if *new == old {
                *new = old;
            }
        }
    } else {
        after = before;
    }
    if let Some(word) = material {
        ensure!(
            MATERIALS.iter().any(|&(value, _)| value == word),
            "Unknown wall material"
        );
        after.tag = (before.tag & !0xff) | u32::from(word);
    }
    Ok(after)
}

pub fn endpoints_differ(edge: EdgeSegment, endpoints: [Position; 2]) -> bool {
    coords(edge)
        .zip(endpoints.into_iter().flatten())
        .any(|(a, b)| a != b && a.to_bits() != b.to_bits())
}

pub fn validate_endpoints(p1: Position, p2: Position) -> Result<()> {
    ensure!(
        p1.into_iter().chain(p2).all(f32::is_finite),
        "Edge coordinates must be finite"
    );
    ensure!(has_direction(p1, p2), "Edge endpoints are too close in XZ");
    ensure!(
        !exceeds_extent(p1, p2),
        "Edge extent must be at most 100 on both X and Z"
    );
    Ok(())
}

fn record_eq(a: EdgeSegment, b: EdgeSegment) -> bool {
    a.tag == b.tag
        && coords(a)
            .zip(coords(b))
            .all(|(a, b)| a.to_bits() == b.to_bits())
}

fn coords(edge: EdgeSegment) -> impl Iterator<Item = f32> {
    edge.p1.into_iter().chain(edge.p2)
}

fn xz_delta(p1: Position, p2: Position) -> Vec2 {
    Vec2::new(p2[0] - p1[0], p2[2] - p1[2])
}

fn exceeds_extent(p1: Position, p2: Position) -> bool {
    let delta = xz_delta(p1, p2).abs();
    delta.x > 100.0 || delta.y > 100.0
}

fn has_direction(p1: Position, p2: Position) -> bool {
    // WallSet::build in the pinned OpenUnleashed revision.
    xz_delta(p1, p2).length_squared() > 1e-6
}
