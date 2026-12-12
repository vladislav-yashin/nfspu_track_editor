use crate::{
    circuit::{Circuit, Slice},
    collision_edges,
    crp_export::floats,
    document::Position,
};
use glam::{Vec2, Vec3};
use nfs_formats::{ais::RacingLine, edg::EdgeFile, scn::Scene};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;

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

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RacingLineSource {
    Authored,
    Generated,
    Native,
}

pub(crate) struct GeneratedRacingLine {
    pub points: Vec<Position>,
    pub source: RacingLineSource,
    pub start_slice: usize,
    pub crp_indices: Vec<usize>,
}

pub(crate) enum EffectiveRacingLine {
    Generated(GeneratedRacingLine),
    Native(NativeRacingLine),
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
    pub(crate) barriers: Option<Barriers>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) left_barrier_gaps: Vec<SectionRange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) right_barrier_gaps: Vec<SectionRange>,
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
    // Keep the less common IDs out of line so the typed error stays compact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primitive_id: Option<Box<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<Box<usize>>,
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
            edge_id: None,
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
    parse_racing_line(&bytes, direction, Some(count))?;
    Ok(bytes)
}

// A native `.lsp` is a `u32` tag followed by length-delimited XZ pairs; it has no
// authored point-count field. Only generated lines carry the editor's route limit,
// so native reads derive their exact count from the regular file's metadata.
const LINE_HEADER_LEN: usize = 4;
const LINE_POINT_LEN: usize = 8;

fn line_malformed(direction: Direction, detail: impl std::fmt::Display) -> anyhow::Error {
    GameplayError::new(
        "line_malformed",
        format!("Cannot parse the {direction:?} racing line: {detail}"),
    )
    .into()
}

/// Checks the shape and point count implied by a byte length before any body allocation.
fn line_length_count(length: usize, direction: Direction) -> anyhow::Result<usize> {
    let Some(body_len) = length.checked_sub(LINE_HEADER_LEN) else {
        return Err(line_malformed(
            direction,
            format!(".lsp header: file truncated at offset 0x0 (needed {LINE_HEADER_LEN} bytes)"),
        ));
    };
    let remainder = body_len % LINE_POINT_LEN;
    if remainder != 0 {
        return Err(line_malformed(
            direction,
            format!(
                ".lsp points: declared size {LINE_POINT_LEN} does not match actual {remainder}"
            ),
        ));
    }
    Ok(body_len / LINE_POINT_LEN)
}

fn check_line_header(header: u32, direction: Direction) -> anyhow::Result<()> {
    if header != 1 {
        return Err(GameplayError::new(
            "line_header",
            format!("The {direction:?} racing line has header {header}; expected 1"),
        )
        .into());
    }
    Ok(())
}

fn check_line_count(
    count: usize,
    direction: Direction,
    expected_count: Option<usize>,
) -> anyhow::Result<()> {
    if let Some(expected) = expected_count
        && count != expected
    {
        return Err(GameplayError {
            point_index: Some(count.min(expected)),
            ..GameplayError::new(
                "line_point_count",
                format!("The {direction:?} racing line has {count} points; expected {expected}"),
            )
        }
        .into());
    }
    if count == 0 {
        return Err(GameplayError {
            point_index: Some(0),
            ..GameplayError::new(
                "line_point_count",
                format!("The {direction:?} racing line has no points; expected at least 1"),
            )
        }
        .into());
    }
    Ok(())
}

pub(crate) fn parse_racing_line(
    bytes: &[u8],
    direction: Direction,
    expected_count: Option<usize>,
) -> anyhow::Result<Vec<[f32; 2]>> {
    let count = line_length_count(bytes.len(), direction)?;
    let header = u32::from_le_bytes(
        bytes[..LINE_HEADER_LEN]
            .try_into()
            .expect("the header length was checked"),
    );
    check_line_header(header, direction)?;
    check_line_count(count, direction, expected_count)?;
    let line = RacingLine::parse(bytes).map_err(|error| line_malformed(direction, error))?;
    for (index, &[x, z]) in line.points.iter().enumerate() {
        if !x.is_finite() || !z.is_finite() {
            return Err(GameplayError {
                point_index: Some(index),
                position: Some(Box::new([x, 0.0, z])),
                ..GameplayError::new(
                    "line_non_finite",
                    format!("The {direction:?} racing line point {index} is not finite"),
                )
            }
            .into());
        }
    }
    Ok(line.points)
}

