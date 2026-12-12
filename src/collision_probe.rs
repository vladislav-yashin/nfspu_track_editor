use crate::{
    circuit_gameplay::GameplayError,
    collision_edges::{self, CollisionEdges, EffectiveEdge},
    document::Position,
};
use anyhow::Result;
use glam::{Mat4, Vec2, Vec3};
use nfs_assets::track::{ArticleMeshes, TrackGeometry};
use nfs_formats::crp::{Base, BundleKind, Crp, Material, tags};
use nfs_physics::{
    collision::{PatchSource, Triangle, TriangleGrid},
    track_tree::{TrackTree, TreeItem},
    walls::{Wall, WallSet},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct CarBox {
    pub half_extents: Position,
    #[serde(default)]
    pub yaw_degrees: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    WallContact,
    OnRoadSuppression,
    MissingStartPatch,
    PushTargetOffRoad,
    NoContact,
}

#[derive(Debug, Serialize)]
pub struct PatchHit {
    flags: u32,
    surface_type: u32,
    height: f32,
    article_id: Option<usize>,
    primitive_id: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct EdgeHit {
    edge_id: usize,
    material: u8,
    material_name: &'static str,
    contact_point: Position,
}

#[derive(Debug, Serialize)]
pub struct Probe {
    reason: Reason,
    contact: bool,
    on_road_suppressed: bool,
    segment: [Position; 2],
    patch: Option<PatchHit>,
    start_patch: Option<PatchHit>,
    edge: Option<EdgeHit>,
    push_target: Option<Position>,
    push_target_patch: Option<PatchHit>,
    push: Position,
    normal_speed: Option<f32>,
}

struct Collision {
    grid: TriangleGrid,
    walls: WallSet,
    edges: Vec<(usize, u8)>,
    tree: TrackTree,
}

impl Collision {
    fn build(
        grid: TriangleGrid,
        edges: &CollisionEdges,
        bundle_ranks: &[Option<usize>],
    ) -> Result<Self> {
        if grid.triangle_count() == 0 {
            return Err(GameplayError::new(
                "no_collision_data",
                "The active track has no collision triangles",
            )
            .into());
        }
        let records: Vec<_> = edges
            .iter()
            .filter(|(_, edge)| !EffectiveEdge::new(*edge).filtered)
            .collect();
        if records
            .iter()
            .any(|(_, edge)| !collision_edges::usable(*edge))
        {
            return Err(GameplayError::new(
                "invalid_collision_data",
                "An active EDG record has non-finite endpoints",
            )
            .into());
        }
        // WallSet allocates a dense grid over the loaded wall bounds.
        let (min, max) = records
            .iter()
            .flat_map(|(_, edge)| {
                let (a, b, _) = edge.loaded();
                [a, b]
            })
            .map(|p| xz(p.into()))
            .fold(
                (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)),
                |(min, max), point| (min.min(point), max.max(point)),
            );
        let cells = ((max - min) / 30.0).ceil().max(Vec2::ONE);
        if cells.x * cells.y > 4_000_000.0 {
            return Err(GameplayError::new(
                "invalid_collision_data",
                "The active EDG bounds exceed the collision probe grid limit",
            )
            .into());
        }
        let walls = WallSet::build(records.iter().map(|(_, edge)| edge.loaded()), 30.0);
        let edges = records
            .iter()
            .map(|(id, edge)| (*id, edge.loaded().2 as u8))
            .collect();
        let patches = grid.patches();
        let mut patch_order: Vec<_> = patches
            .iter()
            .enumerate()
            .filter_map(|(index, patch)| {
                let rank = if bundle_ranks.is_empty() {
                    0
                } else {
                    bundle_ranks.get(patch.article).copied().flatten()?
                };
                Some((rank, patch.article, patch.primitive, index))
            })
            .collect();
        patch_order.sort_unstable();
        let order: Vec<_> = patch_order
            .into_iter()
            .map(|(_, _, _, index)| TreeItem::Patch(index))
            .chain((0..walls.len()).map(TreeItem::Wall))
            .collect();
        let tree = TrackTree::build(&patches, &[], walls.walls(), &order);
        Ok(Self {
            grid,
            walls,
            edges,
            tree,
        })
    }

    fn patch(&self, point: Vec3) -> Option<PatchHit> {
        let (flags, height) = self.grid.find_patch_height(point)?;
        let source = self
            .grid
            .patches_at(point)
            .find(|(triangle, h)| triangle.surface == flags && *h == height)
            .and_then(|(triangle, _)| triangle.source);
        let (article_id, primitive_id) = match source {
            Some(PatchSource {
                article, primitive, ..
            }) => (Some(article), Some(primitive)),
            None => (None, None),
        };
        Some(PatchHit {
            flags,
            surface_type: flags & 0xf,
            height,
            article_id,
            primitive_id,
        })
    }

    fn edge(&self, index: usize, projection: Vec2) -> EdgeHit {
        let (edge_id, material) = self.edges[index];
        let wall = &self.walls.walls()[index];
        let delta = wall.b - wall.a;
        let t = (projection - wall.a).dot(delta) / delta.length_squared();
        EdgeHit {
            edge_id,
            material,
            material_name: collision_edges::material_name(material),
            contact_point: [
                projection.x,
                wall.ya + (wall.yb - wall.ya) * t,
                projection.y,
            ],
        }
    }

    fn nearest_edge(&self, point: Vec3) -> Option<EdgeHit> {
        self.walls
            .walls()
            .iter()
            .enumerate()
            .map(|(index, wall)| {
                let delta = wall.b - wall.a;
                let t = ((xz(point) - wall.a).dot(delta) / delta.length_squared()).clamp(0.0, 1.0);
                let projection = wall.a + delta * t;
                (
                    index,
                    projection,
                    projection.distance_squared(xz(point)),
                    (wall.y_mid - point.y).abs(),
                )
            })
            .min_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.3.total_cmp(&b.3)))
            .map(|(index, projection, _, _)| self.edge(index, projection))
    }

    fn crossed_edge(&self, from: Vec3, corner: Vec3) -> Option<(usize, Vec2, Vec2)> {
        let mut best: Option<(usize, Vec2, Vec2, f32)> = None;
        for item in self
            .tree
            .query_segment((from.x, from.z), (corner.x, corner.z))
        {
            let TreeItem::Wall(index) = item else {
                continue;
            };
            let Wall { y_mid, .. } = self.walls.walls()[index];
            let height_delta = (y_mid - (from.y + corner.y) * 0.5).abs();
            if best.as_ref().is_none_or(|best| height_delta < best.3)
                && let Some((normal, projection, _)) = self.walls.segment_hit(from, corner, [index])
            {
                best = Some((index, normal, projection, height_delta));
            }
        }
        best.map(|(index, normal, projection, _)| (index, normal, projection))
    }

    fn corner(&self, body: Vec3, corner: Vec3, velocity: Vec3, backed_off: Vec3) -> (Probe, Vec3) {
        let on_road = |patch: &PatchHit| (patch.height - body.y).abs() <= 4.0;
        let patch = self.patch(corner);
        let mut result = Probe {
            reason: Reason::NoContact,
            contact: false,
            on_road_suppressed: false,
            segment: [body.to_array(), corner.to_array()],
            patch,
            start_patch: None,
            edge: None,
            push_target: None,
            push_target_patch: None,
            push: [0.0; 3],
            normal_speed: None,
        };
        if result.patch.as_ref().is_some_and(on_road) {
            result.reason = Reason::OnRoadSuppression;
            result.on_road_suppressed = true;
            return (result, Vec3::ZERO);
        }
        let direct_patch = self.patch(body).filter(on_road);
        let (from, start_patch) = if let Some(patch) = direct_patch {
            (body, patch)
        } else {
            result.segment[0] = backed_off.to_array();
            let Some(patch) = self.patch(backed_off) else {
                result.reason = Reason::MissingStartPatch;
                return (result, Vec3::ZERO);
            };
            (backed_off, patch)
        };
        result.start_patch = Some(start_patch);
        let Some((index, normal, projection)) = self.crossed_edge(from, corner) else {
            return (result, Vec3::ZERO);
        };
        result.edge = Some(self.edge(index, projection));
        let push = Vec3::new(projection.x - corner.x, 0.0, projection.y - corner.z) * 1.01;
        let target = corner + push;
        let normal = Vec3::new(normal.x, 0.0, normal.y);
        let normal_speed = -velocity.dot(normal);
        result.push_target = Some(target.to_array());
        result.push_target_patch = self.patch(target);
        result.normal_speed = Some(normal_speed);
        if normal_speed > 0.0 {
            result.contact = true;
            result.reason = if result.push_target_patch.is_some() {
                result.push = (push * 1.05).to_array();
                Reason::WallContact
            } else {
                Reason::PushTargetOffRoad
            };
        }
        (result, normal * (1.1 * normal_speed.max(0.0)))
    }
}

