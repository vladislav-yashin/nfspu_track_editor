//! Read-only projections of authored and native track slice geometry.
//!
//! Authored slices stay in route order and carry the index they take in the
//! start-rotated native `SimD` table. Native slices keep the table's own order
//! and derive their edges from the independent side widths.

use crate::circuit::Circuit;
use anyhow::{Context, Result, ensure};
use glam::Vec3;
use nfs_formats::{bytes::read_f32, crp::Crp};

const SLICE_RECORD_BYTES: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceSource {
    Authored,
    Native,
}

/// One road slice in game space, with Y up and distances in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SliceProjection {
    pub source: SliceSource,
    /// Position in the source's order: route order for authored slices and
    /// native `SimD` order for installed data.
    pub source_index: usize,
    /// Position in the start-rotated native `SimD` slice table.
    pub crp_index: usize,
    /// Centreline point.
    pub center: Vec3,
    /// Edge on the negative lateral side.
    pub left_edge: Vec3,
    /// Edge on the positive lateral side.
    pub right_edge: Vec3,
    /// Edge-to-edge distance.
    pub width: f32,
    /// Centreline elevation, in metres.
    pub elevation: f32,
}

/// Projects an authored circuit in route order.
///
/// `start_slice` is the native slice table's rotation origin, mirroring the
/// start that [`crate::circuit::road_crp`] applies.
pub(crate) fn project_authored(
    circuit: &Circuit,
    start_slice: usize,
) -> Result<Vec<SliceProjection>> {
    let slices = circuit.slices()?;
    let count = slices.len();
    ensure!(
        start_slice < count,
        "Start slice {start_slice} is outside the {count} authored slices"
    );
    Ok(slices
        .iter()
        .enumerate()
        .map(|(source_index, slice)| SliceProjection {
            source: SliceSource::Authored,
            source_index,
            crp_index: (source_index + count - start_slice) % count,
            center: slice.center,
            left_edge: slice.left_edge,
            right_edge: slice.right_edge,
            width: slice.left_edge.distance(slice.right_edge),
            elevation: slice.center.y,
        })
        .collect())
}

/// Projects the native `SimD` slice table from a track CRP in its own order.
pub(crate) fn project_native(crp: &Crp, data: &[u8]) -> Result<Vec<SliceProjection>> {
    let entry = crp
        .level
        .iter()
        .find(|entry| entry.is_level(b"SimD"))
        .context("Track geometry is missing the native slice table")?;
    let count = usize::try_from(entry.b()).context("Native slice count is not addressable")?;
    let length = count
        .checked_mul(SLICE_RECORD_BYTES)
        .context("Native slice table is too large")?;
    let bytes = crp
        .entry_data(data, entry)
        .context("Native slice table lies outside the track geometry")?;
    ensure!(
        bytes.len() >= length,
        "Native slice table has {} bytes for {count} slices",
        bytes.len()
    );
    let mut slices = Vec::with_capacity(count);
    for crp_index in 0..count {
        let base = crp_index * SLICE_RECORD_BYTES;
        // Field offsets follow the native 80-byte slice record. The positive
        // lateral side uses width_b and the negative side uses width_a.
        let center = vec3(bytes, base + 0x04);
        let lateral = vec3(bytes, base + 0x28);
        let left_width = read_f32(bytes, base + 0x40);
        let right_width = read_f32(bytes, base + 0x44);
        ensure!(
            center.is_finite()
                && lateral.is_finite()
                && left_width.is_finite()
                && right_width.is_finite()
                && left_width >= 0.0
                && right_width >= 0.0,
            "Native slice {crp_index} has invalid geometry"
        );
        let left_edge = center - lateral * left_width;
        let right_edge = center + lateral * right_width;
        slices.push(SliceProjection {
            source: SliceSource::Native,
            source_index: crp_index,
            crp_index,
            center,
            left_edge,
            right_edge,
            width: left_width + right_width,
            elevation: center.y,
        });
    }
    Ok(slices)
}

