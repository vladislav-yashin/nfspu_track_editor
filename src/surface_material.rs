//! Local surface-material assignment for one placed visual.
//!
//! `assign_texture` changes which existing track texture one placement samples
//! without touching the source CRP or any other placement. A material is never
//! modified in place: the source record is copied with only its texture FourCC
//! changed, and the copy is reused when an identical record already exists or
//! when several faces request the same copy.
//!
//! Primitive bindings are partitioned at the CRP record level. Source
//! primitives keep their order, flags, view keys, colours and UV streams; a run
//! is split only where the assigned material changes, so winding and draw
//! order are unchanged. Faces outside the selection keep the original material
//! slot and record. Normals are kept when the source stream is parallel to its
//! positions and omitted otherwise, matching the private writer's no-fabricated-
//! attributes rule.
//!
//! `edit_uv` rewrites corner UVs in the decoded mesh's corner order. Position
//! and normal indices are never rebuilt; when a changed corner shares its UV
//! index with another corner, the UV stream gains a new entry for the changed
//! corner so every other corner keeps its value. Absolute values are stored
//! unchanged, including coordinates outside `[0, 1]` that tile a repeating
//! material.
//!
//! Only placed visual library articles are addressable, through the same
//! revision-scoped snapshot as `mesh_edit`. The module is the resolution,
//! partition and UV-edit layer: viewport binding refresh, object texture
//! discovery, MCP tools and staging build on it later.

use crate::{
    mesh_edit::{DecodedMesh, PlacementMesh},
    textures::{Replacements, TextureCatalog},
};
use anyhow::{Context, Result};
use glam::Vec3;
use nfs_formats::crp::{
    ArticleGeometry, Crp, CrpEntry, Material, Primitive, RenderMethod, prim_type, tags,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Largest number of split primitive runs one assignment may produce.
///
/// This is the private-asset part budget used by `mesh_edit`; it stays below
/// the format's `u16` part index.
pub const MAX_SURFACE_PRIMITIVES: usize = crate::mesh_edit::MAX_MESH_PRIMITIVES;

/// Most positions one split run may address through its `u8` vertex indices.
const MAX_PRIMITIVE_VERTICES: usize = u8::MAX as usize;
/// Most distinct UVs one split run may address through its `u8` UV indices.
const MAX_PRIMITIVE_UVS: usize = u8::MAX as usize;
/// Most corners one split run may carry, matching the private writer's colour
/// stream bound.
const MAX_PRIMITIVE_CORNERS: usize = 4_096;
/// Material slots are addressed by a `u16`, so the table can hold this many
/// records before `crp_export` cannot allocate another index.
const MAX_MATERIAL_SLOTS: usize = u16::MAX as usize + 1;
/// Largest number of corner UV changes accepted in one batch, matching the
/// mesh edit operation bound.
pub const MAX_UV_EDITS: usize = crate::mesh_edit::MAX_MESH_OPERATIONS;
const CORNERS_PER_POLYGON: usize = 3;
/// Byte range of the texture FourCC inside a `mt` record.
const TEXTURE_START: usize = 40;
const TEXTURE_END: usize = 44;

/// Structured texture-resolution, target or budget failure.
///
/// `code`, `message` and the optional fields are serialized directly so an MCP
/// handler can return the identified target, material or limit without parsing
/// the message.
#[derive(Clone, Debug, Serialize)]
pub struct SurfaceError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub polygon_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub article_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primitive_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<u64>,
}

impl SurfaceError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            object_id: None,
            mesh_id: None,
            polygon_id: None,
            corner: None,
            article_index: None,
            primitive_index: None,
            material: None,
            texture: None,
            reason: None,
            limit: None,
            max: None,
            found: None,
        }
    }

    fn for_mesh(
        code: &'static str,
        placement: &PlacementMesh,
        mesh: &DecodedMesh,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            object_id: Some(placement.object_id),
            mesh_id: Some(mesh.mesh_id),
            article_index: Some(mesh.article_index),
            reason: Some(reason),
            ..Self::new(code, message)
        }
    }

    fn for_polygon(
        code: &'static str,
        placement: &PlacementMesh,
        mesh: &DecodedMesh,
        polygon_id: usize,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            polygon_id: Some(polygon_id),
            primitive_index: mesh
                .polygons
                .get(polygon_id)
                .map(|polygon| polygon.primitive_index),
            ..Self::for_mesh(code, placement, mesh, reason, message)
        }
    }

    fn for_material(
        code: &'static str,
        placement: &PlacementMesh,
        mesh: &DecodedMesh,
        polygon_id: usize,
        material: u16,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            material: Some(material),
            ..Self::for_polygon(code, placement, mesh, polygon_id, reason, message)
        }
    }

    fn for_texture(
        code: &'static str,
        name: &str,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            texture: Some(name.to_owned()),
            reason: Some(reason),
            ..Self::new(code, message)
        }
    }

    fn for_limit(
        placement: &PlacementMesh,
        mesh: &DecodedMesh,
        polygon_id: usize,
        limit: &'static str,
        max: usize,
        found: usize,
    ) -> Self {
        Self {
            limit: Some(limit),
            max: Some(max as u64),
            found: Some(found as u64),
            ..Self::for_polygon(
                "limit_exceeded",
                placement,
                mesh,
                polygon_id,
                limit,
                format!("{limit} count {found} exceeds the {max}-entry local-material limit"),
            )
        }
    }
}

impl std::fmt::Display for SurfaceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SurfaceError {}

/// Which faces of one placement receive the texture.
///
/// A polygon target names its mesh and polygon explicitly, so a stale address
/// cannot silently retarget a different triangle.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SurfaceTarget {
    Placement,
    Polygon { mesh_id: usize, polygon_id: usize },
}

/// One texture resolved against the current FSH catalog.
///
/// `index` counts catalog entries after pending imports were registered, so it
/// is stable only while the document context is unchanged. `has_alpha`
/// accounts for pending pixel replacements as well as the archive pixels.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ResolvedTexture {
    pub name: String,
    pub index: usize,
    pub has_alpha: bool,
}

/// The effective CRP tables one placement was decoded from.
///
/// Callers build this from the same snapshot they inspected. The material
/// records are read-only: assignment copies them rather than editing them.
pub struct SurfaceSource<'a> {
    pub crp: &'a Crp,
    pub bytes: &'a [u8],
    pub materials: Vec<Material>,
    pub methods: Vec<RenderMethod>,
}

impl<'a> SurfaceSource<'a> {
    pub fn new(crp: &'a Crp, bytes: &'a [u8]) -> Result<Self> {
        let materials = crp
            .materials(bytes)
            .context("Cannot decode the effective CRP materials")?;
        let methods = crp
            .render_methods(bytes)
            .context("Cannot decode the effective CRP render methods")?;
        Ok(Self {
            crp,
            bytes,
            materials,
            methods,
        })
    }
}

/// One new material record copied from a source slot.
///
/// The raw `data` differs from the source record only in the texture FourCC.
/// Existing byte-identical records are reused instead of copied, so they do
/// not appear here.
#[derive(Clone, Debug, Serialize)]
pub struct SurfaceMaterialCopy {
    pub slot: u16,
    pub source_slot: u16,
    pub texture: String,
    #[serde(skip)]
    pub data: Vec<u8>,
    #[serde(skip)]
    pub kind: u8,
    #[serde(skip)]
    pub count: u32,
}

/// One contiguous run of triangles that shares a material slot after
/// partitioning.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SurfaceRun {
    pub source_primitive: usize,
    pub material: u16,
    pub first_triangle: usize,
    pub triangles: usize,
    pub polygons: Vec<usize>,
}

/// One material record referenced by an edited surface article.
///
/// The record is copied from the effective source snapshot, or from a planned
/// material copy. `slot` is the material reference stored in the output
/// geometry; serialization maps it again when other private assets already
/// appended identical records.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceMaterialRecord {
    pub slot: u16,
    pub texture: String,
    pub kind: u8,
    pub count: u32,
    pub data: Vec<u8>,
}

/// Result of one local texture assignment.
///
/// `mesh` and `geometry` are absent for a no-op, so an unchanged request never
/// runs packing or budget checks. `runs` preserves the source primitive order
/// and the triangle order inside every split run.
#[derive(Debug, Serialize)]
pub struct SurfaceAssignment {
    pub object_id: usize,
    pub mesh_id: usize,
    pub target: SurfaceTarget,
    pub texture: ResolvedTexture,
    pub changed: bool,
    pub changed_faces: usize,
    pub runs: Vec<SurfaceRun>,
    pub material_copies: Vec<SurfaceMaterialCopy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<crate::mesh_edit::MeshAssetSummary>,
    #[serde(skip)]
    pub material_records: Vec<SurfaceMaterialRecord>,
    #[serde(skip)]
    pub mesh: Option<DecodedMesh>,
    #[serde(skip)]
    pub geometry: Option<ArticleGeometry>,
}

/// One absolute UV0 update for an ordered polygon corner.
///
/// The address follows the decoded mesh: `polygon_id` is the inspected polygon
/// ID and `corner` is its ordered corner index 0 through 2. Values outside
/// `[0, 1]` are kept, so a repeating material keeps its tiling coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct UvEdit {
    pub polygon_id: usize,
    pub corner: usize,
    pub uv: [f32; 2],
}

/// Result of one corner UV batch.
///
/// `mesh` and `geometry` are absent for a no-op, so an unchanged request never
/// runs article decoding or budget checks. A changed corner that shared its UV
/// index receives a new entry in the primitive UV stream; other corners keep
/// their index and value.
#[derive(Debug, Serialize)]
pub struct SurfaceUvEdit {
    pub object_id: usize,
    pub mesh_id: usize,
    pub changed: bool,
    pub changed_corners: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<crate::mesh_edit::MeshAssetSummary>,
    #[serde(skip)]
    pub material_records: Vec<SurfaceMaterialRecord>,
    #[serde(skip)]
    pub mesh: Option<DecodedMesh>,
    #[serde(skip)]
    pub geometry: Option<ArticleGeometry>,
}

/// Checks that a decoded placement still matches the source article it was
/// inspected from.
///
/// The document builds [`SurfaceSource`] and the placement from one geometry
/// snapshot. Verifying every writable corner before a write closes the
/// remaining desynchronization path: positions and corner UVs are compared bit
/// for bit, so a stale or differently sourced placement is rejected instead of
/// being partially rewritten. Meshes the surface writer would reject for an
/// unsupported UV layout are skipped; the write path reports that layout
/// separately. This is an internal invariant, not a user-facing request error.
pub fn verify_source_snapshot(source: &SurfaceSource<'_>, placement: &PlacementMesh) -> Result<()> {
    let articles = source
        .crp
        .articles(source.bytes)
        .context("Cannot list the CRP articles of the effective track geometry")?;
    for mesh in &placement.meshes {
        // Layouts the surface layer cannot write are rejected later with a
        // specific diagnostic; they do not need a corner check here.
        if mesh.write_blocker().is_some() {
            continue;
        }
        let article = articles.get(mesh.article_index).ok_or_else(|| {
            SurfaceError::for_mesh(
                "internal_error",
                placement,
                mesh,
                "article",
                format!(
                    "Mesh {} references CRP article {}, which is outside the {} source articles",
                    mesh.mesh_id,
                    mesh.article_index,
                    articles.len()
                ),
            )
        })?;
        let geometry = source
            .crp
            .article_geometry(source.bytes, article)
            .context("Cannot decode the source geometry of a placement")?;
        uv_corner_addresses(placement, mesh, &geometry)?;
    }
    Ok(())
}

/// Document-layer entry points for local surface edits.
///
/// The surface module owns resolution, partitioning and UV rewriting. The
/// document implementation owns private copy-on-write assets, history and the
/// effective texture/material bindings; the MCP layer reaches the same methods
/// through this trait.
pub trait SurfaceEditDocument {
    fn assign_texture(
        &mut self,
        object_id: usize,
        target: SurfaceTarget,
        texture: &str,
    ) -> Result<SurfaceAssignment>;
    fn edit_uv(
        &mut self,
        object_id: usize,
        mesh_id: usize,
        edits: &[UvEdit],
    ) -> Result<SurfaceUvEdit>;
}

