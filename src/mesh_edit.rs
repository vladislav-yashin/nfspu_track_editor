//! Revision-scoped mesh addresses for placed visual library articles.
//!
//! `edit_mesh` needs to name individual positions, triangles and corners of a
//! placed SCN visual without exposing the whole track projection. This module
//! decodes one placement's library article into dense source-order IDs and
//! serves bounded inspection pages over them. IDs are valid only for the
//! snapshot they were decoded from; any document edit changes the revision and
//! requires fresh inspection.
//!
//! A position identity is the source `vt` part plus the source vertex index, so
//! adjacent faces that reference one vertex share its ID even across a UV seam,
//! while equal index windows in different parts stay distinct. UVs are stored
//! per corner, not per position, so a seam can give one shared position several
//! corner values. Polygon IDs follow the source primitive and corner order;
//! corner IDs are the polygon ID times three plus the ordered corner index.
//!
//! Only placed visual library articles are addressable. CRP world articles
//! (including generated road, collision and other gameplay geometry), animated
//! articles, articles with more than one LOD, non-triangle streams and
//! non-identity article transforms are rejected with structured errors.

use crate::{
    objects::{MeshKey, Object},
    track_geometry::article_vertex_parts,
};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use nfs_formats::crp::{ArticleGeometry, Base, Crp, Material, Primitive, prim_type, tags};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
};

/// Largest number of entries in one inspection page, matching
/// `get_track_geometry`'s bound.
pub const MAX_MESH_PAGE_ENTRIES: u64 = 256;
/// Largest serialized inspection page, matching `get_track_geometry`'s bound.
pub const MAX_MESH_PAGE_BYTES: usize = 256 * 1024;
/// Space reserved for page metadata inside [`MAX_MESH_PAGE_BYTES`].
const PAGE_METADATA_RESERVE: usize = 4 * 1024;

/// Imported assets are limited to 262,144 vertices per group.
pub const MAX_MESH_VERTICES: usize = 262_144;
/// The import profile permits 786,432 corners per group. A mesh edit face is a
/// triangle, so the polygon cap is one third of that corner budget.
pub const MAX_MESH_POLYGONS: usize = MAX_MESH_VERTICES;
/// Imported assets are limited to 4,096 primitives per group.
pub const MAX_MESH_PRIMITIVES: usize = 4_096;
const CORNERS_PER_POLYGON: usize = 3;

/// Structured decoder, address or page failure.
///
/// `code`, `message` and the optional fields are serialized directly so an MCP
/// handler can return the identified target or limit without translation.
#[derive(Clone, Debug, Serialize)]
pub struct MeshError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub article_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primitive_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

impl MeshError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            object_id: None,
            mesh_id: None,
            article_index: None,
            primitive_index: None,
            reason: None,
            limit: None,
            max: None,
            found: None,
            offset: None,
            total: None,
        }
    }

    fn invalid_object(object_id: usize, message: impl Into<String>) -> Self {
        Self {
            object_id: Some(object_id),
            ..Self::new("invalid_object", message)
        }
    }

    fn unsupported_target(
        object_id: usize,
        article_index: Option<usize>,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            object_id: Some(object_id),
            article_index,
            reason: Some(reason),
            ..Self::new("unsupported_target", message)
        }
    }

    fn unsupported_layout(
        article_index: usize,
        primitive_index: Option<usize>,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            article_index: Some(article_index),
            primitive_index,
            reason: Some(reason),
            ..Self::new("unsupported_layout", message)
        }
    }

    fn limit_exceeded(article_index: usize, limit: &'static str, max: usize, found: usize) -> Self {
        Self {
            article_index: Some(article_index),
            limit: Some(limit),
            max: Some(max as u64),
            found: Some(found as u64),
            ..Self::new(
                "limit_exceeded",
                format!("{limit} count {found} exceeds the {max}-entry mesh limit"),
            )
        }
    }

    fn invalid_bounds(offset: u64, total: u64, message: impl Into<String>) -> Self {
        Self {
            offset: Some(offset),
            total: Some(total),
            ..Self::new("invalid_bounds", message)
        }
    }

    fn page_too_large(section: &'static str, offset: u64, bytes: usize) -> Self {
        Self {
            offset: Some(offset),
            limit: Some("page_bytes"),
            max: Some(MAX_MESH_PAGE_BYTES as u64),
            found: Some(bytes as u64),
            ..Self::new(
                "page_too_large",
                format!(
                    "A single {section} entry at offset {offset} exceeds the {MAX_MESH_PAGE_BYTES}-byte page limit and cannot be returned"
                ),
            )
        }
    }
}

impl fmt::Display for MeshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for MeshError {}

/// Inspection sections exposed by `edit_mesh` in inspect mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectionSection {
    Meshes,
    Vertices,
    Polygons,
    Corners,
}

impl InspectionSection {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "meshes" => Some(Self::Meshes),
            "vertices" => Some(Self::Vertices),
            "polygons" => Some(Self::Polygons),
            "corners" => Some(Self::Corners),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Meshes => "meshes",
            Self::Vertices => "vertices",
            Self::Polygons => "polygons",
            Self::Corners => "corners",
        }
    }

    fn count(self, mesh: &DecodedMesh) -> usize {
        match self {
            Self::Meshes => 1,
            Self::Vertices => mesh.vertices.len(),
            Self::Polygons => mesh.polygons.len(),
            Self::Corners => mesh.polygons.len() * CORNERS_PER_POLYGON,
        }
    }
}