fn vec3(bytes: &[u8], offset: usize) -> Vec3 {
    Vec3::new(
        read_f32(bytes, offset),
        read_f32(bytes, offset + 4),
        read_f32(bytes, offset + 8),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::road_crp,
        crp_export::{NewPart, write_circuit},
    };
    use nfs_formats::crp::tags;

    fn banked_circuit() -> Circuit {
        let edges: Vec<[[f32; 3]; 2]> = (0..96)
            .map(|index| {
                let angle = std::f32::consts::TAU * index as f32 / 96.0;
                let (sin, cos) = angle.sin_cos();
                let width = 10.0 + 2.0 * (3.0 * angle).cos();
                let inner = 92.0 + 3.0 * (2.0 * angle).sin();
                let elevation = 1.0 + 2.0 * (2.0 * angle).cos();
                [
                    [inner * cos, elevation - 0.6, inner * sin],
                    [
                        (inner + width) * cos,
                        elevation + 0.8,
                        (inner + width) * sin,
                    ],
                ]
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": "banked_fixture",
            "road_edges": edges,
        }))
        .unwrap()
    }

    fn template() -> Vec<u8> {
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        write_circuit(
            vec![vec![NewPart::level(tags::NAME, b"Template\0".to_vec())]],
            vec![
                NewPart::part(tags::MT, 0, 1, material),
                NewPart::part(tags::SN, 0, 1, b"template.fsh\0".to_vec()),
            ],
        )
        .unwrap()
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "{actual} differs from {expected}"
        );
    }

    #[test]
    fn authored_and_native_slices_agree_across_a_shifted_start() {
        let circuit = banked_circuit();
        let slices = circuit.slices().unwrap();
        let count = slices.len();
        let start = count / 3 + 1;
        assert!(start > 0 && start < count);

        let authored = project_authored(&circuit, start).unwrap();
        assert_eq!(authored.len(), count);
        assert!(
            authored
                .iter()
                .all(|slice| slice.source == SliceSource::Authored)
        );
        for (route_index, slice) in authored.iter().enumerate() {
            assert_eq!(slice.source_index, route_index);
            assert_eq!(slice.crp_index, (route_index + count - start) % count);
            assert_eq!(slice.center, slices[route_index].center);
            assert_eq!(slice.elevation, slice.center.y);
            assert_close(
                slice.width,
                slices[route_index]
                    .left_edge
                    .distance(slices[route_index].right_edge),
            );
        }

        let crp = road_crp(&template(), &slices, &circuit.id, &vec![1; count], start).unwrap();
        let parsed = Crp::parse(&crp).unwrap();
        let native = project_native(&parsed, &crp).unwrap();
        assert_eq!(native.len(), count);
        for (crp_index, slice) in native.iter().enumerate() {
            let route_index = (start + crp_index) % count;
            let expected = authored[route_index];
            assert_eq!(slice.source, SliceSource::Native);
            assert_eq!(slice.source_index, crp_index);
            assert_eq!(slice.crp_index, crp_index);
            assert_eq!(slice.center, expected.center);
            assert_eq!(slice.elevation, expected.elevation);
            assert_close(slice.width, expected.width);
            assert_close(slice.width, slice.left_edge.distance(slice.right_edge));
        }
        assert_eq!(native[0].center, authored[start].center);
        assert_eq!(native[count - start].center, authored[0].center);
        assert_ne!(native[0].center, authored[0].center);

        assert!(
            authored
                .iter()
                .any(|slice| slice.right_edge.y - slice.left_edge.y > 1.0)
        );
        assert!(
            authored
                .windows(2)
                .any(|pair| (pair[0].elevation - pair[1].elevation).abs() > 0.01)
        );
        assert!(
            authored
                .windows(2)
                .any(|pair| (pair[0].width - pair[1].width).abs() > 0.1)
        );
    }
}
