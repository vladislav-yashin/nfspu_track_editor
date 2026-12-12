use super::Document;
use crate::{
    circuit::Circuit,
    circuit_gameplay::{Gameplay, GameplayError},
    collision_edges::{HEADER_SIZE, RECORD_SIZE},
    crp_export, validation,
};
use anyhow::{Result, ensure};

/// Whether the caller explicitly supplied replacement ranges, including empty
/// ranges. An inherited range cannot be carried across a slice-count change.
#[derive(Default)]
pub struct IndexedReplacements {
    pub surfaces: bool,
    pub left_barrier_gaps: bool,
    pub right_barrier_gaps: bool,
}

pub struct CircuitUpdateGameplay {
    /// Current gameplay with only the explicitly requested replacements applied.
    pub effective: Gameplay,
    pub indexed: IndexedReplacements,
}

pub struct PreparedCircuitUpdate {
    pub route: Circuit,
    pub slice_count: usize,
    /// Base CRP with authored article IDs and material bindings retained.
    /// Keep the document objects, placements and imports layered over this CRP.
    pub geometry: Vec<u8>,
    pub edges: Vec<u8>,
}

impl Document {
    /// Prepares a detached update, without modifying the document or any files.
    /// Only the shape is taken from `route`. Gameplay defaults to the current
    /// authored settings; callers with explicit gameplay changes pass those
    /// separately.
    pub fn preflight_circuit_update(
        &self,
        mut route: Circuit,
        gameplay: Option<CircuitUpdateGameplay>,
    ) -> Result<Option<PreparedCircuitUpdate>> {
        let marker_path = self.files.marker();
        let marker_error = |detail: &str| {
            GameplayError::new(
                "invalid_circuit_marker",
                format!("Circuit marker {}: {detail}", marker_path.display()),
            )
        };
        let baseline = self
            .base_circuit()
            .map_err(|error| marker_error(&format!("cannot read the route ({error:#})")))?
            .ok_or_else(|| marker_error("open a circuit with its generated route marker"))?;
        ensure!(
            baseline.id == self.files.id,
            marker_error("track ID does not match the active document")
        );
        let current = self.gameplay.route.as_deref().unwrap_or(&baseline);
        route.id.clone_from(&current.id);
        route.use_imported_road = current.use_imported_road;
        let replacements = if let Some(gameplay) = gameplay {
            route.gameplay = gameplay.effective;
            gameplay.indexed
        } else {
            route.gameplay.clone_from(&current.gameplay);
            IndexedReplacements::default()
        };
        let current_slices = current
            .slices()
            .map_err(|error| marker_error(&format!("invalid current route ({error:#})")))?;
        let slices = route.slices().map_err(|error| {
            GameplayError::new(
                "invalid_circuit_route",
                format!("Replacement route: {error:#}"),
            )
        })?;
        preserve_indexed(
            current,
            &mut route,
            current_slices.len() != slices.len(),
            replacements,
        )?;
        if current_slices == slices && current.gameplay == route.gameplay {
            return Ok(None);
        }

        let road = route.prepare_road_for_slices(slices)?;
        let previous = current.gameplay.prepare(&current_slices)?;
        self.check_regenerated_edges(&previous.edges)?;
        let geometry_error = |error: anyhow::Error| {
            GameplayError::new(
                "circuit_geometry_dependency",
                format!(
                    "Cannot rebuild road geometry in {}: {error:#}",
                    self.files.geometry.display()
                ),
            )
        };
        let rebuilt = road
            .geometry(&self.track_geometry)
            .map_err(geometry_error)?;
        let rebuilt = if route.use_imported_road {
            rebuilt
        } else {
            crp_export::static_circuit(&rebuilt, &route.id, &[], false)
                .map_err(geometry_error)?
                .0
        };
        let geometry = crp_export::replace_circuit_road(
            &self.track_geometry,
            &rebuilt,
            &current_slices,
            &self.objects,
            &self.gameplay.installed_surfaces,
        )
        .map_err(|error| {
            if error.is::<GameplayError>() {
                error
            } else {
                geometry_error(error).into()
            }
        })?;
        if route.use_imported_road {
            let visual_error = |error: anyhow::Error| {
                GameplayError::new(
                    "circuit_visual_road",
                    format!("Cannot verify placed visual road articles: {error:#}"),
                )
            };
            let effective = crp_export::write(&geometry, &self.objects).map_err(visual_error)?;
            let effective =
                crp_export::append_assets(&effective, &self.imports).map_err(visual_error)?;
            let (visual_geometry, _) =
                crp_export::static_circuit(&effective, &route.id, &self.objects, true)
                    .map_err(visual_error)?;
            validation::check_rebuilt_visual_road(&road.slices, &visual_geometry)?;
        }
        Ok(Some(PreparedCircuitUpdate {
            route,
            slice_count: road.slices.len(),
            geometry,
            edges: road.gameplay.edges,
        }))
    }

