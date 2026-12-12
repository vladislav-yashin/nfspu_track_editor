use crate::{circuit::Slice, collision_edges, crp_export::floats, document::Position};
use glam::{Vec2, Vec3};
use nfs_formats::{ais::RacingLine, edg::EdgeFile, scn::Scene};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::crp_export::PrimitiveId;

#[derive(
    Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize, rmcp::schemars::JsonSchema,
)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Forward,
    Backward,
}

#[derive(
    Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize, rmcp::schemars::JsonSchema,
)]
#[schemars(crate = "rmcp::schemars")]
#[serde(default, deny_unknown_fields)]
pub struct Barriers {
    pub(crate) left_offset: f32,
    pub(crate) right_offset: f32,
    pub(crate) left_material: Option<u8>,
    pub(crate) right_material: Option<u8>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct SectionRange {
    pub first_section: usize,
    pub end_section: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct SurfaceAssignment {
    pub first_section: usize,
    pub end_section: usize,
    pub surface_type: i64,
}

#[derive(Clone, Copy, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct PrimitiveSurfaceAssignment {
    pub article_id: usize,
    pub primitive_id: usize,
    pub surface_type: i64,
}

#[derive(Serialize)]
pub struct SurfaceEntry {
    pub section: Option<usize>,
    pub article_id: usize,
    pub article_name: String,
    pub primitive_id: usize,
    pub surface_type: u8,
    pub template_default: bool,
}

pub(crate) fn generated_sections(
    bytes: &[u8],
) -> anyhow::Result<BTreeMap<usize, (PrimitiveId, String)>> {
    use nfs_formats::crp::{Crp, tags};
    let bytes = nfs_formats::refpack::maybe_decompress(bytes)?;
    let crp = Crp::parse(&bytes)?;
    let mut sections = BTreeMap::new();
    for (article_id, article) in crp.articles(&bytes)?.iter().enumerate() {
        let geometry = crp.article_geometry(&bytes, article)?;
        let Some(base) = geometry.base else { continue };
        if !crate::circuit::is_generated_road(&geometry.name, base.tag_u32()) {
            continue;
        }
        let Some(start) = geometry
            .name
            .strip_prefix("Road ")
            .and_then(|name| name.parse::<usize>().ok())
        else {
            continue;
        };
        for (primitive_id, _) in article
            .parts
            .iter()
            .filter(|entry| entry.is_part(tags::PR))
            .enumerate()
        {
            sections.insert(
                start + primitive_id,
                ((article_id, primitive_id), geometry.name.clone()),
            );
        }
    }
    Ok(sections)
}

pub(crate) fn ranges(surfaces: &[u8]) -> Vec<SurfaceAssignment> {
    let mut start = 0;
    surfaces
        .chunk_by(|left, right| left == right)
        .filter_map(|slice| {
            let first_section = start;
            start += slice.len();
            (slice[0] != 1).then_some(SurfaceAssignment {
                first_section,
                end_section: start,
                surface_type: i64::from(slice[0]),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(default)]
pub struct Gameplay {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub surfaces: Vec<SurfaceAssignment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_position: Option<Position>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forward_line: Option<Vec<Position>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backward_line: Option<Vec<Position>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    barriers: Option<Barriers>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    left_barrier_gaps: Vec<SectionRange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    right_barrier_gaps: Vec<SectionRange>,
}

#[derive(Debug, Serialize)]
pub struct GameplayError {
    pub code: &'static str,
    pub message: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Box<Position>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_type: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub article_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primitive_id: Option<usize>,
}

impl GameplayError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self {
            code,
            message: message.into_boxed_str(),
            section: None,
            position: None,
            point_index: None,
            surface_type: None,
            article_id: None,
            primitive_id: None,
        }
    }

    pub fn position(code: &'static str, message: &str, position: Position) -> Self {
        Self {
            position: Some(Box::new(position)),
            ..Self::new(code, message)
        }
    }

    fn line(direction: Direction, index: usize, position: Option<Position>, message: &str) -> Self {
        Self {
            point_index: Some(index),
            position: position.map(Box::new),
            ..Self::new(
                "invalid_racing_line",
                format!("{direction:?} line at point {index}: {message}"),
            )
        }
    }
}

impl std::fmt::Display for GameplayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GameplayError {}

pub(crate) struct PreparedGameplay {
    pub surfaces: Vec<u8>,
    pub scenes: [Vec<u8>; 2],
    pub lines: [Vec<u8>; 2],
    pub edges: Vec<u8>,
    pub start_slice: usize,
}

pub(crate) fn merge_start_scene(scene: &[u8], trigger: &[u8]) -> anyhow::Result<Vec<u8>> {
    use nfs_formats::scn::ElementKind;
    if trigger.is_empty() {
        return Ok(scene.to_vec());
    }
    let text = std::str::from_utf8(scene)?;
    let parsed = Scene::parse(text)?;
    let mut output = trigger.to_vec();
    output.push(b'\n');
    let mut lines = text.split_inclusive('\n').enumerate().peekable();
    for (index, element) in parsed.elements.iter().enumerate() {
        let end = parsed
            .elements
            .get(index + 1)
            .map_or(usize::MAX, |element| element.line - 1);
        let is_start = element.kind == ElementKind::Trigger
            && element.params.first().and_then(|line| line.first()) == Some(&2.0);
        while lines.peek().is_some_and(|(line, _)| *line < end) {
            let (line, text) = lines.next().unwrap();
            if !is_start || line + 1 < element.line {
                output.extend_from_slice(text.as_bytes());
            }
        }
    }
    output.extend(lines.flat_map(|(_, line)| line.bytes()));
    Ok(output)
}

impl Gameplay {
    pub(crate) fn barrier_config(&self) -> Barriers {
        self.barriers.unwrap_or_default()
    }

    pub(crate) fn barrier_gaps(&self) -> (&[SectionRange], &[SectionRange]) {
        (&self.left_barrier_gaps, &self.right_barrier_gaps)
    }

    pub(crate) fn start_slice(&self, slices: &[Slice]) -> usize {
        let Some(position) = self.start_position.map(Vec3::from) else {
            return 0;
        };
        let distance = |slice: &Slice| xz(slice.center).distance_squared(xz(position));
        slices
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
            .unwrap()
            .0
    }

    pub(crate) fn prepare(&self, slices: &[Slice]) -> anyhow::Result<PreparedGameplay> {
        let mut surfaces = vec![1; slices.len()];
        apply_surfaces(&mut surfaces, &self.surfaces)?;
        let position = self
            .start_position
            .map(Vec3::from)
            .unwrap_or(slices[0].center);
        let start_slice = self.start_slice(slices);
        let has_start = self.start_position.is_some() || self.direction.is_some();
        if has_start
            && (!position.is_finite()
                || ![start_slice, (start_slice + slices.len() - 1) % slices.len()]
                    .into_iter()
                    .any(|section| surfaces[section] != 0 && contains(slices, section, position)))
        {
            return Err(GameplayError::position(
                "off_road_start",
                "Start is outside the drivable road",
                position.to_array(),
            )
            .into());
        }
        let forward = prepare_line(
            slices,
            self.forward_line.as_deref(),
            Direction::Forward,
            start_slice,
        )?;
        let backward = match &self.backward_line {
            Some(line) => prepare_line(slices, Some(line), Direction::Backward, start_slice)?,
            None => forward.clone(),
        };
        let scenes = if has_start {
            [
                start_scene(slices[start_slice], position, 1.0)?,
                start_scene(slices[start_slice], position, -1.0)?,
            ]
        } else {
            Default::default()
        };
        Ok(PreparedGameplay {
            surfaces,
            scenes,
            lines: [forward, backward],
            edges: self.prepare_barriers(slices)?,
            start_slice,
        })
    }

    fn prepare_barriers(&self, slices: &[Slice]) -> anyhow::Result<Vec<u8>> {
        let barriers = self.barriers.unwrap_or_default();
        let mut gaps = [vec![false; slices.len()], vec![false; slices.len()]];
        for (side, ranges) in [&self.right_barrier_gaps, &self.left_barrier_gaps]
            .into_iter()
            .enumerate()
        {
            for range in ranges {
                if range.first_section >= range.end_section || range.end_section > slices.len() {
                    return Err(
                        barrier_error(range.first_section, "Invalid barrier gap range").into(),
                    );
                }
                gaps[side][range.first_section..range.end_section].fill(true);
            }
        }
        let offsets = [barriers.right_offset, barriers.left_offset];
        let materials = [
            barriers.right_material.unwrap_or(0x10),
            barriers.left_material.unwrap_or(0x10),
        ];
        for (offset, material) in offsets.into_iter().zip(materials) {
            if !offset.is_finite() || offset < 0.0 {
                return Err(barrier_error(0, "Barrier offset must be finite and outward").into());
            }
            if !collision_edges::MATERIALS
                .iter()
                .any(|&(value, _)| value == material)
            {
                return Err(barrier_error(0, "Unknown wall material").into());
            }
        }
        let mut bytes = 29087u32.to_le_bytes().to_vec();
        let ribbon = if offsets.iter().any(|&offset| offset > 0.0) {
            (0..slices.len())
                .flat_map(|section| road_triangles(slices, section))
                .map(|triangle| {
                    let [a, b, c] = triangle.map(xz);
                    (triangle, a.min(b).min(c), a.max(b).max(c))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for (section, a) in slices.iter().enumerate() {
            let b = &slices[(section + 1) % slices.len()];
            let edge = |s: &Slice, side: usize| {
                let outward = (s.right_edge - s.left_edge).normalize();
                if side == 0 {
                    s.right_edge + outward * offsets[side]
                } else {
                    s.left_edge - outward * offsets[side]
                }
            };
            for side in 0..2 {
                if gaps[side][section] {
                    continue;
                }
                let (mut p, mut q) = (edge(a, side), edge(b, side));
                let delta = xz(q - p);
                if collision_edges::validate_endpoints(p.to_array(), q.to_array()).is_err()
                    || xz(a.forward).dot(delta) <= 0.0
                {
                    return Err(barrier_error(
                        section,
                        "Barrier folds over or exceeds the EDG extent",
                    )
                    .into());
                }
                if offsets[side] > 0.0 {
                    let min = xz(p).min(xz(q));
                    let max = xz(p).max(xz(q));
                    if ribbon.iter().any(|&(triangle, road_min, road_max)| {
                        !min.cmpgt(road_max).any()
                            && !road_min.cmpgt(max).any()
                            && triangle_interval(triangle, p, q, 1e-5)
                                .is_some_and(|(start, end)| end - start > 1e-5)
                    }) {
                        return Err(barrier_error(section, "Barrier passes inside the road").into());
                    }
                }
                if side == 1 {
                    std::mem::swap(&mut p, &mut q);
                }
                bytes.extend(u32::from(materials[side]).to_le_bytes());
                bytes.extend(floats(p.to_array().into_iter().chain(q.to_array())));
            }
        }
        let parsed = EdgeFile::parse(&bytes)?;
        anyhow::ensure!(
            parsed.segments.len() == (bytes.len() - 4) / 28,
            "Generated barriers did not round-trip"
        );
        Ok(bytes)
    }
}

pub(crate) fn apply_surfaces(
    surfaces: &mut [u8],
    assignments: &[SurfaceAssignment],
) -> Result<(), GameplayError> {
    for assignment in assignments {
        let SurfaceAssignment {
            first_section,
            end_section,
            surface_type,
        } = *assignment;
        if !(0..=15).contains(&surface_type)
            || first_section >= end_section
            || end_section > surfaces.len()
        {
            return Err(GameplayError {
                section: Some(first_section),
                surface_type: Some(surface_type),
                ..GameplayError::new(
                    "invalid_surface",
                    format!(
                        "Invalid surface {surface_type} for sections {first_section}..{end_section}"
                    ),
                )
            });
        }
        surfaces[first_section..end_section].fill(surface_type as u8);
    }
    Ok(())
}

fn barrier_error(section: usize, message: &str) -> GameplayError {
    GameplayError {
        section: Some(section),
        ..GameplayError::new("invalid_barrier", format!("{message} at section {section}"))
    }
}

fn start_scene(slice: Slice, position: Vec3, sign: f32) -> anyhow::Result<Vec<u8>> {
    let box_points = [
        position - slice.right * sign * slice.half_width(),
        position + slice.right * sign * slice.half_width(),
    ];
    let xyz = |point: Vec3| format!("{} {} {}", point.x, point.y, point.z);
    let text = format!(
        "TRIGGER_ELEMENT 5\n{}\n{} {} {}\n2 1 1 {} 0.25 0 200 -1 -1 -1 -1 -1 -1 0 65535 0 0\n{} {}\n0 0 0 0 0 0 0 0\n",
        xyz(position),
        xyz(slice.forward * sign),
        xyz(slice.up),
        xyz(-slice.right * sign),
        slice.half_width() * 2.0,
        xyz(box_points[0]),
        xyz(box_points[1]),
    );
    let scene = Scene::parse(&text)?;
    anyhow::ensure!(
        scene.elements.len() == 1 && scene.elements[0].params[0][0] == 2.0,
        "Start trigger did not round-trip"
    );
    Ok(text.into_bytes())
}

fn prepare_line(
    slices: &[Slice],
    line: Option<&[Position]>,
    direction: Direction,
    start_slice: usize,
) -> anyhow::Result<Vec<u8>> {
    let count = slices.len();
    let points = if let Some(line) = line {
        if line.len() != count && line.len() != count + 1 {
            let index = line.len().min(count);
            return Err(GameplayError::line(
                direction,
                index,
                line.get(index).copied(),
                "expected one point per route slice",
            )
            .into());
        }
        if line.len() == count + 1 && line.last() != line.first() {
            return Err(GameplayError::line(
                direction,
                count,
                line.last().copied(),
                "last point must close the loop at the first point",
            )
            .into());
        }
        for (index, &point) in line[..count].iter().enumerate() {
            let point = Vec3::from(point);
            let previous = (index + count - 1) % count;
            let slice = slices[index];
            let delta = point - slice.center;
            let projected = xz(delta).dot(xz(slice.forward).normalize());
            let neighbor = if projected < 0.0 {
                slices[previous]
            } else {
                slices[(index + 1) % count]
            };
            if !point.is_finite()
                || projected.abs() >= slice.center.distance(neighbor.center) * 0.5
                || (!contains(slices, index, point) && !contains(slices, previous, point))
                || xz(point).distance_squared(xz(Vec3::from(line[(index + 1) % count]))) < 1e-6
            {
                return Err(GameplayError::line(
                    direction,
                    index,
                    Some(point.to_array()),
                    "point is outside its slice corridor or duplicates the next point",
                )
                .into());
            }
        }
        for index in 0..count {
            let next = (index + 1) % count;
            let a = Vec3::from(line[index]);
            let b = Vec3::from(line[next]);
            let mut intervals = [(index + count - 1) % count, index, next]
                .into_iter()
                .flat_map(|section| road_triangles(slices, section))
                .filter_map(|triangle| triangle_interval(triangle, a, b, -1e-5))
                .collect::<Vec<_>>();
            intervals.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut covered = 0.0f32;
            for (start, end) in intervals {
                if start > covered + 1e-5 {
                    break;
                }
                covered = covered.max(end);
            }
            if covered < 1.0 - 1e-5 {
                return Err(GameplayError::line(
                    direction,
                    index,
                    Some(line[index]),
                    "segment to the next point leaves the road corridor",
                )
                .into());
            }
        }
        line[..count]
            .iter()
            .copied()
            .map(Vec3::from)
            .collect::<Vec<_>>()
    } else {
        slices.iter().map(|slice| slice.center).collect()
    };
    // Both files use the package's CRP slice IDs, even in a backwards race.
    let mut bytes = 1u32.to_le_bytes().to_vec();
    bytes.extend(floats(
        points[start_slice..]
            .iter()
            .chain(&points[..start_slice])
            .flat_map(|point| [point.x, point.z]),
    ));
    anyhow::ensure!(
        RacingLine::parse(&bytes)?.points.len() == count,
        "Generated line did not round-trip"
    );
    Ok(bytes)
}

fn xz(point: Vec3) -> Vec2 {
    Vec2::new(point.x, point.z)
}

fn weights(triangle: [Vec3; 3], p: Vec3) -> [f32; 3] {
    let [a, b, c] = triangle.map(xz);
    let p = xz(p);
    let area = (b - a).perp_dot(c - a);
    [
        (b - p).perp_dot(c - p) / area,
        (c - p).perp_dot(a - p) / area,
        (a - p).perp_dot(b - p) / area,
    ]
}

pub(crate) fn road_triangles(slices: &[Slice], section: usize) -> [[Vec3; 3]; 2] {
    let a = slices[section];
    let b = slices[(section + 1) % slices.len()];
    [
        [b.left_edge, a.left_edge, a.right_edge],
        [b.left_edge, a.right_edge, b.right_edge],
    ]
}

pub(crate) fn contains(slices: &[Slice], section: usize, p: Vec3) -> bool {
    road_triangles(slices, section).into_iter().any(|triangle| {
        let weights = weights(triangle, p);
        let height: f32 = weights
            .into_iter()
            .zip(triangle)
            .map(|(weight, vertex)| weight * vertex.y)
            .sum();
        weights.into_iter().all(|weight| weight >= -1e-5) && (height - p.y).abs() <= 0.5
    })
}

fn triangle_interval(
    triangle: [Vec3; 3],
    start: Vec3,
    end: Vec3,
    threshold: f32,
) -> Option<(f32, f32)> {
    // Each barycentric coordinate is linear along the segment.
    let mut from = 0.0f32;
    let mut to = 1.0f32;
    for (a, b) in weights(triangle, start)
        .into_iter()
        .zip(weights(triangle, end))
    {
        if a < threshold && b < threshold {
            return None;
        }
        if a < threshold {
            from = from.max((threshold - a) / (b - a));
        } else if b < threshold {
            to = to.min((threshold - a) / (b - a));
        }
    }
    (from <= to).then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit::{Circuit, line_path, tests::oval};
    use nfs_formats::ais::RacingLine;
    use serde_json::json;
    use std::fs;

    const START_SLICE: usize = 37;

    // The staged LSP files use CRP slice indices: file point `i` belongs to route
    // slice `(START_SLICE + i) % count` because the package starts at the resolved start.
    fn staged_order(points: &[Position]) -> Vec<[f32; 2]> {
        points[START_SLICE..]
            .iter()
            .chain(&points[..START_SLICE])
            .map(|point| [point[0], point[2]])
            .collect()
    }

    fn route_order(points: &[Position]) -> Vec<[f32; 2]> {
        points.iter().map(|point| [point[0], point[2]]).collect()
    }

    fn restore_route_order(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let mut restored = vec![[0.0; 2]; points.len()];
        for (index, point) in points.iter().enumerate() {
            restored[(START_SLICE + index) % points.len()] = *point;
        }
        restored
    }

    fn stage(circuit: &Circuit, prepared: &PreparedGameplay) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        for (index, backwards) in [false, true].into_iter().enumerate() {
            let path = directory.path().join(line_path(&circuit.id, backwards));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &prepared.lines[index]).unwrap();
        }
        directory
    }

    fn staged(circuit: &Circuit, directory: &std::path::Path) -> [RacingLine; 2] {
        [false, true].map(|backwards| {
            let bytes = fs::read(directory.join(line_path(&circuit.id, backwards))).unwrap();
            let line = RacingLine::parse(&bytes).unwrap();
            assert_eq!(line.header, 1);
            assert_eq!(line.points.len(), circuit.slices().unwrap().len());
            line
        })
    }

    fn circuit_with_start() -> (Circuit, Vec3) {
        let circuit = oval();
        let start = circuit.slices().unwrap()[START_SLICE].center;
        let mut json = serde_json::to_value(&circuit).unwrap();
        json["start_position"] = json!(start.to_array());
        (serde_json::from_value(json).unwrap(), start)
    }

    #[test]
    fn derived_lines_match_both_staged_files_at_nonzero_start() {
        let (circuit, start) = circuit_with_start();
        let mut json = serde_json::to_value(&circuit).unwrap();
        json["direction"] = json!("backward");
        let circuit: Circuit = serde_json::from_value(json).unwrap();
        let slices = circuit.slices().unwrap();
        let prepared = circuit.prepare_gameplay().unwrap();
        assert_eq!(prepared.start_slice, START_SLICE);
        assert_ne!(prepared.start_slice, 0);
        let directory = stage(&circuit, &prepared);
        let lines = staged(&circuit, directory.path());
        let centers: Vec<_> = slices.iter().map(|slice| slice.center.to_array()).collect();
        let expected = staged_order(&centers);
        assert_eq!(expected[0], [start.x, start.z]);
        for line in &lines {
            assert_eq!(line.points, expected);
            // Undo the start rotation for a route-order read, as the setter expects.
            assert_eq!(restore_route_order(&line.points), route_order(&centers));
        }
        assert_eq!(lines[0], lines[1]);
    }

    #[test]
    fn explicit_lines_match_both_staged_files_at_nonzero_start() {
        let circuit = oval();
        let slices = circuit.slices().unwrap();
        let start = slices[START_SLICE].center;
        let forward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center + slice.right * 0.5).to_array())
            .collect();
        let backward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center - slice.right * 0.5).to_array())
            .collect();
        let mut json = serde_json::to_value(&circuit).unwrap();
        json["start_position"] = json!(start.to_array());
        json["direction"] = json!("backward");
        json["forward_line"] = json!(forward);
        json["backward_line"] = json!(backward);
        let circuit: Circuit = serde_json::from_value(json).unwrap();
        let prepared = circuit.prepare_gameplay().unwrap();
        assert_eq!(prepared.start_slice, START_SLICE);
        assert_ne!(prepared.start_slice, 0);
        let directory = stage(&circuit, &prepared);
        let lines = staged(&circuit, directory.path());
        let forward = circuit.gameplay.forward_line.as_ref().unwrap();
        let backward = circuit.gameplay.backward_line.as_ref().unwrap();
        for (line, authored) in lines.iter().zip([forward, backward]) {
            assert_eq!(line.points, staged_order(authored));
            assert_eq!(restore_route_order(&line.points), route_order(authored));
        }
        // A backward race must not reverse the backward file.
        assert_ne!(lines[0].points, lines[1].points);
    }

    #[test]
    fn forward_only_line_derives_the_staged_backward_file() {
        let circuit = oval();
        let slices = circuit.slices().unwrap();
        let start = slices[START_SLICE].center;
        let forward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center + slice.right * 0.25).to_array())
            .collect();
        let mut json = serde_json::to_value(&circuit).unwrap();
        json["start_position"] = json!(start.to_array());
        json["forward_line"] = json!(forward);
        let circuit: Circuit = serde_json::from_value(json).unwrap();
        let prepared = circuit.prepare_gameplay().unwrap();
        assert_eq!(prepared.start_slice, START_SLICE);
        let directory = stage(&circuit, &prepared);
        let lines = staged(&circuit, directory.path());
        let forward = circuit.gameplay.forward_line.as_ref().unwrap();
        assert_eq!(lines[0].points, staged_order(forward));
        assert_eq!(lines[1].points, staged_order(forward));
    }
}