/// Highest drivable patch at or below `pivot` whose plan contains it.
///
/// Snap placement needs every patch under the pivot, unlike
/// [`Collision::patch`], which picks the patch whose centre is nearest the
/// query height. Equal heights are ordered by patch source so overlapping
/// patches resolve deterministically. Selection is strictly at or below the
/// pivot: snapping assigns the exact contact height to the target pivot, so a
/// repeated snap still selects the same patch without admitting ground that is
/// genuinely above the object. Non-finite patch heights are ignored so a
/// degenerate triangle cannot outrank valid drivable geometry.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct GroundHit {
    pub flags: u32,
    pub surface_type: u32,
    pub height: f32,
    pub article_id: Option<usize>,
    pub primitive_id: Option<usize>,
}

#[cfg(test)]
pub(crate) fn ground_hit(grid: &TriangleGrid, pivot: Vec3) -> Option<GroundHit> {
    ground_hit_from(grid.patches_at(pivot), pivot.y)
}

/// Same contact selection over explicit triangle candidates.
///
/// The active snap path collects only the triangles in the pivot's local
/// collision cell, so it never builds a scene-wide dense grid. The plan,
/// height and tie-break rules mirror [`TriangleGrid::patches_at`].
pub(crate) fn ground_hit_candidates(triangles: &[Triangle], pivot: Vec3) -> Option<GroundHit> {
    ground_hit_from(
        triangles.iter().filter_map(|triangle| {
            if triangle.surface & 0xf == 0 || !triangle.contains_xz(pivot) {
                return None;
            }
            let normal = (triangle.b - triangle.a).cross(triangle.c - triangle.a);
            if normal.y.abs() < 1e-9 {
                return None;
            }
            let height = triangle.a.y
                - (normal.x * (pivot.x - triangle.a.x) + normal.z * (pivot.z - triangle.a.z))
                    / normal.y;
            Some((triangle, height))
        }),
        pivot.y,
    )
}