/// Resolves one existing or pending track texture name.
///
/// A pending import is visible once its asset is registered in the catalog.
/// Pending pixel replacements affect the reported alpha capability.
pub fn resolve_texture(
    catalog: &TextureCatalog,
    replacements: &Replacements,
    name: &str,
) -> Result<ResolvedTexture> {
    if name.len() != 4 || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(SurfaceError::for_texture(
            "invalid_texture",
            name,
            "name",
            format!("Texture name {name:?} must be exactly four printable graphic characters"),
        )
        .into());
    }
    let index = catalog.index(name).map_err(|_| {
        SurfaceError::for_texture(
            "unknown_texture",
            name,
            "texture",
            format!(
                "Texture {name:?} is not present in the current FSH catalog or pending imports"
            ),
        )
    })?;
    Ok(ResolvedTexture {
        name: name.to_owned(),
        index,
        has_alpha: !catalog.binding_is_compatible(name, replacements, false),
    })
}

/// Assigns one resolved texture to a whole placement or one polygon.
///
/// All validation, material-copy planning and part, material and UV budget
/// checks run before any output is built. A rejected request returns a
/// structured [`SurfaceError`] and leaves the source CRP, placement and
/// catalog unchanged.
pub fn assign_texture(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    catalog: &TextureCatalog,
    replacements: &Replacements,
    target: SurfaceTarget,
    texture: &str,
) -> Result<SurfaceAssignment> {
    let texture = resolve_texture(catalog, replacements, texture)?;
    let mesh = single_mesh(placement)?;
    let target_polygons = target_polygons(placement, mesh, target)?;
    let changing: Vec<usize> = target_polygons
        .into_iter()
        .filter(|&polygon_id| {
            let polygon = &mesh.polygons[polygon_id];
            !source
                .materials
                .get(usize::from(polygon.material))
                .is_some_and(|material| material.texture_name() == texture.name)
        })
        .collect();
    if changing.is_empty() {
        return Ok(SurfaceAssignment {
            object_id: placement.object_id,
            mesh_id: mesh.mesh_id,
            target,
            texture,
            changed: false,
            changed_faces: 0,
            runs: Vec::new(),
            material_copies: Vec::new(),
            asset: None,
            material_records: Vec::new(),
            mesh: None,
            geometry: None,
        });
    }

    if let Some((reason, primitive_index)) = mesh.write_blocker() {
        return Err(SurfaceError {
            primitive_index,
            ..SurfaceError::for_mesh(
                "unsupported_layout",
                placement,
                mesh,
                reason,
                "Local texture assignment needs per-corner UVs on every polygon in the placement",
            )
        }
        .into());
    }

    let texture_bytes = fourcc(&texture.name).expect("resolved texture names are four bytes");
    validate_target_materials(source, placement, mesh, &changing, &texture)?;
    let material_plan =
        plan_materials(source, placement, mesh, &changing, &texture, texture_bytes)?;
    let article = article_geometry(source, placement, mesh)?;
    let runs = plan_runs(
        placement,
        mesh,
        &article,
        &changing,
        &material_plan,
        texture_bytes,
    )?;
    let (geometry, updated) = build_output(
        source,
        placement,
        mesh,
        &article,
        &runs,
        &material_plan,
        &texture,
    )?;
    let material_records = collect_material_records(source, &geometry, &material_plan.copies)?;

    Ok(SurfaceAssignment {
        object_id: placement.object_id,
        mesh_id: mesh.mesh_id,
        target,
        texture,
        changed: true,
        changed_faces: changing.len(),
        runs,
        material_copies: material_plan.copies,
        asset: None,
        material_records,
        mesh: Some(updated),
        geometry: Some(geometry),
    })
}

fn single_mesh(placement: &PlacementMesh) -> Result<&DecodedMesh> {
    match placement.meshes.as_slice() {
        [mesh] => Ok(mesh),
        [] => Err(SurfaceError {
            object_id: Some(placement.object_id),
            ..SurfaceError::new(
                "empty_mesh",
                format!(
                    "Object {} has no decoded visual mesh to assign a texture to",
                    placement.object_id
                ),
            )
        }
        .into()),
        _ => Err(SurfaceError {
            object_id: Some(placement.object_id),
            reason: Some("multiple_meshes"),
            ..SurfaceError::new(
                "unsupported_layout",
                format!(
                    "Object {} decodes to {} meshes, but a local assignment addresses one library article",
                    placement.object_id,
                    placement.meshes.len()
                ),
            )
        }
        .into()),
    }
}