    fn check_regenerated_edges(&self, generated: &[u8]) -> Result<()> {
        let edge_error = |detail: &str| GameplayError::new("circuit_edge_override", detail);
        let serialized = self
            .edges
            .as_ref()
            .ok_or_else(|| edge_error("The generated EDG edge resource is missing"))?
            .serialize()
            .map_err(|error| edge_error(&format!("Cannot verify EDG edge records: {error:#}")))?;
        if serialized != generated {
            let offset = serialized
                .iter()
                .zip(generated)
                .position(|(active, generated)| active != generated)
                .unwrap_or(serialized.len().min(generated.len()));
            let edge_id = offset
                .checked_sub(HEADER_SIZE)
                .map(|offset| offset / RECORD_SIZE);
            let record = edge_id.map_or_else(|| "header".to_owned(), |id| format!("edge {id}"));
            return Err(GameplayError {
                edge_id: edge_id.map(Box::new),
                ..edge_error(&format!(
                    "EDG {record} differs from the generated barriers; restore the generated EDG or express the edit as route barrier settings"
                ))
            }
            .into());
        }
        Ok(())
    }
}

fn preserve_indexed(
    current: &Circuit,
    route: &mut Circuit,
    resized: bool,
    replacements: IndexedReplacements,
) -> Result<()> {
    if !replacements.surfaces {
        if resized && let Some(surface) = current.gameplay.surfaces.first() {
            return Err(GameplayError {
                section: Some(surface.first_section),
                surface_type: Some(surface.surface_type),
                ..GameplayError::new(
                    "circuit_indexed_surface",
                    format!(
                        "Surface assignment on sections {}..{} references the old slice count; supply replacement surfaces",
                        surface.first_section, surface.end_section
                    ),
                )
            }
            .into());
        }
        route
            .gameplay
            .surfaces
            .clone_from(&current.gameplay.surfaces);
    }
    let active = &current.gameplay;
    for (field, replaced, source, target) in [
        (
            "left_barrier_gaps",
            replacements.left_barrier_gaps,
            &active.left_barrier_gaps,
            &mut route.gameplay.left_barrier_gaps,
        ),
        (
            "right_barrier_gaps",
            replacements.right_barrier_gaps,
            &active.right_barrier_gaps,
            &mut route.gameplay.right_barrier_gaps,
        ),
    ] {
        if replaced {
            continue;
        }
        if resized && let Some(gap) = source.first() {
            return Err(GameplayError {
                section: Some(gap.first_section),
                ..GameplayError::new(
                    "circuit_indexed_barrier_gap",
                    format!(
                        "{field} on sections {}..{} references the old slice count; supply replacement {field}",
                        gap.first_section, gap.end_section
                    ),
                )
            }
            .into());
        }
        target.clone_from(source);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::tests::{oval, raw_road_geometry},
        circuit_gameplay::{Direction, SectionRange, SurfaceAssignment},
        collision_edges::{CollisionEdges, EdgeReplacement},
        crp_export::{NewPart, copy_parts, primitive_parts, sort_parts, write_circuit},
        document::{ObjectEdit, track_fixture},
        objects::{LibraryAsset, MeshKey, read_crp},
        track_geometry::tests::decode_articles,
    };
    use nfs_assets::track::TrackGeometry;
    use nfs_formats::{
        crp::{Crp, tags},
        scn::Scene,
    };
    use std::{fs, path::Path};

    fn generated_geometry(route: &Circuit) -> Vec<u8> {
        crp_export::static_circuit(&raw_road_geometry(route), &route.id, &[], false)
            .unwrap()
            .0
    }

    fn document(root: &Path, route: &Circuit) -> Document {
        document_with_geometry(root, route, generated_geometry(route))
    }

    fn document_with_geometry(root: &Path, route: &Circuit, geometry: Vec<u8>) -> Document {
        let mut files = track_fixture();
        files.id.clone_from(&route.id);
        let marker = root.join(files.marker());
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(marker, serde_json::to_vec(route).unwrap()).unwrap();
        let mut document =
            Document::new(root.to_owned(), files, vec![], &Scene::parse("").unwrap()).unwrap();
        let crp = Crp::parse(&geometry).unwrap();
        let (world, _) = decode_articles(&crp, &geometry);
        let track = TrackGeometry {
            world,
            ..Default::default()
        };
        let mut objects = Vec::new();
        read_crp(&crp, &geometry, &track, &mut objects).unwrap();
        document.load_objects(objects, Some(vec![]), geometry);
        document.edges =
            Some(CollisionEdges::parse(route.prepare_gameplay().unwrap().edges).unwrap());
        document
    }

    fn resized(route: &Circuit) -> Circuit {
        let mut route = route.clone();
        for point in &mut route.centerline {
            point[0] *= 1.3;
            point[2] *= 1.3;
        }
        route
    }

    fn reject(document: &Document, route: Circuit, code: &str) -> anyhow::Error {
        let revision = document.revision();
        let error = document
            .preflight_circuit_update(route, None)
            .err()
            .expect("update must be rejected");
        assert_eq!(
            error.downcast_ref::<GameplayError>().unwrap().code,
            code,
            "{error:#}"
        );
        assert_eq!(document.revision(), revision);
        error
    }

    #[test]
    fn authored_racing_lines_use_the_regenerated_corridor_and_slice_count() {
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let mut document = document(root.path(), &original);
        let points = original
            .slices()
            .unwrap()
            .iter()
            .map(|slice| slice.center.to_array())
            .collect::<Vec<_>>();
        for direction in [Direction::Forward, Direction::Backward] {
            document
                .set_racing_line(direction, Some(points.clone()))
                .unwrap();
            let mut shifted = original.clone();
            for point in &mut shifted.centerline {
                point[1] += 3.0;
            }
            for proposed in [shifted, resized(&original)] {
                let error = reject(&document, proposed, "invalid_racing_line");
                assert!(error.to_string().contains(&format!("{direction:?} line")));
                assert!(
                    error
                        .downcast_ref::<GameplayError>()
                        .unwrap()
                        .point_index
                        .is_some()
                );
            }
            let mut widened = original.clone();
            widened.width = Some(18.0);
            assert!(
                document
                    .preflight_circuit_update(widened, None)
                    .unwrap()
                    .is_some()
            );
            document.set_racing_line(direction, None).unwrap();
        }
    }

    #[test]
    fn indexed_gameplay_needs_explicit_replacements_only_when_resized() {
        let root = tempfile::tempdir().unwrap();
        let mut original = oval();
        original.gameplay.left_barrier_gaps.push(SectionRange {
            first_section: 7,
            end_section: 8,
        });
        let mut document = document(root.path(), &original);
        let assignment = SurfaceAssignment {
            first_section: 3,
            end_section: 5,
            surface_type: 2,
        };
        let edit = document
            .prepare_surfaces(&[assignment], &[])
            .unwrap()
            .edit
            .unwrap();
        document.commit(edit);
        let current = document.generated_circuit().unwrap().unwrap();
        let mut widened = (*current).clone();
        widened.width = Some(18.0);
        let prepared = document
            .preflight_circuit_update(widened, None)
            .unwrap()
            .unwrap();
        assert_eq!(prepared.route.gameplay.surfaces, [assignment]);
        assert_eq!(
            prepared.route.gameplay.left_barrier_gaps,
            original.gameplay.left_barrier_gaps
        );
        let proposed = resized(&current);
        let error = reject(&document, proposed.clone(), "circuit_indexed_surface");
        assert_eq!(
            error.downcast_ref::<GameplayError>().unwrap().section,
            Some(3)
        );
        let mut effective = current.gameplay.clone();
        effective.surfaces.clear();
        let replacements = CircuitUpdateGameplay {
            effective: effective.clone(),
            indexed: IndexedReplacements {
                surfaces: true,
                ..Default::default()
            },
        };
        let error = document
            .preflight_circuit_update(proposed.clone(), Some(replacements))
            .err()
            .unwrap();
        assert!(error.to_string().contains("left_barrier_gaps"));
        effective.left_barrier_gaps.clear();
        effective.surfaces.push(assignment);
        let prepared = document
            .preflight_circuit_update(
                proposed,
                Some(CircuitUpdateGameplay {
                    effective,
                    indexed: IndexedReplacements {
                        surfaces: true,
                        left_barrier_gaps: true,
                        ..Default::default()
                    },
                }),
            )
            .unwrap()
            .unwrap();
        assert_ne!(prepared.slice_count, original.slices().unwrap().len());
        assert_eq!(prepared.route.gameplay.surfaces, [assignment]);
        assert!(prepared.route.gameplay.left_barrier_gaps.is_empty());
    }

    #[test]
    fn edge_replacements_and_topology_changes_name_the_conflicting_record() {
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let mut document = document(root.path(), &original);
        let proposed = resized(&original);
        document
            .replace_edges(&[EdgeReplacement {
                id: 3,
                endpoints: None,
                material: Some(0x20),
            }])
            .unwrap();
        let error = reject(&document, proposed.clone(), "circuit_edge_override");
        assert_eq!(
            error
                .downcast_ref::<GameplayError>()
                .unwrap()
                .edge_id
                .as_deref()
                .copied(),
            Some(3)
        );
        document.edges =
            Some(CollisionEdges::parse(original.prepare_gameplay().unwrap().edges).unwrap());
        document.delete_edges(&[7]).unwrap();
        let error = reject(&document, proposed, "circuit_edge_override");
        assert_eq!(
            error
                .downcast_ref::<GameplayError>()
                .unwrap()
                .edge_id
                .as_deref()
                .copied(),
            Some(7)
        );
    }

    #[test]
    fn primitive_overrides_and_saved_mesh_changes_name_the_road_primitive() {
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let mut document = document(root.path(), &original);
        std::sync::Arc::make_mut(&mut document.gameplay)
            .installed_surfaces
            .insert((0, 3), 2);
        let proposed = resized(&original);
        let error = reject(
            &document,
            proposed.clone(),
            "circuit_primitive_surface_override",
        );
        let error = error.downcast_ref::<GameplayError>().unwrap();
        assert_eq!(
            (error.article_id, error.primitive_id.as_deref().copied()),
            (Some(0), Some(3))
        );
        std::sync::Arc::make_mut(&mut document.gameplay)
            .installed_surfaces
            .clear();

        let mut shifted = original;
        for point in &mut shifted.centerline {
            point[1] += 1.0;
        }
        document.track_geometry = generated_geometry(&shifted);
        let error = reject(&document, proposed, "circuit_mesh_override");
        assert!(error.to_string().contains("section 0, primitive 0"));
        let error = error.downcast_ref::<GameplayError>().unwrap();
        assert_eq!(
            (
                error.article_id,
                error.section,
                error.primitive_id.as_deref().copied()
            ),
            (Some(0), Some(0), Some(0))
        );
    }

    #[test]
    fn generated_visual_articles_follow_road_growth_and_shrinkage() {
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let grown = resized(&original);
        let [grown_count, original_count] =
            [(&original, &grown), (&grown, &original)].map(|(current, proposed)| {
                let document = document(root.path(), current);
                let prepared = document
                    .preflight_circuit_update(proposed.clone(), None)
                    .unwrap()
                    .unwrap();
                assert_eq!(prepared.edges, proposed.prepare_gameplay().unwrap().edges);
                let rebuilt = Crp::parse(&prepared.geometry).unwrap();
                let articles = rebuilt.articles(&prepared.geometry).unwrap();
                let expected_bytes = generated_geometry(proposed);
                let expected = Crp::parse(&expected_bytes).unwrap();
                let expected_articles = expected.articles(&expected_bytes).unwrap();
                let expected_materials = expected.materials(&expected_bytes).unwrap();
                let rebuilt_materials = rebuilt.materials(&prepared.geometry).unwrap();
                assert_eq!(articles.len(), expected_articles.len());
                let mut visuals = 0;
                for (actual, expected_article) in articles.iter().zip(&expected_articles) {
                    let actual = rebuilt
                        .article_geometry(&prepared.geometry, actual)
                        .unwrap();
                    let expected = expected
                        .article_geometry(&expected_bytes, expected_article)
                        .unwrap();
                    assert_eq!(actual.name, expected.name);
                    if actual.name.starts_with("Circuit surface ") {
                        visuals += 1;
                        assert_eq!(actual.base.unwrap().flags, crate::circuit::VISUAL_FLAGS);
                        assert_eq!(actual.primitives.len(), expected.primitives.len());
                        for (actual, expected) in actual.primitives.iter().zip(&expected.primitives)
                        {
                            assert_eq!(actual.positions, expected.positions);
                            assert_eq!(actual.vertex_indices, expected.vertex_indices);
                            let actual_material = &rebuilt_materials[usize::from(actual.material)];
                            let expected_material =
                                &expected_materials[usize::from(expected.material)];
                            assert_eq!(actual_material.texture, expected_material.texture);
                            assert_eq!(actual_material.flags, expected_material.flags);
                        }
                    }
                }
                assert!(visuals > 0);
                articles.len()
            });
        assert!(grown_count > original_count);
    }

    #[test]
    fn moved_generated_visual_object_blocks_preflight() {
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let mut document = document(root.path(), &original);
        let object = document
            .objects()
            .find(|object| object.name.starts_with("Circuit surface "))
            .unwrap();
        let MeshKey::Crp(article_id) = object.source else {
            panic!("generated visual must come from the CRP");
        };
        let mut position = object.transform.position;
        position[1] += 1.0;
        document
            .edit_object(object.id, ObjectEdit::Move(position))
            .unwrap();
        let error = reject(&document, resized(&original), "circuit_mesh_override");
        assert!(error.to_string().contains("has a direct road mesh edit"));
        assert_eq!(
            error.downcast_ref::<GameplayError>().unwrap().article_id,
            Some(article_id)
        );
    }

    /// Fixture with the generated ribbon duplicated as one placeable mesh per
    /// road article. The instances can be positioned independently of collision.
    fn visual_fixture(road: &[u8]) -> (Vec<u8>, Vec<LibraryAsset>) {
        let crp = Crp::parse(road).unwrap();
        let articles = crp.articles(road).unwrap();
        let mut runs: Vec<_> = articles
            .iter()
            .map(|article| copy_parts(&crp, road, &article.parts).unwrap())
            .collect();
        let mut assets = Vec::new();
        for (index, article) in articles.iter().enumerate() {
            let geometry = crp.article_geometry(road, article).unwrap();
            let name = format!("Authored ribbon {index}");
            let fourcc = format!("I{index:03}");
            let tag = u32::from_le_bytes(fourcc.as_bytes().try_into().unwrap());
            assets.push(LibraryAsset {
                tag,
                name: name.clone(),
                fourcc,
            });
            let mut base = crp
                .entry_data(road, article.level(tags::BASE).unwrap())
                .unwrap()
                .to_vec();
            base[..4].copy_from_slice(&0x8650u32.to_le_bytes());
            base[68..72].copy_from_slice(&tag.to_le_bytes());
            let mut parts = vec![
                NewPart::level(tags::BASE, base),
                NewPart::level(tags::NAME, format!("{name}\0").into_bytes()),
            ];
            parts.extend(primitive_parts(&geometry.primitives).unwrap());
            sort_parts(&mut parts[2..]);
            runs.push(parts);
        }
        let levels = crp
            .level
            .iter()
            .filter(|entry| !entry.is_level(tags::ARTI))
            .chain(&crp.material_entries);
        (
            write_circuit(runs, copy_parts(&crp, road, levels).unwrap()).unwrap(),
            assets,
        )
    }

    #[test]
    fn visual_road_must_cover_the_ribbon_without_moving_authored_placements() {
        let root = tempfile::tempdir().unwrap();
        let mut original = oval();
        original.use_imported_road = true;
        let raw = raw_road_geometry(&original);
        let (geometry, assets) = visual_fixture(&raw);
        let mut document = document_with_geometry(root.path(), &original, geometry.clone());
        document.assets = assets.clone();
        for asset in &assets {
            document
                .create_object(asset.tag, [0.0; 3], [0.0; 3])
                .unwrap();
        }
        let unrelated = document
            .create_object(assets[0].tag, [700.0, 0.0, 300.0], [0.0, 90.0, 0.0])
            .unwrap()
            .object
            .unwrap()
            .id;
        let placement = document.object(unrelated).unwrap().clone();
        let scene = document.scene_bytes().unwrap();
        let mut widened = original.clone();
        widened.width = Some(18.0);
        let error = reject(&document, widened, "circuit_visual_coverage");
        assert!(error.to_string().contains("Authored ribbon"));
        assert!(
            error
                .downcast_ref::<GameplayError>()
                .unwrap()
                .position
                .is_some()
        );

        let mut narrowed = original.clone();
        narrowed.width = Some(10.0);
        let prepared = document
            .preflight_circuit_update(narrowed, None)
            .unwrap()
            .unwrap();
        let before = Crp::parse(&geometry).unwrap();
        let after = Crp::parse(&prepared.geometry).unwrap();
        let a = before.articles(&geometry).unwrap();
        let b = after.articles(&prepared.geometry).unwrap();
        let id = a.len() - assets.len();
        for (old, new) in a[id..].iter().zip(&b[id..]) {
            assert_eq!(old.parts.len(), new.parts.len());
            for (old, new) in old.parts.iter().zip(&new.parts) {
                assert_eq!(
                    before.entry_data(&geometry, old).unwrap(),
                    after.entry_data(&prepared.geometry, new).unwrap(),
                );
            }
        }
        assert_eq!(document.scene_bytes().unwrap(), scene);
        assert_eq!(
            document.object(unrelated).unwrap().source,
            MeshKey::Scn(assets[0].tag)
        );
        assert_eq!(
            document.object(unrelated).unwrap().transform,
            placement.transform
        );

        let mut shorter = original.clone();
        for point in &mut shorter.centerline {
            point[0] *= 0.6;
            point[2] *= 0.6;
        }
        let error = reject(&document, shorter, "circuit_article_id_conflict");
        assert_eq!(
            error.downcast_ref::<GameplayError>().unwrap().article_id,
            Some(id)
        );
        assert!(error.to_string().contains("Authored ribbon 0"));

        let mut equivalent = original.clone();
        equivalent.centerline.push(original.centerline[0]);
        assert!(
            document
                .preflight_circuit_update(equivalent, None)
                .unwrap()
                .is_none()
        );
        assert_eq!(document.geometry_bytes().unwrap(), geometry);
    }
}