fn ground_hit_from<'a>(
    candidates: impl Iterator<Item = (&'a Triangle, f32)>,
    pivot_y: f32,
) -> Option<GroundHit> {
    fn source(triangle: &Triangle) -> (usize, usize) {
        triangle.source.map_or((usize::MAX, usize::MAX), |source| {
            (source.article, source.primitive)
        })
    }
    let mut best: Option<(&Triangle, f32)> = None;
    for (triangle, height) in candidates {
        if !height.is_finite() || height > pivot_y {
            continue;
        }
        let replace =
            best.is_none_or(
                |(best_triangle, best_height)| match height.total_cmp(&best_height) {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Less => false,
                    std::cmp::Ordering::Equal => source(triangle) < source(best_triangle),
                },
            );
        if replace {
            best = Some((triangle, height));
        }
    }
    best.map(|(triangle, height)| {
        let (article_id, primitive_id) = triangle.source.map_or((None, None), |source| {
            (Some(source.article), Some(source.primitive))
        });
        GroundHit {
            flags: triangle.surface,
            surface_type: triangle.surface & 0xf,
            height,
            article_id,
            primitive_id,
        }
    })
}

/// Collision triangles from the track and its scene placements whose XZ
/// bounding box intersects the query cell around `pivot`.
///
/// Every triangle that can contain the pivot in plan is registered in the
/// pivot's 20 m collision cell, so a one-cell window includes the same ground
/// candidates as a full triangle grid for a query at that point. Filtering
/// while extracting avoids sizing a cell grid from a distant placement's
/// coordinates.
pub(crate) fn collision_triangles_near(
    geometry: &TrackGeometry,
    materials: &[Material],
    pivot: Vec3,
) -> Vec<Triangle> {
    const QUERY_CELL: f32 = 20.0;
    let mut triangles = Vec::new();
    if !pivot.is_finite() {
        return triangles;
    }
    let min_x = pivot.x - QUERY_CELL;
    let max_x = pivot.x + QUERY_CELL;
    let min_z = pivot.z - QUERY_CELL;
    let max_z = pivot.z + QUERY_CELL;
    if !min_x.is_finite() || !max_x.is_finite() || !min_z.is_finite() || !max_z.is_finite() {
        return triangles;
    }
    let mut push = |article: &ArticleMeshes, matrix: Mat4| {
        for mesh in article.meshes() {
            let flags = materials
                .get(usize::from(mesh.material))
                .map_or(0, |material| material.flags);
            let surface = (flags & 0xFFFF) | ((mesh.material as u32) << 16);
            let source = Some(PatchSource {
                article: article.index,
                primitive: mesh.prim_index,
                kind: mesh.patch_kind,
            });
            let (indices, _) = mesh.mesh.indices.as_chunks::<3>();
            for indices in indices {
                let point = |index: u32| {
                    matrix.transform_point3(Vec3::from(mesh.mesh.vertices[index as usize].position))
                };
                let (a, b, c) = (point(indices[0]), point(indices[1]), point(indices[2]));
                if [a, b, c].iter().any(|point| !point.is_finite()) {
                    continue;
                }
                let min = a.min(b).min(c);
                let max = a.max(b).max(c);
                if min.x > max_x || max.x < min_x || min.z > max_z || max.z < min_z {
                    continue;
                }
                let color = |index: u32| {
                    mesh.mesh.vertices[index as usize]
                        .color
                        .map(|x| ((x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8) & 0xF8)
                };
                triangles.push(Triangle {
                    a,
                    b,
                    c,
                    surface,
                    colors: [color(indices[0]), color(indices[1]), color(indices[2])],
                    source,
                });
            }
        }
    };
    for article in geometry.world.iter().filter(|article| article.collides) {
        push(article, article.transform);
    }
    for instance in &geometry.instances {
        if let Some(article) = geometry
            .library
            .iter()
            .find(|article| article.tag == instance.tag)
        {
            push(
                article,
                instance.transform * Mat4::from_scale(instance.scale),
            );
        }
    }
    triangles
}

fn xz(point: Vec3) -> Vec2 {
    Vec2::new(point.x, point.z)
}

pub fn probe(
    grid: TriangleGrid,
    edges: &CollisionEdges,
    crp: &Crp,
    bytes: &[u8],
    position: Position,
    velocity: Option<Position>,
    car_box: Option<CarBox>,
) -> Result<Vec<Probe>> {
    let position = Vec3::from(position);
    let velocity = velocity.map(Vec3::from);
    if !position.is_finite()
        || position.abs().max_element() > 100_000.0
        || velocity.is_some_and(|value| !value.is_finite() || value.abs().max_element() > 100_000.0)
        || car_box.as_ref().is_some_and(|value| {
            let half = Vec3::from(value.half_extents);
            !half.is_finite()
                || half.min_element() <= 0.0
                || half.max_element() > 100.0
                || !value.yaw_degrees.is_finite()
        })
    {
        return Err(GameplayError::position(
            "invalid_probe",
            "Probe position, motion, or car box is outside the supported bounds",
            position.to_array(),
        )
        .into());
    }
    let ranks = crp
        .articles(bytes)?
        .iter()
        .map(|article| -> Result<Option<usize>> {
            let rank = match crp.bundle_of(bytes, article)? {
                BundleKind::Instance => 0,
                BundleKind::Static => 1,
                _ => return Ok(None),
            };
            if let Some(entry) = article.level(tags::BASE)
                && Base::parse(crp.entry_data(bytes, entry)?, entry.data_offset())?.is_library()
            {
                return Ok(None);
            }
            Ok(Some(rank))
        })
        .collect::<Result<Vec<_>>>()?;
    let collision = Collision::build(grid, edges, &ranks)?;
    let mut body = position;
    let mut speed = velocity.unwrap_or(Vec3::ZERO);
    let tick = speed / 32.0;
    let Some(car_box) = car_box else {
        let (mut result, _) = collision.corner(body, body, speed, body - tick);
        if velocity.is_none() && result.edge.is_none() {
            result.edge = collision.nearest_edge(position);
        }
        return Ok(vec![result]);
    };
    let [hw, hh, hl] = car_box.half_extents;
    let (sin, cos) = car_box.yaw_degrees.rem_euclid(360.0).to_radians().sin_cos();
    let right = Vec3::new(cos, 0.0, -sin);
    let forward = Vec3::new(sin, 0.0, cos);
    let mut results = Vec::with_capacity(8);
    for z in [-1.0, 1.0] {
        for x in [-1.0, 1.0] {
            for (y, length) in [(-hh, hl), (hh, hl * 0.5)] {
                let corner = position + Vec3::Y * y + right * (x * hw) + forward * (z * length);
                let (result, velocity_change) = collision.corner(body, corner, speed, body - tick);
                speed += velocity_change;
                body += Vec3::from(result.push);
                results.push(result);
            }
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nfs_physics::collision::PatchKind;

    fn grid() -> TriangleGrid {
        let a = Vec3::new(-5.0, 0.0, -5.0);
        let b = Vec3::new(-5.0, 0.0, 5.0);
        let c = Vec3::new(0.0, 0.0, -5.0);
        let d = Vec3::new(0.0, 0.0, 5.0);
        let triangles = [(a, b, c), (b, d, c)]
            .into_iter()
            .enumerate()
            .map(|(primitive, (a, b, c))| Triangle {
                source: Some(PatchSource {
                    article: 0,
                    primitive,
                    kind: PatchKind::Triangle,
                }),
                ..Triangle::new(a, b, c, 3)
            })
            .collect();
        TriangleGrid::build(triangles, 20.0)
    }

    fn edge_file(records: &[(Vec3, Vec3)]) -> Vec<u8> {
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (p1, p2) in records {
            edg.extend(0x20u32.to_le_bytes());
            edg.extend(crate::crp_export::floats(
                p1.to_array().into_iter().chain(p2.to_array()),
            ));
        }
        edg
    }

    fn collision(wall_x: f32) -> Collision {
        let c = Vec3::new(0.0, 0.0, -5.0);
        Collision::build(
            grid(),
            &CollisionEdges::parse(edge_file(&[
                (c, c),
                (Vec3::new(wall_x, 0.0, -5.0), Vec3::new(wall_x, 0.0, 5.0)),
            ]))
            .unwrap(),
            &[],
        )
        .unwrap()
    }

    #[test]
    fn probe_loads_collapsed_walls_and_rejects_non_finite_records() {
        let collision = Collision::build(
            grid(),
            &CollisionEdges::parse(edge_file(&[
                (Vec3::new(0.0, 0.0, -5.0), Vec3::new(0.0, 0.0, 5.0)),
                // Finite, but p2 + 1 rounds back to p2, so the game's legacy
                // collapse leaves a zero-length wall that the probe ignores.
                (Vec3::ZERO, Vec3::new(16_777_216.0, 0.0, 0.0)),
            ]))
            .unwrap(),
            &[],
        )
        .unwrap();
        assert_eq!(collision.walls.len(), 1);
        assert_eq!(collision.edges, [(0, 0x20)]);

        // A non-finite Y keeps its raw XZ direction, survives the collapse
        // filter, and must still produce the structured rejection.
        let error = Collision::build(
            grid(),
            &CollisionEdges::parse(edge_file(&[(
                Vec3::new(0.0, f32::NAN, 0.0),
                Vec3::new(0.0, f32::NAN, 5.0),
            )]))
            .unwrap(),
            &[],
        )
        .err()
        .unwrap();
        let error = error.downcast_ref::<GameplayError>().unwrap();
        assert_eq!(error.code, "invalid_collision_data");
        assert!(error.message.contains("non-finite"), "{error:?}");
    }

    #[test]
    fn probe_candidates_and_wall_reasons() {
        let query = collision(0.0);
        let body = Vec3::new(-1.0, 0.5, 0.0);
        let outside = Vec3::new(1.0, 0.5, 0.0);
        let speed = Vec3::X * 16.0;
        let contact = query.corner(body, outside, speed, body - speed / 32.0).0;
        assert_eq!(contact.reason, Reason::WallContact);
        assert!(contact.contact);
        assert_eq!(contact.start_patch.unwrap().flags, 3);
        let edge = contact.edge.unwrap();
        assert_eq!(
            (edge.edge_id, edge.material, edge.contact_point),
            (1, 0x20, [0.0; 3])
        );
        assert_eq!(contact.push_target_patch.unwrap().surface_type, 3);
        assert!(
            query
                .tree
                .query_segment((-1.0, 0.0), (1.0, 0.0))
                .any(|item| item == TreeItem::Wall(0))
        );
        assert!(
            query
                .tree
                .query_segment((-1.0, 0.0), (1.0, 0.0))
                .any(|item| matches!(item, TreeItem::Patch(_)))
        );
        let skipped = query.corner(body, body, speed, body).0;
        assert_eq!(skipped.reason, Reason::OnRoadSuppression);
        assert_eq!(skipped.patch.unwrap().height, 0.0);
        let missing = query
            .corner(outside, outside, speed, outside - speed / 32.0)
            .0;
        assert_eq!(missing.reason, Reason::MissingStartPatch);
        assert_eq!(missing.segment[0], [0.5, 0.5, 0.0]);
        let glancing = query.corner(body, outside, -speed, body).0;
        assert_eq!(glancing.reason, Reason::NoContact);
        assert!(!glancing.contact);
        let reduced = collision(0.5).corner(body, outside, speed, body).0;
        assert_eq!(reduced.reason, Reason::PushTargetOffRoad);
        assert!(reduced.contact && reduced.push_target_patch.is_none());
        assert_eq!(reduced.push, [0.0; 3]);
    }

    fn patch(y: f32, article: usize, primitive: usize, surface: u32) -> Vec<Triangle> {
        let (a, b, c, d) = (
            Vec3::new(-10.0, y, -10.0),
            Vec3::new(10.0, y, -10.0),
            Vec3::new(10.0, y, 10.0),
            Vec3::new(-10.0, y, 10.0),
        );
        [(a, b, c), (a, c, d)]
            .into_iter()
            .map(|(a, b, c)| Triangle {
                source: Some(PatchSource {
                    article,
                    primitive,
                    kind: PatchKind::Triangle,
                }),
                ..Triangle::new(a, b, c, surface)
            })
            .collect()
    }

    #[test]
    fn ground_hit_picks_the_highest_drivable_patch_at_or_below_the_pivot() {
        let mut triangles = patch(0.0, 0, 0, 3);
        triangles.extend(patch(2.5, 1, 4, 3));
        triangles.extend(patch(5.0, 2, 0, 0x20));
        let grid = TriangleGrid::build(triangles, 5.0);
        let hit = ground_hit(&grid, Vec3::new(0.0, 10.0, 0.0)).unwrap();
        assert_eq!(
            (
                hit.height,
                hit.surface_type,
                hit.article_id,
                hit.primitive_id
            ),
            (2.5, 3, Some(1), Some(4))
        );
        let lower = ground_hit(&grid, Vec3::new(0.0, 2.0, 0.0)).unwrap();
        assert_eq!(lower.height, 0.0);
        assert!(ground_hit(&grid, Vec3::new(20.0, 10.0, 0.0)).is_none());
    }

    #[test]
    fn ground_hit_resolves_equal_heights_by_source() {
        let mut triangles = patch(1.0, 4, 9, 3);
        triangles.extend(patch(1.0, 1, 7, 3));
        triangles.extend(patch(1.0, 1, 2, 3));
        let grid = TriangleGrid::build(triangles, 5.0);
        let hit = ground_hit(&grid, Vec3::new(0.0, 4.0, 0.0)).unwrap();
        assert_eq!((hit.article_id, hit.primitive_id), (Some(1), Some(2)));
    }

    #[test]
    fn ground_hit_requires_patches_at_or_below_the_pivot() {
        let mut triangles = patch(0.0, 0, 0, 3);
        triangles.extend(patch(2.5, 1, 4, 3));
        let grid = TriangleGrid::build(triangles, 5.0);

        // Exact contact is at, not above, the pivot and must stay selectable.
        let contact = Vec3::new(0.0, 2.5, 0.0);
        assert_eq!(ground_hit(&grid, contact).unwrap().height, 2.5);

        // The immediate predecessor of the patch height is below the pivot:
        // there is no above-pivot tolerance, however close the patch is.
        let above = Vec3::new(0.0, f32::from_bits(2.5_f32.to_bits() - 1), 0.0);
        assert_eq!(ground_hit(&grid, above).unwrap().height, 0.0);
    }

    #[test]
    fn ground_hit_excludes_a_barely_above_patch_in_favor_of_the_lower_surface() {
        let mut triangles = patch(2.49, 1, 4, 3);
        triangles.extend(patch(2.50005, 2, 0, 3));
        let grid = TriangleGrid::build(triangles, 5.0);

        let hit = ground_hit(&grid, Vec3::new(0.0, 2.5, 0.0)).unwrap();
        assert_eq!(
            (hit.height, hit.article_id, hit.primitive_id),
            (2.49, Some(1), Some(4))
        );
    }

    #[test]
    fn ground_hit_ignores_non_finite_candidate_heights() {
        let mut triangles = patch(2.5, 1, 4, 3);
        triangles.push(Triangle {
            source: Some(PatchSource {
                article: 9,
                primitive: 9,
                kind: PatchKind::Triangle,
            }),
            ..Triangle::new(
                Vec3::new(-10.0, f32::NAN, -10.0),
                Vec3::new(10.0, f32::NAN, -10.0),
                Vec3::new(10.0, f32::NAN, 10.0),
                3,
            )
        });
        let grid = TriangleGrid::build(triangles, 5.0);

        let hit = ground_hit(&grid, Vec3::new(0.0, 10.0, 0.0)).unwrap();
        assert!(hit.height.is_finite());
        assert_eq!(
            (hit.height, hit.article_id, hit.primitive_id),
            (2.5, Some(1), Some(4))
        );
    }
}
