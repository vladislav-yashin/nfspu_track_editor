use super::{Document, Edit, Position};
use crate::{
    circuit::Circuit,
    circuit_gameplay::{
        self, Direction, GameplayError, PrimitiveSurfaceAssignment, SurfaceAssignment, SurfaceEntry,
    },
    collision_probe::{self, CarBox, Probe},
    crp_export::{self, PrimitiveId},
};
use anyhow::{Context, Result};
use nfs_assets::track::TrackAssets;
use nfs_formats::{
    crp::{Base, Crp, tags},
    scn::Scene,
};
use nfs_physics::collision::TriangleGrid;
use serde::Serialize;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Default)]
pub(super) struct GameplayEdits {
    pub(super) route: Option<Arc<Circuit>>,
    pub(super) installed_surfaces: BTreeMap<PrimitiveId, u8>,
    pub(super) native_road: BTreeMap<PrimitiveId, crate::native_road::GridEdit>,
}

pub(super) struct PreparedSurfaces {
    pub(super) edit: Option<Edit>,
    pub(super) changed: bool,
    pub(super) surfaces: Vec<SurfaceEntry>,
}

impl GameplayEdits {
    pub(super) fn changed(&self) -> bool {
        self.route.is_some() || !self.installed_surfaces.is_empty() || !self.native_road.is_empty()
    }
}

#[derive(Serialize)]
pub(crate) struct StartSummary {
    position: Position,
    direction: Direction,
    slice: usize,
}

#[derive(Serialize)]
pub(crate) struct LineSummary {
    direction: Direction,
    point_count: usize,
    explicit: bool,
}

impl Document {
    pub(super) fn base_circuit(&self) -> Result<Option<Circuit>> {
        let marker = self.installation.join(self.files.marker());
        if marker.is_file() {
            Ok(Some(Circuit::read(&marker)?))
        } else {
            Ok(None)
        }
    }

    pub(super) fn generated_circuit(&self) -> Result<Option<Arc<Circuit>>> {
        if let Some(route) = &self.gameplay.route {
            return Ok(Some(Arc::clone(route)));
        }
        Ok(self.base_circuit()?.map(Arc::new))
    }

    fn prepared_route_edit(&self, previous: &Circuit, route: Circuit) -> Result<Option<Edit>> {
        if route.gameplay == previous.gameplay {
            return Ok(None);
        }
        let baseline = self.road_baseline()?;
        let mut updated = (*self.gameplay).clone();
        if self.circuit_road.is_none() && baseline.gameplay == route.gameplay {
            updated.route = None;
        } else {
            updated.route = Some(Arc::new(route));
        }
        if let Some(route) = &updated.route {
            self.route_geometry(route, &baseline)?;
        }
        Ok(Some(Edit::Gameplay {
            before: Arc::clone(&self.gameplay),
            after: Arc::new(updated),
        }))
    }

    fn road_baseline(&self) -> Result<Arc<Circuit>> {
        if let Some(road) = &self.circuit_road {
            return Ok(Arc::clone(&road.route));
        }
        self.base_circuit()?
            .map(Arc::new)
            .ok_or_else(|| generated_required().into())
    }