/// One decoded position in asset-local metres.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshVertex {
    pub vertex_id: usize,
    pub position: Vec3,
    /// Source `vt` part identity and vertex index inside that part.
    pub vertex_part: Option<u32>,
    pub source_index: usize,
}

/// One decoded triangle in source corner order.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshPolygon {
    pub polygon_id: usize,
    pub vertex_ids: [usize; CORNERS_PER_POLYGON],
    /// Per-corner UVs parallel to `vertex_ids`; `None` when the source
    /// primitive has no UV stream.
    pub uvs: Option<[[f32; 2]; CORNERS_PER_POLYGON]>,
    pub material: u16,
    pub primitive_index: usize,
}

/// One placed visual article decoded into stable source-order identities.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedMesh {
    pub mesh_id: usize,
    pub article_index: usize,
    pub name: String,
    pub tag: u32,
    pub vertices: Vec<MeshVertex>,
    pub polygons: Vec<MeshPolygon>,
    /// Material slots used by this mesh, with their CRP texture names when the
    /// material references a printable four-character name.
    pub materials: BTreeMap<u16, Option<String>>,
}

/// Every mesh article reached by one placed SCN visual.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementMesh {
    pub object_id: usize,
    pub asset_tag: u32,
    pub meshes: Vec<DecodedMesh>,
}

impl PlacementMesh {
    fn total(&self, section: InspectionSection) -> usize {
        self.meshes.iter().map(|mesh| section.count(mesh)).sum()
    }

    fn locate(
        &self,
        section: InspectionSection,
        mut index: usize,
    ) -> Option<(&DecodedMesh, usize)> {
        for mesh in &self.meshes {
            let count = section.count(mesh);
            if index < count {
                return Some((mesh, index));
            }
            index -= count;
        }
        None
    }

    fn entry(&self, section: InspectionSection, index: usize) -> Value {
        match section {
            InspectionSection::Meshes => {
                let mesh = &self.meshes[index];
                json!({
                    "mesh_id": mesh.mesh_id,
                    "article_index": mesh.article_index,
                    "name": mesh.name,
                    "vertex_count": mesh.vertices.len(),
                    "polygon_count": mesh.polygons.len(),
                    "materials": mesh.materials.iter().map(|(&slot, texture)| json!({
                        "slot": slot,
                        "texture": texture,
                    })).collect::<Vec<_>>(),
                })
            }
            InspectionSection::Vertices => {
                let (mesh, local) = self
                    .locate(section, index)
                    .expect("page index within mesh total");
                let vertex = &mesh.vertices[local];
                json!({
                    "mesh_id": mesh.mesh_id,
                    "vertex_id": vertex.vertex_id,
                    "position": vertex.position.to_array(),
                })
            }
            InspectionSection::Polygons => {
                let (mesh, local) = self
                    .locate(section, index)
                    .expect("page index within mesh total");
                let polygon = &mesh.polygons[local];
                json!({
                    "mesh_id": mesh.mesh_id,
                    "polygon_id": polygon.polygon_id,
                    "vertex_ids": polygon.vertex_ids,
                    "uvs": polygon.uvs,
                    "material": polygon.material,
                    "texture": mesh.materials.get(&polygon.material).and_then(Option::as_deref),
                    "primitive_id": polygon.primitive_index,
                })
            }
            InspectionSection::Corners => {
                let (mesh, local) = self
                    .locate(section, index)
                    .expect("page index within mesh total");
                let polygon = &mesh.polygons[local / CORNERS_PER_POLYGON];
                let corner = local % CORNERS_PER_POLYGON;
                json!({
                    "mesh_id": mesh.mesh_id,
                    "polygon_id": polygon.polygon_id,
                    "corner_id": local,
                    "corner": corner,
                    "vertex_id": polygon.vertex_ids[corner],
                    "uv": polygon.uvs.map(|uvs| uvs[corner]),
                })
            }
        }
    }