/// Reads the effective generated line from the prepared gameplay snapshot and
/// rotates its staged points back into the original route order. Authored Y
/// values are kept; derived lines use the route centre heights.
pub(crate) fn read_generated_racing_line(
    circuit: &Circuit,
    direction: Direction,
) -> anyhow::Result<GeneratedRacingLine> {
    let slices = circuit.slices()?;
    let prepared = circuit.prepare_gameplay()?;
    let index = usize::from(direction == Direction::Backward);
    let effective = RacingLine::parse(&prepared.lines[index])
        .map_err(|error| line_malformed(direction, error))?;
    let count = slices.len();
    if effective.points.len() != count {
        return Err(GameplayError {
            point_index: Some(effective.points.len().min(count)),
            ..GameplayError::new(
                "line_point_count",
                format!(
                    "The effective {direction:?} racing line has {} points; the route has {count} slices",
                    effective.points.len()
                ),
            )
        }
        .into());
    }
    let authored = match direction {
        Direction::Forward => circuit.gameplay.forward_line.as_deref(),
        Direction::Backward => circuit.gameplay.backward_line.as_deref(),
    };
    let source = if authored.is_some() {
        RacingLineSource::Authored
    } else {
        RacingLineSource::Generated
    };
    // A missing backward line reuses the effective forward line, so its Y
    // values follow the forward authored points when they exist.
    let heights = authored.or(match direction {
        Direction::Forward => None,
        Direction::Backward => circuit.gameplay.forward_line.as_deref(),
    });
    let start_slice = prepared.start_slice;
    let mut points = vec![[0.0; 3]; count];
    let mut crp_indices = vec![0; count];
    for (staged_index, &[x, z]) in effective.points.iter().enumerate() {
        let route_index = (start_slice + staged_index) % count;
        let y = heights.map_or(slices[route_index].center.y, |line| line[route_index][1]);
        points[route_index] = [x, y, z];
        crp_indices[route_index] = staged_index;
    }
    Ok(GeneratedRacingLine {
        points,
        source,
        start_slice,
        crp_indices,
    })
}

/// Resolves a native LSP through the active track source, including loader roles.
#[derive(Debug)]
pub(crate) struct NativeRacingLine {
    pub path: std::path::PathBuf,
    pub points: Vec<[f32; 2]>,
}

/// Copy size for native line bodies; buffers grow as data arrives instead of
/// allocating the whole metadata length up front.
const LINE_READ_CHUNK: usize = 64 * 1024;

fn read_line_exact(
    reader: &mut impl Read,
    buffer: &mut [u8],
    length: usize,
) -> std::io::Result<()> {
    reader.read_exact(buffer).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(".lsp: file is shorter than its metadata length of {length} bytes"),
            )
        } else {
            error
        }
    })
}