fn target_polygons(
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    target: SurfaceTarget,
) -> Result<Vec<usize>> {
    match target {
        SurfaceTarget::Placement => {
            if mesh.polygons.is_empty() {
                return Err(SurfaceError::for_mesh(
                    "empty_mesh",
                    placement,
                    mesh,
                    "mesh",
                    format!(
                        "Mesh {} has no triangles to assign a texture to",
                        mesh.mesh_id
                    ),
                )
                .into());
            }
            Ok((0..mesh.polygons.len()).collect())
        }
        SurfaceTarget::Polygon {
            mesh_id,
            polygon_id,
        } => {
            if mesh_id != mesh.mesh_id {
                return Err(SurfaceError {
                    mesh_id: Some(mesh_id),
                    ..SurfaceError::for_mesh(
                        "invalid_reference",
                        placement,
                        mesh,
                        "mesh_id",
                        format!(
                            "Object {} has no mesh {mesh_id}; its only decoded mesh is {}",
                            placement.object_id, mesh.mesh_id
                        ),
                    )
                }
                .into());
            }
            if polygon_id >= mesh.polygons.len() {
                return Err(SurfaceError {
                    polygon_id: Some(polygon_id),
                    ..SurfaceError::for_mesh(
                        "invalid_reference",
                        placement,
                        mesh,
                        "polygon_id",
                        format!(
                            "Polygon {polygon_id} is outside the {} polygons of mesh {}",
                            mesh.polygons.len(),
                            mesh.mesh_id
                        ),
                    )
                }
                .into());
            }
            Ok(vec![polygon_id])
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AlphaProfile {
    Opaque,
    Cutout,
}

/// Mirrors the viewport's blend decision from `Track::load`: a material can
/// sample an image with alpha only when its render states enable blending.
fn alpha_profile(material: &Material, methods: &[RenderMethod]) -> AlphaProfile {
    let blend = nfs_assets::track::render_states(methods, material)
        .map_or(material.render_method != "Opaque", |states| states[1] == 2);
    if blend {
        AlphaProfile::Cutout
    } else {
        AlphaProfile::Opaque
    }
}

fn validate_target_materials(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    changing: &[usize],
    texture: &ResolvedTexture,
) -> Result<()> {
    for &polygon_id in changing {
        let polygon = &mesh.polygons[polygon_id];
        let material = source
            .materials
            .get(usize::from(polygon.material))
            .ok_or_else(|| {
                SurfaceError::for_material(
                    "invalid_reference",
                    placement,
                    mesh,
                    polygon_id,
                    polygon.material,
                    "material",
                    format!(
                        "Polygon {polygon_id} references material {}, but the CRP has {} materials",
                        polygon.material,
                        source.materials.len()
                    ),
                )
            })?;
        if !material.texture.iter().all(u8::is_ascii_graphic) {
            return Err(SurfaceError {
                texture: Some(texture.name.clone()),
                ..SurfaceError::for_material(
                    "incompatible_texture",
                    placement,
                    mesh,
                    polygon_id,
                    polygon.material,
                    "untextured",
                    format!(
                        "Polygon {polygon_id} uses material {}, which has no printable texture reference to copy",
                        polygon.material
                    ),
                )
            }
            .into());
        }
        if texture.has_alpha && alpha_profile(material, &source.methods) == AlphaProfile::Opaque {
            return Err(SurfaceError {
                texture: Some(texture.name.clone()),
                ..SurfaceError::for_material(
                    "incompatible_texture",
                    placement,
                    mesh,
                    polygon_id,
                    polygon.material,
                    "alpha",
                    format!(
                        "Texture {:?} has alpha pixels, but material {} on polygon {polygon_id} renders with the opaque profile; choose an opaque texture or a cutout material",
                        texture.name, polygon.material
                    ),
                )
            }
            .into());
        }
    }
    Ok(())
}

struct MaterialPlan {
    copies: Vec<SurfaceMaterialCopy>,
    targets: BTreeMap<(u16, [u8; 4]), u16>,
}

fn plan_materials(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    changing: &[usize],
    texture: &ResolvedTexture,
    texture_bytes: [u8; 4],
) -> Result<MaterialPlan> {
    let next_slot = source.materials.len();
    let mut plan = MaterialPlan {
        copies: Vec::new(),
        targets: BTreeMap::new(),
    };
    for &polygon_id in changing {
        let polygon = &mesh.polygons[polygon_id];
        let source_slot = polygon.material;
        let key = (source_slot, texture_bytes);
        if plan.targets.contains_key(&key) {
            continue;
        }
        let entry = material_entry(source, source_slot).ok_or_else(|| {
            SurfaceError::for_material(
                "invalid_reference",
                placement,
                mesh,
                polygon_id,
                source_slot,
                "material",
                format!(
                    "Polygon {polygon_id} references material {source_slot}, but the CRP material table has no matching record"
                ),
            )
        })?;
        let mut copy = source
            .crp
            .entry_data(source.bytes, entry)
            .context("Cannot read the source CRP material record")?
            .to_vec();
        if copy.len() < TEXTURE_END {
            return Err(SurfaceError::for_material(
                "incompatible_texture",
                placement,
                mesh,
                polygon_id,
                source_slot,
                "material",
                format!("Material {source_slot} has a truncated material record"),
            )
            .into());
        }
        copy[TEXTURE_START..TEXTURE_END].copy_from_slice(&texture_bytes);

        let mut reused = None;
        for (index, candidate) in source
            .crp
            .material_entries
            .iter()
            .filter(|entry| entry.is_part(tags::MT))
            .enumerate()
        {
            if source.crp.entry_data(source.bytes, candidate)? == copy.as_slice() {
                reused = Some(index);
                break;
            }
        }
        let target = if let Some(index) = reused {
            u16::try_from(index).context("Existing material index is not addressable")?
        } else if let Some(existing) = plan
            .copies
            .iter()
            .find(|existing| existing.data.as_slice() == copy.as_slice())
        {
            existing.slot
        } else {
            let slot = next_slot + plan.copies.len();
            if slot >= MAX_MATERIAL_SLOTS {
                return Err(SurfaceError {
                    material: Some(source_slot),
                    texture: Some(texture.name.clone()),
                    ..SurfaceError::for_limit(
                        placement,
                        mesh,
                        polygon_id,
                        "materials",
                        MAX_MATERIAL_SLOTS,
                        slot + 1,
                    )
                }
                .into());
            }
            let slot = u16::try_from(slot).context("New material slot is not addressable")?;
            plan.copies.push(SurfaceMaterialCopy {
                slot,
                source_slot,
                texture: texture.name.clone(),
                data: copy,
                kind: entry.kind_byte(),
                count: entry.b(),
            });
            slot
        };
        plan.targets.insert(key, target);
    }
    Ok(plan)
}

fn article_geometry(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
) -> Result<ArticleGeometry> {
    let articles = source.crp.articles(source.bytes).context(
        "Cannot list the CRP articles of the effective track geometry while assigning a texture",
    )?;
    let article = articles.get(mesh.article_index).ok_or_else(|| {
        SurfaceError::for_mesh(
            "invalid_reference",
            placement,
            mesh,
            "article",
            format!(
                "Mesh {} references CRP article {}, which is outside the {} source articles",
                mesh.mesh_id,
                mesh.article_index,
                articles.len()
            ),
        )
    })?;
    source
        .crp
        .article_geometry(source.bytes, article)
        .with_context(|| {
            format!(
                "Cannot decode the source geometry of CRP article {}",
                mesh.article_index
            )
        })
}

fn plan_runs(
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    article: &ArticleGeometry,
    changing: &[usize],
    material_plan: &MaterialPlan,
    texture_bytes: [u8; 4],
) -> Result<Vec<SurfaceRun>> {
    let mut counts = vec![0usize; article.primitives.len()];
    for polygon in &mesh.polygons {
        let Some(count) = counts.get_mut(polygon.primitive_index) else {
            return Err(SurfaceError::for_polygon(
                "unsupported_layout",
                placement,
                mesh,
                polygon.polygon_id,
                "primitive_runs",
                format!(
                    "Polygon {} references source primitive {}, outside the {} primitive records",
                    polygon.polygon_id,
                    polygon.primitive_index,
                    article.primitives.len()
                ),
            )
            .into());
        };
        *count += 1;
    }
    for (index, primitive) in article.primitives.iter().enumerate() {
        let corners = stream_corners(primitive).map_err(|reason| SurfaceError {
            primitive_index: Some(index),
            ..SurfaceError::for_mesh(
                "unsupported_layout",
                placement,
                mesh,
                reason,
                format!("Source primitive {index} is not a splittable indexed triangle list"),
            )
        })?;
        if corners / CORNERS_PER_POLYGON != counts[index] {
            return Err(SurfaceError {
                primitive_index: Some(index),
                ..SurfaceError::for_mesh(
                    "unsupported_layout",
                    placement,
                    mesh,
                    "primitive_runs",
                    format!(
                        "Source primitive {index} has {} triangles, but the decoded mesh addresses {}",
                        corners / CORNERS_PER_POLYGON,
                        counts[index]
                    ),
                )
            }
            .into());
        }
    }

    let changing: BTreeSet<usize> = changing.iter().copied().collect();
    let mut cursors = vec![0usize; article.primitives.len()];
    let mut runs: Vec<SurfaceRun> = Vec::new();
    for polygon in &mesh.polygons {
        let primitive = &article.primitives[polygon.primitive_index];
        let triangle = cursors[polygon.primitive_index];
        for corner in 0..CORNERS_PER_POLYGON {
            let source_corner = triangle * CORNERS_PER_POLYGON + corner;
            let source_vertex = corner_vertex(primitive, source_corner);
            let Some(decoded) = mesh.vertices.get(polygon.vertex_ids[corner]) else {
                return Err(SurfaceError::for_polygon(
                    "unsupported_layout",
                    placement,
                    mesh,
                    polygon.polygon_id,
                    "vertex_id",
                    format!(
                        "Polygon {} references vertex {}, outside the decoded position list",
                        polygon.polygon_id, polygon.vertex_ids[corner]
                    ),
                )
                .into());
            };
            if Vec3::from_array(primitive.positions[source_vertex]) != decoded.position {
                return Err(SurfaceError {
                    primitive_index: Some(polygon.primitive_index),
                    ..SurfaceError::for_polygon(
                        "unsupported_layout",
                        placement,
                        mesh,
                        polygon.polygon_id,
                        "primitive_runs",
                        format!(
                            "Decoded polygon {} does not match triangle {triangle} of source primitive {}",
                            polygon.polygon_id, polygon.primitive_index
                        ),
                    )
                }
                .into());
            }
        }
        let material = if changing.contains(&polygon.polygon_id) {
            *material_plan
                .targets
                .get(&(polygon.material, texture_bytes))
                .ok_or_else(|| {
                    SurfaceError::for_polygon(
                        "invalid_reference",
                        placement,
                        mesh,
                        polygon.polygon_id,
                        "material",
                        format!(
                            "Polygon {} has no planned material copy for slot {}",
                            polygon.polygon_id, polygon.material
                        ),
                    )
                })?
        } else {
            polygon.material
        };
        let continues = runs.last().is_some_and(|last| {
            last.source_primitive == polygon.primitive_index
                && last.material == material
                && last.first_triangle + last.triangles == triangle
        });
        if continues {
            let last = runs.last_mut().expect("checked by continues");
            last.triangles += 1;
            last.polygons.push(polygon.polygon_id);
        } else {
            runs.push(SurfaceRun {
                source_primitive: polygon.primitive_index,
                material,
                first_triangle: triangle,
                triangles: 1,
                polygons: vec![polygon.polygon_id],
            });
        }
        cursors[polygon.primitive_index] += 1;
    }
    for (index, &cursor) in cursors.iter().enumerate() {
        if cursor != counts[index] {
            return Err(SurfaceError {
                primitive_index: Some(index),
                ..SurfaceError::for_mesh(
                    "unsupported_layout",
                    placement,
                    mesh,
                    "primitive_runs",
                    format!(
                        "Source primitive {index} contributed {cursor} of {} triangles to the decoded mesh",
                        counts[index]
                    ),
                )
            }
            .into());
        }
    }
    if runs.len() > MAX_SURFACE_PRIMITIVES {
        return Err(SurfaceError::for_limit(
            placement,
            mesh,
            0,
            "primitives",
            MAX_SURFACE_PRIMITIVES,
            runs.len(),
        )
        .into());
    }
    for run in &runs {
        let primitive = &article.primitives[run.source_primitive];
        let first_corner = run.first_triangle * CORNERS_PER_POLYGON;
        let corners = run.triangles * CORNERS_PER_POLYGON;
        let polygon_id = run.polygons[0];
        if corners > MAX_PRIMITIVE_CORNERS {
            return Err(SurfaceError::for_limit(
                placement,
                mesh,
                polygon_id,
                "corners",
                MAX_PRIMITIVE_CORNERS,
                corners,
            )
            .into());
        }
        let (vertices, uvs) = run_usage(primitive, first_corner, corners);
        if vertices.len() > MAX_PRIMITIVE_VERTICES {
            return Err(SurfaceError::for_limit(
                placement,
                mesh,
                polygon_id,
                "vertices",
                MAX_PRIMITIVE_VERTICES,
                vertices.len(),
            )
            .into());
        }
        if uvs.len() > MAX_PRIMITIVE_UVS {
            return Err(SurfaceError::for_limit(
                placement,
                mesh,
                polygon_id,
                "uvs",
                MAX_PRIMITIVE_UVS,
                uvs.len(),
            )
            .into());
        }
    }
    Ok(runs)
}

fn build_output(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    article: &ArticleGeometry,
    runs: &[SurfaceRun],
    material_plan: &MaterialPlan,
    texture: &ResolvedTexture,
) -> Result<(ArticleGeometry, DecodedMesh)> {
    let mut primitives = Vec::with_capacity(runs.len());
    for run in runs {
        let primitive = &article.primitives[run.source_primitive];
        primitives.push(
            split_primitive(
                primitive,
                run.first_triangle * CORNERS_PER_POLYGON,
                run.triangles * CORNERS_PER_POLYGON,
                run.material,
            )
            .map_err(|reason| SurfaceError {
                primitive_index: Some(run.source_primitive),
                ..SurfaceError::for_polygon(
                    "unsupported_layout",
                    placement,
                    mesh,
                    run.polygons[0],
                    reason,
                    "The source primitive changed between validation and partitioning",
                )
            })?,
        );
    }
    let geometry = ArticleGeometry {
        name: article.name.clone(),
        base: None,
        transform: Some(glam::Mat4::IDENTITY.to_cols_array()),
        transforms: Vec::new(),
        primitives,
    };

    let target_slots: BTreeSet<u16> = material_plan.targets.values().copied().collect();
    let mut updated = mesh.clone();
    let mut by_polygon = vec![None; mesh.polygons.len()];
    for (index, run) in runs.iter().enumerate() {
        for &polygon_id in &run.polygons {
            by_polygon[polygon_id] = Some((run.material, index));
        }
    }
    for (polygon, target) in updated.polygons.iter_mut().zip(by_polygon) {
        let (material, primitive_index) = target.ok_or_else(|| {
            SurfaceError::for_mesh(
                "unsupported_layout",
                placement,
                mesh,
                "primitive_runs",
                "A decoded polygon was dropped from the partitioned mesh",
            )
        })?;
        polygon.material = material;
        polygon.primitive_index = primitive_index;
    }
    for polygon in &updated.polygons {
        let name = if target_slots.contains(&polygon.material) {
            Some(texture.name.clone())
        } else {
            source
                .materials
                .get(usize::from(polygon.material))
                .map(Material::texture_name)
                .filter(|name| name.len() == 4 && name.bytes().all(|byte| byte.is_ascii_graphic()))
        };
        updated.materials.insert(polygon.material, name);
    }
    Ok((geometry, updated))
}

fn collect_material_records(
    source: &SurfaceSource<'_>,
    geometry: &ArticleGeometry,
    copies: &[SurfaceMaterialCopy],
) -> Result<Vec<SurfaceMaterialRecord>> {
    let slots: BTreeSet<u16> = geometry
        .primitives
        .iter()
        .map(|primitive| primitive.material)
        .collect();
    slots
        .into_iter()
        .map(|slot| {
            if let Some(copy) = copies.iter().find(|copy| copy.slot == slot) {
                return Ok(SurfaceMaterialRecord {
                    slot,
                    texture: copy.texture.clone(),
                    kind: copy.kind,
                    count: copy.count,
                    data: copy.data.clone(),
                });
            }
            let entry = material_entry(source, slot).ok_or_else(|| {
                anyhow::anyhow!(
                    "Edited surface geometry references material {slot}, but the CRP material table has no matching record"
                )
            })?;
            let record = source
                .crp
                .entry_data(source.bytes, entry)
                .context("Cannot read the source CRP material record")?
                .to_vec();
            let texture = source
                .materials
                .get(usize::from(slot))
                .map(Material::texture_name)
                .unwrap_or_default();
            Ok(SurfaceMaterialRecord {
                slot,
                texture,
                kind: entry.kind_byte(),
                count: entry.b(),
                data: record,
            })
        })
        .collect()
}

fn fourcc(name: &str) -> Option<[u8; 4]> {
    name.as_bytes().try_into().ok()
}

fn material_entry<'a>(source: &'a SurfaceSource<'_>, slot: u16) -> Option<&'a CrpEntry> {
    source
        .crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
        .nth(usize::from(slot))
}

/// Rewrites corner UVs of one placement.
///
/// Edits are validated against the decoded mesh before any article geometry is
/// decoded: the corner order is the inspected polygon order (primitive order,
/// then triangle order inside each primitive), a repeated or missing corner is
/// rejected, and every requested value must be finite. Absolute values are
/// stored unchanged, including coordinates outside `[0, 1]`.
///
/// Only the UV streams change. A changed corner that shares its UV index with
/// another corner gets a new entry in the primitive's UV array, so every other
/// corner keeps its value; a corner with an exclusive index is updated in
/// place. Positions, normals, colours, flags and material slots are copied
/// through, and the final UV count is checked against the per-primitive import
/// limit before any output is built.
pub fn edit_uv(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    mesh_id: usize,
    edits: &[UvEdit],
) -> Result<SurfaceUvEdit> {
    let mesh = single_mesh(placement)?;
    if mesh_id != mesh.mesh_id {
        return Err(SurfaceError {
            mesh_id: Some(mesh_id),
            ..SurfaceError::for_mesh(
                "invalid_reference",
                placement,
                mesh,
                "mesh_id",
                format!(
                    "Object {} has no mesh {mesh_id}; its only decoded mesh is {}",
                    placement.object_id, mesh.mesh_id
                ),
            )
        }
        .into());
    }
    if edits.len() > MAX_UV_EDITS {
        return Err(SurfaceError::for_limit(
            placement,
            mesh,
            0,
            "edits",
            MAX_UV_EDITS,
            edits.len(),
        )
        .into());
    }
    validate_uv_edits(placement, mesh, edits)?;
    let changing: Vec<&UvEdit> = edits
        .iter()
        .filter(|edit| {
            !mesh.polygons[edit.polygon_id]
                .uvs
                .as_ref()
                .is_some_and(|uvs| uvs[edit.corner] == edit.uv)
        })
        .collect();
    if changing.is_empty() {
        return Ok(SurfaceUvEdit {
            object_id: placement.object_id,
            mesh_id: mesh.mesh_id,
            changed: false,
            changed_corners: 0,
            asset: None,
            material_records: Vec::new(),
            mesh: None,
            geometry: None,
        });
    }
    if let Some((reason, primitive_index)) = mesh.write_blocker() {
        return Err(SurfaceError {
            primitive_index,
            ..SurfaceError::for_mesh(
                "unsupported_layout",
                placement,
                mesh,
                reason,
                "Corner UV edits need per-corner UVs on every polygon in the placement",
            )
        }
        .into());
    }

    let article = article_geometry(source, placement, mesh)?;
    let addresses = uv_corner_addresses(placement, mesh, &article)?;
    let mut changes = BTreeMap::<usize, BTreeMap<usize, [f32; 2]>>::new();
    for edit in &changing {
        let primitive_index = mesh.polygons[edit.polygon_id].primitive_index;
        let source_corner = addresses[edit.polygon_id][edit.corner];
        changes
            .entry(primitive_index)
            .or_default()
            .insert(source_corner, edit.uv);
    }
    let plans = plan_uv_primitives(placement, mesh, &article, &changes)?;
    check_uv_budgets(source, placement, mesh, &article, &plans)?;
    let geometry = build_uv_geometry(&article, &plans)?;
    let material_records = collect_material_records(source, &geometry, &[])?;

    let mut updated = mesh.clone();
    for edit in &changing {
        let uvs = updated.polygons[edit.polygon_id]
            .uvs
            .as_mut()
            .expect("the write blocker checked every polygon");
        uvs[edit.corner] = edit.uv;
    }
    Ok(SurfaceUvEdit {
        object_id: placement.object_id,
        mesh_id: mesh.mesh_id,
        changed: true,
        changed_corners: changing.len(),
        asset: None,
        material_records,
        mesh: Some(updated),
        geometry: Some(geometry),
    })
}

fn validate_uv_edits(
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    edits: &[UvEdit],
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for edit in edits {
        if edit.corner >= CORNERS_PER_POLYGON {
            return Err(SurfaceError {
                corner: Some(edit.corner),
                ..SurfaceError::for_polygon(
                    "invalid_reference",
                    placement,
                    mesh,
                    edit.polygon_id,
                    "corner_id",
                    format!(
                        "Corner {} of polygon {} is outside the ordered range 0 through {}",
                        edit.corner,
                        edit.polygon_id,
                        CORNERS_PER_POLYGON - 1
                    ),
                )
            }
            .into());
        }
        if mesh.polygons.get(edit.polygon_id).is_none() {
            return Err(SurfaceError {
                corner: Some(edit.corner),
                ..SurfaceError::for_polygon(
                    "invalid_reference",
                    placement,
                    mesh,
                    edit.polygon_id,
                    "polygon_id",
                    format!(
                        "Polygon {} is outside the {} polygons of mesh {}",
                        edit.polygon_id,
                        mesh.polygons.len(),
                        mesh.mesh_id
                    ),
                )
            }
            .into());
        }
        if !seen.insert((edit.polygon_id, edit.corner)) {
            return Err(SurfaceError {
                corner: Some(edit.corner),
                ..SurfaceError::for_polygon(
                    "duplicate_corner",
                    placement,
                    mesh,
                    edit.polygon_id,
                    "corner_id",
                    format!(
                        "Corner {} of polygon {} appears more than once in the batch",
                        edit.corner, edit.polygon_id
                    ),
                )
            }
            .into());
        }
        if !edit.uv.iter().all(|value| value.is_finite()) {
            return Err(SurfaceError {
                corner: Some(edit.corner),
                ..SurfaceError::for_polygon(
                    "invalid_uv",
                    placement,
                    mesh,
                    edit.polygon_id,
                    "value",
                    format!(
                        "Corner {} of polygon {} needs a finite UV0 pair, found {:?}",
                        edit.corner, edit.polygon_id, edit.uv
                    ),
                )
            }
            .into());
        }
    }
    Ok(())
}

/// Maps every decoded polygon corner to its source corner.
///
/// The decoded mesh is built primitive by primitive and triangle by triangle,
/// so walking the polygons in order while advancing one cursor per primitive
/// reproduces the inspected corner sequence. Positions and UV values must
/// match the decoded snapshot; a mismatch means the address map is stale and
/// no edit is allowed.
fn uv_corner_addresses(
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    article: &ArticleGeometry,
) -> Result<Vec<[usize; CORNERS_PER_POLYGON]>> {
    let mut counts = vec![0usize; article.primitives.len()];
    for polygon in &mesh.polygons {
        let Some(count) = counts.get_mut(polygon.primitive_index) else {
            return Err(SurfaceError::for_polygon(
                "unsupported_layout",
                placement,
                mesh,
                polygon.polygon_id,
                "primitive_runs",
                format!(
                    "Polygon {} references source primitive {}, outside the {} primitive records",
                    polygon.polygon_id,
                    polygon.primitive_index,
                    article.primitives.len()
                ),
            )
            .into());
        };
        *count += 1;
    }
    for (index, primitive) in article.primitives.iter().enumerate() {
        let corners = stream_corners(primitive).map_err(|reason| SurfaceError {
            primitive_index: Some(index),
            ..SurfaceError::for_mesh(
                "unsupported_layout",
                placement,
                mesh,
                reason,
                format!("Source primitive {index} is not an editable indexed triangle list"),
            )
        })?;
        if corners / CORNERS_PER_POLYGON != counts[index] {
            return Err(SurfaceError {
                primitive_index: Some(index),
                ..SurfaceError::for_mesh(
                    "unsupported_layout",
                    placement,
                    mesh,
                    "primitive_runs",
                    format!(
                        "Source primitive {index} has {} triangles, but the decoded mesh addresses {}",
                        corners / CORNERS_PER_POLYGON,
                        counts[index]
                    ),
                )
            }
            .into());
        }
    }

    let mut cursors = vec![0usize; article.primitives.len()];
    let mut addresses = Vec::with_capacity(mesh.polygons.len());
    for polygon in &mesh.polygons {
        let primitive = &article.primitives[polygon.primitive_index];
        let triangle = cursors[polygon.primitive_index];
        let uvs = polygon.uvs.as_ref().ok_or_else(|| {
            SurfaceError::for_polygon(
                "unsupported_layout",
                placement,
                mesh,
                polygon.polygon_id,
                "no_uvs",
                "A decoded polygon lost its corner UVs before the edit",
            )
        })?;
        let mut corners = [0usize; CORNERS_PER_POLYGON];
        for corner in 0..CORNERS_PER_POLYGON {
            let source_corner = triangle * CORNERS_PER_POLYGON + corner;
            let source_vertex = corner_vertex(primitive, source_corner);
            let Some(decoded) = mesh.vertices.get(polygon.vertex_ids[corner]) else {
                return Err(SurfaceError::for_polygon(
                    "unsupported_layout",
                    placement,
                    mesh,
                    polygon.polygon_id,
                    "vertex_id",
                    format!(
                        "Polygon {} references vertex {}, outside the decoded position list",
                        polygon.polygon_id, polygon.vertex_ids[corner]
                    ),
                )
                .into());
            };
            if Vec3::from_array(primitive.positions[source_vertex]) != decoded.position {
                return Err(SurfaceError {
                    primitive_index: Some(polygon.primitive_index),
                    ..SurfaceError::for_polygon(
                        "unsupported_layout",
                        placement,
                        mesh,
                        polygon.polygon_id,
                        "primitive_runs",
                        format!(
                            "Decoded polygon {} does not match triangle {triangle} of source primitive {}",
                            polygon.polygon_id, polygon.primitive_index
                        ),
                    )
                }
                .into());
            }
            let Some((uv, _)) = corner_uv(primitive, source_corner) else {
                return Err(SurfaceError::for_polygon(
                    "unsupported_layout",
                    placement,
                    mesh,
                    polygon.polygon_id,
                    "no_uvs",
                    "A source corner lost its UV before the edit",
                )
                .into());
            };
            if uv.map(f32::to_bits) != uvs[corner].map(f32::to_bits) {
                return Err(SurfaceError {
                    primitive_index: Some(polygon.primitive_index),
                    ..SurfaceError::for_polygon(
                        "unsupported_layout",
                        placement,
                        mesh,
                        polygon.polygon_id,
                        "corner_uvs",
                        format!(
                            "Decoded corner {corner} of polygon {} does not match source corner {source_corner}",
                            polygon.polygon_id
                        ),
                    )
                }
                .into());
            }
            corners[corner] = source_corner;
        }
        addresses.push(corners);
        cursors[polygon.primitive_index] += 1;
    }
    for (index, &cursor) in cursors.iter().enumerate() {
        if cursor != counts[index] {
            return Err(SurfaceError {
                primitive_index: Some(index),
                ..SurfaceError::for_mesh(
                    "unsupported_layout",
                    placement,
                    mesh,
                    "primitive_runs",
                    format!(
                        "Source primitive {index} contributed {cursor} of {} triangles to the decoded mesh",
                        counts[index]
                    ),
                )
            }
            .into());
        }
    }
    Ok(addresses)
}

/// One primitive's UV stream after applying the requested corner changes.
///
/// Index vectors stay in `usize` until the budget checks have passed; only
/// then are they narrowed to the writer's `u8` addressing.
struct PrimitiveUvPlan {
    first_polygon: usize,
    corners: usize,
    vertices: usize,
    uvs: Vec<[f32; 2]>,
    uv_indices: Vec<usize>,
    vertex_indices: Vec<usize>,
}

fn plan_uv_primitives(
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    article: &ArticleGeometry,
    changes: &BTreeMap<usize, BTreeMap<usize, [f32; 2]>>,
) -> Result<Vec<PrimitiveUvPlan>> {
    let mut first_polygons = vec![None; article.primitives.len()];
    for polygon in &mesh.polygons {
        if first_polygons[polygon.primitive_index].is_none() {
            first_polygons[polygon.primitive_index] = Some(polygon.polygon_id);
        }
    }
    let mut plans = Vec::with_capacity(article.primitives.len());
    for (primitive_index, primitive) in article.primitives.iter().enumerate() {
        let corners = stream_corners(primitive).map_err(|reason| SurfaceError {
            primitive_index: Some(primitive_index),
            ..SurfaceError::for_mesh(
                "unsupported_layout",
                placement,
                mesh,
                reason,
                format!(
                    "Source primitive {primitive_index} is not an editable indexed triangle list"
                ),
            )
        })?;
        let mut uvs = primitive.uvs.clone();
        let mut uv_indices: Vec<usize> = if primitive.uv_indices.is_empty() {
            (0..corners).collect()
        } else {
            primitive
                .uv_indices
                .iter()
                .map(|&index| usize::from(index))
                .collect()
        };
        if let Some(changes) = changes.get(&primitive_index) {
            for (&corner, &uv) in changes {
                let current = uv_indices[corner];
                let shared = uv_indices
                    .iter()
                    .enumerate()
                    .any(|(other, &index)| other != corner && index == current);
                if shared {
                    let new_index = uvs.len();
                    uvs.push(uv);
                    uv_indices[corner] = new_index;
                } else {
                    uvs[current] = uv;
                }
            }
        }
        let (vertex_indices, vertices) = if primitive.vertex_indices.is_empty() {
            let indices: Vec<usize> = (0..corners).collect();
            (indices, corners)
        } else {
            let indices: Vec<usize> = primitive
                .vertex_indices
                .iter()
                .map(|&index| usize::from(index))
                .collect();
            let used: BTreeSet<usize> = indices.iter().copied().collect();
            (indices, used.len())
        };
        plans.push(PrimitiveUvPlan {
            first_polygon: first_polygons[primitive_index].unwrap_or(0),
            corners,
            vertices,
            uvs,
            uv_indices,
            vertex_indices,
        });
    }
    Ok(plans)
}

fn check_uv_budgets(
    source: &SurfaceSource<'_>,
    placement: &PlacementMesh,
    mesh: &DecodedMesh,
    article: &ArticleGeometry,
    plans: &[PrimitiveUvPlan],
) -> Result<()> {
    if article.primitives.len() > MAX_SURFACE_PRIMITIVES {
        return Err(SurfaceError::for_limit(
            placement,
            mesh,
            0,
            "primitives",
            MAX_SURFACE_PRIMITIVES,
            article.primitives.len(),
        )
        .into());
    }
    if source.materials.len() > MAX_MATERIAL_SLOTS {
        return Err(SurfaceError::for_limit(
            placement,
            mesh,
            0,
            "materials",
            MAX_MATERIAL_SLOTS,
            source.materials.len(),
        )
        .into());
    }
    for plan in plans {
        if plan.corners > MAX_PRIMITIVE_CORNERS {
            return Err(SurfaceError::for_limit(
                placement,
                mesh,
                plan.first_polygon,
                "corners",
                MAX_PRIMITIVE_CORNERS,
                plan.corners,
            )
            .into());
        }
        if plan.vertices > MAX_PRIMITIVE_VERTICES {
            return Err(SurfaceError::for_limit(
                placement,
                mesh,
                plan.first_polygon,
                "vertices",
                MAX_PRIMITIVE_VERTICES,
                plan.vertices,
            )
            .into());
        }
        if plan.uvs.len() > MAX_PRIMITIVE_UVS {
            return Err(SurfaceError::for_limit(
                placement,
                mesh,
                plan.first_polygon,
                "uvs",
                MAX_PRIMITIVE_UVS,
                plan.uvs.len(),
            )
            .into());
        }
    }
    Ok(())
}

/// Builds the private-article geometry for the edited UV plans.
///
/// Every source primitive is copied field for field; only the UV stream and
/// its indices differ. Implicit source index streams are materialized to the
/// indexed `vI` + `uI` shape the private writer emits, preserving the corner
/// order and values.
fn build_uv_geometry(
    article: &ArticleGeometry,
    plans: &[PrimitiveUvPlan],
) -> Result<ArticleGeometry> {
    let mut primitives = Vec::with_capacity(plans.len());
    for (source, plan) in article.primitives.iter().zip(plans) {
        let vertex_indices = plan
            .vertex_indices
            .iter()
            .map(|&index| u8::try_from(index).context("Edited vertex index is not addressable"))
            .collect::<Result<Vec<_>>>()?;
        let uv_indices = plan
            .uv_indices
            .iter()
            .map(|&index| u8::try_from(index).context("Edited UV index is not addressable"))
            .collect::<Result<Vec<_>>>()?;
        primitives.push(Primitive {
            lod: source.lod,
            prim_type: source.prim_type,
            flags: source.flags,
            material: source.material,
            key_hi: source.key_hi,
            sphere: source.sphere,
            positions: source.positions.clone(),
            normals: source.normals.clone(),
            uvs: plan.uvs.clone(),
            colors: source.colors.clone(),
            vertex_indices,
            uv_indices,
            vt_first: source.vt_first,
        });
    }
    Ok(ArticleGeometry {
        name: article.name.clone(),
        base: None,
        transform: Some(glam::Mat4::IDENTITY.to_cols_array()),
        transforms: Vec::new(),
        primitives,
    })
}

/// Number of corners in a validated triangle-list primitive.
fn stream_corners(primitive: &Primitive) -> std::result::Result<usize, &'static str> {
    if primitive.prim_type != prim_type::LIST {
        return Err("primitive_type");
    }
    let corners = if primitive.vertex_indices.is_empty() {
        if primitive.colors.is_empty() {
            primitive.positions.len()
        } else {
            primitive.colors.len().min(primitive.positions.len())
        }
    } else {
        primitive.vertex_indices.len()
    };
    if corners == 0 || !corners.is_multiple_of(CORNERS_PER_POLYGON) {
        return Err("triangle_list");
    }
    if primitive
        .vertex_indices
        .iter()
        .any(|&index| usize::from(index) >= primitive.positions.len())
    {
        return Err("vertex_index");
    }
    if primitive.uvs.is_empty() {
        return Err("no_uvs");
    }
    if primitive.uv_indices.is_empty() {
        if primitive.uvs.len() < corners {
            return Err("incomplete_uvs");
        }
    } else if primitive.uv_indices.len() != corners {
        return Err("incomplete_uvs");
    } else if primitive
        .uv_indices
        .iter()
        .any(|&index| usize::from(index) >= primitive.uvs.len())
    {
        return Err("uv_index");
    }
    if !primitive.colors.is_empty() && primitive.colors.len() != corners {
        return Err("color_stream");
    }
    Ok(corners)
}

fn corner_vertex(primitive: &Primitive, corner: usize) -> usize {
    primitive
        .vertex_indices
        .get(corner)
        .map_or(corner, |&index| usize::from(index))
}

fn corner_uv(primitive: &Primitive, corner: usize) -> Option<([f32; 2], usize)> {
    let index = primitive
        .uv_indices
        .get(corner)
        .map_or(corner, |&index| usize::from(index));
    primitive.uvs.get(index).map(|uv| (*uv, index))
}

fn run_usage(
    primitive: &Primitive,
    first_corner: usize,
    corners: usize,
) -> (BTreeSet<usize>, BTreeSet<[u32; 2]>) {
    let mut vertices = BTreeSet::new();
    let mut uvs = BTreeSet::new();
    for corner in first_corner..first_corner + corners {
        vertices.insert(corner_vertex(primitive, corner));
        if let Some((uv, _)) = corner_uv(primitive, corner) {
            uvs.insert(uv.map(f32::to_bits));
        }
    }
    (vertices, uvs)
}

/// Slices one source primitive into a compact triangle-list run.
///
/// Corner order, flags, view key and the per-corner colour stream are copied
/// from the source record; positions, normals and UVs are compacted to the
/// indices the run uses. No winding or corner order is changed.
fn split_primitive(
    source: &Primitive,
    first_corner: usize,
    corner_count: usize,
    material: u16,
) -> std::result::Result<Primitive, &'static str> {
    let total = stream_corners(source)?;
    if first_corner + corner_count > total || !corner_count.is_multiple_of(CORNERS_PER_POLYGON) {
        return Err("primitive_runs");
    }
    let mut positions = Vec::new();
    let mut source_vertices = Vec::new();
    let mut position_index = HashMap::<usize, u8>::new();
    let mut uvs = Vec::new();
    let mut uv_index = HashMap::<[u32; 2], u8>::new();
    let mut vertex_indices = Vec::with_capacity(corner_count);
    let mut uv_indices = Vec::with_capacity(corner_count);
    let mut colors = Vec::with_capacity(corner_count);
    for corner in first_corner..first_corner + corner_count {
        let source_vertex = corner_vertex(source, corner);
        let local = match position_index.get(&source_vertex) {
            Some(&local) => local,
            None => {
                let local = u8::try_from(positions.len()).map_err(|_| "vertices")?;
                position_index.insert(source_vertex, local);
                positions.push(source.positions[source_vertex]);
                source_vertices.push(source_vertex);
                local
            }
        };
        vertex_indices.push(local);
        let Some((uv, _)) = corner_uv(source, corner) else {
            return Err("no_uvs");
        };
        let key = uv.map(f32::to_bits);
        let local = match uv_index.get(&key) {
            Some(&local) => local,
            None => {
                let local = u8::try_from(uvs.len()).map_err(|_| "uvs")?;
                uv_index.insert(key, local);
                uvs.push(uv);
                local
            }
        };
        uv_indices.push(local);
        if !source.colors.is_empty() {
            colors.push(source.colors[corner]);
        }
    }
    let normals = if source.normals.len() == source.positions.len() {
        source_vertices
            .iter()
            .map(|&vertex| source.normals[vertex])
            .collect()
    } else {
        Vec::new()
    };
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for position in &positions {
        let point = Vec3::from_array(*position);
        min = min.min(point);
        max = max.max(point);
    }
    let sphere = if positions.is_empty() {
        [0.0; 4]
    } else {
        let centre = (min + max) * 0.5;
        [centre.x, centre.y, centre.z, max.distance(centre)]
    };
    Ok(Primitive {
        lod: source.lod,
        prim_type: source.prim_type,
        flags: source.flags,
        material,
        key_hi: source.key_hi,
        sphere,
        positions,
        normals,
        uvs,
        colors,
        vertex_indices,
        uv_indices,
        vt_first: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crp_export::{NewPart, floats, sort_parts, write_circuit},
        mesh_edit::{MeshPolygon, MeshVertex, decode_placement},
        objects::{Object, Transform},
        stream_binding::fixtures::opaque_parts as primitive_parts,
        textures::{TexturePixels, test_support::catalog},
    };
    use glam::Mat4;
    use nfs_formats::crp::{Primitive, layer_class, prim_type, tags};
    use std::sync::Arc;

    fn base_data(flags: u32, tag: &[u8; 4]) -> Vec<u8> {
        let mut base = vec![0; 112];
        base[0..4].copy_from_slice(&flags.to_le_bytes());
        base[68..72].copy_from_slice(tag);
        base
    }

    fn material_data(texture: &[u8; 4], method: &[u8], address: [u32; 2]) -> Vec<u8> {
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..16 + method.len()].copy_from_slice(method);
        material[40..44].copy_from_slice(texture);
        material[68..72].copy_from_slice(&address[0].to_le_bytes());
        material[72..76].copy_from_slice(&address[1].to_le_bytes());
        material
    }

    fn rmth_data(name: &[u8], blend: i32) -> Vec<u8> {
        let mut data = vec![0; 100];
        data[..name.len()].copy_from_slice(name);
        data[16..20].copy_from_slice(&1u32.to_le_bytes());
        data[20..24].copy_from_slice(&1u32.to_le_bytes());
        data[24..28].copy_from_slice(&1u32.to_le_bytes());
        data[32..36].copy_from_slice(&1u32.to_le_bytes());
        data[44..48].copy_from_slice(&0x1_0001u32.to_le_bytes());
        data[48..52].copy_from_slice(&layer_class::STATE.to_le_bytes());
        data[60..64].copy_from_slice(&0x1_0001u32.to_le_bytes());
        data[68..72].copy_from_slice(&24u32.to_le_bytes());
        for (index, value) in [1, blend, 0, 1, 0, -1].into_iter().enumerate() {
            data[76 + index * 4..80 + index * 4].copy_from_slice(&value.to_le_bytes());
        }
        data
    }

    fn library_parts(tag: &[u8; 4], primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(0x8000, tag)),
            NewPart::level(tags::NAME, b"Surface fixture\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
        ];
        parts.extend(primitive_parts(primitives).unwrap());
        sort_parts(&mut parts[2..]);
        parts
    }

    fn circuit(
        articles: Vec<Vec<NewPart>>,
        methods: Vec<NewPart>,
        materials: &[(&[u8; 4], &[u8], [u32; 2])],
    ) -> Vec<u8> {
        let mut level = methods;
        for (index, (texture, method, address)) in materials.iter().enumerate() {
            level.push(NewPart::part(
                tags::MT,
                u16::try_from(index).unwrap(),
                1,
                material_data(texture, method, *address),
            ));
        }
        write_circuit(articles, level).unwrap()
    }

    fn triangle_primitive(material: u16, triangles: usize) -> Primitive {
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut vertex_indices = Vec::new();
        let mut uv_indices = Vec::new();
        for triangle in 0..triangles {
            let x = triangle as f32;
            positions.extend([[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x, 0.0, 1.0]]);
            uvs.extend([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]);
            let base = u8::try_from(triangle * CORNERS_PER_POLYGON).unwrap();
            vertex_indices.extend([base, base + 1, base + 2]);
            uv_indices.extend([base, base + 1, base + 2]);
        }
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0a0b,
            material,
            key_hi: 0x1234,
            sphere: [0.0; 4],
            positions,
            normals: Vec::new(),
            uvs,
            colors: vec![0x1122_3344; triangles * CORNERS_PER_POLYGON],
            vertex_indices,
            uv_indices,
            vt_first: 0,
        }
    }

    fn placement_of(tag: &[u8; 4], bytes: &[u8]) -> PlacementMesh {
        let crp = Crp::parse(bytes).unwrap();
        let object = Object::scene_placement(
            7,
            "Surface fixture".into(),
            "Surface fixture".into(),
            u32::from_le_bytes(*tag),
            Transform::new([0.0; 3]),
        );
        decode_placement(&crp, bytes, &object).unwrap()
    }

    fn source_of<'a>(crp: &'a Crp, bytes: &'a [u8]) -> SurfaceSource<'a> {
        SurfaceSource::new(crp, bytes).unwrap()
    }

    fn surface_error(error: anyhow::Error) -> SurfaceError {
        error.downcast::<SurfaceError>().unwrap()
    }

    fn corner_positions(primitive: &Primitive) -> Vec<[f32; 3]> {
        (0..stream_corners(primitive).unwrap())
            .map(|corner| primitive.positions[corner_vertex(primitive, corner)])
            .collect()
    }

    fn corner_uvs(primitive: &Primitive) -> Vec<[f32; 2]> {
        (0..stream_corners(primitive).unwrap())
            .map(|corner| corner_uv(primitive, corner).unwrap().0)
            .collect()
    }

    fn alpha_replacements(catalog: &TextureCatalog, name: &str) -> Replacements {
        let index = catalog.index(name).unwrap();
        BTreeMap::from([(
            index,
            Arc::new(TexturePixels::new(2, 2, [255, 0, 0, 64].repeat(4), 1)),
        )])
    }

    #[test]
    fn isolated_face_keeps_siblings_winding_and_draw_order() {
        let primitive = triangle_primitive(0, 4);
        let bytes = circuit(
            vec![library_parts(b"TST1", std::slice::from_ref(&primitive))],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST1", &bytes);
        let catalog = catalog();
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Polygon {
                mesh_id: 0,
                polygon_id: 2,
            },
            "othr",
        )
        .unwrap();

        assert!(assignment.changed);
        assert_eq!(assignment.changed_faces, 1);
        assert_eq!(
            assignment
                .runs
                .iter()
                .map(|run| (run.source_primitive, run.material, run.polygons.clone()))
                .collect::<Vec<_>>(),
            [
                (0, 0, vec![0, 1]),
                (0, assignment.material_copies[0].slot, vec![2]),
                (0, 0, vec![3]),
            ]
        );
        assert_eq!(assignment.material_copies.len(), 1);
        let copy = &assignment.material_copies[0];
        assert_eq!(copy.source_slot, 0);
        assert_eq!(copy.texture, "othr");
        let copied = Material::parse(&copy.data, 0).unwrap();
        assert_eq!(
            copied,
            Material {
                texture: *b"othr",
                ..source.materials[0].clone()
            }
        );

        let geometry = assignment.geometry.as_ref().unwrap();
        assert_eq!(geometry.primitives.len(), 3);
        let original = crp
            .article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
            .unwrap();
        assert_eq!(
            geometry
                .primitives
                .iter()
                .flat_map(corner_positions)
                .collect::<Vec<_>>(),
            corner_positions(&original.primitives[0])
        );
        assert_eq!(
            geometry
                .primitives
                .iter()
                .flat_map(|primitive| primitive.colors.clone())
                .collect::<Vec<_>>(),
            original.primitives[0].colors
        );
        for primitive in &geometry.primitives {
            assert_eq!(primitive.flags, original.primitives[0].flags);
            assert_eq!(primitive.key_hi, original.primitives[0].key_hi);
            assert_eq!(primitive.prim_type, prim_type::LIST);
        }
        assert_eq!(geometry.primitives[0].material, 0);
        assert_eq!(geometry.primitives[1].material, copy.slot);
        assert_eq!(geometry.primitives[2].material, 0);
        assert_eq!(
            geometry
                .primitives
                .iter()
                .map(|primitive| primitive.vertex_indices.len())
                .collect::<Vec<_>>(),
            [6, 3, 3]
        );

        let mesh = assignment.mesh.as_ref().unwrap();
        assert_eq!(
            mesh.polygons
                .iter()
                .map(|polygon| polygon.material)
                .collect::<Vec<_>>(),
            [0, 0, copy.slot, 0]
        );
        assert_eq!(
            mesh.polygons
                .iter()
                .map(|polygon| polygon.primitive_index)
                .collect::<Vec<_>>(),
            [0, 0, 1, 2]
        );
        assert_eq!(
            mesh.materials.get(&copy.slot).and_then(Option::as_deref),
            Some("othr")
        );
        assert_eq!(source.materials[0].texture, *b"base");
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn partitioned_article_roundtrips_material_references() {
        let bytes = circuit(
            vec![
                library_parts(b"TST1", &[triangle_primitive(0, 4)]),
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![crate::stream_binding::fixtures::method(
                "Opaque",
                &crate::stream_binding::fixtures::OPAQUE_OPS,
            )],
            &[(b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST1", &bytes);
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Polygon {
                mesh_id: 0,
                polygon_id: 2,
            },
            "othr",
        )
        .unwrap();
        let geometry = assignment.geometry.as_ref().unwrap();
        let mut level = Vec::new();
        for entry in crp
            .material_entries
            .iter()
            .filter(|entry| entry.is_part(tags::MT))
        {
            level.push(NewPart::copy(&crp, &bytes, entry).unwrap());
        }
        let mut bindings = crate::stream_binding::SourceBindings::resolve(&crp, &bytes).unwrap();
        for copy in &assignment.material_copies {
            level.push(NewPart::part(
                tags::MT,
                copy.slot,
                copy.count,
                copy.data.clone(),
            ));
            bindings.push(nfs_formats::crp::Material::parse(&copy.data, 0).unwrap());
        }
        let parts = crate::crp_export::private_article_parts(
            u32::from_le_bytes(*b"tst1"),
            &geometry.name,
            geometry,
            &bindings.table(),
        )
        .unwrap();
        let output = write_circuit(vec![parts], level).unwrap();
        let staged_crp = Crp::parse(&output).unwrap();
        let staged_articles = staged_crp.articles(&output).unwrap();
        let staged = staged_crp
            .article_geometry(&output, &staged_articles[0])
            .unwrap();
        let staged_materials = staged_crp.materials(&output).unwrap();
        assert_eq!(staged.primitives.len(), assignment.runs.len());
        assert_eq!(staged_materials[0].texture, *b"base");
        assert_eq!(staged_materials[1].texture, *b"othr");
        for (primitive, run) in staged.primitives.iter().zip(&assignment.runs) {
            assert_eq!(usize::from(primitive.material), usize::from(run.material));
            assert_eq!(
                staged_materials[usize::from(primitive.material)].texture_name(),
                if run.material == assignment.material_copies[0].slot {
                    "othr"
                } else {
                    "base"
                }
            );
        }
    }

    #[test]
    fn whole_object_assignment_rewrites_each_run_once() {
        let bytes = circuit(
            vec![library_parts(b"TST2", &[triangle_primitive(0, 4)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST2", &bytes);
        let catalog = catalog();
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap();

        assert!(assignment.changed);
        assert_eq!(assignment.changed_faces, 4);
        assert_eq!(assignment.runs.len(), 1);
        assert_eq!(assignment.runs[0].polygons, [0, 1, 2, 3]);
        assert_eq!(assignment.runs[0].triangles, 4);
        assert_eq!(assignment.material_copies.len(), 1);
        let geometry = assignment.geometry.as_ref().unwrap();
        assert_eq!(geometry.primitives.len(), 1);
        assert_eq!(
            corner_positions(&geometry.primitives[0]),
            corner_positions(
                &crp.article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
                    .unwrap()
                    .primitives[0]
            )
        );
        assert_eq!(
            geometry.primitives[0].material,
            assignment.material_copies[0].slot
        );
    }

    #[test]
    fn identical_material_records_are_reused() {
        let bytes = circuit(
            vec![library_parts(
                b"TST3",
                &[triangle_primitive(0, 1), triangle_primitive(1, 1)],
            )],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0]), (b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST3", &bytes);
        let catalog = catalog();
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap();

        assert_eq!(assignment.runs.len(), 2);
        assert_eq!(assignment.material_copies.len(), 1);
        assert_eq!(
            assignment
                .runs
                .iter()
                .map(|run| run.material)
                .collect::<Vec<_>>(),
            [assignment.material_copies[0].slot; 2]
        );
    }

    #[test]
    fn opaque_materials_reject_alpha_textures() {
        let bytes = circuit(
            vec![library_parts(b"TST4", &[triangle_primitive(0, 2)])],
            Vec::new(),
            &[(b"othr", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST4", &bytes);
        let catalog = catalog();
        let replacements = alpha_replacements(&catalog, "alia");
        let error = assign_texture(
            &source,
            &placement,
            &catalog,
            &replacements,
            SurfaceTarget::Placement,
            "alia",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "incompatible_texture");
        assert_eq!(error.reason, Some("alpha"));
        assert_eq!(error.material, Some(0));
        assert_eq!(error.texture.as_deref(), Some("alia"));
        assert_eq!(error.polygon_id, Some(0));
        assert_eq!(error.object_id, Some(7));
        assert_eq!(error.mesh_id, Some(0));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn cutout_materials_accept_alpha_textures() {
        let bytes = circuit(
            vec![library_parts(b"TST5", &[triangle_primitive(0, 2)])],
            vec![NewPart::level(tags::RMTH, rmth_data(b"Normal", 2))],
            &[(b"othr", b"Normal", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST5", &bytes);
        let catalog = catalog();
        let replacements = alpha_replacements(&catalog, "alia");
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &replacements,
            SurfaceTarget::Placement,
            "alia",
        )
        .unwrap();

        assert!(assignment.changed);
        let copy = &assignment.material_copies[0];
        assert_eq!(
            Material::parse(&copy.data, 0).unwrap(),
            Material {
                texture: *b"alia",
                ..source.materials[0].clone()
            }
        );
        assert_eq!(source.materials[0].render_method, "Normal");
    }

    #[test]
    fn repeat_addressing_and_uvs_are_preserved() {
        let mut primitive = triangle_primitive(0, 2);
        primitive.uvs[1] = [1.5, 0.25];
        let bytes = circuit(
            vec![library_parts(b"TST6", &[primitive])],
            Vec::new(),
            &[(b"base", b"Opaque", [1, 1])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST6", &bytes);
        let catalog = catalog();
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap();

        let copy = &assignment.material_copies[0];
        let copied = Material::parse(&copy.data, 0).unwrap();
        assert_eq!(copied.address, [1, 1]);
        assert_eq!(
            copied,
            Material {
                texture: *b"othr",
                ..source.materials[0].clone()
            }
        );
        let geometry = assignment.geometry.as_ref().unwrap();
        let original = crp
            .article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
            .unwrap();
        assert_eq!(
            geometry
                .primitives
                .iter()
                .flat_map(corner_uvs)
                .collect::<Vec<_>>(),
            corner_uvs(&original.primitives[0])
        );
        assert!(
            geometry
                .primitives
                .iter()
                .flat_map(corner_uvs)
                .any(|uv| uv == [1.5, 0.25])
        );
    }

    #[test]
    fn unique_names_reject_unknown_and_invalid_textures() {
        let catalog = catalog();
        for name in ["nope", "same"] {
            let error = resolve_texture(&catalog, &Replacements::new(), name).unwrap_err();
            let error = surface_error(error);
            assert_eq!(error.code, "unknown_texture");
            assert_eq!(error.reason, Some("texture"));
            assert_eq!(error.texture.as_deref(), Some(name));
        }
        let error = resolve_texture(&catalog, &Replacements::new(), "toolong").unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "invalid_texture");
        assert_eq!(error.reason, Some("name"));
    }

    #[test]
    fn pending_imports_resolve_and_can_be_assigned() {
        let mut catalog = catalog();
        let glb = crate::object_import::tests::fixture(|document, bin| {
            crate::object_import::tests::with_texture(document, bin, 3, [10, 20, 30, 255]);
        });
        let prepared = Arc::new(crate::object_import::Prepared::new(&glb).unwrap());
        let asset = prepared
            .assign(*b"iimp", &BTreeMap::new(), &mut BTreeSet::new())
            .unwrap();
        let name =
            String::from_utf8(asset.textures.keys().next().copied().unwrap().to_vec()).unwrap();
        let start = catalog.source_count();
        catalog.register_asset(&asset, start);

        let resolved = resolve_texture(&catalog, &Replacements::new(), &name).unwrap();
        assert_eq!(
            resolved,
            ResolvedTexture {
                name: name.clone(),
                index: start,
                has_alpha: false,
            }
        );

        let bytes = circuit(
            vec![library_parts(b"TST7", &[triangle_primitive(0, 1)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TST7", &bytes);
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Placement,
            &name,
        )
        .unwrap();
        assert_eq!(assignment.material_copies[0].texture, name);
    }

    fn fabricated_placement(primitives: usize) -> PlacementMesh {
        PlacementMesh {
            object_id: 7,
            asset_tag: u32::from_le_bytes(*b"TST8"),
            meshes: vec![DecodedMesh {
                mesh_id: 0,
                article_index: 0,
                name: "Budget fixture".into(),
                tag: u32::from_le_bytes(*b"TST8"),
                vertices: [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]]
                    .into_iter()
                    .enumerate()
                    .map(|(index, position)| MeshVertex {
                        vertex_id: index,
                        position: Vec3::from_array(position),
                        vertex_part: Some(1),
                        source_index: index,
                    })
                    .collect(),
                polygons: (0..primitives)
                    .map(|index| MeshPolygon {
                        polygon_id: index,
                        vertex_ids: [0, 1, 2],
                        uvs: Some([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
                        material: 0,
                        primitive_index: index,
                    })
                    .collect(),
                materials: BTreeMap::from([(0, Some("base".into()))]),
            }],
        }
    }

    #[test]
    fn part_budget_rejects_without_side_effects() {
        let primitives = vec![triangle_primitive(0, 1); MAX_SURFACE_PRIMITIVES + 1];
        let bytes = circuit(
            vec![library_parts(b"TST8", &primitives)],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = fabricated_placement(MAX_SURFACE_PRIMITIVES + 1);
        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("primitives"));
        assert_eq!(error.max, Some(MAX_SURFACE_PRIMITIVES as u64));
        assert_eq!(error.found, Some((MAX_SURFACE_PRIMITIVES + 1) as u64));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn material_budget_rejects_without_side_effects() {
        let bytes = circuit(
            vec![library_parts(b"TST9", &[triangle_primitive(0, 1)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let actual = source_of(&crp, &bytes);
        let materials = vec![actual.materials[0].clone(); MAX_MATERIAL_SLOTS];
        let source = SurfaceSource {
            crp: &crp,
            bytes: &bytes,
            materials,
            methods: actual.methods.clone(),
        };
        let placement = placement_of(b"TST9", &bytes);
        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("materials"));
        assert_eq!(error.max, Some(MAX_MATERIAL_SLOTS as u64));
        assert_eq!(error.found, Some((MAX_MATERIAL_SLOTS + 1) as u64));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn uv_budget_rejects_without_side_effects() {
        let triangles = 86;
        let corners = triangles * CORNERS_PER_POLYGON;
        let primitive = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: Vec::new(),
            uvs: (0..256).map(|index| [index as f32 / 256.0, 0.5]).collect(),
            colors: vec![u32::MAX; corners],
            vertex_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            uv_indices: (0..corners).map(|corner| corner as u8).collect(),
            vt_first: 0,
        };
        let bytes = circuit(
            vec![library_parts(b"TS10", &[primitive])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS10", &bytes);
        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("uvs"));
        assert_eq!(error.max, Some(MAX_PRIMITIVE_UVS as u64));
        assert_eq!(error.found, Some(256));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn shared_source_materials_and_siblings_stay_byte_identical() {
        let bytes = circuit(
            vec![
                library_parts(b"TS11", &[triangle_primitive(0, 1)]),
                library_parts(b"TS12", &[triangle_primitive(0, 1)]),
            ],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS11", &bytes);
        let sibling_before = placement_of(b"TS12", &bytes);
        let original_material = crp.materials(&bytes).unwrap()[0].clone();
        let original_article = crp
            .article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
            .unwrap();
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap();

        assert_eq!(bytes, snapshot);
        assert_eq!(crp.materials(&bytes).unwrap()[0], original_material);
        assert_eq!(
            crp.article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
                .unwrap(),
            original_article
        );
        assert_eq!(placement_of(b"TS12", &bytes), sibling_before);
        let copy = &assignment.material_copies[0];
        assert_eq!(
            &copy.data[TEXTURE_START..TEXTURE_END],
            b"othr",
            "the copy changes only the texture FourCC"
        );
        let original = crp
            .entry_data(
                &bytes,
                crp.material_entries
                    .iter()
                    .find(|entry| entry.is_part(tags::MT))
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(&copy.data[..TEXTURE_START], &original[..TEXTURE_START]);
        assert_eq!(&copy.data[TEXTURE_END..], &original[TEXTURE_END..]);
    }

    #[test]
    fn no_op_assignments_skip_geometry_and_budgets() {
        let bytes = circuit(
            vec![library_parts(b"TS13", &[triangle_primitive(0, 1)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS13", &bytes);
        let catalog = catalog();
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Placement,
            "base",
        )
        .unwrap();
        assert!(!assignment.changed);
        assert_eq!(assignment.changed_faces, 0);
        assert!(assignment.geometry.is_none());
        assert!(assignment.mesh.is_none());

        let noop = assign_texture(
            &source,
            &placement,
            &catalog,
            &Replacements::new(),
            SurfaceTarget::Polygon {
                mesh_id: 0,
                polygon_id: 0,
            },
            "base",
        )
        .unwrap();
        assert!(!noop.changed);
    }

    #[test]
    fn invalid_targets_report_structured_errors() {
        let bytes = circuit(
            vec![library_parts(b"TS14", &[triangle_primitive(0, 1)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS14", &bytes);
        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Polygon {
                mesh_id: 0,
                polygon_id: 9,
            },
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "invalid_reference");
        assert_eq!(error.reason, Some("polygon_id"));
        assert_eq!(error.polygon_id, Some(9));

        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Polygon {
                mesh_id: 9,
                polygon_id: 0,
            },
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "invalid_reference");
        assert_eq!(error.reason, Some("mesh_id"));
        assert_eq!(error.mesh_id, Some(9));
    }

    #[test]
    fn multi_mesh_and_empty_placements_are_rejected_before_any_edit() {
        let bytes = circuit(
            vec![library_parts(b"TS19", &[triangle_primitive(0, 1)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let mut placement = placement_of(b"TS19", &bytes);
        let mut second = placement.meshes[0].clone();
        second.mesh_id = 1;
        placement.meshes.push(second);
        let edit = [UvEdit {
            polygon_id: 0,
            corner: 0,
            uv: [0.5, 0.5],
        }];

        // The spec's polygon target carries a mesh ID, but a local surface edit
        // addresses one library article. A multi-mesh placement is rejected
        // with its own reason instead of silently choosing the first mesh.
        let error = surface_error(
            assign_texture(
                &source,
                &placement,
                &catalog(),
                &Replacements::new(),
                SurfaceTarget::Placement,
                "othr",
            )
            .unwrap_err(),
        );
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("multiple_meshes"));
        assert_eq!(error.object_id, Some(7));
        assert_eq!(error.mesh_id, None);

        let error = surface_error(edit_uv(&source, &placement, 0, &edit).unwrap_err());
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("multiple_meshes"));

        // A placement with no decoded mesh reports `empty_mesh` from both
        // tools instead of writing an empty visual.
        placement.meshes.clear();
        let error = surface_error(
            assign_texture(
                &source,
                &placement,
                &catalog(),
                &Replacements::new(),
                SurfaceTarget::Placement,
                "othr",
            )
            .unwrap_err(),
        );
        assert_eq!(error.code, "empty_mesh");
        let error = surface_error(edit_uv(&source, &placement, 0, &edit).unwrap_err());
        assert_eq!(error.code, "empty_mesh");

        assert_eq!(bytes, snapshot);
    }

    fn two_triangle_primitive() -> Primitive {
        let mut primitive = triangle_primitive(0, 2);
        primitive.uvs = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
        primitive.uv_indices = vec![0, 1, 2, 2, 3, 3];
        primitive
    }

    fn repeated_triangle_primitive(triangles: usize) -> Primitive {
        let corners = triangles * CORNERS_PER_POLYGON;
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: Vec::new(),
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![u32::MAX; corners],
            vertex_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            uv_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            vt_first: 0,
        }
    }

    fn distinct_vertex_primitive(triangles: usize) -> Primitive {
        let corners = triangles * CORNERS_PER_POLYGON;
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: (0..256).map(|index| [index as f32, 0.0, 0.0]).collect(),
            normals: Vec::new(),
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![u32::MAX; corners],
            vertex_indices: (0..corners).map(|corner| (corner % 256) as u8).collect(),
            uv_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            vt_first: 0,
        }
    }

    fn seam_primitive(flags: u16, key_hi: u16, uv_offset: u32) -> Vec<u8> {
        let mut data = vec![0; 48];
        data[0..2].copy_from_slice(&prim_type::LIST.to_le_bytes());
        data[2..4].copy_from_slice(&flags.to_le_bytes());
        data[4..6].copy_from_slice(&0u16.to_le_bytes());
        data[6..8].copy_from_slice(&key_hi.to_le_bytes());
        data[40..44].copy_from_slice(&2u32.to_le_bytes());
        data[44..48].copy_from_slice(&2u32.to_le_bytes());
        for (slot, offset, size, kind, format) in [
            (11u32, 0u32, 48u16, 0u16, 0u16),
            (10u32, uv_offset, 24u16, 2u16, 1u16),
        ] {
            data.extend(slot.to_le_bytes());
            data.extend(offset.to_le_bytes());
            data.extend(size.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(format.to_le_bytes());
        }
        data.extend(b"\x01\x00vI\0\0\0\0");
        data.extend(b"\x01\x00uI");
        data.extend(3u32.to_le_bytes());
        data.extend([0u8, 1, 2]);
        data.extend([0u8, 1, 2]);
        data
    }

    /// Two primitives that address one shared `vt` window and separate `uv`
    /// windows, so both decoded polygons use the same vertex IDs but keep
    /// distinct seam values.
    fn seam_library_parts(tag: &[u8; 4], uvs: [[f32; 2]; 6]) -> Vec<NewPart> {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let vertices = floats(
            positions
                .into_iter()
                .flat_map(|position| [position[0], position[1], position[2], 1.0]),
        );
        let uvs = floats(uvs.into_iter().flat_map(|uv| [uv[0], uv[1]]));
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(0x8000, tag)),
            NewPart::level(tags::NAME, b"Seam fixture\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
            NewPart::part(tags::PR, 0, 3, seam_primitive(0x1234, 0x0101, 0)),
            NewPart::part(tags::PR, 1, 3, seam_primitive(0x5678, 0x0202, 24)),
            NewPart::part(tags::VT, 0, 3, vertices),
            NewPart::part(tags::UV, 0, 6, uvs),
        ];
        sort_parts(&mut parts[2..]);
        parts
    }

    /// One triangle list with a `vI` array only: no `uv` stream at all.
    fn uvless_primitive() -> Vec<u8> {
        let mut data = vec![0; 48];
        data[0..2].copy_from_slice(&prim_type::LIST.to_le_bytes());
        data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
        data[40..44].copy_from_slice(&1u32.to_le_bytes());
        data[44..48].copy_from_slice(&1u32.to_le_bytes());
        data.extend(11u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.extend(48u16.to_le_bytes());
        data.extend(0u16.to_le_bytes());
        data.extend(0u16.to_le_bytes());
        data.extend(0u16.to_le_bytes());
        data.extend(b"\x01\x00vI\0\0\0\0");
        data.extend([0u8, 1, 2]);
        data
    }

    fn uvless_library_parts(tag: &[u8; 4]) -> Vec<NewPart> {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let vertices = floats(
            positions
                .into_iter()
                .flat_map(|position| [position[0], position[1], position[2], 1.0]),
        );
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(0x8000, tag)),
            NewPart::level(tags::NAME, b"Uvless fixture\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
            NewPart::part(tags::PR, 0, 3, uvless_primitive()),
            NewPart::part(tags::VT, 0, 3, vertices),
        ];
        sort_parts(&mut parts[2..]);
        parts
    }

    #[test]
    fn shared_uv_index_is_separated_for_one_corner() {
        let bytes = circuit(
            vec![
                library_parts(b"TS15", &[two_triangle_primitive()]),
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![crate::stream_binding::fixtures::method(
                "Opaque",
                &crate::stream_binding::fixtures::OPAQUE_OPS,
            )],
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let original = crp
            .article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
            .unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS15", &bytes);
        let edit = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 2,
                uv: [1.5, 0.25],
            }],
        )
        .unwrap();

        assert!(edit.changed);
        assert_eq!(edit.changed_corners, 1);
        let mesh = edit.mesh.as_ref().unwrap();
        assert_eq!(
            mesh.polygons[0].uvs.unwrap(),
            [[0.0, 0.0], [1.0, 0.0], [1.5, 0.25]]
        );
        assert_eq!(
            mesh.polygons[1].uvs.unwrap(),
            [[0.0, 1.0], [1.0, 1.0], [1.0, 1.0]]
        );
        assert_eq!(
            mesh.polygons[0].vertex_ids,
            placement.meshes[0].polygons[0].vertex_ids
        );

        let geometry = edit.geometry.as_ref().unwrap();
        let primitive = &geometry.primitives[0];
        assert_eq!(
            primitive.uvs,
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.5, 0.25]]
        );
        assert_eq!(primitive.uv_indices, [0, 1, 4, 2, 3, 3]);
        assert_eq!(primitive.vertex_indices, [0, 1, 2, 3, 4, 5]);
        assert_eq!(primitive.positions, original.primitives[0].positions);
        assert_eq!(primitive.normals, original.primitives[0].normals);
        assert_eq!(primitive.colors, original.primitives[0].colors);
        assert_eq!(primitive.flags, original.primitives[0].flags);
        assert_eq!(primitive.key_hi, original.primitives[0].key_hi);
        assert_eq!(primitive.vt_first, original.primitives[0].vt_first);
        assert_eq!(bytes, snapshot);

        let bindings = crate::stream_binding::SourceBindings::resolve(&crp, &bytes).unwrap();
        let parts = crate::crp_export::private_article_parts(
            u32::from_le_bytes(*b"ts15"),
            &geometry.name,
            geometry,
            &bindings.table(),
        )
        .unwrap();
        let output = write_circuit(vec![parts], Vec::new()).unwrap();
        let staged_crp = Crp::parse(&output).unwrap();
        let staged_articles = staged_crp.articles(&output).unwrap();
        let staged = staged_crp
            .article_geometry(&output, &staged_articles[0])
            .unwrap();
        assert_eq!(staged.primitives[0].uvs, primitive.uvs);
        assert_eq!(staged.primitives[0].uv_indices, primitive.uv_indices);
        assert_eq!(staged.primitives[0].positions, primitive.positions);
        assert_eq!(
            staged.primitives[0].vertex_indices,
            primitive.vertex_indices
        );
    }

    #[test]
    fn repeat_coordinates_update_in_place() {
        let mut primitive = triangle_primitive(0, 1);
        primitive.uvs[2] = [3.5, -2.0];
        let bytes = circuit(
            vec![library_parts(b"TS16", &[primitive])],
            Vec::new(),
            &[(b"base", b"Opaque", [1, 1])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS16", &bytes);
        let edit = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [-1.5, 4.25],
            }],
        )
        .unwrap();

        assert!(edit.changed);
        let mesh = edit.mesh.as_ref().unwrap();
        assert_eq!(mesh.polygons[0].uvs.unwrap()[0], [-1.5, 4.25]);
        assert_eq!(mesh.polygons[0].uvs.unwrap()[2], [3.5, -2.0]);
        let primitive = &edit.geometry.as_ref().unwrap().primitives[0];
        assert_eq!(primitive.uvs, vec![[-1.5, 4.25], [1.0, 0.0], [3.5, -2.0]]);
        assert_eq!(primitive.uv_indices, [0, 1, 2]);
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn seam_corner_across_primitives_changes_only_its_primitive() {
        let bytes = circuit(
            vec![seam_library_parts(
                b"TS17",
                [
                    [0.0, 0.0],
                    [1.0, 0.0],
                    [0.0, 1.0],
                    [0.5, 0.5],
                    [1.0, 0.0],
                    [0.0, 1.0],
                ],
            )],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let original = crp
            .article_geometry(&bytes, &crp.articles(&bytes).unwrap()[0])
            .unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS17", &bytes);
        let decoded = &placement.meshes[0];
        assert_eq!(decoded.vertices.len(), 3);
        assert_eq!(
            decoded.polygons[0].vertex_ids,
            decoded.polygons[1].vertex_ids
        );
        assert_eq!(decoded.polygons[1].uvs.unwrap()[0], [0.5, 0.5]);

        let edit = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [0.25, 2.0],
            }],
        )
        .unwrap();

        let geometry = edit.geometry.as_ref().unwrap();
        assert_eq!(
            geometry.primitives[0].uvs,
            vec![[0.25, 2.0], [1.0, 0.0], [0.0, 1.0]]
        );
        assert_eq!(geometry.primitives[0].uv_indices, [0, 1, 2]);
        assert_eq!(
            geometry.primitives[0].positions,
            original.primitives[0].positions
        );
        assert_eq!(geometry.primitives[0].flags, 0x1234);
        assert_eq!(geometry.primitives[0].key_hi, 0x0101);
        assert_eq!(geometry.primitives[1], original.primitives[1]);
        assert_eq!(geometry.primitives[1].flags, 0x5678);
        assert_eq!(geometry.primitives[1].key_hi, 0x0202);
        let mesh = edit.mesh.as_ref().unwrap();
        assert_eq!(mesh.polygons[1], placement.meshes[0].polygons[1]);
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn equal_uv_values_are_not_merged_after_separation() {
        let mut primitive = triangle_primitive(0, 2);
        primitive.uvs = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.5, 0.5]];
        primitive.uv_indices = vec![0, 1, 2, 3, 1, 2];
        let bytes = circuit(
            vec![library_parts(b"TS18", &[primitive])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS18", &bytes);
        let edit = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 1,
                uv: [0.5, 0.5],
            }],
        )
        .unwrap();

        let primitive = &edit.geometry.as_ref().unwrap().primitives[0];
        assert_eq!(
            primitive.uvs,
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.5, 0.5], [0.5, 0.5]]
        );
        assert_eq!(primitive.uv_indices, [0, 4, 2, 3, 1, 2]);
        assert_eq!(primitive.uv_indices[1], 4);
        assert_eq!(primitive.uv_indices[4], 1);
        assert_eq!(primitive.uv_indices[3], 3);
        let mesh = edit.mesh.as_ref().unwrap();
        assert_eq!(
            mesh.polygons[0].uvs.unwrap(),
            [[0.0, 0.0], [0.5, 0.5], [0.0, 1.0]]
        );
        assert_eq!(
            mesh.polygons[1].uvs.unwrap(),
            [[0.5, 0.5], [1.0, 0.0], [0.0, 1.0]]
        );
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn unchanged_uv_edits_are_no_ops() {
        let bytes = circuit(
            vec![library_parts(b"TS19", &[two_triangle_primitive()])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS19", &bytes);
        let edit = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 1,
                corner: 0,
                uv: [0.0, 1.0],
            }],
        )
        .unwrap();
        assert!(!edit.changed);
        assert_eq!(edit.changed_corners, 0);
        assert!(edit.mesh.is_none());
        assert!(edit.geometry.is_none());
    }

    #[test]
    fn invalid_uv_edits_report_structured_errors() {
        let bytes = circuit(
            vec![library_parts(b"TS20", &[two_triangle_primitive()])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS20", &bytes);

        let error = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 3,
                uv: [0.1, 0.2],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "invalid_reference");
        assert_eq!(error.reason, Some("corner_id"));
        assert_eq!(error.corner, Some(3));

        let error = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 9,
                corner: 0,
                uv: [0.1, 0.2],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "invalid_reference");
        assert_eq!(error.reason, Some("polygon_id"));

        let error = edit_uv(
            &source,
            &placement,
            0,
            &[
                UvEdit {
                    polygon_id: 0,
                    corner: 0,
                    uv: [0.1, 0.2],
                },
                UvEdit {
                    polygon_id: 0,
                    corner: 0,
                    uv: [0.3, 0.4],
                },
            ],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "duplicate_corner");
        assert_eq!(error.reason, Some("corner_id"));

        for uv in [[f32::NAN, 0.0], [0.0, f32::INFINITY]] {
            let error = edit_uv(
                &source,
                &placement,
                0,
                &[UvEdit {
                    polygon_id: 0,
                    corner: 0,
                    uv,
                }],
            )
            .unwrap_err();
            let error = surface_error(error);
            assert_eq!(error.code, "invalid_uv");
            assert_eq!(error.reason, Some("value"));
        }

        let error = edit_uv(
            &source,
            &placement,
            9,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [0.1, 0.2],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "invalid_reference");
        assert_eq!(error.reason, Some("mesh_id"));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn uv_edits_reject_untextured_layouts() {
        let bytes = circuit(
            vec![uvless_library_parts(b"TS21")],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS21", &bytes);
        let error = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [0.1, 0.2],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("no_uvs"));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn uv_budget_overflow_rejects_without_side_effects() {
        let triangles = 85;
        let corners = triangles * CORNERS_PER_POLYGON;
        let primitive = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: Vec::new(),
            uvs: (0..255).map(|index| [index as f32 / 255.0, 0.25]).collect(),
            colors: vec![u32::MAX; corners],
            vertex_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            uv_indices: {
                let mut indices: Vec<u8> = (0..corners).map(|corner| corner as u8).collect();
                indices[1] = 0;
                indices
            },
            vt_first: 0,
        };
        let bytes = circuit(
            vec![library_parts(b"TS22", &[primitive])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS22", &bytes);
        let error = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [1.5, 0.25],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("uvs"));
        assert_eq!(error.max, Some(MAX_PRIMITIVE_UVS as u64));
        assert_eq!(error.found, Some(256));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn uv_edit_corner_and_vertex_budgets_reject_without_side_effects() {
        let bytes = circuit(
            vec![library_parts(
                b"TS23",
                &[repeated_triangle_primitive(1_366)],
            )],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS23", &bytes);
        let error = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [0.25, 0.75],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("corners"));
        assert_eq!(error.max, Some(MAX_PRIMITIVE_CORNERS as u64));
        assert_eq!(error.found, Some(4_098));
        assert_eq!(bytes, snapshot);

        let bytes = circuit(
            vec![library_parts(b"TS24", &[distinct_vertex_primitive(86)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS24", &bytes);
        let error = edit_uv(
            &source,
            &placement,
            0,
            &[UvEdit {
                polygon_id: 0,
                corner: 0,
                uv: [0.25, 0.75],
            }],
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("vertices"));
        assert_eq!(error.max, Some(MAX_PRIMITIVE_VERTICES as u64));
        assert_eq!(error.found, Some(256));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn existing_identical_material_slot_is_reused() {
        let bytes = circuit(
            vec![
                library_parts(b"TS25", &[triangle_primitive(0, 1)]),
                library_parts(b"TS26", &[triangle_primitive(0, 1)]),
            ],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0]), (b"othr", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS25", &bytes);
        let sibling = placement_of(b"TS26", &bytes);
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap();

        assert!(assignment.changed);
        assert_eq!(assignment.changed_faces, 1);
        assert!(assignment.material_copies.is_empty());
        assert_eq!(assignment.runs.len(), 1);
        assert_eq!(assignment.runs[0].material, 1);
        let mesh = assignment.mesh.as_ref().unwrap();
        assert_eq!(mesh.polygons[0].material, 1);
        assert_eq!(
            mesh.materials.get(&0).and_then(Option::as_deref),
            Some("base")
        );
        assert_eq!(
            mesh.materials.get(&1).and_then(Option::as_deref),
            Some("othr")
        );
        assert_eq!(source.materials[0].texture, *b"base");
        assert_eq!(source.materials[1].texture, *b"othr");
        assert_eq!(placement_of(b"TS26", &bytes), sibling);
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn split_preserves_parallel_vertex_normals() {
        let mut primitive = triangle_primitive(0, 2);
        primitive.normals = primitive
            .positions
            .iter()
            .map(|position| [position[0], 1.0, position[2]])
            .collect();
        let expected = primitive.normals.clone();
        let bytes = circuit(
            vec![library_parts(b"TS27", &[primitive])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS27", &bytes);
        let assignment = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Polygon {
                mesh_id: 0,
                polygon_id: 0,
            },
            "othr",
        )
        .unwrap();

        let geometry = assignment.geometry.as_ref().unwrap();
        assert_eq!(geometry.primitives.len(), 2);
        for primitive in &geometry.primitives {
            assert_eq!(primitive.normals.len(), primitive.positions.len());
        }
        assert_eq!(
            geometry
                .primitives
                .iter()
                .flat_map(|primitive| primitive.normals.clone())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn corner_budget_rejects_without_side_effects() {
        let bytes = circuit(
            vec![library_parts(
                b"TS28",
                &[repeated_triangle_primitive(1_366)],
            )],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS28", &bytes);
        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("corners"));
        assert_eq!(error.max, Some(MAX_PRIMITIVE_CORNERS as u64));
        assert_eq!(error.found, Some(4_098));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn vertex_budget_rejects_without_side_effects() {
        let bytes = circuit(
            vec![library_parts(b"TS29", &[distinct_vertex_primitive(86)])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS29", &bytes);
        let error = assign_texture(
            &source,
            &placement,
            &catalog(),
            &Replacements::new(),
            SurfaceTarget::Placement,
            "othr",
        )
        .unwrap_err();
        let error = surface_error(error);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("vertices"));
        assert_eq!(error.max, Some(MAX_PRIMITIVE_VERTICES as u64));
        assert_eq!(error.found, Some(256));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn source_snapshot_verification_compares_corner_uvs() {
        let bytes = circuit(
            vec![library_parts(b"TS30", &[two_triangle_primitive()])],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let mut placement = placement_of(b"TS30", &bytes);
        verify_source_snapshot(&source, &placement).unwrap();

        placement.meshes[0].polygons[0].uvs.as_mut().unwrap()[1][0] += 0.25;
        let error = surface_error(verify_source_snapshot(&source, &placement).unwrap_err());
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("corner_uvs"));
        assert_eq!(error.polygon_id, Some(0));
        assert_eq!(bytes, snapshot);
    }

    #[test]
    fn uv_edit_batch_cap_accepts_the_last_batch_and_rejects_the_next() {
        // One primitive per triangle keeps every changed corner within the
        // per-primitive UV budget while the batch still reaches 4,096 edits.
        let primitives = vec![triangle_primitive(0, 1); MAX_UV_EDITS / CORNERS_PER_POLYGON];
        assert_eq!(primitives.len() * CORNERS_PER_POLYGON, MAX_UV_EDITS - 1);
        let mut primitives = primitives;
        primitives.push(triangle_primitive(0, 1));
        let bytes = circuit(
            vec![library_parts(b"TS31", &primitives)],
            Vec::new(),
            &[(b"base", b"Opaque", [0, 0])],
        );
        let snapshot = bytes.clone();
        let crp = Crp::parse(&bytes).unwrap();
        let source = source_of(&crp, &bytes);
        let placement = placement_of(b"TS31", &bytes);

        let edits = |count: usize| {
            (0..count)
                .map(|index| UvEdit {
                    polygon_id: index / CORNERS_PER_POLYGON,
                    corner: index % CORNERS_PER_POLYGON,
                    uv: [index as f32, 0.5],
                })
                .collect::<Vec<_>>()
        };
        let accepted = edit_uv(&source, &placement, 0, &edits(MAX_UV_EDITS)).unwrap();
        assert!(accepted.changed);
        assert_eq!(accepted.changed_corners, MAX_UV_EDITS);
        assert_eq!(bytes, snapshot);

        let error =
            surface_error(edit_uv(&source, &placement, 0, &edits(MAX_UV_EDITS + 1)).unwrap_err());
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("edits"));
        assert_eq!(error.max, Some(MAX_UV_EDITS as u64));
        assert_eq!(error.found, Some(MAX_UV_EDITS as u64 + 1));
        assert_eq!(bytes, snapshot);
    }
}