    /// Serves one bounded page. The IDs in every entry are decoded from the
    /// snapshot, never renumbered from `offset`, so pages from separate calls
    /// name the same source identities.
    pub fn page(
        &self,
        section: InspectionSection,
        offset: u64,
        limit: u64,
    ) -> Result<InspectionPage> {
        let total_entries = self.total(section);
        let total = u64::try_from(total_entries).context("Mesh page total is not addressable")?;
        if limit == 0 {
            return Err(
                MeshError::invalid_bounds(offset, total, "limit must be at least 1").into(),
            );
        }
        if limit > MAX_MESH_PAGE_ENTRIES {
            return Err(MeshError {
                limit: Some("page_entries"),
                max: Some(MAX_MESH_PAGE_ENTRIES),
                found: Some(limit),
                ..MeshError::new(
                    "limit_exceeded",
                    format!("limit must not exceed {MAX_MESH_PAGE_ENTRIES} entries per page"),
                )
            }
            .into());
        }
        if offset > total {
            return Err(MeshError::invalid_bounds(
                offset,
                total,
                format!(
                    "offset {offset} is outside the {total} entries in {}",
                    section.name()
                ),
            )
            .into());
        }
        let offset_index = usize::try_from(offset).context("Page offset is not addressable")?;
        let limit_index = usize::try_from(limit).context("Page limit is not addressable")?;
        let end = total_entries.min(offset_index.saturating_add(limit_index));
        let mut entries = Vec::new();
        let mut entry_bytes = 0usize;
        for index in offset_index..end {
            let entry = self.entry(section, index);
            let size = serde_json::to_vec(&entry)
                .context("Cannot size a mesh inspection entry")?
                .len();
            if !entries.is_empty()
                && entry_bytes.saturating_add(size) > MAX_MESH_PAGE_BYTES - PAGE_METADATA_RESERVE
            {
                break;
            }
            entry_bytes = entry_bytes.saturating_add(size);
            entries.push(entry);
        }
        loop {
            let next = offset_index
                .checked_add(entries.len())
                .context("Mesh page offset overflows")?;
            let next_offset = if next < total_entries {
                Some(u64::try_from(next).context("Mesh page offset is not addressable")?)
            } else {
                None
            };
            let page = InspectionPage {
                section: section.name(),
                offset,
                limit,
                total,
                entries: entries.clone(),
                next_offset,
                max_limit: MAX_MESH_PAGE_ENTRIES,
                max_bytes: MAX_MESH_PAGE_BYTES,
            };
            let bytes = serde_json::to_vec(&page).context("Cannot size a mesh inspection page")?;
            if bytes.len() <= MAX_MESH_PAGE_BYTES {
                return Ok(page);
            }
            if entries.len() <= 1 {
                return Err(MeshError::page_too_large(section.name(), offset, bytes.len()).into());
            }
            entries.pop();
        }
    }
}

/// One bounded inspection page, without document or revision metadata.
#[derive(Clone, Debug, Serialize)]
pub struct InspectionPage {
    pub section: &'static str,
    pub offset: u64,
    pub limit: u64,
    pub total: u64,
    pub entries: Vec<Value>,
    pub next_offset: Option<u64>,
    pub max_limit: u64,
    pub max_bytes: usize,
}

/// Decodes the mesh articles of one placed visual.
///
/// `object` must be a live SCN placement. World CRP articles (including road
/// and physics geometry) and retired sources are rejected rather than treated
/// as visual assets.
pub fn decode_placement(crp: &Crp, data: &[u8], object: &Object) -> Result<PlacementMesh> {
    if object.deleted {
        return Err(MeshError::invalid_object(object.id, "Object does not exist").into());
    }
    match object.source {
        MeshKey::Scn(tag) => decode_scn_placement(crp, data, object, tag),
        MeshKey::Crp(article_index) => Err(MeshError::unsupported_target(
            object.id,
            Some(article_index),
            "world_article",
            format!(
                "Object {} targets CRP world article {article_index}, which may contain road, collision, or gameplay geometry; mesh editing supports placed visual library articles only",
                object.id
            ),
        )
        .into()),
        MeshKey::Retired => Err(MeshError::unsupported_target(
            object.id,
            None,
            "retired_object",
            format!("Object {} is retired and has no editable mesh", object.id),
        )
        .into()),
    }
}

fn decode_scn_placement(
    crp: &Crp,
    data: &[u8],
    object: &Object,
    tag: u32,
) -> Result<PlacementMesh> {
    if tag == 0 {
        return Err(MeshError {
            object_id: Some(object.id),
            ..MeshError::new(
                "missing_mesh",
                format!("Object {} has no visual asset tag", object.id),
            )
        }
        .into());
    }
    let articles = crp.articles(data).context("Cannot list CRP articles")?;
    let mut library = Vec::new();
    let mut world = None;
    for (article_index, article) in articles.iter().enumerate() {
        let Some(base_entry) = article.level(tags::BASE) else {
            continue;
        };
        let base = Base::parse(crp.entry_data(data, base_entry)?, base_entry.data_offset())
            .with_context(|| {
                format!("Cannot parse the Base record of CRP article {article_index}")
            })?;
        if base.tag_u32() != tag {
            continue;
        }
        if base.is_library() {
            library.push(article_index);
        } else if world.is_none() {
            world = Some(article_index);
        }
    }
    if library.is_empty() {
        return Err(match world {
            Some(article_index) => MeshError::unsupported_target(
                object.id,
                Some(article_index),
                "physics_article",
                format!(
                    "Object {} references CRP article {article_index} with world or physics geometry; mesh editing supports placed visual library articles only",
                    object.id
                ),
            ),
            None => MeshError {
                object_id: Some(object.id),
                ..MeshError::new(
                    "missing_mesh",
                    format!(
                        "Object {} references visual tag {:?}, but the CRP has no matching library article",
                        object.id,
                        tag_text(tag)
                    ),
                )
            },
        }
        .into());
    }
    let first_library = library.first().copied();
    let materials = crp.materials(data).context("Cannot decode CRP materials")?;
    for &article_index in &library {
        let article = &articles[article_index];
        let geometry = crp
            .article_geometry(data, article)
            .with_context(|| format!("Cannot decode CRP article {article_index}"))?;
        if !has_drawable_polygons(&geometry) {
            continue;
        }
        let vertex_parts = article_vertex_parts(crp, data, article).with_context(|| {
            format!("Cannot resolve vertex streams of CRP article {article_index}")
        })?;
        let base = geometry
            .base
            .as_ref()
            .context("A selected library article lost its Base record")?;
        let animated =
            article.level(tags::ANQT).is_some() || base.anim != 0 || base.anim_frames != 0;
        let mesh = decode_mesh(
            0,
            article_index,
            base.tag_u32(),
            &geometry,
            &vertex_parts,
            &materials,
            animated,
        )?;
        return Ok(PlacementMesh {
            object_id: object.id,
            asset_tag: tag,
            meshes: vec![mesh],
        });
    }
    Err(MeshError {
        object_id: Some(object.id),
        article_index: first_library.or(world),
        ..MeshError::new(
            "empty_mesh",
            format!(
                "Object {} references visual tag {:?}, but no matching library article has triangles",
                object.id,
                tag_text(tag)
            ),
        )
    }
    .into())
}