fn read_line_body(
    reader: &mut impl Read,
    bytes: &mut Vec<u8>,
    body_len: usize,
    length: usize,
) -> std::io::Result<()> {
    let mut chunk = [0u8; LINE_READ_CHUNK];
    let mut remaining = body_len;
    while remaining > 0 {
        let take = remaining.min(chunk.len());
        read_line_exact(reader, &mut chunk[..take], length)?;
        bytes.extend_from_slice(&chunk[..take]);
        remaining -= take;
    }
    let mut extra = [0u8; 1];
    loop {
        match reader.read(&mut extra) {
            Ok(0) => return Ok(()),
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(".lsp: file is longer than its metadata length of {length} bytes"),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn read_native_racing_line(
    installation: &std::path::Path,
    files: &crate::import::TrackFiles,
    direction: Direction,
    expected_count: Option<usize>,
) -> anyhow::Result<NativeRacingLine> {
    let native = crate::circuit::line_path(&files.id, direction == Direction::Backward);
    let relative = files
        .source_path(&native)
        .ok_or_else(|| {
            GameplayError::new(
                "line_missing",
                format!(
                    "The {direction:?} racing line resource {} is not declared by the active track source",
                    native.display()
                ),
            )
        })?
        .to_owned();
    let read_error = |error: std::io::Error| {
        GameplayError::new(
            "line_missing",
            format!(
                "Cannot read the {direction:?} racing line {}: {error}",
                relative.display()
            ),
        )
    };
    let mut file = std::fs::File::open(installation.join(&relative)).map_err(read_error)?;
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err(GameplayError::new(
            "line_missing",
            format!(
                "Cannot read the {direction:?} racing line {}: not a regular file",
                relative.display()
            ),
        )
        .into());
    }
    let length = usize::try_from(metadata.len()).map_err(|_| {
        GameplayError::new(
            "line_missing",
            format!(
                "Cannot read the {direction:?} racing line {}: file is too large",
                relative.display()
            ),
        )
    })?;
    let count = line_length_count(length, direction)?;
    let mut header = [0u8; LINE_HEADER_LEN];
    read_line_exact(&mut file, &mut header, length).map_err(|error| {
        if error.kind() == std::io::ErrorKind::UnexpectedEof {
            line_malformed(direction, error)
        } else {
            read_error(error).into()
        }
    })?;
    let header = u32::from_le_bytes(header);
    check_line_header(header, direction)?;
    check_line_count(count, direction, expected_count)?;
    let mut bytes = header.to_le_bytes().to_vec();
    let body_len = length
        .checked_sub(LINE_HEADER_LEN)
        .expect("the length was checked");
    read_line_body(&mut file, &mut bytes, body_len, length).map_err(|error| {
        if matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData
        ) {
            line_malformed(direction, error)
        } else {
            read_error(error).into()
        }
    })?;
    let points = parse_racing_line(&bytes, direction, expected_count)?;
    Ok(NativeRacingLine {
        path: relative,
        points,
    })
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
    use crate::{
        circuit::{Circuit, line_path, tests::oval},
        import::{Installation, TrackFiles},
    };
    use nfs_formats::ais::RacingLine;
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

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

    fn line_bytes(points: &[[f32; 2]]) -> Vec<u8> {
        let mut bytes = 1u32.to_le_bytes().to_vec();
        for point in points {
            bytes.extend(point[0].to_le_bytes());
            bytes.extend(point[1].to_le_bytes());
        }
        bytes
    }

    fn stock_files(id: &str) -> TrackFiles {
        TrackFiles {
            id: id.into(),
            camera_scene: None,
            object_scene: None,
            geometry: format!("GameData/Track/{id}.crp").into(),
            fsh: format!("GameData/Track/{id}.fsh").into(),
            edg: None,
            package: None,
        }
    }

    fn installed_files(root: &Path) -> TrackFiles {
        let directory = root.join("CustomTracks/test_track");
        fs::create_dir_all(&directory).unwrap();
        for name in [
            "test_track.crp",
            "test_track.fsh",
            "test_track.edg",
            "test_track.env",
            "test_track.map",
            "test_track_fstart.scn",
            "test_track_bstart.scn",
        ] {
            fs::write(directory.join(name), []).unwrap();
        }
        fs::write(
            directory.join("east.lsp"),
            line_bytes(&[[10.0, 11.0], [12.0, 13.0]]),
        )
        .unwrap();
        fs::write(
            directory.join("west.lsp"),
            line_bytes(&[[20.0, 21.0], [22.0, 23.0]]),
        )
        .unwrap();
        let manifest = json!({
            "schema": 1,
            "id": "test_track",
            "name": "Test Track",
            "resources": {
                "geometry": "test_track.crp",
                "textures": "test_track.fsh",
                "edges": "test_track.edg",
                "environment": "test_track.env",
                "map": "test_track.map",
                "start_forward": "test_track_fstart.scn",
                "start_backward": "test_track_bstart.scn",
                "racing_line_forward": "east.lsp",
                "racing_line_backward": "west.lsp"
            }
        });
        fs::write(
            directory.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let installation = Installation::discover(root).unwrap();
        assert_eq!(installation.tracks.len(), 1);
        assert!(installation.tracks[0].package.is_some());
        installation.tracks.into_iter().next().unwrap()
    }

    fn read_stock_line(
        root: &Path,
        direction: Direction,
        bytes: &[u8],
        expected_count: Option<usize>,
    ) -> anyhow::Result<NativeRacingLine> {
        let files = stock_files("test_track");
        let path = root.join(line_path("test_track", direction == Direction::Backward));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        read_native_racing_line(root, &files, direction, expected_count)
    }

    fn line_error(result: anyhow::Result<NativeRacingLine>, code: &str) -> GameplayError {
        let error = result.err().unwrap_or_else(|| panic!("expected {code}"));
        let error = error
            .downcast::<GameplayError>()
            .unwrap_or_else(|error| panic!("expected a gameplay error: {error:#}"));
        assert_eq!(error.code, code, "{}", error.message);
        error
    }

    #[test]
    fn installed_package_line_roles_resolve_forward_and_backward() {
        let root = tempfile::tempdir().unwrap();
        let files = installed_files(root.path());
        let forward =
            read_native_racing_line(root.path(), &files, Direction::Forward, None).unwrap();
        assert_eq!(
            forward.path,
            PathBuf::from("CustomTracks")
                .join("test_track")
                .join("east.lsp")
        );
        assert_eq!(forward.points, vec![[10.0, 11.0], [12.0, 13.0]]);
        let backward =
            read_native_racing_line(root.path(), &files, Direction::Backward, None).unwrap();
        assert_eq!(
            backward.path,
            PathBuf::from("CustomTracks")
                .join("test_track")
                .join("west.lsp")
        );
        assert_eq!(backward.points, vec![[20.0, 21.0], [22.0, 23.0]]);
    }

    #[test]
    fn stock_track_lines_resolve_from_the_native_work_directory() {
        let root = tempfile::tempdir().unwrap();
        let forward = read_stock_line(
            root.path(),
            Direction::Forward,
            &line_bytes(&[[1.0, 2.0], [3.0, 4.0]]),
            None,
        )
        .unwrap();
        assert_eq!(forward.path, line_path("test_track", false));
        assert_eq!(forward.points, vec![[1.0, 2.0], [3.0, 4.0]]);
        let backward = read_stock_line(
            root.path(),
            Direction::Backward,
            &line_bytes(&[[5.0, 6.0], [7.0, 8.0]]),
            None,
        )
        .unwrap();
        assert_eq!(backward.path, line_path("test_track", true));
        assert_eq!(backward.points, vec![[5.0, 6.0], [7.0, 8.0]]);
    }

    #[test]
    fn missing_line_files_report_line_missing() {
        let root = tempfile::tempdir().unwrap();
        let error = line_error(
            read_native_racing_line(
                root.path(),
                &stock_files("test_track"),
                Direction::Forward,
                None,
            ),
            "line_missing",
        );
        assert!(
            error.message.contains("test_track0.lsp"),
            "{}",
            error.message
        );

        let files = installed_files(root.path());
        fs::remove_file(root.path().join("CustomTracks/test_track/west.lsp")).unwrap();
        let error = line_error(
            read_native_racing_line(root.path(), &files, Direction::Backward, None),
            "line_missing",
        );
        assert!(error.message.contains("west.lsp"), "{}", error.message);
    }

    #[test]
    fn bad_line_headers_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let mut bytes = 2u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&line_bytes(&[[1.0, 2.0]])[4..]);
        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &bytes, None),
            "line_header",
        );
        assert!(
            error.message.contains("header 2; expected 1"),
            "{}",
            error.message
        );
    }

    #[test]
    fn malformed_line_pairs_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let mut bytes = 1u32.to_le_bytes().to_vec();
        bytes.extend([1, 2, 3, 4, 5, 6]);
        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &bytes, None),
            "line_malformed",
        );
        assert!(error.message.contains(".lsp points"), "{}", error.message);

        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &[0, 1, 2], None),
            "line_malformed",
        );
        assert!(error.message.contains(".lsp header"), "{}", error.message);
    }

    #[test]
    fn line_point_counts_must_match_the_expected_size() {
        let root = tempfile::tempdir().unwrap();
        let bytes = line_bytes(&[[1.0, 2.0], [3.0, 4.0]]);
        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &bytes, Some(3)),
            "line_point_count",
        );
        assert_eq!(error.point_index, Some(2));
        assert!(
            error.message.contains("has 2 points; expected 3"),
            "{}",
            error.message
        );
        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &bytes, Some(1)),
            "line_point_count",
        );
        assert_eq!(error.point_index, Some(1));
    }

    #[test]
    fn point_count_is_checked_before_decoded_values() {
        let root = tempfile::tempdir().unwrap();
        let error = line_error(
            read_stock_line(
                root.path(),
                Direction::Forward,
                &line_bytes(&[[f32::NAN, 0.0], [3.0, 4.0]]),
                Some(3),
            ),
            "line_point_count",
        );
        assert!(
            error.message.contains("has 2 points; expected 3"),
            "{}",
            error.message
        );
    }

    #[test]
    fn header_only_lines_are_rejected_with_and_without_an_expected_count() {
        let root = tempfile::tempdir().unwrap();
        for expected in [None, Some(0)] {
            let error = line_error(
                read_stock_line(
                    root.path(),
                    Direction::Forward,
                    &1u32.to_le_bytes(),
                    expected,
                ),
                "line_point_count",
            );
            assert_eq!(error.point_index, Some(0));
            assert!(error.message.contains("has no points"), "{}", error.message);
        }

        let error = line_error(
            read_stock_line(
                root.path(),
                Direction::Forward,
                &1u32.to_le_bytes(),
                Some(1),
            ),
            "line_point_count",
        );
        assert!(
            error.message.contains("has 0 points; expected 1"),
            "{}",
            error.message
        );

        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &2u32.to_le_bytes(), None),
            "line_header",
        );
        assert!(
            error.message.contains("header 2; expected 1"),
            "{}",
            error.message
        );
    }

    #[test]
    fn native_line_counts_are_not_capped_at_the_generated_route_limit() {
        let root = tempfile::tempdir().unwrap();
        let points = vec![[1.0, 2.0]; 8_193];
        let bytes = line_bytes(&points);
        let line = read_stock_line(root.path(), Direction::Forward, &bytes, None).unwrap();
        assert_eq!(line.points.len(), 8_193);
        assert_eq!(line.points[8_192], [1.0, 2.0]);

        let line = read_stock_line(root.path(), Direction::Forward, &bytes, Some(8_193)).unwrap();
        assert_eq!(line.points.len(), 8_193);

        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &bytes, Some(8_194)),
            "line_point_count",
        );
        assert_eq!(error.point_index, Some(8_193));
        assert!(
            error.message.contains("has 8193 points; expected 8194"),
            "{}",
            error.message
        );
    }

    #[test]
    fn large_malformed_line_tails_keep_the_original_remainder() {
        let root = tempfile::tempdir().unwrap();
        let mut bytes = line_bytes(&vec![[0.0, 0.0]; 8_193]);
        bytes.push(0);
        let error = line_error(
            read_stock_line(root.path(), Direction::Forward, &bytes, None),
            "line_malformed",
        );
        assert!(
            error.message.contains("does not match actual 1"),
            "{}",
            error.message
        );
    }

    #[test]
    fn line_reads_reject_sources_that_grow_past_their_metadata_length() {
        let mut reader = std::io::repeat(0);
        let error = read_line_body(&mut reader, &mut Vec::new(), LINE_POINT_LEN, 12).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("longer than its metadata length of 12 bytes"),
            "{error}"
        );
    }

    #[test]
    fn line_reads_reject_sources_shorter_than_their_metadata_length() {
        let mut reader = std::io::empty();
        let error = read_line_body(&mut reader, &mut Vec::new(), LINE_POINT_LEN, 12).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(
            error
                .to_string()
                .contains("shorter than its metadata length of 12 bytes"),
            "{error}"
        );
    }

    #[test]
    fn non_finite_line_points_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let error = line_error(
            read_stock_line(
                root.path(),
                Direction::Forward,
                &line_bytes(&[[f32::NAN, 0.0]]),
                None,
            ),
            "line_non_finite",
        );
        assert_eq!(error.point_index, Some(0));
        let position = error.position.as_deref().unwrap();
        assert!(position[0].is_nan());
        assert_eq!(position[1], 0.0);
        assert_eq!(position[2], 0.0);

        let error = line_error(
            read_stock_line(
                root.path(),
                Direction::Forward,
                &line_bytes(&[[1.0, 2.0], [3.0, f32::INFINITY]]),
                None,
            ),
            "line_non_finite",
        );
        assert_eq!(error.point_index, Some(1));
        assert!(error.position.unwrap()[2].is_infinite());
    }
}
