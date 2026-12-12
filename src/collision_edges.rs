use anyhow::{Context, Result, ensure};
use glam::Vec2;
use nfs_formats::edg::{EdgeFile, EdgeSegment};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt, fs, path::Path};

use crate::document::Position;

pub(crate) const HEADER_SIZE: usize = 4;
pub(crate) const RECORD_SIZE: usize = 28;

/// Matches the MCP batch envelope's aggregate budget and keeps dense IDs
/// addressable by the editor's 16-bit edge references.
pub const MAX_RECORDS: usize = 65_535;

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

#[cfg(test)]
thread_local! {
    static EFFECTIVE_COMPUTATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_effective_computation() {
    EFFECTIVE_COMPUTATIONS.with(|count| count.set(count.get() + 1));
}

/// Number of effective serialization/reparse passes on this test thread.
#[cfg(test)]
pub(crate) fn effective_computation_count() -> usize {
    EFFECTIVE_COMPUTATIONS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_effective_computation_count() {
    EFFECTIVE_COMPUTATIONS.with(|count| count.set(0));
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

/// Whether the collision probe can load this record as a wall: every coordinate
/// is finite and the loaded XZ segment has a direction. The probe builds walls
/// from [`EdgeSegment::loaded`] endpoints, so the legacy collapse of a record
/// whose raw extent exceeds 100 decides usability. A finite record can still
/// collapse to `p2 -> p2 + 1` and lose its direction when the addition rounds
/// back to `p2` in `f32`. The probe also rejects a surviving non-finite record,
/// so a topology guard must not count one as usable.
pub fn usable(edge: EdgeSegment) -> bool {
    let (p1, p2, _) = edge.loaded();
    coords(edge).all(f32::is_finite) && has_direction(p1, p2)
}

/// Ordered EDG records. Every entry either references one original 28-byte
/// record or owns an appended record, and the entry's current value carries
/// replacement edits. IDs are dense positions and are only valid for the
/// current document revision.
#[derive(Clone)]
pub struct CollisionEdges {
    bytes: Vec<u8>,
    source: EdgeFile,
    records: Vec<EdgeRecord>,
    /// Effective serialization of `records`, refreshed once whenever a
    /// mutation is applied. Render-time dirty checks and staging reads must
    /// not walk and reparse the whole EDG.
    effective: EffectiveEdg,
}

/// Cached serialization state of the current records.
#[derive(Clone)]
enum EffectiveEdg {
    /// Serializing the records reproduces the loaded source bytes exactly.
    Unchanged,
    /// The records carry edits that serialize to these bytes.
    Changed(Vec<u8>),
    /// Serialization failed. The document stays dirty for safety and staging
    /// surfaces the captured error instead of losing it.
    Failed(String),
}

#[derive(Clone)]
struct EdgeRecord {
    /// Index of the original 28-byte record, or `None` for an appended record.
    origin: Option<usize>,
    current: EdgeSegment,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct EdgeReplacement {
    pub id: usize,
    pub endpoints: Option<[Position; 2]>,
    pub material: Option<u8>,
}

/// One ordered record to append. The material byte becomes the low byte of
/// the new tag; upper tag bytes stay zero.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct EdgeAddition {
    pub endpoints: [Position; 2],
    pub material: u8,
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

/// One reversible edge operation. Topology edits always carry the transient
/// selection before and after the edit, even when the numeric IDs are
/// unchanged, so history can replay the exact selection.
pub struct EdgeEdit {
    changes: Vec<EdgeChange>,
    added: Vec<EdgeSegment>,
    deleted: Vec<(usize, EdgeRecord)>,
    selection: Option<EdgeSelection>,
}

impl EdgeEdit {
    /// `None` means this edit does not replay the selection. Topology edits
    /// always return `Some`.
    pub fn selection(&self, forward: bool) -> Option<Option<usize>> {
        self.selection.as_ref().map(|selection| {
            if forward {
                selection.after
            } else {
                selection.before
            }
        })
    }
}

struct EdgeSelection {
    before: Option<usize>,
    after: Option<usize>,
}

/// A validated edge edit and the IDs affected in the snapshot it was prepared
/// against. Nothing has been mutated yet.
pub struct EdgeMutation {
    pub(crate) edit: EdgeEdit,
    pub affected: Vec<usize>,
    pub changed: bool,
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
        let records = source
            .segments
            .iter()
            .enumerate()
            .map(|(index, edge)| EdgeRecord {
                origin: Some(index),
                current: *edge,
            })
            .collect();
        Ok(Self {
            bytes,
            source,
            records,
            // The source bytes already are the effective serialization when
            // nothing has been edited.
            effective: EffectiveEdg::Unchanged,
        })
    }

    pub fn get(&self, id: usize) -> Option<EdgeSegment> {
        self.records.get(id).map(|record| record.current)
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, EdgeSegment)> + '_ {
        self.records
            .iter()
            .enumerate()
            .map(|(id, record)| (id, record.current))
    }

    pub fn changed(&self) -> bool {
        // Effective bytes, not record provenance: a delete followed by an
        // append can reproduce the source file exactly. A serialization
        // failure is a change for safety. Both answers are cached at the last
        // mutation boundary, so an edge-list render never serializes the EDG.
        !matches!(&self.effective, EffectiveEdg::Unchanged)
    }

    /// Standalone replacement is bounded only by distinct existing IDs; the
    /// MCP batch envelope enforces its own aggregate budget.
    pub fn prepare_replacements(&self, replacements: &[EdgeReplacement]) -> Result<EdgeMutation> {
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
        let affected = changes.iter().map(|change| change.id).collect();
        let changed = !changes.is_empty();
        Ok(EdgeMutation {
            edit: EdgeEdit {
                changes,
                added: Vec::new(),
                deleted: Vec::new(),
                selection: None,
            },
            affected,
            changed,
        })
    }

    /// Validates every addition before any record is appended. New records
    /// receive the next dense IDs for this revision, and the returned edit
    /// records the current edge selection for history replay.
    pub fn prepare_additions(
        &self,
        additions: &[EdgeAddition],
        selection: Option<usize>,
    ) -> Result<EdgeMutation> {
        ensure!(
            !additions.is_empty(),
            EdgeEditError {
                edge_id: 0,
                message: "At least one edge is required".into(),
            }
        );
        ensure!(
            additions.len() <= MAX_RECORDS,
            EdgeEditError {
                edge_id: 0,
                message: format!("At most {MAX_RECORDS} edges are accepted"),
            }
        );
        ensure!(
            self.records.len().saturating_add(additions.len()) <= MAX_RECORDS,
            EdgeEditError {
                edge_id: 0,
                message: format!("An EDG cannot exceed {MAX_RECORDS} records"),
            }
        );
        let base = self.records.len();
        let mut records = Vec::with_capacity(additions.len());
        for (offset, addition) in additions.iter().enumerate() {
            let id = base + offset;
            validate_endpoints(addition.endpoints[0], addition.endpoints[1]).map_err(|error| {
                EdgeEditError {
                    edge_id: id,
                    message: error.to_string(),
                }
            })?;
            ensure!(
                MATERIALS
                    .iter()
                    .any(|&(value, _)| value == addition.material),
                EdgeEditError {
                    edge_id: id,
                    message: "Unknown wall material".into(),
                }
            );
            // New records use only the material dword; upper bytes stay zero.
            records.push(EdgeSegment {
                tag: u32::from(addition.material),
                p1: addition.endpoints[0],
                p2: addition.endpoints[1],
            });
        }
        let affected = (base..base + records.len()).collect();
        Ok(EdgeMutation {
            edit: EdgeEdit {
                changes: Vec::new(),
                added: records,
                deleted: Vec::new(),
                selection: Some(EdgeSelection {
                    before: selection,
                    after: selection,
                }),
            },
            affected,
            changed: true,
        })
    }

    /// Validates every ID before any record is removed, including duplicate
    /// and stale IDs and the last usable wall rule. The returned edit records
    /// the current edge selection and its compaction-aware replacement.
    pub fn prepare_deletions(
        &self,
        ids: &[usize],
        selection: Option<usize>,
    ) -> Result<EdgeMutation> {
        ensure!(
            !ids.is_empty(),
            EdgeEditError {
                edge_id: 0,
                message: "At least one edge ID is required".into(),
            }
        );
        ensure!(
            ids.len() <= MAX_RECORDS,
            EdgeEditError {
                edge_id: 0,
                message: format!("At most {MAX_RECORDS} edge IDs are accepted"),
            }
        );
        let mut removed_ids = BTreeSet::new();
        for &id in ids {
            ensure!(
                removed_ids.insert(id),
                EdgeEditError {
                    edge_id: id,
                    message: "Duplicate deletion ID".into(),
                }
            );
            ensure!(
                id < self.records.len(),
                EdgeEditError {
                    edge_id: id,
                    message: "Edge does not exist".into(),
                }
            );
        }
        ensure!(
            self.records
                .iter()
                .enumerate()
                .any(|(id, record)| !removed_ids.contains(&id) && usable(record.current)),
            EdgeEditError {
                edge_id: ids[0],
                message: "Deleting these records would remove the last usable collision edge"
                    .into(),
            }
        );
        let selection_after = match selection {
            Some(id) if id >= self.records.len() || removed_ids.contains(&id) => None,
            Some(id) => Some(id - removed_ids.range(..id).count()),
            None => None,
        };
        let removed = removed_ids
            .iter()
            .map(|&id| (id, self.records[id].clone()))
            .collect();
        Ok(EdgeMutation {
            edit: EdgeEdit {
                changes: Vec::new(),
                added: Vec::new(),
                deleted: removed,
                selection: Some(EdgeSelection {
                    before: selection,
                    after: selection_after,
                }),
            },
            affected: ids.to_vec(),
            changed: true,
        })
    }

    pub fn apply(&mut self, edit: &EdgeEdit, forward: bool) {
        for change in &edit.changes {
            self.set(
                change.id,
                if forward { change.after } else { change.before },
            );
        }
        if !edit.added.is_empty() {
            if forward {
                self.records
                    .extend(edit.added.iter().map(|edge| EdgeRecord {
                        origin: None,
                        current: *edge,
                    }));
            } else {
                self.records.truncate(self.records.len() - edit.added.len());
            }
        }
        if !edit.deleted.is_empty() {
            if forward {
                for (index, _) in edit.deleted.iter().rev() {
                    self.records.remove(*index);
                }
            } else {
                for (index, record) in &edit.deleted {
                    self.records.insert(*index, record.clone());
                }
            }
        }
        self.recompute_effective();
    }

    fn set(&mut self, id: usize, edge: EdgeSegment) {
        self.records[id].current = edge;
    }

    /// Refresh the cached effective bytes once at a mutation boundary. Undo
    /// and redo pass through [`Self::apply`], so their snapshots keep the same
    /// guarantee.
    fn recompute_effective(&mut self) {
        #[cfg(test)]
        record_effective_computation();
        self.effective = match serialized_edg(&self.bytes, &self.source, &self.records) {
            Ok(bytes) if bytes == self.bytes => EffectiveEdg::Unchanged,
            Ok(bytes) => EffectiveEdg::Changed(bytes),
            Err(error) => EffectiveEdg::Failed(format!("{error:#}")),
        };
    }

    pub fn serialize(&self) -> Result<Vec<u8>> {
        match &self.effective {
            EffectiveEdg::Unchanged => Ok(self.bytes.clone()),
            EffectiveEdg::Changed(bytes) => Ok(bytes.clone()),
            EffectiveEdg::Failed(message) => Err(anyhow::anyhow!("{message}")),
        }
    }
}

fn serialized_edg(
    source_bytes: &[u8],
    source_file: &EdgeFile,
    records: &[EdgeRecord],
) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(HEADER_SIZE + records.len() * RECORD_SIZE);
    bytes.extend_from_slice(&source_bytes[..HEADER_SIZE]);
    for record in records {
        match record.origin {
            Some(index) => {
                let start = HEADER_SIZE + index * RECORD_SIZE;
                let raw = &source_bytes[start..start + RECORD_SIZE];
                let source = source_file.segments[index];
                if record_eq(record.current, source) {
                    bytes.extend_from_slice(raw);
                } else {
                    // Patch only explicit field edits so every other source
                    // byte survives unchanged.
                    let mut patched = [0u8; RECORD_SIZE];
                    patched.copy_from_slice(raw);
                    if record.current.tag != source.tag {
                        patched[..4].copy_from_slice(&record.current.tag.to_le_bytes());
                    }
                    for (axis, (new, old)) in coords(record.current).zip(coords(source)).enumerate()
                    {
                        if new.to_bits() != old.to_bits() {
                            let offset = 4 + axis * 4;
                            patched[offset..offset + 4].copy_from_slice(&new.to_le_bytes());
                        }
                    }
                    bytes.extend_from_slice(&patched);
                }
            }
            None => {
                bytes.extend_from_slice(&record.current.tag.to_le_bytes());
                for value in coords(record.current) {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    let parsed = EdgeFile::parse(&bytes).context("Cannot reparse staged EDG")?;
    ensure!(
        parsed.header == source_file.header
            && parsed.segments.len() == records.len()
            && parsed
                .segments
                .into_iter()
                .zip(records)
                .all(|(parsed, record)| record_eq(parsed, record.current)),
        "EDG records did not round-trip"
    );
    Ok(bytes)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(records: &[(u32, [f32; 3], [f32; 3])]) -> Vec<u8> {
        let mut bytes = 29087u32.to_le_bytes().to_vec();
        for &(tag, p1, p2) in records {
            bytes.extend(tag.to_le_bytes());
            for value in p1.into_iter().chain(p2) {
                bytes.extend(value.to_le_bytes());
            }
        }
        bytes
    }

    fn additions() -> Vec<EdgeAddition> {
        vec![
            EdgeAddition {
                endpoints: [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]],
                material: 0x20,
            },
            EdgeAddition {
                endpoints: [[12.0, 0.0, 0.0], [13.0, 0.0, 0.0]],
                material: 0x30,
            },
        ]
    }

    fn snapshot(edges: &CollisionEdges) -> Vec<(usize, EdgeSegment)> {
        edges.iter().collect()
    }

    fn raw_record(tag: u32, p1: [f32; 3], p2: [f32; 3]) -> [u8; RECORD_SIZE] {
        let mut record = [0u8; RECORD_SIZE];
        record[..4].copy_from_slice(&tag.to_le_bytes());
        for (axis, value) in [p1, p2].into_iter().flatten().enumerate() {
            let offset = 4 + axis * 4;
            record[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        record
    }

    fn raw_fixture(header: u32, records: &[[u8; RECORD_SIZE]]) -> Vec<u8> {
        let mut bytes = header.to_le_bytes().to_vec();
        for record in records {
            bytes.extend_from_slice(record);
        }
        bytes
    }

    fn record_at(bytes: &[u8], index: usize) -> &[u8] {
        let start = HEADER_SIZE + index * RECORD_SIZE;
        &bytes[start..start + RECORD_SIZE]
    }

    fn assert_reparses_to(edges: &CollisionEdges, bytes: &[u8]) {
        let parsed = EdgeFile::parse(bytes).unwrap();
        assert_eq!(
            parsed.header,
            u32::from_le_bytes(bytes[..HEADER_SIZE].try_into().unwrap())
        );
        assert_eq!(parsed.segments.len(), edges.len());
        assert!(
            parsed
                .segments
                .into_iter()
                .zip(edges.iter())
                .all(|(parsed, (_, current))| record_eq(parsed, current))
        );
    }

    #[test]
    fn ordered_records_support_add_replace_delete_and_remapped_selection() {
        let base = fixture(&[
            (0x4000_0010, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x4000_0010, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
            (0x4000_0010, [4.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
            (0x4000_0010, [6.0, 0.0, 0.0], [7.0, 0.0, 0.0]),
        ]);
        let mut edges = CollisionEdges::parse(base).unwrap();

        let add = edges.prepare_additions(&additions(), Some(3)).unwrap();
        assert_eq!(add.affected, [4, 5]);
        assert!(add.changed);
        assert_eq!(add.edit.selection(true), Some(Some(3)));
        assert_eq!(add.edit.selection(false), Some(Some(3)));
        edges.apply(&add.edit, true);
        assert_eq!(edges.len(), 6);
        assert_eq!(edges.get(4).unwrap().tag, 0x20);
        assert_eq!(edges.get(5).unwrap().tag, 0x30);
        assert_eq!(edges.get(4).unwrap().p1, [10.0, 0.0, 0.0]);

        let replace = edges
            .prepare_replacements(&[EdgeReplacement {
                id: 4,
                endpoints: None,
                material: Some(0x40),
            }])
            .unwrap();
        assert_eq!(replace.affected, [4]);
        assert!(replace.changed);
        assert_eq!(replace.edit.selection(true), None);
        edges.apply(&replace.edit, true);
        assert_eq!(edges.get(4).unwrap().tag, 0x40);

        let delete = edges.prepare_deletions(&[0, 2], Some(3)).unwrap();
        assert_eq!(delete.affected, [0, 2]);
        assert!(delete.changed);
        assert_eq!(delete.edit.selection(true), Some(Some(1)));
        edges.apply(&delete.edit, true);
        let compacted = snapshot(&edges);
        assert_eq!(
            compacted.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(compacted[0].1.p1, [2.0, 0.0, 0.0]);
        assert_eq!(compacted[1].1.p1, [6.0, 0.0, 0.0]);
        // The replaced appended record keeps its value and moves to the new ID.
        assert_eq!(compacted[2].1.tag, 0x40);
        assert_eq!(compacted[2].1.p1, [10.0, 0.0, 0.0]);

        edges.apply(&delete.edit, false);
        assert_eq!(snapshot(&edges).len(), 6);
        assert_eq!(delete.edit.selection(false), Some(Some(3)));
        edges.apply(&replace.edit, false);
        assert_eq!(edges.get(4).unwrap().tag, 0x20);
        edges.apply(&add.edit, false);
        assert_eq!(snapshot(&edges).len(), 4);
        assert!(!edges.changed());
    }

    #[test]
    fn deleting_the_selected_edge_clears_and_restores_it() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
            (0x30, [4.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
        ]);
        let mut edges = CollisionEdges::parse(base).unwrap();
        let delete = edges.prepare_deletions(&[1], Some(1)).unwrap();
        assert_eq!(delete.edit.selection(true), Some(None));
        edges.apply(&delete.edit, true);
        assert_eq!(edges.len(), 2);
        edges.apply(&delete.edit, false);
        assert_eq!(delete.edit.selection(false), Some(Some(1)));
        assert_eq!(edges.len(), 3);
        assert_eq!(edges.get(1).unwrap().tag, 0x20);
    }

    #[test]
    fn invalid_topology_batches_leave_records_unchanged() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
            (0x30, [4.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
        ]);
        let edges = CollisionEdges::parse(base).unwrap();
        let before = snapshot(&edges);

        let mut invalid = additions();
        invalid[1].endpoints[1] = invalid[1].endpoints[0];
        assert!(edges.prepare_additions(&invalid, None).is_err());
        let mut invalid = additions();
        invalid[1].material = 0x70;
        assert!(edges.prepare_additions(&invalid, None).is_err());
        let mut invalid = additions();
        invalid[0].endpoints[0][1] = f32::INFINITY;
        assert!(edges.prepare_additions(&invalid, None).is_err());
        let mut invalid = additions();
        invalid[1].endpoints[1][0] = 200.0;
        assert!(edges.prepare_additions(&invalid, None).is_err());
        assert_eq!(snapshot(&edges), before);

        assert!(edges.prepare_deletions(&[], Some(0)).is_err());
        assert!(edges.prepare_deletions(&[0, 99], Some(0)).is_err());
        assert!(edges.prepare_deletions(&[0, 0], Some(0)).is_err());
        assert_eq!(snapshot(&edges), before);

        // Only two records are usable; deleting both would leave none.
        assert!(edges.prepare_deletions(&[0, 1], Some(0)).is_err());
        // The filtered record can be deleted while a usable record remains.
        assert!(edges.prepare_deletions(&[2], Some(2)).is_ok());
        assert_eq!(snapshot(&edges), before);
    }

    #[test]
    fn empty_edge_batches_and_missing_replacements_are_rejected() {
        let base = fixture(&[(0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0])]);
        let edges = CollisionEdges::parse(base).unwrap();
        assert!(edges.prepare_additions(&[], None).is_err());
        assert!(edges.prepare_deletions(&[], None).is_err());
        assert!(
            edges
                .prepare_replacements(&[EdgeReplacement {
                    id: 1,
                    endpoints: None,
                    material: Some(0x20),
                }])
                .is_err()
        );
    }

    #[test]
    fn only_usable_records_keep_an_edg_deletable() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
        ]);
        let edges = CollisionEdges::parse(base).unwrap();
        assert!(edges.prepare_deletions(&[0], None).is_err());
        assert!(edges.prepare_deletions(&[1], None).is_ok());
        assert!(edges.prepare_deletions(&[0, 1], None).is_err());
    }

    #[test]
    fn non_finite_legacy_records_do_not_keep_an_edg_deletable() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, f32::NAN, 0.0], [3.0, f32::NAN, 0.0]),
            (0x30, [f32::INFINITY, 0.0, 0.0], [4.0, 0.0, 0.0]),
        ]);
        let edges = CollisionEdges::parse(base).unwrap();
        let finite = edges.get(0).unwrap();
        assert!(usable(finite));
        assert!(!usable(edges.get(1).unwrap()));
        assert!(!usable(edges.get(2).unwrap()));
        assert!(!usable(EdgeSegment {
            tag: 0x10,
            p1: [0.0, 0.0, 0.0],
            p2: [0.0, 1.0, 0.0],
        }));

        let before = edges.serialize().unwrap();
        assert!(edges.prepare_deletions(&[0], None).is_err());
        assert_eq!(edges.serialize().unwrap(), before);
        assert!(edges.prepare_deletions(&[1, 2], None).is_ok());
    }

    #[test]
    fn loaded_endpoints_decide_delete_usability() {
        let base = fixture(&[
            // The only wall the probe actually loads.
            (0x10, [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
            // Finite, but legacy collapse rewrites the record as p2 -> p2 + 1,
            // and 16777216 + 1 rounds back to 16777216 in f32.
            (0x20, [0.0, 0.0, 0.0], [16_777_216.0, 0.0, 0.0]),
            (0x30, [2.0, 0.0, 0.0], [2.0, 0.0, 0.0]),
            (0x40, [3.0, f32::NAN, 0.0], [4.0, f32::NAN, 0.0]),
            (0x50, [f32::INFINITY, 0.0, 0.0], [4.0, 0.0, 0.0]),
        ]);
        let edges = CollisionEdges::parse(base).unwrap();
        let magnitude = edges.get(1).unwrap();
        assert_eq!(
            magnitude.loaded(),
            ([16_777_216.0, 0.0, 0.0], [16_777_216.0, 0.0, 0.0], 0x20)
        );
        let effective = EffectiveEdge::new(magnitude);
        assert!(effective.collapsed);
        assert!(effective.filtered);
        assert!(!usable(magnitude));

        assert!(usable(edges.get(0).unwrap()));
        for id in 1..5 {
            assert!(!usable(edges.get(id).unwrap()), "record {id} is not a wall");
        }

        // Deleting the only really probe-usable wall fails without touching the
        // effective bytes, even though the magnitude record looks directional
        // in raw XZ.
        let before = edges.serialize().unwrap();
        let error = edges.prepare_deletions(&[0], None).err().unwrap();
        assert!(
            error.to_string().contains("last usable collision edge"),
            "{error}"
        );
        assert_eq!(edges.serialize().unwrap(), before);
        assert!(edges.prepare_deletions(&[1, 2, 3, 4], None).is_ok());
    }

    #[test]
    fn changed_compares_effective_bytes_instead_of_record_provenance() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
        ]);
        let mut edges = CollisionEdges::parse(base.clone()).unwrap();
        assert!(!edges.changed());

        let edge = edges.get(1).unwrap();
        let delete = edges.prepare_deletions(&[1], None).unwrap();
        edges.apply(&delete.edit, true);
        assert!(edges.changed());
        let add = edges
            .prepare_additions(
                &[EdgeAddition {
                    endpoints: [edge.p1, edge.p2],
                    material: edge.tag as u8,
                }],
                None,
            )
            .unwrap();
        edges.apply(&add.edit, true);
        assert_eq!(edges.serialize().unwrap(), base);
        assert!(
            !edges.changed(),
            "a re-appended record that reproduces the source bytes is not dirty"
        );

        let replace = edges
            .prepare_replacements(&[EdgeReplacement {
                id: 1,
                endpoints: None,
                material: Some(0x40),
            }])
            .unwrap();
        edges.apply(&replace.edit, true);
        assert!(edges.changed());
        edges.apply(&replace.edit, false);
        assert!(!edges.changed());

        let delete = edges.prepare_deletions(&[1], None).unwrap();
        edges.apply(&delete.edit, true);
        assert!(edges.changed());
        edges.apply(&delete.edit, false);
        let add = edges
            .prepare_additions(
                &[EdgeAddition {
                    endpoints: [[5.0, 0.0, 0.0], [6.0, 0.0, 0.0]],
                    material: 0x30,
                }],
                None,
            )
            .unwrap();
        edges.apply(&add.edit, true);
        assert!(edges.changed());
    }

    #[test]
    fn changed_fails_safe_when_the_edg_cannot_be_serialized() {
        let mut edges =
            CollisionEdges::parse(fixture(&[(0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0])])).unwrap();
        edges.source.header = 0;
        edges.recompute_effective();
        assert!(edges.changed());
        assert!(edges.serialize().is_err());
        // The failure is cached: repeat reads stay cheap and keep the
        // document dirty instead of pretending the bytes round-trip.
        assert!(edges.changed());
        assert!(edges.serialize().is_err());
    }

    #[test]
    fn effective_bytes_are_cached_at_mutation_boundaries() {
        reset_effective_computation_count();
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
        ]);
        let mut edges = CollisionEdges::parse(base.clone()).unwrap();
        assert_eq!(effective_computation_count(), 0, "parse reuses its bytes");
        assert!(!edges.changed());
        assert_eq!(edges.serialize().unwrap(), base);
        assert_eq!(
            effective_computation_count(),
            0,
            "changed and serialize must not reserialize or reparse"
        );

        let delete = edges.prepare_deletions(&[1], None).unwrap();
        edges.apply(&delete.edit, true);
        assert_eq!(
            effective_computation_count(),
            1,
            "one mutation boundary computes the effective bytes once"
        );
        for _ in 0..4 {
            assert!(edges.changed());
            assert_eq!(edges.serialize().unwrap().len(), base.len() - RECORD_SIZE);
        }
        assert_eq!(
            effective_computation_count(),
            1,
            "render-time reads reuse the cached effective bytes"
        );
    }

    #[test]
    fn standalone_replacements_are_not_limited_to_the_batch_budget() {
        // One replacement per source record, above the aggregate batch budget.
        // Standalone replacement historically accepted any number of unique,
        // existing IDs, and only the MCP batch envelope enforces its own cap.
        let count = MAX_RECORDS + 1;
        let mut bytes = 29087u32.to_le_bytes().to_vec();
        for index in 0..count {
            bytes.extend(0x10u32.to_le_bytes());
            let x = index as f32;
            for value in [x, 0.0, 0.0, x + 1.0, 0.0, 0.0] {
                bytes.extend(value.to_le_bytes());
            }
        }
        let edges = CollisionEdges::parse(bytes).unwrap();
        let replacements: Vec<_> = (0..count)
            .map(|id| EdgeReplacement {
                id,
                endpoints: None,
                material: Some(0x20),
            })
            .collect();
        let mutation = edges.prepare_replacements(&replacements).unwrap();
        assert!(mutation.changed);
        assert_eq!(mutation.affected.len(), count);
    }

    #[test]
    fn topology_edits_always_record_their_selection() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
            (0x30, [4.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
        ]);
        let edges = CollisionEdges::parse(base).unwrap();

        let add = edges.prepare_additions(&additions(), Some(1)).unwrap();
        assert_eq!(add.edit.selection(true), Some(Some(1)));
        assert_eq!(add.edit.selection(false), Some(Some(1)));

        let delete = edges.prepare_deletions(&[2], Some(1)).unwrap();
        assert_eq!(delete.edit.selection(true), Some(Some(1)));
        assert_eq!(delete.edit.selection(false), Some(Some(1)));
        let delete = edges.prepare_deletions(&[0], Some(1)).unwrap();
        assert_eq!(delete.edit.selection(true), Some(Some(0)));
        assert_eq!(delete.edit.selection(false), Some(Some(1)));
    }

    #[test]
    fn synthetic_legacy_header_and_tags_survive_mixed_edits_and_history() {
        reset_effective_computation_count();
        let header = 0xfeed_face;
        let originals = [
            raw_record(0x4000_0010, [-0.0, 0.0, -0.0], [1.0, 0.0, 0.0]),
            raw_record(0x1234_0020, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
            raw_record(0x8000_0030, [4.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
            raw_record(0x7fff_0040, [6.0, 0.0, 0.0], [7.0, 0.0, 0.0]),
            raw_record(0x0000_0060, [8.0, 0.0, 0.0], [9.0, 0.0, 0.0]),
            raw_record(
                0xdead_0050,
                [10.0, f32::from_bits(0x7fc0_1234), 0.0],
                [11.0, f32::from_bits(0x7fc0_1234), 0.0],
            ),
        ];
        let original = raw_fixture(header, &originals);
        let mut edges = CollisionEdges::parse(original.clone()).unwrap();
        assert_eq!(edges.serialize().unwrap(), original);
        assert!(!edges.changed());
        assert_eq!(effective_computation_count(), 0, "parse reuses its bytes");

        let replacement_one = raw_record(0x1234_0040, [20.0, 0.0, 0.0], [21.0, 0.0, 0.0]);
        let replacement_three = raw_record(0x7fff_0050, [6.0, 0.0, 0.0], [7.0, 0.0, 0.0]);
        let replace = edges
            .prepare_replacements(&[
                EdgeReplacement {
                    id: 1,
                    endpoints: Some([[20.0, 0.0, 0.0], [21.0, 0.0, 0.0]]),
                    material: Some(0x40),
                },
                EdgeReplacement {
                    id: 3,
                    endpoints: None,
                    material: Some(0x50),
                },
            ])
            .unwrap();
        edges.apply(&replace.edit, true);
        let after_replace = vec![
            originals[0],
            replacement_one,
            originals[2],
            replacement_three,
            originals[4],
            originals[5],
        ];
        let replaced = raw_fixture(header, &after_replace);
        assert_eq!(edges.serialize().unwrap(), replaced);
        assert_reparses_to(&edges, &replaced);
        // A material edit changes only the low byte of the tag dword.
        assert_eq!(record_at(&replaced, 3)[0], 0x50);
        assert_eq!(&record_at(&replaced, 3)[1..], &originals[3][1..]);
        // A coordinate edit keeps the legacy tag upper bytes.
        assert_eq!(&record_at(&replaced, 1)[1..4], &originals[1][1..4]);
        assert_eq!(effective_computation_count(), 1);
        for _ in 0..3 {
            assert!(edges.changed());
            assert_eq!(edges.serialize().unwrap(), replaced);
        }
        assert_eq!(
            effective_computation_count(),
            1,
            "render-time reads reuse the cached edited bytes"
        );

        let add = edges.prepare_additions(&additions(), None).unwrap();
        edges.apply(&add.edit, true);
        let added = [
            raw_record(0x20, [10.0, 0.0, 0.0], [11.0, 0.0, 0.0]),
            raw_record(0x30, [12.0, 0.0, 0.0], [13.0, 0.0, 0.0]),
        ];
        let mut after_add = after_replace.clone();
        after_add.extend_from_slice(&added);
        let appended = raw_fixture(header, &after_add);
        assert_eq!(edges.serialize().unwrap(), appended);
        assert_reparses_to(&edges, &appended);
        for (index, record) in added.iter().enumerate() {
            assert_eq!(record_at(&appended, 6 + index), record.as_slice());
            assert!(
                record_at(&appended, 6 + index)[1..4]
                    .iter()
                    .all(|&byte| byte == 0),
                "new material tags keep zero high bytes"
            );
        }
        assert_eq!(effective_computation_count(), 2);

        let delete = edges.prepare_deletions(&[0, 2, 4], None).unwrap();
        edges.apply(&delete.edit, true);
        let survivors = vec![
            after_add[1],
            after_add[3],
            after_add[5],
            after_add[6],
            after_add[7],
        ];
        let deleted = raw_fixture(header, &survivors);
        assert_eq!(edges.serialize().unwrap(), deleted);
        assert_reparses_to(&edges, &deleted);
        assert_eq!(&deleted[..HEADER_SIZE], &original[..HEADER_SIZE]);
        // Untouched survivors keep every source byte, including legacy tag
        // upper bytes, signed zero and the NaN payload.
        assert_eq!(record_at(&deleted, 2), originals[5].as_slice());
        assert_eq!(record_at(&deleted, 0), after_add[1].as_slice());
        assert_eq!(record_at(&deleted, 1), after_add[3].as_slice());
        assert_eq!(effective_computation_count(), 3);

        edges.apply(&delete.edit, false);
        assert_eq!(edges.serialize().unwrap(), appended);
        assert_eq!(effective_computation_count(), 4);
        edges.apply(&add.edit, false);
        assert_eq!(edges.serialize().unwrap(), replaced);
        assert_eq!(effective_computation_count(), 5);
        edges.apply(&replace.edit, false);
        assert_eq!(edges.serialize().unwrap(), original);
        assert!(!edges.changed());
        assert_eq!(effective_computation_count(), 6);

        edges.apply(&replace.edit, true);
        assert_eq!(edges.serialize().unwrap(), replaced);
        edges.apply(&add.edit, true);
        assert_eq!(edges.serialize().unwrap(), appended);
        edges.apply(&delete.edit, true);
        assert_eq!(edges.serialize().unwrap(), deleted);
        assert!(edges.changed());
        assert_eq!(effective_computation_count(), 9);
    }

    #[test]
    fn deleting_nonadjacent_legacy_records_preserves_survivor_bytes() {
        let header = 0x0bad_c0de;
        let originals = [
            raw_record(0x4000_0010, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            raw_record(0x1234_0020, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
            raw_record(0x8000_0030, [4.0, 0.0, 0.0], [5.0, 0.0, 0.0]),
            raw_record(0x7fff_0040, [6.0, 0.0, 0.0], [7.0, 0.0, 0.0]),
            raw_record(0xdead_0050, [8.0, 0.0, 0.0], [9.0, 0.0, 0.0]),
        ];
        let original = raw_fixture(header, &originals);
        let mut edges = CollisionEdges::parse(original.clone()).unwrap();
        let delete = edges.prepare_deletions(&[1, 3], None).unwrap();
        edges.apply(&delete.edit, true);
        let expected = raw_fixture(header, &[originals[0], originals[2], originals[4]]);
        assert_eq!(edges.serialize().unwrap(), expected);
        assert_eq!(&expected[..HEADER_SIZE], &original[..HEADER_SIZE]);
        for (id, source) in [(0, 0), (1, 2), (2, 4)] {
            assert_eq!(record_at(&expected, id), originals[source].as_slice());
        }
        assert_reparses_to(&edges, &expected);
        edges.apply(&delete.edit, false);
        assert_eq!(edges.serialize().unwrap(), original);
        assert!(!edges.changed());
        edges.apply(&delete.edit, true);
        assert_eq!(edges.serialize().unwrap(), expected);
        assert!(edges.changed());
    }

    #[test]
    fn failed_effective_bytes_stay_dirty_through_forward_and_backward_replay() {
        let base = fixture(&[
            (0x10, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            (0x20, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]),
        ]);
        let mut edges = CollisionEdges::parse(base).unwrap();
        // Simulate an opaque header the serializer cannot reproduce: the
        // cached failure must survive every replay boundary.
        edges.source.header = 0;
        edges.recompute_effective();
        assert!(matches!(&edges.effective, EffectiveEdg::Failed(_)));
        assert!(edges.changed());
        assert!(edges.serialize().is_err());

        let replace = edges
            .prepare_replacements(&[EdgeReplacement {
                id: 0,
                endpoints: None,
                material: Some(0x40),
            }])
            .unwrap();
        for forward in [true, false, true, false] {
            edges.apply(&replace.edit, forward);
            assert!(matches!(&edges.effective, EffectiveEdg::Failed(_)));
            assert!(edges.changed());
            assert!(edges.serialize().is_err());
        }

        let add = edges.prepare_additions(&additions(), None).unwrap();
        for forward in [true, false] {
            edges.apply(&add.edit, forward);
            assert!(matches!(&edges.effective, EffectiveEdg::Failed(_)));
            assert!(edges.changed());
            assert!(edges.serialize().is_err());
        }
    }

    #[test]
    fn reparse_guard_rejects_output_that_loses_the_source_header() {
        let bytes = raw_fixture(
            0x1234_5678,
            &[raw_record(0x4000_0010, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0])],
        );
        let parsed = EdgeFile::parse(&bytes).unwrap();
        let records = [EdgeRecord {
            origin: Some(0),
            current: parsed.segments[0],
        }];
        let mut source = parsed;
        source.header = source.header.wrapping_add(1);
        let error = serialized_edg(&bytes, &source, &records).err().unwrap();
        assert!(error.to_string().contains("did not round-trip"), "{error}");
    }
}