fn tag_text(tag: u32) -> String {
    String::from_utf8_lossy(&tag.to_le_bytes()).into_owned()
}

fn has_drawable_polygons(geometry: &ArticleGeometry) -> bool {
    geometry.primitives.iter().any(|primitive| {
        let sequence = if primitive.colors.is_empty() {
            primitive.positions.len()
        } else {
            primitive.colors.len().min(primitive.positions.len())
        };
        match (primitive.prim_type, primitive.vertex_indices.is_empty()) {
            (prim_type::LIST, false) => primitive.vertex_indices.len() >= CORNERS_PER_POLYGON,
            (prim_type::LIST, true) => {
                sequence >= CORNERS_PER_POLYGON && sequence.is_multiple_of(CORNERS_PER_POLYGON)
            }
            (prim_type::STRIP, false) => primitive.vertex_indices.len() >= CORNERS_PER_POLYGON,
            (prim_type::STRIP, true) => sequence >= CORNERS_PER_POLYGON,
            (prim_type::QUADS, true) => sequence >= 4 && sequence.is_multiple_of(4),
            _ => false,
        }
    })
}

fn identity_transform(matrix: &[f32; 16]) -> bool {
    *matrix == Mat4::IDENTITY.to_cols_array()
}

fn decode_mesh(
    mesh_id: usize,
    article_index: usize,
    tag: u32,
    geometry: &ArticleGeometry,
    vertex_parts: &[Option<u32>],
    materials: &[Material],
    animated: bool,
) -> Result<DecodedMesh> {
    ensure!(
        geometry.primitives.len() == vertex_parts.len(),
        "Article {article_index} has {} primitives but {} source vertex parts",
        geometry.primitives.len(),
        vertex_parts.len()
    );
    if animated {
        return Err(MeshError::unsupported_layout(
            article_index,
            None,
            "animated_article",
            "Animated visual articles are unsupported by mesh editing",
        )
        .into());
    }
    if geometry
        .transform
        .is_some_and(|matrix| !identity_transform(&matrix))
        || !geometry
            .transforms
            .iter()
            .all(|(_, matrix)| identity_transform(matrix))
    {
        return Err(MeshError::unsupported_layout(
            article_index,
            None,
            "article_transform",
            "A visual article with a non-identity transform cannot be addressed in asset-local metres",
        )
        .into());
    }
    if geometry.primitives.len() > MAX_MESH_PRIMITIVES {
        return Err(MeshError::limit_exceeded(
            article_index,
            "primitives",
            MAX_MESH_PRIMITIVES,
            geometry.primitives.len(),
        )
        .into());
    }
    let lods: BTreeSet<_> = geometry
        .primitives
        .iter()
        .map(|primitive| primitive.lod)
        .collect();
    if lods.len() > 1 {
        return Err(MeshError::unsupported_layout(
            article_index,
            None,
            "multiple_lods",
            "Visual articles with more than one LOD are unsupported by mesh editing",
        )
        .into());
    }
    let mut vertices = Vec::new();
    let mut source_vertices = HashMap::<(Option<u32>, usize), usize>::new();
    let mut polygons = Vec::new();
    let mut used_materials = BTreeSet::new();
    for (primitive_index, primitive) in geometry.primitives.iter().enumerate() {
        let corners = validate_primitive(primitive, article_index, primitive_index, materials)?;
        let part = vertex_parts[primitive_index];
        if !primitive.positions.is_empty() && part.is_none() {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "missing_vertex_stream",
                format!("Primitive {primitive_index} has positions without a source vt part"),
            )
            .into());
        }
        let window = usize::try_from(primitive.vt_first)
            .context("Source vertex window is not addressable")?;
        for (local, position) in primitive.positions.iter().enumerate() {
            let source_index = window
                .checked_add(local)
                .context("Source vertex index overflows")?;
            if let std::collections::hash_map::Entry::Vacant(entry) =
                source_vertices.entry((part, source_index))
            {
                if vertices.len() >= MAX_MESH_VERTICES {
                    return Err(MeshError::limit_exceeded(
                        article_index,
                        "vertices",
                        MAX_MESH_VERTICES,
                        vertices.len() + 1,
                    )
                    .into());
                }
                let position = Vec3::from_array(*position);
                if !position.is_finite() {
                    return Err(MeshError::unsupported_layout(
                        article_index,
                        Some(primitive_index),
                        "invalid_attribute",
                        format!("Primitive {primitive_index} has a non-finite position"),
                    )
                    .into());
                }
                let vertex_id = vertices.len();
                entry.insert(vertex_id);
                vertices.push(MeshVertex {
                    vertex_id,
                    position,
                    vertex_part: part,
                    source_index,
                });
            }
        }
        let mut corner_vertices = Vec::with_capacity(corners);
        let mut corner_uvs = (!primitive.uvs.is_empty()).then(|| Vec::with_capacity(corners));
        for corner in 0..corners {
            let local = primitive
                .vertex_indices
                .get(corner)
                .map_or(corner, |&index| usize::from(index));
            let source_index = window
                .checked_add(local)
                .context("Source vertex index overflows")?;
            let Some(&vertex_id) = source_vertices.get(&(part, source_index)) else {
                return Err(MeshError::unsupported_layout(
                    article_index,
                    Some(primitive_index),
                    "vertex_index",
                    format!(
                        "Primitive {primitive_index} corner {corner} references source vertex {source_index} outside its window"
                    ),
                )
                .into());
            };
            corner_vertices.push(vertex_id);
            if let Some(uvs) = corner_uvs.as_mut() {
                uvs.push(corner_uv(primitive, corner));
            }
        }
        used_materials.insert(primitive.material);
        for triangle in 0..corners / CORNERS_PER_POLYGON {
            if polygons.len() >= MAX_MESH_POLYGONS {
                return Err(MeshError::limit_exceeded(
                    article_index,
                    "polygons",
                    MAX_MESH_POLYGONS,
                    polygons.len() + 1,
                )
                .into());
            }
            let start = triangle * CORNERS_PER_POLYGON;
            let vertex_ids = if let Some(ids) = corner_vertices.get(start..start + 3) {
                [ids[0], ids[1], ids[2]]
            } else {
                unreachable!("corner count is a multiple of three")
            };
            let uvs = corner_uvs.as_ref().map(|uvs| {
                // The corner vector has one entry per validated corner.
                [uvs[start], uvs[start + 1], uvs[start + 2]]
            });
            polygons.push(MeshPolygon {
                polygon_id: polygons.len(),
                vertex_ids,
                uvs,
                material: primitive.material,
                primitive_index,
            });
        }
    }
    if polygons.is_empty() {
        return Err(MeshError {
            article_index: Some(article_index),
            ..MeshError::new(
                "empty_mesh",
                format!("Visual article {article_index} has no complete triangles"),
            )
        }
        .into());
    }
    let materials = used_materials
        .into_iter()
        .map(|slot| {
            let material = &materials[usize::from(slot)];
            let texture = material.texture.iter().all(u8::is_ascii_graphic).then(|| {
                material
                    .texture
                    .iter()
                    .map(|&byte| char::from(byte))
                    .collect()
            });
            (slot, texture)
        })
        .collect();
    Ok(DecodedMesh {
        mesh_id,
        article_index,
        name: geometry.name.clone(),
        tag,
        vertices,
        polygons,
        materials,
    })
}