    fn commit_route(&mut self, previous: &Circuit, route: Circuit) -> Result<bool> {
        match self.prepared_route_edit(previous, route)? {
            Some(edit) => {
                self.commit(edit);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub(crate) fn surface_map(&self) -> Result<Vec<SurfaceEntry>> {
        if let Some(route) = self.generated_circuit()? {
            return self.route_surfaces(&route.gameplay.surfaces, &route);
        }
        let (assets, grid) = self.active_collision()?;
        let articles = assets.crp.articles(&assets.crp_data)?;
        let mut result = BTreeMap::<usize, BTreeMap<usize, u8>>::new();
        for triangle in grid.triangles() {
            let Some(source) = triangle.source else {
                continue;
            };
            if (triangle.b - triangle.a)
                .cross(triangle.c - triangle.a)
                .y
                .abs()
                <= 1e-6
            {
                continue;
            }
            result
                .entry(source.article)
                .or_default()
                .entry(source.primitive)
                .or_insert(triangle.surface as u8 & 0xf);
        }
        let mut entries = Vec::new();
        for (article_id, primitives) in result {
            let article = &articles[article_id];
            let name = article
                .level(tags::NAME)
                .map(|entry| assets.crp.entry_string(&assets.crp_data, entry))
                .transpose()?
                .unwrap_or_default();
            if let Some(entry) = article.level(tags::BASE)
                && crp_export::is_decorative(
                    &Base::parse(
                        assets.crp.entry_data(&assets.crp_data, entry)?,
                        entry.data_offset(),
                    )?,
                    &name,
                )
            {
                continue;
            }
            entries.extend(primitives.into_iter().map(|(primitive_id, surface_type)| {
                SurfaceEntry {
                    section: None,
                    article_id,
                    article_name: name.clone(),
                    primitive_id,
                    surface_type,
                    template_default: false,
                }
            }));
        }
        Ok(entries)
    }

    fn route_surfaces(
        &self,
        assignments: &[SurfaceAssignment],
        route: &Circuit,
    ) -> Result<Vec<SurfaceEntry>> {
        let count = route.slices()?.len();
        let mut surfaces = vec![1; count];
        circuit_gameplay::apply_surfaces(&mut surfaces, assignments)?;
        let articles = circuit_gameplay::generated_sections(self.road_geometry_source())?;
        surfaces
            .into_iter()
            .enumerate()
            .map(|(section, surface_type)| {
                let &((article_id, primitive_id), ref name) =
                    articles.get(&section).ok_or_else(|| GameplayError {
                        section: Some(section),
                        surface_type: Some(i64::from(surface_type)),
                        ..GameplayError::new(
                            "invalid_surface",
                            "The route section has no road primitive",
                        )
                    })?;
                Ok(SurfaceEntry {
                    section: Some(section),
                    article_id,
                    article_name: name.clone(),
                    primitive_id,
                    surface_type,
                    template_default: surface_type == 1,
                })
            })
            .collect()
    }

    pub(super) fn prepare_surfaces(
        &self,
        sections: &[SurfaceAssignment],
        primitives: &[PrimitiveSurfaceAssignment],
    ) -> Result<PreparedSurfaces> {
        if let Some(previous) = self.generated_circuit()? {
            let entries = self.route_surfaces(&previous.gameplay.surfaces, &previous)?;
            let mut surfaces = entries
                .iter()
                .map(|entry| entry.surface_type)
                .collect::<Vec<_>>();
            circuit_gameplay::apply_surfaces(&mut surfaces, sections)?;
            for edit in primitives {
                let entry = entries
                    .iter()
                    .find(|entry| {
                        (entry.article_id, entry.primitive_id)
                            == (edit.article_id, edit.primitive_id)
                    })
                    .ok_or_else(|| invalid_primitive(*edit))?;
                let section = entry.section.unwrap();
                circuit_gameplay::apply_surfaces(
                    &mut surfaces,
                    &[SurfaceAssignment {
                        first_section: section,
                        end_section: section + 1,
                        surface_type: edit.surface_type,
                    }],
                )?;
            }
            let mut route = (*previous).clone();
            route.gameplay.surfaces = circuit_gameplay::ranges(&surfaces);
            route.prepare_gameplay()?;
            let result = self.route_surfaces(&route.gameplay.surfaces, &route)?;
            let changed = entries.iter().map(|entry| entry.surface_type).ne(surfaces);
            let edit = if changed {
                self.prepared_route_edit(&previous, route)?
            } else {
                None
            };
            return Ok(PreparedSurfaces {
                edit,
                changed,
                surfaces: result,
            });
        }

        if let Some(section) = sections.first() {
            return Err(GameplayError {
                section: Some(section.first_section),
                surface_type: Some(section.surface_type),
                ..generated_required()
            }
            .into());
        }
        let mut entries = self.surface_map()?;
        let mut updated = (*self.gameplay).clone();
        let baseline = raw_surface_types(&self.track_geometry)?;
        let mut changed = false;
        for edit in primitives {
            let entry = entries
                .iter_mut()
                .find(|entry| {
                    (entry.article_id, entry.primitive_id) == (edit.article_id, edit.primitive_id)
                })
                .filter(|_| (0..=15).contains(&edit.surface_type))
                .ok_or_else(|| invalid_primitive(*edit))?;
            let surface = edit.surface_type as u8;
            if entry.surface_type != surface {
                changed = true;
                entry.surface_type = surface;
                let id = (entry.article_id, entry.primitive_id);
                if baseline.get(&id) == Some(&surface) {
                    updated.installed_surfaces.remove(&id);
                } else {
                    updated.installed_surfaces.insert(id, surface);
                }
            }
        }
        if changed && updated.installed_surfaces != self.gameplay.installed_surfaces {
            crp_export::write_surfaces(&self.track_geometry, &updated.installed_surfaces)?;
            let edit = Edit::Gameplay {
                before: Arc::clone(&self.gameplay),
                after: Arc::new(updated),
            };
            return Ok(PreparedSurfaces {
                edit: Some(edit),
                changed: true,
                surfaces: entries,
            });
        }
        Ok(PreparedSurfaces {
            edit: None,
            changed: false,
            surfaces: entries,
        })
    }

    pub(crate) fn set_start(
        &mut self,
        position: Option<Position>,
        direction: Option<Direction>,
    ) -> Result<(bool, StartSummary)> {
        let previous = self.generated_circuit()?.ok_or_else(generated_required)?;
        let mut route = (*previous).clone();
        if let Some(position) = position {
            route.gameplay.start_position = Some(position);
        }
        if let Some(direction) = direction {
            route.gameplay.direction = Some(direction);
        }
        let prepared = route.prepare_gameplay()?;
        let position = route
            .gameplay
            .start_position
            .unwrap_or(route.slices()?[0].center.to_array());
        let summary = StartSummary {
            position,
            direction: route.gameplay.direction.unwrap_or_default(),
            slice: prepared.start_slice,
        };
        Ok((self.commit_route(&previous, route)?, summary))
    }

    pub(crate) fn set_racing_line(
        &mut self,
        direction: Direction,
        points: Option<Vec<Position>>,
    ) -> Result<(bool, LineSummary)> {
        let previous = self.generated_circuit()?.ok_or_else(generated_required)?;
        let mut route = (*previous).clone();
        let explicit = points.is_some();
        let index = usize::from(direction == Direction::Backward);
        let line = if index == 0 {
            &mut route.gameplay.forward_line
        } else {
            &mut route.gameplay.backward_line
        };
        *line = points;
        let prepared = route.prepare_gameplay()?;
        let point_count = (prepared.lines[index].len() - 4) / 8;
        Ok((
            self.commit_route(&previous, route)?,
            LineSummary {
                direction,
                point_count,
                explicit,
            },
        ))
    }

    fn surface_geometry(
        &self,
        assignments: &[SurfaceAssignment],
        baseline: &Circuit,
    ) -> Result<Vec<u8>> {
        let count = baseline.slices()?.len();
        let mut before = vec![1; count];
        let mut after = before.clone();
        circuit_gameplay::apply_surfaces(&mut before, &baseline.gameplay.surfaces)?;
        circuit_gameplay::apply_surfaces(&mut after, assignments)?;
        let changed: Vec<_> = before
            .into_iter()
            .zip(after)
            .enumerate()
            .filter(|(_, (before, after))| before != after)
            .collect();
        if changed.is_empty() {
            return Ok(self.road_geometry_source().to_vec());
        }
        let sections = circuit_gameplay::generated_sections(self.road_geometry_source())?;
        let overrides = changed
            .into_iter()
            .map(|(index, (_, surface))| {
                let (id, _) = sections.get(&index).ok_or_else(|| GameplayError {
                    section: Some(index),
                    surface_type: Some(i64::from(surface)),
                    ..GameplayError::new("invalid_surface", "Route section has no road primitive")
                })?;
                Ok((*id, surface))
            })
            .collect::<Result<_>>()?;
        crp_export::write_surfaces(self.road_geometry_source(), &overrides)
    }

    pub(crate) fn inspect_native_road(
        &self,
        id: PrimitiveId,
    ) -> Result<crate::native_road::Inspection> {
        anyhow::ensure!(
            !self.is_generated_circuit() && self.circuit_road.is_none(),
            "Open a native track without an authored circuit; generated routes own their collision ribbon"
        );
        crate::native_road::inspect(&self.gameplay_geometry_bytes()?, id)
    }
    pub(crate) fn refine_native_road(
        &mut self,
        edits: Vec<crate::native_road::GridEdit>,
        commit: bool,
    ) -> Result<bool> {
        anyhow::ensure!(
            !self.is_generated_circuit() && self.circuit_road.is_none(),
            "Open a native track without an authored circuit; generated routes own their collision ribbon"
        );
        anyhow::ensure!(
            (1..=crate::native_road::MAX_BATCH).contains(&edits.len()),
            "expected 1..128 target grids"
        );
        let mut next = (*self.gameplay).clone();
        let mut seen = std::collections::BTreeSet::new();
        for edit in edits {
            let id = (edit.article_id, edit.primitive_id);
            anyhow::ensure!(seen.insert(id), "duplicate target {id:?}");
            anyhow::ensure!(
                !self
                    .geometry_objects()
                    .any(|o| o.source == crate::objects::MeshKey::Crp(id.0) && o.changed()),
                "target article also has a pending transform"
            );
            next.native_road.insert(id, edit);
        }
        crate::native_road::drop_unchanged(&self.track_geometry, &mut next.native_road)?;
        let changed = next.native_road != self.gameplay.native_road;
        if changed {
            crate::native_road::write(&self.track_geometry, &next.native_road)?;
        }
        if changed && commit {
            self.commit(Edit::Gameplay {
                before: Arc::clone(&self.gameplay),
                after: Arc::new(next),
            });
        }
        Ok(changed)
    }
    pub(super) fn gameplay_geometry_bytes(&self) -> Result<Vec<u8>> {
        let geometry = self.geometry_without_intro()?;
        crp_export::write_intro_cameras(geometry, &self.intro_cameras)
    }

    pub(super) fn geometry_without_intro(&self) -> Result<Vec<u8>> {
        let changed = if let Some(route) = &self.gameplay.route {
            let baseline = self.road_baseline()?;
            let geometry = self.route_geometry(route, &baseline)?;
            if self.gameplay.installed_surfaces.is_empty() {
                geometry
            } else {
                crp_export::write_surfaces(&geometry, &self.gameplay.installed_surfaces)?
            }
        } else if !self.gameplay.native_road.is_empty() {
            let geometry =
                crate::native_road::write(&self.track_geometry, &self.gameplay.native_road)?;
            if self.gameplay.installed_surfaces.is_empty() {
                geometry
            } else {
                crp_export::write_surfaces(&geometry, &self.gameplay.installed_surfaces)?
            }
        } else if !self.gameplay.installed_surfaces.is_empty() {
            crp_export::write_surfaces(&self.track_geometry, &self.gameplay.installed_surfaces)?
        } else {
            return self.geometry_bytes();
        };
        let edited = crp_export::write(&changed, &self.objects)?;
        let imported = crp_export::append_assets(&edited, &self.imports)?;
        self.append_mesh_assets(&imported)
    }

    fn route_geometry(&self, route: &Circuit, baseline: &Circuit) -> Result<Vec<u8>> {
        let slices = route.slices()?;
        let from = baseline.gameplay.start_slice(&slices);
        let to = route.gameplay.start_slice(&slices);
        let geometry = self.surface_geometry(&route.gameplay.surfaces, baseline)?;
        crp_export::rotate_circuit_slices(geometry, from, to, slices.len())
    }

    pub(super) fn collision_assets(&self, start_forward: Option<Scene>) -> Result<TrackAssets> {
        if self.track_geometry.is_empty() {
            return Err(GameplayError::new(
                "no_collision_data",
                "The active track has no CRP collision data",
            )
            .into());
        }
        let mut track = self.files.load_assets(&self.installation)?;
        track.crp_data =
            nfs_formats::refpack::maybe_decompress(&self.gameplay_geometry_bytes()?)?.into_owned();
        track.crp = Crp::parse(&track.crp_data)?;
        if let Some(scene) = start_forward {
            track.start_forward = Some(scene);
        }
        if let Some(route) = self.generated_circuit()? {
            track.reverse = route.gameplay.direction == Some(Direction::Backward);
            if track.reverse {
                track.start_backward = track.start_forward.clone();
            }
        }
        Ok(track)
    }

    pub(super) fn active_collision(&self) -> Result<(TrackAssets, TriangleGrid)> {
        let start_forward = if self.object_scene.is_some() {
            Some(Scene::parse(std::str::from_utf8(&self.scene_bytes()?)?)?)
        } else {
            None
        };
        let track = self.collision_assets(start_forward)?;
        let materials = track.materials()?;
        let geometry = track.build_geometry()?;
        let grid = geometry.collision_grid(20.0, &|material| {
            materials
                .get(usize::from(material))
                .map_or(0, |material| material.flags)
        });
        Ok((track, grid))
    }

    /// Collision triangles that cover `pivot`'s plan, with the addressed
    /// group's own scene placements left out.
    ///
    /// Other scene placements and the track's world collision stay in the
    /// candidate set. Collecting only the triangles that cover the pivot keeps
    /// the query independent of the full scene extent, so a far-away placement
    /// cannot force a dense grid allocation.
    pub(super) fn snap_candidates(
        &self,
        pivot: glam::Vec3,
        excluded: &[usize],
    ) -> Result<Vec<nfs_physics::collision::Triangle>> {
        let start_forward = if self.object_scene.is_some() {
            let source = self
                .object_scene
                .as_ref()
                .context("This track has no editable forward scene")?;
            let bytes =
                crate::objects::write_scn_without(source, self.scene_objects(), |object| {
                    excluded.contains(&object.id)
                })?;
            Some(Scene::parse(std::str::from_utf8(&bytes)?)?)
        } else {
            None
        };
        let track = self.collision_assets(start_forward)?;
        let materials = track.materials()?;
        let geometry = track.build_geometry()?;
        Ok(collision_probe::collision_triangles_near(
            &geometry, &materials, pivot,
        ))
    }

    pub(crate) fn probe_collision(
        &self,
        position: Position,
        velocity: Option<Position>,
        car_box: Option<CarBox>,
    ) -> Result<Vec<Probe>> {
        let edges = self.edges.as_ref().ok_or_else(|| {
            GameplayError::new("no_collision_data", "The active track has no EDG data")
        })?;
        let (assets, grid) = self.active_collision()?;
        collision_probe::probe(
            grid,
            edges,
            &assets.crp,
            &assets.crp_data,
            position,
            velocity,
            car_box,
        )
    }
}

fn raw_surface_types(original: &[u8]) -> Result<BTreeMap<PrimitiveId, u8>> {
    let bytes = nfs_formats::refpack::maybe_decompress(original)?;
    let crp = Crp::parse(&bytes)?;
    let materials = crp.materials(&bytes)?;
    let mut surfaces = BTreeMap::new();
    for (article_id, article) in crp.articles(&bytes)?.iter().enumerate() {
        for (primitive_id, primitive) in crp
            .article_geometry(&bytes, article)?
            .primitives
            .iter()
            .enumerate()
        {
            if let Some(material) = materials.get(usize::from(primitive.material)) {
                surfaces.insert((article_id, primitive_id), material.flags as u8 & 0xf);
            }
        }
    }
    Ok(surfaces)
}

fn invalid_primitive(edit: PrimitiveSurfaceAssignment) -> GameplayError {
    GameplayError {
        surface_type: Some(edit.surface_type),
        article_id: Some(edit.article_id),
        primitive_id: Some(Box::new(edit.primitive_id)),
        ..GameplayError::new(
            "invalid_surface",
            format!(
                "Invalid surface {} for article {} primitive {}",
                edit.surface_type, edit.article_id, edit.primitive_id
            ),
        )
    }
}

fn generated_required() -> GameplayError {
    GameplayError::new(
        "generated_circuit_required",
        "Open a generated circuit to edit route gameplay",
    )
}