fn validate_primitive(
    primitive: &Primitive,
    article_index: usize,
    primitive_index: usize,
    materials: &[Material],
) -> Result<usize> {
    if primitive.positions.len() > MAX_MESH_VERTICES {
        return Err(MeshError::limit_exceeded(
            article_index,
            "vertices",
            MAX_MESH_VERTICES,
            primitive.positions.len(),
        )
        .into());
    }
    if primitive.vertex_indices.len() > MAX_MESH_POLYGONS * CORNERS_PER_POLYGON {
        return Err(MeshError::limit_exceeded(
            article_index,
            "polygons",
            MAX_MESH_POLYGONS,
            primitive.vertex_indices.len() / CORNERS_PER_POLYGON,
        )
        .into());
    }
    if primitive.uvs.len() > MAX_MESH_POLYGONS * CORNERS_PER_POLYGON {
        return Err(MeshError::limit_exceeded(
            article_index,
            "uvs",
            MAX_MESH_POLYGONS * CORNERS_PER_POLYGON,
            primitive.uvs.len(),
        )
        .into());
    }
    if primitive.prim_type != prim_type::LIST {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "primitive_type",
            format!(
                "Primitive {primitive_index} uses type {}, but mesh editing requires triangle lists",
                primitive.prim_type
            ),
        )
        .into());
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
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "triangle_list",
            format!(
                "Primitive {primitive_index} has {corners} corners, which do not form whole triangles"
            ),
        )
        .into());
    }
    for (corner, &index) in primitive.vertex_indices.iter().enumerate() {
        if usize::from(index) >= primitive.positions.len() {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "vertex_index",
                format!(
                    "Primitive {primitive_index} corner {corner} has vertex index {index} outside its {} positions",
                    primitive.positions.len()
                ),
            )
            .into());
        }
    }
    if !primitive
        .positions
        .iter()
        .flatten()
        .all(|value| value.is_finite())
    {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "invalid_attribute",
            format!("Primitive {primitive_index} has a non-finite position"),
        )
        .into());
    }
    if !primitive.uvs.is_empty() {
        if primitive.uv_indices.is_empty() {
            if primitive.uvs.len() < corners {
                return Err(MeshError::unsupported_layout(
                    article_index,
                    Some(primitive_index),
                    "incomplete_uvs",
                    format!(
                        "Primitive {primitive_index} has {} UVs for {corners} corners",
                        primitive.uvs.len()
                    ),
                )
                .into());
            }
        } else if primitive.uv_indices.len() != corners {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "incomplete_uvs",
                format!(
                    "Primitive {primitive_index} has {} UV indices for {corners} corners",
                    primitive.uv_indices.len()
                ),
            )
            .into());
        }
        for (corner, &index) in primitive.uv_indices.iter().enumerate() {
            if usize::from(index) >= primitive.uvs.len() {
                return Err(MeshError::unsupported_layout(
                    article_index,
                    Some(primitive_index),
                    "uv_index",
                    format!(
                        "Primitive {primitive_index} corner {corner} has UV index {index} outside its {} UVs",
                        primitive.uvs.len()
                    ),
                )
                .into());
            }
        }
        if !primitive
            .uvs
            .iter()
            .flatten()
            .all(|value| value.is_finite())
        {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "invalid_attribute",
                format!("Primitive {primitive_index} has a non-finite UV"),
            )
            .into());
        }
    }
    if materials.get(usize::from(primitive.material)).is_none() {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "material_index",
            format!(
                "Primitive {primitive_index} references material {}, but the CRP has {} materials",
                primitive.material,
                materials.len()
            ),
        )
        .into());
    }
    Ok(corners)
}

fn corner_uv(primitive: &Primitive, corner: usize) -> [f32; 2] {
    let index = primitive
        .uv_indices
        .get(corner)
        .map_or(corner, |&index| usize::from(index));
    primitive.uvs[index]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crp_export::{NewPart, floats, primitive_parts, sort_parts, write_circuit},
        objects::{Transform, read_crp},
        track_geometry::decode_article,
    };
    use nfs_assets::track::TrackGeometry;
    use nfs_formats::crp::Primitive;
    use serde_json::json;

    fn base_data(flags: u32, tag: &[u8; 4]) -> Vec<u8> {
        let mut base = vec![0; 112];
        base[0..4].copy_from_slice(&flags.to_le_bytes());
        base[68..72].copy_from_slice(tag);
        base
    }

    fn material_data(texture: &[u8; 4]) -> Vec<u8> {
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(texture);
        material
    }

    fn library_parts(tag: &[u8; 4], primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(0x8000, tag)),
            NewPart::level(tags::NAME, b"Mesh fixture\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
        ];
        parts.extend(primitive_parts(primitives).unwrap());
        sort_parts(&mut parts[2..]);
        parts
    }

    fn animated_parts(tag: &[u8; 4], primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = library_parts(tag, primitives);
        parts.push(NewPart::level(tags::ANQT, vec![0; 52]));
        parts
    }

    fn crp(articles: Vec<Vec<NewPart>>, textures: &[[u8; 4]]) -> Vec<u8> {
        let level = textures
            .iter()
            .enumerate()
            .map(|(index, texture)| {
                NewPart::part(
                    tags::MT,
                    u16::try_from(index).unwrap(),
                    1,
                    material_data(texture),
                )
            })
            .collect();
        write_circuit(articles, level).unwrap()
    }

    fn triangle_primitive() -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 0.0, 2.0],
                [2.0, 0.0, 2.0],
            ],
            normals: Vec::new(),
            uvs: vec![
                [0.0, 0.0],
                [0.0, 1.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.25, 0.5],
                [0.75, 0.5],
            ],
            colors: vec![0xffff_ffff; 6],
            vertex_indices: vec![0, 1, 2, 1, 3, 2],
            uv_indices: vec![0, 1, 2, 3, 4, 5],
            vt_first: 0,
        }
    }

    fn seam_placement() -> (Vec<u8>, PlacementMesh) {
        let tag = b"TEST";
        let bytes = crp(
            vec![library_parts(tag, &[triangle_primitive()])],
            &[*b"test"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            7,
            "Seam prop".into(),
            "Seam prop".into(),
            u32::from_le_bytes(*tag),
            Transform::new([4.0, 5.0, 6.0]),
        );
        let placement = decode_placement(&parsed, &bytes, &object).unwrap();
        (bytes, placement)
    }

    #[test]
    fn seams_share_positions_and_keep_per_corner_uvs() {
        let (_bytes, placement) = seam_placement();
        let mesh = &placement.meshes[0];
        assert_eq!(placement.object_id, 7);
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.polygons.len(), 2);
        assert_eq!(
            mesh.vertices
                .iter()
                .map(|vertex| vertex.vertex_id)
                .collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(mesh.polygons[0].vertex_ids, [0, 1, 2]);
        assert_eq!(mesh.polygons[1].vertex_ids, [1, 3, 2]);
        assert_eq!(
            mesh.polygons[0].uvs,
            Some([[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]])
        );
        assert_eq!(
            mesh.polygons[1].uvs,
            Some([[1.0, 1.0], [0.25, 0.5], [0.75, 0.5]])
        );
        // Positions 1 and 2 are shared across both faces even though their
        // corner UVs differ at the seam.
        assert_eq!(
            mesh.polygons[0].vertex_ids[1],
            mesh.polygons[1].vertex_ids[0]
        );
        assert_eq!(
            mesh.polygons[0].vertex_ids[2],
            mesh.polygons[1].vertex_ids[2]
        );
        assert_ne!(
            mesh.polygons[0].uvs.unwrap()[1],
            mesh.polygons[1].uvs.unwrap()[0]
        );

        let corners = placement
            .page(InspectionSection::Corners, 0, MAX_MESH_PAGE_ENTRIES)
            .unwrap();
        assert_eq!(corners.total, 6);
        let entries = corners.entries;
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry["corner_id"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        for (index, entry) in entries.iter().enumerate() {
            assert_eq!(entry["mesh_id"], 0);
            assert_eq!(entry["polygon_id"], index / 3);
            assert_eq!(entry["corner"], index % 3);
            assert_eq!(entry["corner_id"], index);
        }
        assert_eq!(entries[1]["vertex_id"], 1);
        assert_eq!(entries[4]["vertex_id"], 3);
        assert_eq!(entries[1]["uv"], json!([0.0, 1.0]));
        assert_eq!(entries[3]["uv"], json!([1.0, 1.0]));

        let polygons = placement.page(InspectionSection::Polygons, 0, 2).unwrap();
        assert_eq!(polygons.total, 2);
        assert_eq!(polygons.entries[0]["material"], 0);
        assert_eq!(polygons.entries[0]["texture"], "test");
        assert_eq!(polygons.entries[0]["primitive_id"], 0);
    }

    #[test]
    fn pages_repeat_identical_ids_across_offsets_and_limits() {
        let (_bytes, placement) = seam_placement();
        let all = |section| {
            placement
                .page(section, 0, MAX_MESH_PAGE_ENTRIES)
                .unwrap()
                .entries
                .into_iter()
                .map(|entry| entry.to_string())
                .collect::<Vec<_>>()
        };
        let expected = [
            (InspectionSection::Meshes, all(InspectionSection::Meshes)),
            (
                InspectionSection::Vertices,
                all(InspectionSection::Vertices),
            ),
            (
                InspectionSection::Polygons,
                all(InspectionSection::Polygons),
            ),
            (InspectionSection::Corners, all(InspectionSection::Corners)),
        ];
        for (section, expected) in expected {
            for limit in 1..=3 {
                let mut collected = Vec::new();
                let mut offset = 0;
                loop {
                    let page = placement.page(section, offset, limit).unwrap();
                    assert_eq!(page.section, section.name());
                    assert_eq!(page.offset, offset);
                    assert_eq!(page.limit, limit);
                    assert_eq!(page.total, expected.len() as u64);
                    collected.extend(page.entries.iter().map(ToString::to_string));
                    match page.next_offset {
                        Some(next) => {
                            assert_eq!(next, offset + page.entries.len() as u64);
                            offset = next;
                        }
                        None => break,
                    }
                }
                assert_eq!(collected, expected, "section {}", section.name());
            }
            let empty = placement.page(section, expected.len() as u64, 1).unwrap();
            assert!(empty.entries.is_empty());
            assert_eq!(empty.next_offset, None);
        }

        let again = {
            let bytes = seam_placement().0;
            let parsed = Crp::parse(&bytes).unwrap();
            let object = Object::scene_placement(
                7,
                "Seam prop".into(),
                "Seam prop".into(),
                u32::from_le_bytes(*b"TEST"),
                Transform::new([4.0, 5.0, 6.0]),
            );
            decode_placement(&parsed, &bytes, &object).unwrap()
        };
        assert_eq!(again, placement);
    }

    #[test]
    fn duplicate_source_positions_keep_distinct_addresses() {
        let mut primitive = triangle_primitive();
        primitive.positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            // Same coordinates as position 1, but a distinct source entry.
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        primitive.uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [2.0, 0.0],
            [2.0, 1.0],
            [3.0, 0.0],
        ];
        primitive.colors = vec![0xffff_ffff; 6];
        primitive.vertex_indices = vec![0, 1, 2, 3, 4, 2];
        primitive.uv_indices = vec![0, 1, 2, 3, 4, 5];
        let bytes = crp(vec![library_parts(b"DUPL", &[primitive])], &[*b"dupl"]);
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            11,
            "Duplicate".into(),
            "Duplicate".into(),
            u32::from_le_bytes(*b"DUPL"),
            Transform::new([0.0; 3]),
        );
        let placement = decode_placement(&parsed, &bytes, &object).unwrap();
        let mesh = &placement.meshes[0];
        assert_eq!(mesh.vertices.len(), 5);
        assert_eq!(mesh.vertices[1].position, mesh.vertices[3].position);
        assert_ne!(mesh.vertices[1].vertex_id, mesh.vertices[3].vertex_id);
        assert_eq!(mesh.polygons[0].vertex_ids, [0, 1, 2]);
        assert_eq!(mesh.polygons[1].vertex_ids, [3, 4, 2]);
        // The shared source index 2 keeps one address between both faces even
        // though the duplicate position next to it does not.
        assert_eq!(
            mesh.polygons[0].vertex_ids[2],
            mesh.polygons[1].vertex_ids[2]
        );
    }

    #[test]
    fn non_triangle_layouts_are_rejected() {
        let mut primitive = triangle_primitive();
        primitive.prim_type = prim_type::STRIP;
        let bytes = crp(vec![library_parts(b"STRP", &[primitive])], &[*b"strp"]);
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            12,
            "Strip".into(),
            "Strip".into(),
            u32::from_le_bytes(*b"STRP"),
            Transform::new([0.0; 3]),
        );
        let error = decode_placement(&parsed, &bytes, &object).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("primitive_type"));
        assert_eq!(error.primitive_index, Some(0));
    }

    #[test]
    fn rejects_world_physics_and_animated_articles() {
        let tag = b"PHYS";
        let bytes = crp(
            vec![{
                let mut parts = vec![
                    NewPart::level(tags::BASE, base_data(0, tag)),
                    NewPart::level(tags::NAME, b"Physics\0".to_vec()),
                ];
                parts.extend(primitive_parts(&[triangle_primitive()]).unwrap());
                sort_parts(&mut parts[1..]);
                parts
            }],
            &[*b"phys"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            9,
            "Physics".into(),
            "Physics".into(),
            u32::from_le_bytes(*tag),
            Transform::new([0.0; 3]),
        );
        let error = decode_placement(&parsed, &bytes, &object).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_target");
        assert_eq!(error.reason, Some("physics_article"));
        assert_eq!(error.article_index, Some(0));

        let animated_tag = b"ANIM";
        let bytes = crp(
            vec![animated_parts(animated_tag, &[triangle_primitive()])],
            &[*b"anim"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            10,
            "Animated".into(),
            "Animated".into(),
            u32::from_le_bytes(*animated_tag),
            Transform::new([0.0; 3]),
        );
        let error = decode_placement(&parsed, &bytes, &object).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("animated_article"));

        let world_geometry = parsed
            .article_geometry(&bytes, &parsed.articles(&bytes).unwrap()[0])
            .unwrap();
        let mut skipped = 0;
        let article = decode_article(&world_geometry, 0, &mut skipped);
        let mut objects = Vec::new();
        read_crp(
            &parsed,
            &bytes,
            &TrackGeometry {
                world: vec![article],
                library: Vec::new(),
                instances: Vec::new(),
                skipped_primitives: 0,
            },
            &mut objects,
        )
        .unwrap();
        let error = decode_placement(&parsed, &bytes, &objects[0]).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_target");
        assert_eq!(error.reason, Some("world_article"));
    }

    fn fabricated_primitive(positions: usize, corners: usize) -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0]; positions],
            normals: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            vertex_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            uv_indices: Vec::new(),
            vt_first: 0,
        }
    }

    fn fabricated_geometry(primitive: Primitive) -> ArticleGeometry {
        ArticleGeometry {
            name: "Fabricated".into(),
            base: Some(Base::parse(&base_data(0x8000, b"FABR"), 0).unwrap()),
            transform: None,
            transforms: Vec::new(),
            primitives: vec![primitive],
        }
    }

    #[test]
    fn count_and_page_limits_are_enforced() {
        let materials = [Material::parse(&material_data(b"test"), 0).unwrap()];
        let too_many = fabricated_geometry(fabricated_primitive(
            MAX_MESH_VERTICES + 1,
            CORNERS_PER_POLYGON,
        ));
        let error = decode_mesh(
            0,
            0,
            u32::from_le_bytes(*b"FABR"),
            &too_many,
            &[Some(1)],
            &materials,
            false,
        )
        .unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("vertices"));
        assert_eq!(error.max, Some(MAX_MESH_VERTICES as u64));

        let too_many_polygons = fabricated_geometry(fabricated_primitive(
            3,
            (MAX_MESH_POLYGONS + 1) * CORNERS_PER_POLYGON,
        ));
        let error = decode_mesh(
            0,
            0,
            u32::from_le_bytes(*b"FABR"),
            &too_many_polygons,
            &[Some(1)],
            &materials,
            false,
        )
        .unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("polygons"));
        assert_eq!(error.max, Some(MAX_MESH_POLYGONS as u64));

        let (_bytes, placement) = seam_placement();
        let error = placement
            .page(InspectionSection::Vertices, 0, 0)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<MeshError>().unwrap().code,
            "invalid_bounds"
        );
        let error = placement
            .page(InspectionSection::Vertices, 0, MAX_MESH_PAGE_ENTRIES + 1)
            .unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("page_entries"));
        let error = placement
            .page(InspectionSection::Vertices, 99, 1)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<MeshError>().unwrap().code,
            "invalid_bounds"
        );
        assert!(InspectionSection::parse("faces").is_none());
        assert_eq!(
            InspectionSection::parse("corners"),
            Some(InspectionSection::Corners)
        );
    }

    #[test]
    fn an_oversized_page_entry_reports_the_byte_limit() {
        let placement = PlacementMesh {
            object_id: 1,
            asset_tag: 0,
            meshes: vec![DecodedMesh {
                mesh_id: 0,
                article_index: 0,
                name: "x".repeat(MAX_MESH_PAGE_BYTES),
                tag: 0,
                vertices: Vec::new(),
                polygons: Vec::new(),
                materials: BTreeMap::new(),
            }],
        };
        let error = placement.page(InspectionSection::Meshes, 0, 1).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "page_too_large");
        assert_eq!(error.limit, Some("page_bytes"));
        assert_eq!(error.max, Some(MAX_MESH_PAGE_BYTES as u64));
    }
}
