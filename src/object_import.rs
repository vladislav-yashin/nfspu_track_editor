use anyhow::{Context, Result, ensure};
use glam::{Mat3, Mat4, Vec3};
use gltf::{
    Accessor,
    accessor::{DataType, Dimensions},
    mesh::{Mode, Semantic},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    io::Read,
    path::Path,
};

pub const MAX_GLB_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PATH_GLB_BYTES: usize = 128 * 1024 * 1024;
const PATH_GEOMETRY_MULTIPLIER: usize = 8;
const MAX_PATH_VERTICES: usize = 3_145_728;
const COORDINATE_CONVERSION: &str = "glTF to game XYZ: metres, Y up, axes unchanged";

const MAX_VERTICES: usize = 262_144;
const MAX_CORNERS: usize = 786_432;
const MAX_PARTS: usize = 4096;
const MAX_NODES: usize = 4096;
const MAX_MATERIALS: usize = 256;
const MAX_TEXTURES: usize = 256;
const MAX_GROUPS: usize = 1024;
const MAX_SEARCH_UNITS: usize = 512;
const MAX_SEARCH_ATTEMPTS: usize = 20_000;
const MAX_PART_CORNERS: usize = u16::MAX as usize / 4;

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub position: Vec3,
    pub normal: Option<Vec3>,
    pub uv: [f32; 2],
}

#[derive(Debug)]
pub struct Part {
    pub material: usize,
    pub has_uv: bool,
    pub vertices: Vec<Vertex>,
    /// CRP triangle lists use clockwise winding and one byte per index.
    pub indices: Vec<u8>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Material {
    pub slot: usize,
    pub name: String,
    pub base_color: [f32; 3],
    pub image: Option<usize>,
    pub address: [u32; 2],
    pub double_sided: bool,
    pub alpha_mode: AlphaMode,
    pub alpha_factor: f32,
    pub alpha_cutoff: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

pub const BLEND_WARNING: &str = "BLEND uses straight source alpha. Track rendering can discard low alpha (<=10/255), write depth and change draw order. Check overlapping surfaces in the target renderer; package validation does not certify visual parity.";

#[derive(Debug)]
struct EmbeddedImage<'a> {
    mime: &'a str,
    bytes: &'a [u8],
}

#[derive(Debug)]
pub struct Model {
    pub name: String,
    pub min: Vec3,
    pub max: Vec3,
    pub parts: Vec<Part>,
    node_parts: Vec<std::ops::Range<usize>>,
    pub materials: BTreeMap<usize, Material>,
    pub diagnostics: Vec<Diagnostic>,
}

fn read_file(path: &Path) -> Result<Vec<u8>> {
    check_local_path(path)?;
    let canonical = path.canonicalize()?;
    check_local_path(&canonical)?;
    ensure!(
        canonical.metadata()?.is_file(),
        "GLB path must refer to a regular file"
    );
    let mut file = File::open(canonical)?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "GLB path must refer to a regular file");
    ensure!(
        metadata.len() <= MAX_PATH_GLB_BYTES as u64,
        "GLB exceeds the path byte limit"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize + 1);
    file.by_ref()
        .take((MAX_PATH_GLB_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_PATH_GLB_BYTES,
        "GLB exceeds the path byte limit"
    );
    Ok(bytes)
}

fn check_local_path(path: &Path) -> Result<()> {
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        ensure!(
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
            "GLB path must be on a local drive"
        );
    }
    #[cfg(not(windows))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
fn decode(bytes: &[u8]) -> Result<Model> {
    Ok(Prepared::new(bytes)?.model)
}

#[derive(Clone, Copy)]
enum Input {
    Inline,
    Path,
}

fn decode_model(bytes: &[u8], input: Input, check: &dyn Fn() -> Result<()>) -> Result<Prepared> {
    let (multiplier, vertex_limit, image_limit, mip_limit) = match input {
        Input::Inline => (1, MAX_VERTICES, MAX_GLB_BYTES, MAX_IMAGE_BYTES),
        Input::Path => (
            PATH_GEOMETRY_MULTIPLIER,
            MAX_PATH_VERTICES,
            MAX_PATH_GLB_BYTES,
            MAX_PATH_MIPS,
        ),
    };
    check()?;
    ensure!(
        bytes.len() >= 20
            && &bytes[..8] == b"glTF\x02\0\0\0"
            && u32::from_le_bytes(bytes[8..12].try_into()?) as usize == bytes.len(),
        "Expected a self-contained glTF 2.0 binary file"
    );
    let glb = gltf::binary::Glb::from_slice(bytes).context("Invalid GLB")?;
    let json = gltf::json::deserialize::from_slice(&glb.json).context("Invalid GLB JSON")?;
    let file = gltf::Document::from_json(json).context("Invalid GLB document")?;
    ensure!(
        file.as_json().asset.version == "2.0"
            && file
                .as_json()
                .asset
                .min_version
                .as_deref()
                .is_none_or(|version| version == "2.0"),
        "Unsupported glTF asset version"
    );
    ensure!(
        file.extensions_required().next().is_none(),
        "Unsupported required glTF extension"
    );
    ensure!(
        file.animations().next().is_none() && file.skins().next().is_none(),
        "Animated and skinned models are unsupported"
    );
    let blob = glb.bin.as_deref().context("GLB has no embedded buffer")?;
    let mut buffers = file.buffers();
    let buffer = buffers.next().context("GLB has no buffer definition")?;
    ensure!(
        buffers.next().is_none()
            && matches!(buffer.source(), gltf::buffer::Source::Bin)
            && buffer.length() <= blob.len()
            && blob.len() - buffer.length() <= 3,
        "GLB must use one embedded buffer"
    );
    let blob = &blob[..buffer.length()];
    for view in file.views() {
        ensure!(
            view.offset() <= blob.len() && view.length() <= blob.len() - view.offset(),
            "Buffer view {} exceeds the embedded buffer",
            view.index()
        );
    }
    for image in file.images() {
        ensure!(
            matches!(image.source(), gltf::image::Source::View { .. }),
            "GLB image {} must be embedded in a buffer view",
            image.index()
        );
    }
    let scene = file
        .default_scene()
        .or_else(|| {
            (file.scenes().len() == 1)
                .then(|| file.scenes().next())
                .flatten()
        })
        .context("Select a default scene or provide exactly one scene")?;
    let name = scene
        .name()
        .unwrap_or("Imported model")
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect::<String>();
    let mut model = Model {
        name: if name.trim().is_empty() {
            "Imported model".into()
        } else {
            name
        },
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
        parts: Vec::new(),
        node_parts: Vec::new(),
        materials: BTreeMap::new(),
        diagnostics: file
            .extensions_used()
            .map(|name| Diagnostic {
                code: "omitted_extension",
                message: format!("Optional glTF extension {name} was omitted"),
            })
            .collect(),
    };
    let mut images = BTreeMap::new();
    let mut stack: Vec<_> = scene.nodes().map(|node| (node, Mat4::IDENTITY)).collect();
    stack.reverse();
    let mut seen = BTreeSet::new();
    let mut omitted_vertex_colors = false;
    let (mut vertex_count, mut corner_count, mut image_bytes) = (0, 0, 0);
    let part_limit = MAX_PARTS * multiplier;
    while let Some((node, parent)) = stack.pop() {
        ensure!(
            seen.len() < MAX_NODES * multiplier && seen.insert(node.index()),
            "Scene node limit, repeated node, or cycle"
        );
        let transform = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        ensure!(
            transform.is_finite() && transform.row(3).to_array() == [0.0, 0.0, 0.0, 1.0],
            "Node transform must be finite and affine"
        );
        let children_start = stack.len();
        stack.extend(node.children().map(|child| (child, transform)));
        stack[children_start..].reverse();
        let Some(mesh) = node.mesh() else { continue };
        let linear = Mat3::from_mat4(transform);
        let determinant = linear.determinant();
        ensure!(
            determinant.is_finite() && determinant != 0.0,
            "Mesh node transform is singular"
        );
        let normal_matrix = linear.inverse().transpose();
        let start = model.parts.len();
        for primitive in mesh.primitives() {
            check()?;
            omitted_vertex_colors |= primitive.get(&Semantic::Colors(0)).is_some();
            ensure!(
                primitive.mode() == Mode::Triangles && primitive.morph_targets().len() == 0,
                "Only static triangle lists are supported"
            );
            let material = primitive.material();
            let slot = material.index().map_or(0, |index| index + 1);
            if !model.materials.contains_key(&slot) {
                ensure!(
                    model.materials.len() < MAX_MATERIALS * multiplier,
                    "Model has too many materials"
                );
                let converted = convert_material(&material, slot)?;
                if let Some(info) = material.pbr_metallic_roughness().base_color_texture() {
                    let image = info.texture().source();
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        images.entry(image.index())
                    {
                        let gltf::image::Source::View { view, mime_type } = image.source() else {
                            unreachable!("buffer-view images checked above")
                        };
                        // Charge aliases too, but borrow the encoded slices instead of cloning them.
                        ensure!(
                            view.length() <= image_limit - image_bytes,
                            "Embedded image views exceed {image_limit} bytes"
                        );
                        image_bytes += view.length();
                        entry.insert(EmbeddedImage {
                            mime: mime_type,
                            bytes: &blob[view.offset()..view.offset() + view.length()],
                        });
                    }
                }
                model
                    .diagnostics
                    .extend(material_diagnostics(&material, &converted.name));
                model.materials.insert(slot, converted);
            }
            let positions = primitive
                .get(&Semantic::Positions)
                .context("Missing POSITION")?;
            let count = positions.count();
            ensure!(
                count <= MAX_VERTICES * multiplier,
                "Primitive exceeds the vertex limit of {}",
                MAX_VERTICES * multiplier
            );
            ensure!(
                count <= vertex_limit - vertex_count,
                "Model exceeds the vertex limit of {vertex_limit}"
            );
            vertex_count += count;
            check_accessor(&positions, Dimensions::Vec3, &[DataType::F32], false, blob)?;
            if let Some(normal) = primitive.get(&Semantic::Normals) {
                check_accessor(&normal, Dimensions::Vec3, &[DataType::F32], false, blob)?;
                ensure!(
                    normal.count() == count,
                    "NORMAL count differs from POSITION"
                );
            }
            let uv = primitive.get(&Semantic::TexCoords(0));
            if let Some(uv) = &uv {
                check_accessor(
                    uv,
                    Dimensions::Vec2,
                    &[DataType::F32, DataType::U8, DataType::U16],
                    true,
                    blob,
                )?;
                ensure!(
                    uv.count() == count,
                    "TEXCOORD_0 count differs from POSITION"
                );
            }
            ensure!(
                uv.is_some() || model.materials[&slot].image.is_none(),
                "A textured primitive requires TEXCOORD_0"
            );
            let index_count = if let Some(indices) = primitive.indices() {
                check_accessor(
                    &indices,
                    Dimensions::Scalar,
                    &[DataType::U8, DataType::U16, DataType::U32],
                    false,
                    blob,
                )?;
                ensure!(
                    indices.view().is_none_or(|view| view.stride().is_none()),
                    "Index data cannot be interleaved"
                );
                indices.count()
            } else {
                count
            };
            ensure!(
                index_count % 3 == 0 && index_count <= MAX_CORNERS * multiplier - corner_count,
                "Invalid or oversized triangle list"
            );
            corner_count += index_count;
            let reader = primitive.reader(|_| Some(blob));
            // The straight-alpha target may have no DF channel. A texture cannot
            // represent a varying vertex alpha, so never flatten it silently.
            if model.materials[&slot].alpha_mode == AlphaMode::Blend
                && let Some(colors) = primitive.get(&Semantic::Colors(0))
                && colors.dimensions() == Dimensions::Vec4
            {
                check_accessor(
                    &colors,
                    Dimensions::Vec4,
                    &[DataType::U8, DataType::U16, DataType::F32],
                    true,
                    blob,
                )?;
                ensure!(
                    colors.count() == count
                        && reader
                            .read_colors(0)
                            .context("Invalid COLOR_0 data")?
                            .into_rgba_f32()
                            .all(|color| color[3] == 1.0),
                    "Material {slot}: BLEND with per-vertex alpha cannot be represented by the track profile"
                );
            }
            let positions = reader.read_positions().context("Invalid POSITION data")?;
            let mut normals = reader.read_normals();
            let mut uvs = reader.read_tex_coords(0).map(|uv| uv.into_f32());
            let mut vertices = Vec::with_capacity(count);
            for position in positions {
                // Both scenes use metres and Y up. Node transforms bake into that same basis.
                let position = transform.transform_point3(position.into());
                let normal = normals
                    .as_mut()
                    .and_then(Iterator::next)
                    .map(|n| (normal_matrix * Vec3::from(n)).normalize_or_zero());
                let uv = uvs.as_mut().and_then(Iterator::next).unwrap_or([0.0; 2]);
                ensure!(
                    position.is_finite()
                        && position.abs().max_element() <= 100_000.0
                        && normal.is_none_or(|n| n.is_finite() && n != Vec3::ZERO)
                        && uv.iter().all(|value| value.is_finite()),
                    "Vertex has an invalid position, normal, or UV"
                );
                vertices.push(Vertex {
                    position,
                    normal,
                    uv,
                });
            }
            ensure!(vertices.len() == count, "POSITION data is incomplete");
            let indices: Vec<_> = match reader.read_indices() {
                Some(indices) => indices.into_u32().collect(),
                None if primitive.indices().is_none() => (0..count as u32).collect(),
                None => anyhow::bail!("Invalid index data"),
            };
            ensure!(
                indices.len() == index_count && indices.iter().all(|&i| (i as usize) < count),
                "Triangle index falls outside POSITION data"
            );
            check()?;
            partition(
                &mut model.parts,
                part_limit,
                slot,
                &vertices,
                &indices,
                PartitionOptions {
                    mirrored: determinant < 0.0,
                    double_sided: model.materials[&slot].double_sided,
                    has_uv: uv.is_some(),
                },
            )?;
        }
        if start != model.parts.len() {
            model.node_parts.push(start..model.parts.len());
        }
    }
    ensure!(
        !model.parts.is_empty(),
        "The scene has no drawable triangles"
    );
    for vertex in model.parts.iter().flat_map(|part| &part.vertices) {
        model.min = model.min.min(vertex.position);
        model.max = model.max.max(vertex.position);
    }
    if omitted_vertex_colors {
        model.diagnostics.push(Diagnostic {
            code: "omitted_vertex_colors",
            message: "glTF vertex colors were omitted".into(),
        });
    }
    if model
        .materials
        .values()
        .any(|m| m.alpha_mode == AlphaMode::Blend)
    {
        model.diagnostics.push(Diagnostic {
            code: "track_alpha_blend",
            message: BLEND_WARNING.into(),
        });
    }
    Prepared::from_model(model, images, mip_limit, check)
}

fn check_accessor(
    accessor: &Accessor<'_>,
    dimensions: Dimensions,
    types: &[DataType],
    normalized_uv: bool,
    blob: &[u8],
) -> Result<()> {
    let size = accessor.size();
    let count = accessor.count();
    ensure!(
        count > 0
            && accessor.dimensions() == dimensions
            && types.contains(&accessor.data_type())
            && accessor.normalized() == (normalized_uv && accessor.data_type() != DataType::F32),
        "Invalid accessor {} format or count",
        accessor.index()
    );
    let fits = |view: gltf::buffer::View<'_>, offset: usize, count: usize, size: usize| {
        let stride = view.stride().unwrap_or(size);
        stride >= size
            && (count - 1)
                .checked_mul(stride)
                .and_then(|extent| extent.checked_add(size))
                .and_then(|extent| extent.checked_add(offset))
                .is_some_and(|end| end <= view.length())
    };
    if let Some(view) = accessor.view() {
        ensure!(
            fits(view, accessor.offset(), count, size),
            "Accessor {} exceeds its view",
            accessor.index()
        );
    }
    if let Some(sparse) = accessor.sparse() {
        let indices = sparse.indices();
        let values = sparse.values();
        ensure!(
            sparse.count() > 0
                && sparse.count() <= count
                && fits(
                    indices.view(),
                    indices.offset(),
                    sparse.count(),
                    indices.index_type().size()
                )
                && fits(values.view(), values.offset(), sparse.count(), size),
            "Invalid sparse accessor {}",
            accessor.index()
        );
        let view = indices.view();
        ensure!(
            view.stride().is_none() && values.view().stride().is_none(),
            "Sparse data cannot be interleaved"
        );
        let width = indices.index_type().size();
        let start = view.offset() + indices.offset();
        let mut previous = None;
        for bytes in blob[start..start + sparse.count() * width].chunks_exact(width) {
            let mut word = [0; 4];
            word[..width].copy_from_slice(bytes);
            let index = u32::from_le_bytes(word) as usize;
            ensure!(
                index < count && previous.is_none_or(|last| index > last),
                "Invalid sparse index order or range"
            );
            previous = Some(index);
        }
    } else {
        ensure!(
            accessor.view().is_some(),
            "Accessor {} has no data",
            accessor.index()
        );
    }
    Ok(())
}

fn convert_material(material: &gltf::Material<'_>, slot: usize) -> Result<Material> {
    let alpha_mode = match material.alpha_mode() {
        gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
        gltf::material::AlphaMode::Mask => AlphaMode::Mask,
        gltf::material::AlphaMode::Blend => AlphaMode::Blend,
    };
    let pbr = material.pbr_metallic_roughness();
    let [r, g, b, alpha_factor] = pbr.base_color_factor();
    let alpha_cutoff = material.alpha_cutoff().unwrap_or(0.5);
    ensure!(
        [r, g, b, alpha_factor, alpha_cutoff]
            .iter()
            .all(|c| (0.0..=1.0).contains(c)),
        "Material {slot} has an invalid base color"
    );
    let mut converted = Material {
        slot,
        name: material.name().map_or_else(
            || format!("Material {slot}"),
            |name| name.chars().take(96).collect(),
        ),
        base_color: [r, g, b],
        image: None,
        address: [1, 1],
        double_sided: material.double_sided(),
        alpha_mode,
        alpha_factor,
        alpha_cutoff,
    };
    if let Some(info) = pbr.base_color_texture() {
        ensure!(
            info.tex_coord() == 0,
            "Material {slot} uses an unsupported UV set"
        );
        ensure!(
            info.extension_value("KHR_texture_transform").is_none(),
            "Material {slot} uses an unsupported UV transform"
        );
        let texture = info.texture();
        let sampler = texture.sampler();
        let address = |mode| match mode {
            gltf::texture::WrappingMode::Repeat => Ok(1),
            gltf::texture::WrappingMode::ClampToEdge => Ok(0),
            gltf::texture::WrappingMode::MirroredRepeat => {
                anyhow::bail!("Material {slot} uses mirrored texture addressing")
            }
        };
        converted.image = Some(texture.source().index());
        converted.address = [address(sampler.wrap_s())?, address(sampler.wrap_t())?];
    }
    Ok(converted)
}

fn material_diagnostics(material: &gltf::Material<'_>, name: &str) -> Vec<Diagnostic> {
    let pbr = material.pbr_metallic_roughness();
    let mut channels = Vec::new();
    if pbr.metallic_roughness_texture().is_some()
        || pbr.metallic_factor() != 1.0
        || pbr.roughness_factor() != 1.0
    {
        channels.push("metallic/roughness");
    }
    if material.normal_texture().is_some() {
        channels.push("normal map");
    }
    if material.occlusion_texture().is_some() {
        channels.push("occlusion");
    }
    if material.emissive_texture().is_some() || material.emissive_factor() != [0.0; 3] {
        channels.push("emissive");
    }
    let mut diagnostics = Vec::new();
    if !channels.is_empty() {
        diagnostics.push(Diagnostic {
            code: "omitted_material_channels",
            message: format!("{name}: omitted {}", channels.join(", ")),
        });
    }
    if material.alpha_mode() == gltf::material::AlphaMode::Mask
        && material.alpha_cutoff().is_some_and(|cutoff| cutoff != 0.5)
    {
        diagnostics.push(Diagnostic {
            code: "track_alpha_cutoff",
            message: format!("{name}: the track material supplies the alpha threshold instead of the glTF alphaCutoff"),
        });
    }
    diagnostics
}

struct PartitionOptions {
    mirrored: bool,
    double_sided: bool,
    has_uv: bool,
}

fn partition(
    parts: &mut Vec<Part>,
    part_limit: usize,
    material: usize,
    vertices: &[Vertex],
    indices: &[u32],
    options: PartitionOptions,
) -> Result<()> {
    let PartitionOptions {
        mirrored,
        double_sided,
        has_uv,
    } = options;
    let mut part = Part {
        material,
        has_uv,
        vertices: Vec::new(),
        indices: Vec::new(),
    };
    let mut remap = HashMap::new();
    // CRP winding is clockwise. Mirrored node transforms already reverse the face.
    let order = if mirrored { [0, 1, 2] } else { [0, 2, 1] };
    let corners = if double_sided { 6 } else { 3 };
    for tri in indices.as_chunks::<3>().0 {
        let new_vertices = tri
            .iter()
            .filter(|index| !remap.contains_key(*index))
            .count();
        if part.vertices.len() + new_vertices > 256
            || part.indices.len() + corners > MAX_PART_CORNERS
        {
            ensure!(
                parts.len() < part_limit,
                "Model has too many CRP primitives"
            );
            parts.push(part);
            part = Part {
                material,
                has_uv,
                vertices: Vec::new(),
                indices: Vec::new(),
            };
            remap.clear();
        }
        let mapped = order.map(|corner| {
            let source = tri[corner];
            *remap.entry(source).or_insert_with(|| {
                let next = part.vertices.len() as u8;
                part.vertices.push(vertices[source as usize]);
                next
            })
        });
        part.indices.extend(mapped);
        if double_sided {
            part.indices.extend([mapped[0], mapped[2], mapped[1]]);
        }
    }
    if !part.indices.is_empty() {
        ensure!(
            parts.len() < part_limit,
            "Model has too many CRP primitives"
        );
        parts.push(part);
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::{Value, json};

    pub fn fixture(mut edit: impl FnMut(&mut Value, &mut Vec<u8>)) -> Vec<u8> {
        let mut bin = [0.0f32, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 3.0, 1.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let mut document = json!({
            "asset": {"version": "2.0"}, "scene": 0,
            "scenes": [{"name": "Offset prop", "nodes": [0, 1]}],
            "nodes": [{"mesh": 0, "translation": [1,0,0]}, {"mesh": 0, "scale": [-1,1,1]}],
            "meshes": [{"primitives": [{"attributes": {"POSITION":0}, "material":0}]}],
            "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [0.2,0.3,0.4,1], "metallicFactor": 0}}],
            "accessors": [{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[2,3,1]}],
            "bufferViews":[{"buffer":0,"byteLength":36}],
            "buffers":[{"byteLength":36}],
        });
        edit(&mut document, &mut bin);
        let mut json = serde_json::to_vec(&document).unwrap();
        json.resize(json.len().next_multiple_of(4), b' ');
        bin.resize(bin.len().next_multiple_of(4), 0);
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend(
            u32::try_from(28 + json.len() + bin.len())
                .unwrap()
                .to_le_bytes(),
        );
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(bin);
        out
    }

    pub fn with_texture(document: &mut Value, bin: &mut Vec<u8>, uv_count: usize, rgba: [u8; 4]) {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        let opaque = [rgba[0], rgba[1], rgba[2], 255];
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[rgba, opaque, opaque, rgba].concat())
            .unwrap();
        let start = bin.len();
        for index in 0..uv_count {
            let uv: [f32; 2] = match index % 3 {
                0 => [0.25, 0.5],
                1 => [0.75, 0.5],
                _ => [0.25, 1.0],
            };
            bin.extend(uv.into_iter().flat_map(f32::to_le_bytes));
        }
        let png_start = bin.len();
        bin.extend(&png);
        document["buffers"][0]["byteLength"] = json!(bin.len());
        document["bufferViews"].as_array_mut().unwrap().extend([
            json!({"buffer":0,"byteOffset":start,"byteLength":png_start-start}),
            json!({"buffer":0,"byteOffset":png_start,"byteLength":png.len()}),
        ]);
        document["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({"bufferView":1,"count":uv_count,"componentType":5126,"type":"VEC2"}));
        document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(1);
        document["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index":0});
        document["textures"] = json!([{"source":0,"sampler":0}]);
        document["samplers"] = json!([{"wrapS":33071}]);
        document["images"] = json!([{"bufferView":2,"mimeType":"image/png"}]);
    }

    pub fn large_fixture(nodes: usize, triangles_per_node: usize) -> Vec<u8> {
        fixture(|document, bin| {
            bin.clear();
            for index in 0..triangles_per_node {
                let x = index as f32 / 16.0;
                bin.extend(
                    [x, 0.0, 0.0, x + 0.05, 0.0, 0.0, x, 0.0, 1.0]
                        .into_iter()
                        .flat_map(f32::to_le_bytes),
                );
            }
            document["accessors"][0]["count"] = json!(triangles_per_node * 3);
            document["accessors"][0]["max"] = json!([triangles_per_node as f32 / 16.0, 0, 1]);
            document["bufferViews"][0]["byteLength"] = json!(bin.len());
            document["nodes"] = json!(
                (0..nodes)
                    .map(|i| json!({"mesh":0,"translation":[0, 0, i * 3]}))
                    .collect::<Vec<_>>()
            );
            document["scenes"][0]["nodes"] = json!((0..nodes).collect::<Vec<_>>());
            with_texture(document, bin, triangles_per_node * 3, [24, 64, 128, 255]);
            let mut second_material = document["materials"][0].clone();
            second_material["pbrMetallicRoughness"]["baseColorFactor"] =
                json!([0.7, 0.8, 0.9, 1.0]);
            document["materials"]
                .as_array_mut()
                .unwrap()
                .push(second_material);
            let mut second_mesh = document["meshes"][0].clone();
            second_mesh["primitives"][0]["material"] = json!(1);
            document["meshes"].as_array_mut().unwrap().push(second_mesh);
            for i in 0..nodes {
                document["nodes"][i]["mesh"] = json!(i % 2);
            }
        })
    }

    // Distinct image indices can alias a view. Count them separately, but not
    // again when the second scene node references the same image indices.
    pub fn mip_fixture(count: usize, corrupt_last: bool) -> Vec<u8> {
        fixture(|doc, bin| {
            with_texture(doc, bin, 3, [0; 4]);
            let png = crate::textures::test_support::encode_png(1024, 1024, [17, 91, 254, 67]);
            bin.truncate(60);
            bin.extend(&png);
            doc["buffers"][0]["byteLength"] = json!(bin.len());
            doc["bufferViews"][2]["byteLength"] = json!(png.len());
            // Same valid IHDR, but no image data, to fail after the first window.
            doc["bufferViews"]
                .as_array_mut()
                .unwrap()
                .push(json!({"buffer":0, "byteOffset":60, "byteLength":33}));
            let primitive = doc["meshes"][0]["primitives"][0].clone();
            let material = doc["materials"][0].clone();
            doc["meshes"][0]["primitives"] = json!([]);
            for name in ["materials", "textures", "images"] {
                doc[name] = json!([]);
            }
            for i in 0..count {
                let view = if corrupt_last && i + 1 == count { 3 } else { 2 };
                let mut m = material.clone();
                m["pbrMetallicRoughness"]["baseColorTexture"]["index"] = json!(i);
                m["alphaMode"] = json!("MASK");
                let mut p = primitive.clone();
                p["material"] = json!(i);
                doc["meshes"][0]["primitives"]
                    .as_array_mut()
                    .unwrap()
                    .push(p);
                doc["materials"].as_array_mut().unwrap().push(m);
                doc["textures"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"source":i}));
                doc["images"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"bufferView":view, "mimeType":"image/png"}));
            }
        })
    }

    #[test]
    fn image_windows_preserve_native_size_alpha_and_inline_limits() {
        let bytes = mip_fixture(7, false);
        assert!(bytes.len() < MAX_GLB_BYTES);
        assert!(format!("{:#}", Prepared::new(&bytes).unwrap_err()).contains("32 MiB"));
        let model = decode_model(&bytes, Input::Path, &|| Ok(())).unwrap();
        assert_eq!(model.image_windows, 2);
        assert_eq!(model.mip_bytes, 7 * 5_592_404);
        assert_eq!(model.images.len(), 7);
        for pixels in model.images.values() {
            assert_eq!((pixels.width, pixels.height), (1024, 1024));
            assert_eq!(pixels.mips.len(), 11);
            assert_eq!(&pixels.mips[0][..4], &[17, 91, 254, 67]);
            assert_eq!(pixels.mips[10], [17, 91, 254, 67]);
        }
        let excessive = mip_fixture(73, false);
        let error = decode_model(&excessive, Input::Path, &|| Ok(())).unwrap_err();
        assert!(format!("{error:#}").contains("384 MiB at embedded image 72"));
    }

    #[test]
    fn retained_mips_count_shared_models_once_even_across_groups() {
        let make = |bytes| {
            let mut p = Prepared::new(&fixture(|_, _| {})).unwrap();
            // Exercise the arithmetic without allocating half a GiB.
            p.mip_bytes = bytes;
            Arc::new(p)
        };
        let model = make(MAX_PATH_MIPS);
        let asset = Arc::new(
            model
                .assign(*b"I000", &Bindings::new(), &mut BTreeSet::new())
                .unwrap(),
        );
        let imports = [asset.clone(), asset];
        make(MAX_DOCUMENT_MIPS - MAX_PATH_MIPS)
            .check_retained_mips(&imports)
            .unwrap();
        assert!(
            make(MAX_DOCUMENT_MIPS - MAX_PATH_MIPS + 1)
                .check_retained_mips(&imports)
                .is_err()
        );
    }

    #[test]
    fn splitting_textured_geometry_does_not_sort_source_faces() {
        let bytes = fixture(|doc, bin| {
            with_texture(doc, bin, 3, [11, 12, 13, 1]);
            doc["materials"][0]["alphaMode"] = json!("MASK");
            doc["materials"][0]["doubleSided"] = json!(true);
            let start = bin.len().next_multiple_of(4);
            bin.resize(start, 0);
            let count = MAX_CORNERS / 2 + 3;
            for i in 0..count / 3 {
                // Distinct cyclic starts make an accidental reordering observable.
                bin.extend((0..3).map(|k| ((i + k) % 3) as u8));
            }
            doc["buffers"][0]["byteLength"] = json!(bin.len());
            doc["bufferViews"]
                .as_array_mut()
                .unwrap()
                .push(json!({"buffer":0, "byteOffset":start, "byteLength":count}));
            doc["accessors"].as_array_mut().unwrap().push(
                json!({"bufferView":3, "componentType":5121, "type":"SCALAR", "count":count}),
            );
            doc["meshes"][0]["primitives"][0]["indices"] = json!(2);
            doc["scenes"][0]["nodes"] = json!([1, 0]);
        });
        let data = decode_model(&bytes, Input::Path, &|| Ok(())).unwrap();
        let plan = data
            .model
            .split_plan(&Bindings::new(), Default::default())
            .unwrap();
        assert!(plan.groups.len() >= 3);
        assert!(
            plan.groups
                .iter()
                .flat_map(|g| g.parts.iter().copied())
                .eq(0..data.model.parts.len())
        );
        for node in &data.model.node_parts {
            let mut i = 0;
            for id in node.clone() {
                let part = &data.model.parts[id];
                for pair in part.indices.as_chunks::<6>().0 {
                    assert_eq!(&pair[3..], &[pair[0], pair[2], pair[1]]);
                    assert_eq!(
                        part.vertices[pair[0] as usize].uv,
                        [[0.25, 0.5], [0.75, 0.5], [0.25, 1.0]][i % 3]
                    );
                    i += 1;
                }
                assert_eq!(part.indices.len() % 6, 0);
            }
            assert_eq!(i, MAX_CORNERS / 6 + 1);
        }
    }

    #[test]
    fn bounds_path_reads_and_summarizes_converted_geometry() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("model.glb");
        let missing = Prepared::from_path(&path).unwrap_err();
        assert!(format!("{missing:#}").contains("model.glb"));
        assert!(format!("{missing:#}").contains(&MAX_PATH_GLB_BYTES.to_string()));
        File::create(&path)
            .unwrap()
            .set_len(MAX_PATH_GLB_BYTES as u64 + 1)
            .unwrap();
        assert!(
            format!("{:#}", Prepared::from_path(&path).unwrap_err())
                .contains("exceeds the path byte limit")
        );
        std::fs::write(&path, fixture(|_, _| {})).unwrap();
        let prepared = Prepared::from_path(&path).unwrap();
        assert_eq!(
            serde_json::to_value(prepared.model.summary()).unwrap(),
            json!({
                "coordinate_conversion":"glTF to game XYZ: metres, Y up, axes unchanged",
                "node_transforms_baked":true,
                "bounds":{"min":[-2.0,0.0,0.0],"max":[3.0,3.0,1.0]},
                "vertex_count":6, "triangle_count":2, "part_count":2, "alpha_modes":["OPAQUE"]
            })
        );
        let plan = prepared
            .model
            .split_plan(&Bindings::new(), SplitOptions::default())
            .unwrap();
        assert_eq!(plan.groups.len(), 1);
        assert!(plan.reasons.is_empty());
    }

    #[test]
    fn splits_a_multi_section_track_and_one_oversized_node() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("large.glb");
        for (nodes, triangles) in [(6, 16_000), (1, 140_000)] {
            std::fs::write(&path, large_fixture(nodes, triangles)).unwrap();
            let prepared = Arc::new(Prepared::from_path(&path).unwrap());
            let bindings = Bindings::new();
            let plan = prepared
                .model
                .split_plan(&bindings, SplitOptions::default())
                .unwrap();
            assert_eq!(plan.groups.len(), 2);
            assert_eq!(plan.reasons, ["vertex_budget"]);
            assert_eq!(
                plan.groups
                    .iter()
                    .map(|group| group.triangle_count)
                    .sum::<usize>(),
                nodes * triangles
            );
            assert!(
                plan.groups
                    .iter()
                    .all(|group| group.vertex_count <= MAX_VERTICES)
            );
            let axis = if nodes == 1 { 0 } else { 2 };
            assert!(plan.groups[0].bounds.max[axis] <= plan.groups[1].bounds.min[axis]);
            let assets = prepared
                .assign_groups(&plan, [*b"I000", *b"I001"], &bindings, &mut BTreeSet::new())
                .unwrap();
            assert_eq!(
                assets
                    .iter()
                    .map(|asset| asset.textures.len())
                    .sum::<usize>(),
                1
            );
            for asset in assets {
                assert!(
                    asset
                        .materials
                        .values()
                        .all(|material| material.texture == *b"i000" && material.address == [0, 1])
                );
                assert_eq!(asset.parts().next().unwrap().vertices[0].uv, [0.25, 0.5]);
            }
        }
    }

    #[test]
    fn packing_search_reaches_the_smallest_set_of_node_groups() {
        let mut units = Vec::new();
        let mut all = GroupUsage::default();
        for (i, (vertices, corners)) in [(35, 38), (27, 26), (35, 46), (43, 10), (27, 8), (27, 18)]
            .into_iter()
            .enumerate()
        {
            let usage = GroupUsage {
                vertex_count: MAX_VERTICES * vertices / 100,
                corners: MAX_CORNERS * corners / 100,
                parts: vec![i],
                ..Default::default()
            };
            all.add(usage.clone());
            units.push(usage);
        }
        let groups = pack_groups(&all, units, 2).unwrap();
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().all(|group| GroupUsage::default().fits(group)));
        let mut parts: Vec<_> = groups.into_iter().flat_map(|group| group.parts).collect();
        parts.sort_unstable();
        assert_eq!(parts, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn keeps_mask_pixels_and_reports_blend() {
        let bytes = fixture(|document, bin| {
            with_texture(document, bin, 3, [10, 20, 30, 0]);
            document["materials"][0]["alphaMode"] = json!("MASK");
        });
        let prepared = Prepared::new(&bytes).unwrap();
        assert_eq!(prepared.model.materials[&1].alpha_mode, AlphaMode::Mask);
        let pixels = &prepared.images[&TextureUse::Embedded(0)];
        assert_eq!(&pixels.mips[0][..4], [10, 20, 30, 0]);
        assert_eq!(pixels.mips[0][7], 255);
        assert_eq!(pixels.mips[1][3], 128);
        let blend = fixture(|document, _| document["materials"][0]["alphaMode"] = json!("BLEND"));
        let prepared = Arc::new(Prepared::new(&blend).unwrap());
        assert_eq!(prepared.model.materials[&1].alpha_mode, AlphaMode::Blend);
        assert!(
            prepared
                .model
                .diagnostics
                .iter()
                .any(|d| d.code == "track_alpha_blend")
        );
        let asset = prepared
            .assign(*b"tint", &Bindings::new(), &mut Default::default())
            .unwrap();
        assert_eq!(
            asset.textures.values().next().unwrap().mips[0],
            [124, 149, 170, 255]
        );
        assert_eq!(asset.materials[&1].color, u32::MAX);
    }

    #[test]
    fn rejects_blend_with_unrepresentable_vertex_opacity() {
        let bytes = fixture(|doc, bin| {
            doc["materials"][0]["alphaMode"] = json!("BLEND");
            let offset = bin.len();
            bin.extend(
                [1.0f32, 1.0, 1.0, 0.5]
                    .repeat(3)
                    .into_iter()
                    .flat_map(f32::to_le_bytes),
            );
            doc["buffers"][0]["byteLength"] = json!(bin.len());
            doc["bufferViews"].as_array_mut().unwrap().push(json!({
                "buffer":0, "byteOffset":offset, "byteLength":48}));
            doc["accessors"].as_array_mut().unwrap().push(json!({
                "bufferView":1,"componentType":5126,"count":3,"type":"VEC4"}));
            doc["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = json!(1);
        });
        let error = Prepared::new(&bytes).unwrap_err();
        assert!(format!("{error:#}").contains("per-vertex alpha"));
    }

    #[test]
    fn one_shared_image_keeps_opaque_mask_and_straight_alpha_distinct() {
        let bytes = fixture(|doc, bin| {
            with_texture(doc, bin, 3, [100, 50, 12, 100]);
            let primitive = doc["meshes"][0]["primitives"][0].clone();
            let modes = ["OPAQUE", "MASK", "BLEND", "BLEND"];
            doc["materials"] = json!(
                modes
                    .iter()
                    .enumerate()
                    .map(|(i, mode)| json!({
                        "alphaMode":mode, "pbrMetallicRoughness":{
                            "baseColorTexture":{"index":0},
                            "baseColorFactor":[1,1,1,if i==3 {0.5} else {1.0}]}
                    }))
                    .collect::<Vec<_>>()
            );
            doc["meshes"][0]["primitives"] = json!(
                (0..modes.len())
                    .map(|i| {
                        let mut p = primitive.clone();
                        p["material"] = json!(i);
                        p
                    })
                    .collect::<Vec<_>>()
            );
        });
        let prepared = Arc::new(Prepared::new(&bytes).unwrap());
        let asset = prepared
            .assign(*b"test", &Bindings::new(), &mut Default::default())
            .unwrap();
        assert_eq!(asset.textures.len(), 3);
        assert_eq!(asset.materials[&2].texture, asset.materials[&3].texture);
        let pixels = |i| &asset.textures[&asset.materials[&i].texture].mips;
        assert_eq!(&pixels(1)[0][..4], &[100, 50, 12, 255]);
        assert_eq!(&pixels(2)[0][..4], &[100, 50, 12, 100]);
        assert_eq!(&pixels(3)[0][..4], &[100, 50, 12, 100]);
        assert_eq!(&pixels(4)[0][..4], &[100, 50, 12, 50]);
        assert_eq!(pixels(4)[0][7], 128);
        assert_eq!(pixels(4)[1][3], 89);
        assert_eq!(asset.materials[&4].color, u32::MAX);
        assert_eq!(asset.materials[&2].alpha_mode, AlphaMode::Mask);
        assert_eq!(asset.materials[&3].alpha_mode, AlphaMode::Blend);
        assert!(
            prepared
                .assign(
                    *b"test",
                    &Bindings::from([(4, "some".into())]),
                    &mut Default::default()
                )
                .is_err()
        );
    }

    #[test]
    fn transforms_triangle_groups_and_mirrored_winding() {
        let bytes = fixture(|doc, _| {
            doc["materials"].as_array_mut().unwrap().push(json!({}));
            doc["meshes"][0]["primitives"]
                .as_array_mut()
                .unwrap()
                .push(json!({"attributes":{"POSITION":0}, "material":1}));
        });
        let model = decode(&bytes).unwrap();
        assert_eq!(model.min, Vec3::new(-2.0, 0.0, 0.0));
        assert_eq!(model.max, Vec3::new(3.0, 3.0, 1.0));
        assert_eq!(
            model.parts.iter().map(|p| p.material).collect::<Vec<_>>(),
            [1, 2, 1, 2]
        );
        assert_eq!(
            model.parts[0].vertices[1].position,
            Vec3::new(1.0, 3.0, 1.0)
        );
        assert_eq!(
            model.parts[2].vertices[1].position,
            Vec3::new(-2.0, 0.0, 0.0)
        );
        assert_eq!(model.diagnostics[0].code, "omitted_material_channels");
    }

    #[test]
    fn rejects_invalid_accessors_external_data_and_required_extensions() {
        for bytes in [
            fixture(|doc, _| doc["buffers"][0]["uri"] = json!("external.bin")),
            fixture(|doc, _| doc["images"] = json!([{"uri":"external.png"}])),
            fixture(|doc, _| doc["extensionsRequired"] = json!(["EXT_meshopt_compression"])),
            fixture(|doc, _| doc["accessors"][0]["count"] = json!(0)),
            fixture(|doc, _| doc["accessors"][0]["count"] = json!(MAX_VERTICES + 1)),
            fixture(|doc, _| doc["bufferViews"][0]["byteStride"] = json!(4)),
            fixture(|doc, _| doc["bufferViews"][0]["byteLength"] = json!(64)),
            fixture(|doc, _| doc["nodes"][0]["children"] = json!([0])),
            fixture(|_, bin| bin[..4].copy_from_slice(&f32::NAN.to_le_bytes())),
            vec![0; MAX_GLB_BYTES + 1],
        ] {
            assert!(decode(&bytes).is_err());
        }
    }

    #[test]
    fn converts_images_and_validates_existing_texture_bindings() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let jpeg = STANDARD.decode(concat!(
            "/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsL",
            "EBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU",
            "FBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAACAAIDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcI",
            "CQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRol",
            "JicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ip",
            "qrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAA",
            "AAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLR",
            "ChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaX",
            "mJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEA",
            "PwC7RRRX8rn9AH//2Q==",
        )).unwrap();
        let decoded = decode_image(
            &EmbeddedImage {
                mime: "image/jpeg",
                bytes: &jpeg,
            },
            &mut 20,
            false,
        )
        .unwrap();
        assert_eq!(
            (decoded.width, decoded.height, decoded.mips.len()),
            (2, 2, 2)
        );
        assert!(decoded.mips[1][0].abs_diff(200) <= 2);
        assert_eq!(decoded.mips[1][3], 255);
        let png = crate::textures::test_support::encode_png(2, 2, [10, 100, 50, 0]);
        assert!(
            decode_image(
                &EmbeddedImage {
                    mime: "image/png",
                    bytes: &png
                },
                &mut 19,
                false,
            )
            .is_err()
        );
        let bytes = fixture(|doc, bin| {
            let start = bin.len();
            bin.extend([0.0f32; 6].into_iter().flat_map(f32::to_le_bytes));
            bin.extend(&png);
            doc["buffers"][0]["byteLength"] = json!(bin.len());
            doc["bufferViews"].as_array_mut().unwrap().extend([
                json!({"buffer":0,"byteOffset":start,"byteLength":24}),
                json!({"buffer":0,"byteOffset":start+24,"byteLength":png.len()}),
            ]);
            doc["accessors"]
                .as_array_mut()
                .unwrap()
                .push(json!({"bufferView":1,"count":3,"componentType":5126,"type":"VEC2"}));
            doc["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(1);
            doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index":0});
            doc["textures"] = json!([{"source":0,"sampler":0}]);
            doc["samplers"] = json!([{"wrapS":33071}]);
            doc["images"] = json!([{"bufferView":2,"mimeType":"image/png"}]);
        });
        let prepared = Arc::new(Prepared::new(&bytes).unwrap());
        let catalog = crate::textures::test_support::catalog();
        let replacements = Replacements::new();
        assert!(
            prepared
                .texture_names(
                    &Bindings::from([(1, "same".into())]),
                    &catalog,
                    &replacements
                )
                .is_err()
        );
        let bindings = Bindings::from([(1, "alia".into())]);
        assert!(
            prepared
                .texture_names(&bindings, &catalog, &replacements)
                .is_ok()
        );
        let reused = prepared
            .assign(*b"I000", &bindings, &mut BTreeSet::new())
            .unwrap();
        assert!(reused.textures.is_empty());
        assert_eq!(reused.materials[&1].texture, *b"alia");
        assert_eq!(reused.materials[&1].address, [0, 1]);
        let converted = prepared
            .assign(*b"I000", &Bindings::new(), &mut BTreeSet::from([*b"i000"]))
            .unwrap();
        assert_eq!(converted.materials[&1].texture, *b"i001");
        assert_eq!(converted.textures[b"i001"].mips[1], [10, 100, 50, 255]);
        let archive = crate::fsh_export::append_entries(
            catalog.source(),
            converted
                .textures
                .iter()
                .map(|(name, pixels)| (name, pixels.as_ref())),
        )
        .unwrap();
        let fsh = Fsh::parse(&archive).unwrap();
        assert_eq!(fsh.entries[1].offset, fsh.entries[2].offset);
        assert_eq!(fsh.entries[2].offset, fsh.entries[4].offset);
    }

    #[test]
    fn splits_at_index_and_stream_window_limits() {
        let vertices: Vec<_> = (0..258)
            .map(|x| Vertex {
                position: Vec3::new(x as f32, 0.0, 0.0),
                normal: None,
                uv: [0.0; 2],
            })
            .collect();
        let mut parts = Vec::new();
        partition(
            &mut parts,
            MAX_PARTS,
            1,
            &vertices,
            &(0..258).collect::<Vec<_>>(),
            PartitionOptions {
                mirrored: true,
                double_sided: false,
                has_uv: false,
            },
        )
        .unwrap();
        assert_eq!(
            parts.iter().map(|p| p.vertices.len()).collect::<Vec<_>>(),
            [255, 3]
        );
        let mut parts = Vec::new();
        let indices: Vec<_> = [0, 1, 2]
            .into_iter()
            .cycle()
            .take(MAX_PART_CORNERS + 3)
            .collect();
        partition(
            &mut parts,
            MAX_PARTS,
            1,
            &vertices,
            &indices,
            PartitionOptions {
                mirrored: true,
                double_sided: false,
                has_uv: false,
            },
        )
        .unwrap();
        assert_eq!(
            parts.iter().map(|p| p.indices.len()).collect::<Vec<_>>(),
            [MAX_PART_CORNERS, 3]
        );
    }
}

use crate::{
    objects::LibraryAsset,
    textures::{Replacements, TextureCatalog, TexturePixels},
};
use nfs_assets::{mesh::article_parts, track::ArticleMeshes};
use nfs_formats::{
    crp::{ArticleGeometry, Primitive, prim_type},
    fsh::Fsh,
    refpack::maybe_decompress,
};
use std::{io::Cursor, sync::Arc};

const MAX_IMAGE_DIMENSION: u32 = 1024;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_PATH_MIPS: usize = 384 * 1024 * 1024;
const MAX_DOCUMENT_MIPS: usize = 512 * 1024 * 1024;

pub type Bindings = BTreeMap<usize, String>;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

fn bounds<'a>(vertices: impl IntoIterator<Item = &'a Vertex>) -> Bounds {
    let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for vertex in vertices {
        min = min.min(vertex.position);
        max = max.max(vertex.position);
    }
    Bounds {
        min: min.to_array(),
        max: max.to_array(),
    }
}

fn spatial_axis(bounds: Bounds) -> usize {
    let span = Vec3::from(bounds.max) - Vec3::from(bounds.min);
    if span.x >= span.y && span.x >= span.z {
        0
    } else if span.y >= span.z {
        1
    } else {
        2
    }
}

#[derive(Clone, Copy, Debug, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(default, deny_unknown_fields)]
pub struct SplitOptions {
    /// Maximum number of assets to create. Use 1 to require a single asset.
    pub max_groups: usize,
}

impl Default for SplitOptions {
    fn default() -> Self {
        Self {
            max_groups: MAX_GROUPS,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(tag = "source", content = "value", rename_all = "snake_case")]
enum TextureUse {
    BaseColor,
    Embedded(usize),
    Opaque(usize),
    Modulated(Option<usize>, [u32; 4]),
    Track(String),
}

impl Material {
    // FullAmbient has no diffuse stream. Bake BLEND's glTF factor into the
    // image, including a one-pixel image for untextured materials. The key
    // distinguishes incompatible uses of the same source across split groups.
    pub fn requires_baked_factor(&self) -> bool {
        self.alpha_mode == AlphaMode::Blend
            && (self.base_color != [1.0; 3] || self.alpha_factor != 1.0)
    }

    fn local_texture(&self) -> TextureUse {
        if self.requires_baked_factor() {
            let [r, g, b] = self.base_color;
            return TextureUse::Modulated(
                self.image,
                [r, g, b, self.alpha_factor].map(f32::to_bits),
            );
        }
        match (self.image, self.alpha_mode) {
            (Some(i), AlphaMode::Opaque) => TextureUse::Opaque(i),
            (Some(i), _) => TextureUse::Embedded(i),
            (None, _) => TextureUse::BaseColor,
        }
    }
}

fn srgb_byte(linear: f32) -> u8 {
    let srgb = if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round() as u8
}

fn apply_factor(rgba: &mut [u8], factor: [u32; 4]) {
    let factor = factor.map(f32::from_bits);
    for pixel in rgba.as_chunks_mut::<4>().0 {
        for (byte, scale) in pixel[..3].iter_mut().zip(factor) {
            if scale == 1.0 {
                continue;
            }
            let v = f32::from(*byte) / 255.0;
            let linear = if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            };
            *byte = srgb_byte(linear * scale);
        }
        pixel[3] = (f32::from(pixel[3]) * factor[3]).round() as u8;
    }
}

#[derive(Clone, Default)]
struct GroupUsage {
    vertex_count: usize,
    corners: usize,
    parts: Vec<usize>,
    materials: BTreeSet<usize>,
    textures: BTreeSet<TextureUse>,
}

impl GroupUsage {
    fn geometry_costs(&self) -> [usize; 3] {
        [self.vertex_count, self.corners, self.parts.len()]
    }

    fn same_capacity(&self, other: &Self) -> bool {
        self.geometry_costs() == other.geometry_costs()
            && self.materials == other.materials
            && self.textures == other.textures
    }

    fn fits(&self, other: &Self) -> bool {
        self.vertex_count + other.vertex_count <= MAX_VERTICES
            && self.corners + other.corners <= MAX_CORNERS
            && self.parts.len() + other.parts.len() <= MAX_PARTS
            && self
                .materials
                .union(&other.materials)
                .take(MAX_MATERIALS + 1)
                .count()
                <= MAX_MATERIALS
            && self
                .textures
                .union(&other.textures)
                .take(MAX_TEXTURES + 1)
                .count()
                <= MAX_TEXTURES
    }

    fn add(&mut self, other: Self) {
        self.vertex_count += other.vertex_count;
        self.corners += other.corners;
        self.parts.extend(other.parts);
        self.materials.extend(other.materials);
        self.textures.extend(other.textures);
    }
}

fn pack_groups(
    all: &GroupUsage,
    mut units: Vec<GroupUsage>,
    max_groups: usize,
) -> Result<Vec<GroupUsage>> {
    let capacities = [MAX_VERTICES, MAX_CORNERS, MAX_PARTS];
    let mut lower = all
        .materials
        .len()
        .div_ceil(MAX_MATERIALS)
        .max(all.textures.len().div_ceil(MAX_TEXTURES));
    for (axis, capacity) in capacities.into_iter().enumerate() {
        lower = lower.max(all.geometry_costs()[axis].div_ceil(capacity));
        lower = lower.max(
            units
                .iter()
                .filter(|unit| unit.geometry_costs()[axis] > capacity / 2)
                .count(),
        );
    }
    ensure!(
        lower <= max_groups,
        "Model needs at least {lower} groups, exceeding max_groups {max_groups}"
    );
    let pack = |units: &[GroupUsage]| {
        let mut groups: Vec<GroupUsage> = Vec::new();
        for unit in units {
            if let Some(group) = groups.iter_mut().find(|group| group.fits(unit)) {
                group.add(unit.clone());
            } else {
                groups.push(unit.clone());
            }
        }
        groups
    };
    let mut best = pack(&units);
    if best.len() == lower {
        return Ok(best);
    }
    units.sort_by_cached_key(|unit| {
        let pressure = unit
            .geometry_costs()
            .into_iter()
            .zip(capacities)
            .map(|(usage, capacity)| usage as u64 * MAX_CORNERS as u64 / capacity as u64)
            .chain([
                unit.materials.len() as u64 * MAX_CORNERS as u64 / MAX_MATERIALS as u64,
                unit.textures.len() as u64 * MAX_CORNERS as u64 / MAX_TEXTURES as u64,
            ])
            .max()
            .unwrap();
        std::cmp::Reverse(pressure)
    });
    let sorted = pack(&units);
    if sorted.len() < best.len() {
        best = sorted;
    }
    if best.len() == lower {
        return Ok(best);
    }
    // The totals prove many plans optimal without a search. Bound the work for
    // harder combinations of geometry and material budgets.
    ensure!(
        units.len() <= MAX_SEARCH_UNITS,
        "Split planning exceeds the packing search limit"
    );
    let mut attempts = MAX_SEARCH_ATTEMPTS;
    for count in lower..best.len().min(max_groups + 1) {
        let mut groups = vec![GroupUsage::default(); count];
        if try_pack(&units, &mut groups, &mut attempts)? {
            groups.sort_by_key(|group| group.parts.iter().min().copied());
            return Ok(groups);
        }
    }
    ensure!(
        best.len() <= max_groups,
        "Model needs more than max_groups {max_groups}"
    );
    best.sort_by_key(|group| group.parts.iter().min().copied());
    Ok(best)
}

fn try_pack(units: &[GroupUsage], groups: &mut [GroupUsage], attempts: &mut usize) -> Result<bool> {
    let Some((unit, tail)) = units.split_first() else {
        return Ok(true);
    };
    for i in 0..groups.len() {
        ensure!(
            *attempts > 0,
            "Split planning exceeds the packing search limit"
        );
        *attempts -= 1;
        if !groups[i].fits(unit)
            || groups[..i]
                .iter()
                .any(|previous| previous.same_capacity(&groups[i]))
        {
            continue;
        }
        let mut before = groups[i].clone();
        groups[i].add(unit.clone());
        if try_pack(tail, groups, attempts)? {
            return Ok(true);
        }
        std::mem::swap(&mut groups[i], &mut before);
    }
    Ok(false)
}

#[derive(Debug, Serialize)]
pub struct ImportSummary {
    pub coordinate_conversion: &'static str,
    pub node_transforms_baked: bool,
    pub bounds: Bounds,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub part_count: usize,
    pub alpha_modes: BTreeSet<AlphaMode>,
}

#[derive(Debug, Serialize)]
pub struct SplitPlan {
    pub reasons: Vec<&'static str>,
    pub groups: Vec<ImportGroup>,
}

#[derive(Debug, Serialize)]
pub struct ImportGroup {
    pub bounds: Bounds,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub part_count: usize,
    pub materials: BTreeSet<usize>,
    textures: BTreeSet<TextureUse>,
    #[serde(skip)]
    parts: Vec<usize>,
}

impl ImportGroup {
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }
}

impl Model {
    pub fn summary(&self) -> ImportSummary {
        ImportSummary {
            coordinate_conversion: COORDINATE_CONVERSION,
            node_transforms_baked: true,
            bounds: Bounds {
                min: self.min.to_array(),
                max: self.max.to_array(),
            },
            vertex_count: self.parts.iter().map(|part| part.vertices.len()).sum(),
            triangle_count: self.parts.iter().map(|part| part.indices.len() / 3).sum(),
            part_count: self.parts.len(),
            alpha_modes: self
                .materials
                .values()
                .map(|material| material.alpha_mode)
                .collect(),
        }
    }

    fn usage(&self, parts: impl IntoIterator<Item = usize>, bindings: &Bindings) -> GroupUsage {
        let mut usage = GroupUsage::default();
        for index in parts {
            let part = &self.parts[index];
            usage.vertex_count += part.vertices.len();
            usage.corners += part.indices.len();
            usage.parts.push(index);
            if usage.materials.insert(part.material) {
                let material = &self.materials[&part.material];
                let texture = if let Some(name) = bindings.get(&part.material) {
                    TextureUse::Track(name.clone())
                } else {
                    material.local_texture()
                };
                usage.textures.insert(texture);
            }
        }
        usage
    }

    pub fn split_plan(&self, bindings: &Bindings, options: SplitOptions) -> Result<SplitPlan> {
        ensure!(
            (1..=MAX_GROUPS).contains(&options.max_groups),
            "max_groups must be between 1 and {MAX_GROUPS}"
        );
        let all = self.usage(0..self.parts.len(), bindings);
        let reasons: Vec<_> = [
            (all.vertex_count > MAX_VERTICES, "vertex_budget"),
            (all.corners > MAX_CORNERS, "corner_budget"),
            (all.parts.len() > MAX_PARTS, "part_budget"),
            (all.materials.len() > MAX_MATERIALS, "material_budget"),
            (all.textures.len() > MAX_TEXTURES, "texture_budget"),
        ]
        .into_iter()
        .filter_map(|(exceeded, reason)| exceeded.then_some(reason))
        .collect();
        let mut groups = Vec::new();
        if reasons.is_empty() {
            groups.push(all);
        } else if !bindings.is_empty()
            || self
                .materials
                .values()
                .any(|m| m.image.is_some() || m.alpha_mode != AlphaMode::Opaque)
        {
            // Transparent texels can matter even on a nominally opaque binding.
            // Costs are monotone, so taking the longest fitting prefix minimizes
            // group count among plans preserving the source order.
            groups = self.ordered_groups(bindings, false);
            // Prefer intact scene nodes when doing so costs no extra assets.
            if self.node_parts.len() > 1 {
                let by_node = self.ordered_groups(bindings, true);
                if by_node.len() == groups.len() {
                    groups = by_node;
                }
            }
        } else {
            let mut units = Vec::new();
            for node in &self.node_parts {
                let unit = self.usage(node.clone(), bindings);
                if GroupUsage::default().fits(&unit) {
                    units.push(unit);
                    continue;
                }
                let axis = spatial_axis(bounds(node.clone().flat_map(|i| &self.parts[i].vertices)));
                let mut parts: Vec<_> = node
                    .clone()
                    .map(|i| {
                        let extent = bounds(&self.parts[i].vertices);
                        (i, extent.min[axis] + extent.max[axis])
                    })
                    .collect();
                parts.sort_by(|a, b| a.1.total_cmp(&b.1));
                let mut unit = GroupUsage::default();
                for (i, _) in parts {
                    let part = self.usage([i], bindings);
                    if !unit.fits(&part) {
                        units.push(std::mem::take(&mut unit));
                    }
                    unit.add(part);
                }
                units.push(unit);
            }
            groups = pack_groups(&all, units, options.max_groups)
                .with_context(|| format!("Split required ({})", reasons.join(", ")))?;
        }
        ensure!(
            groups.len() <= options.max_groups,
            "Model needs {} groups, exceeding max_groups {} ({})",
            groups.len(),
            options.max_groups,
            reasons.join(", ")
        );
        Ok(SplitPlan {
            reasons,
            groups: groups
                .into_iter()
                .map(|group| ImportGroup {
                    bounds: bounds(
                        group
                            .parts
                            .iter()
                            .flat_map(|&index| &self.parts[index].vertices),
                    ),
                    vertex_count: group.vertex_count,
                    triangle_count: group.corners / 3,
                    part_count: group.parts.len(),
                    materials: group.materials,
                    textures: group.textures,
                    parts: group.parts,
                })
                .collect(),
        })
    }

    fn ordered_groups(&self, bindings: &Bindings, whole_nodes: bool) -> Vec<GroupUsage> {
        let mut groups = Vec::new();
        let mut group = GroupUsage::default();
        let mut append = |unit: GroupUsage| {
            if !group.fits(&unit) {
                groups.push(std::mem::take(&mut group));
            }
            group.add(unit);
        };
        for node in &self.node_parts {
            if whole_nodes {
                let unit = self.usage(node.clone(), bindings);
                if GroupUsage::default().fits(&unit) {
                    append(unit);
                    continue;
                }
            }
            for index in node.clone() {
                append(self.usage([index], bindings));
            }
        }
        groups.push(group);
        groups
    }
}

#[derive(Debug)]
pub struct Prepared {
    pub model: Model,
    images: BTreeMap<TextureUse, Arc<TexturePixels>>,
    pub mip_bytes: usize,
    pub image_windows: usize,
}

#[derive(Clone, Debug)]
pub struct TrackMaterial {
    pub texture: [u8; 4],
    pub address: [u32; 2],
    pub color: u32,
    pub alpha_mode: AlphaMode,
}

#[derive(Debug)]
pub struct Asset {
    pub library: LibraryAsset,
    prepared: Arc<Prepared>,
    parts: Vec<usize>,
    pub bounds: Bounds,
    pub textures: BTreeMap<[u8; 4], Arc<TexturePixels>>,
    pub materials: BTreeMap<usize, TrackMaterial>,
}

impl Prepared {
    pub fn new(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_GLB_BYTES, "GLB exceeds 8 MiB");
        decode_model(bytes, Input::Inline, &|| Ok(()))
    }

    pub fn from_path(path: &Path) -> Result<Self> {
        Self::from_path_checked(path, &|| Ok(()))
    }

    pub fn from_path_checked(path: &Path, check: &dyn Fn() -> Result<()>) -> Result<Self> {
        (|| {
            check()?;
            let bytes = read_file(path)?;
            decode_model(&bytes, Input::Path, check)
        })()
        .with_context(|| {
            format!(
                "Cannot prepare GLB {} (path limit: {MAX_PATH_GLB_BYTES} bytes)",
                path.display()
            )
        })
    }

    fn from_model(
        model: Model,
        sources: BTreeMap<usize, EmbeddedImage<'_>>,
        limit: usize,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let mut images = BTreeMap::new();
        let mut windows = Vec::new();
        let mut window = Vec::new();
        let mut window_bytes = 0;
        let mut uses = BTreeMap::<usize, BTreeSet<TextureUse>>::new();
        let mut solids = BTreeSet::new();
        for material in model.materials.values() {
            let key = material.local_texture();
            if let Some(index) = material.image {
                uses.entry(index).or_default().insert(key);
            } else if matches!(key, TextureUse::Modulated(..)) {
                solids.insert(key);
            }
        }
        let mut mip_bytes = solids.len() * 4;
        ensure!(
            mip_bytes <= limit,
            "Solid color images exceed the mip limit"
        );
        // Check all dimensions and the aggregate cost before the first full decode.
        for (index, source) in sources {
            check()?;
            let cost = source
                .mip_bytes()
                .with_context(|| format!("Invalid embedded image {index}"))?;
            let retained = cost
                .checked_mul(uses[&index].len())
                .context("Texture variant size overflow")?;
            ensure!(
                retained <= limit - mip_bytes,
                "Decoded image mips exceed {} MiB at embedded image {index}",
                limit >> 20
            );
            if cost > MAX_IMAGE_BYTES - window_bytes {
                windows.push(std::mem::take(&mut window));
                window_bytes = 0;
            }
            window.push((index, source));
            window_bytes += cost;
            mip_bytes += retained;
        }
        if !window.is_empty() {
            windows.push(window);
        }
        let image_windows = windows.len();
        for window in windows {
            let mut budget = MAX_IMAGE_BYTES;
            for (index, source) in window {
                check()?;
                let variants = &uses[&index];
                let keep_alpha = variants
                    .iter()
                    .any(|key| !matches!(key, TextureUse::Opaque(_)));
                let image = decode_image(&source, &mut budget, keep_alpha)
                    .with_context(|| format!("Invalid embedded image {index}"))?;
                let image = Arc::new(image);
                for key in variants {
                    check()?;
                    let pixels = match key {
                        TextureUse::Modulated(_, _) | TextureUse::Opaque(_) if keep_alpha => {
                            let mut rgba = image.mips[0].clone();
                            if let TextureUse::Modulated(_, factor) = key {
                                apply_factor(&mut rgba, *factor);
                            } else {
                                for pixel in rgba.as_chunks_mut::<4>().0 {
                                    pixel[3] = 255;
                                }
                            }
                            Arc::new(TexturePixels::new(
                                image.width,
                                image.height,
                                rgba,
                                image.mips.len() as u32,
                            ))
                        }
                        _ => image.clone(),
                    };
                    images.insert(key.clone(), pixels);
                }
            }
        }
        check()?;
        Ok(Self {
            model,
            images,
            mip_bytes,
            image_windows,
        })
    }

    pub fn check_retained_mips(&self, imports: &[Arc<Asset>]) -> Result<()> {
        // Asset groups share a prepared model, including pixels hidden by explicit
        // bindings. Count each allocation only once, not once per library asset.
        let mut seen = BTreeSet::new();
        let mut remaining = MAX_DOCUMENT_MIPS;
        for existing in imports
            .iter()
            .map(|asset| asset.prepared.as_ref())
            .chain([self])
        {
            if seen.insert(std::ptr::from_ref(existing)) {
                remaining = remaining
                    .checked_sub(existing.mip_bytes)
                    .context("Imported image mips in the active document exceed 512 MiB")?;
            }
        }
        Ok(())
    }

    pub fn texture_names(
        &self,
        bindings: &Bindings,
        catalog: &TextureCatalog,
        replacements: &Replacements,
    ) -> Result<()> {
        for (&slot, name) in bindings {
            ensure!(
                self.model.materials.contains_key(&slot),
                "Unknown material slot {slot}"
            );
            ensure!(
                !matches!(
                    self.model.materials[&slot].local_texture(),
                    TextureUse::Modulated(..)
                ),
                "Material {slot}: a non-white BLEND factor cannot be baked into an explicit track binding"
            );
            ensure!(
                catalog.binding_is_compatible(
                    name,
                    replacements,
                    self.model.materials[&slot].alpha_mode != AlphaMode::Opaque
                ),
                "Texture {name:?} is unavailable or has incompatible alpha"
            );
            ensure!(
                self.model
                    .parts
                    .iter()
                    .filter(|p| p.material == slot)
                    .all(|p| p.has_uv),
                "Material {slot} has no usable TEXCOORD_0"
            );
        }
        Ok(())
    }

    pub fn assign(
        self: &Arc<Self>,
        tag: [u8; 4],
        bindings: &Bindings,
        names: &mut BTreeSet<[u8; 4]>,
    ) -> Result<Asset> {
        let parts: Vec<_> = (0..self.model.parts.len()).collect();
        self.assign_group(tag, parts, bindings, names, &mut BTreeMap::new())
    }

    pub fn assign_groups(
        self: &Arc<Self>,
        plan: &SplitPlan,
        tags: impl IntoIterator<Item = [u8; 4]>,
        bindings: &Bindings,
        names: &mut BTreeSet<[u8; 4]>,
    ) -> Result<Vec<Asset>> {
        let mut assigned = BTreeMap::new();
        plan.groups
            .iter()
            .zip(tags)
            .map(|(group, tag)| {
                self.assign_group(tag, group.parts.clone(), bindings, names, &mut assigned)
            })
            .collect()
    }

    fn assign_group(
        self: &Arc<Self>,
        tag: [u8; 4],
        parts: Vec<usize>,
        bindings: &Bindings,
        names: &mut BTreeSet<[u8; 4]>,
        assigned: &mut BTreeMap<TextureUse, [u8; 4]>,
    ) -> Result<Asset> {
        let mut textures = BTreeMap::new();
        let mut materials = BTreeMap::new();
        let used_slots: BTreeSet<_> = parts
            .iter()
            .map(|&index| self.model.parts[index].material)
            .collect();
        for slot in used_slots {
            let material = &self.model.materials[&slot];
            let key = material.local_texture();
            let texture = if let Some(name) = bindings.get(&slot) {
                ensure!(
                    !matches!(key, TextureUse::Modulated(..)),
                    "Cannot override a modulated BLEND image"
                );
                <[u8; 4]>::try_from(name.as_bytes()).context("Expected a four-byte texture name")?
            } else if let Some(&name) = assigned.get(&key) {
                name
            } else {
                let name = allocate_name(b'i', |value| names.contains(&value))?;
                names.insert(name);
                let pixels = if material.image.is_some() {
                    self.images[&key].clone()
                } else {
                    let mut rgba = vec![255; 4];
                    if let TextureUse::Modulated(_, factor) = key {
                        apply_factor(&mut rgba, factor);
                    }
                    Arc::new(TexturePixels::new(1, 1, rgba, 1))
                };
                textures.insert(name, pixels);
                assigned.insert(key, name);
                name
            };
            let [r, g, b] = if material.alpha_mode == AlphaMode::Blend {
                [255; 3] // already in the texture; never multiply twice
            } else {
                material.base_color.map(srgb_byte)
            };
            let alpha = if material.alpha_mode == AlphaMode::Mask {
                material.alpha_factor
            } else {
                1.0
            };
            materials.insert(
                slot,
                TrackMaterial {
                    texture,
                    address: material.address,
                    color: u32::from_le_bytes([b, g, r, (alpha * 255.0).round() as u8]),
                    alpha_mode: material.alpha_mode,
                },
            );
        }
        Ok(Asset {
            library: LibraryAsset {
                tag: u32::from_le_bytes(tag),
                name: self.model.name.clone(),
                fourcc: std::str::from_utf8(&tag)?.into(),
            },
            prepared: self.clone(),
            bounds: bounds(
                parts
                    .iter()
                    .flat_map(|&index| &self.model.parts[index].vertices),
            ),
            parts,
            materials,
            textures,
        })
    }
}

pub fn allocate_name(prefix: u8, mut used: impl FnMut([u8; 4]) -> bool) -> Result<[u8; 4]> {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    (0..36usize.pow(3))
        .map(|id| {
            [
                prefix,
                DIGITS[id / 1296],
                DIGITS[id / 36 % 36],
                DIGITS[id % 36],
            ]
        })
        .find(|&name| !used(name))
        .context("No free four-character import names")
}

pub fn fsh_names(bytes: &[u8]) -> Result<BTreeSet<[u8; 4]>> {
    let data = maybe_decompress(bytes)?;
    let fsh = Fsh::parse(&data)?;
    Ok(fsh
        .entries
        .iter()
        .filter_map(|entry| entry.name.as_bytes().try_into().ok())
        .collect())
}

impl EmbeddedImage<'_> {
    fn mip_bytes(&self) -> Result<usize> {
        let (width, height) = match self.mime {
            "image/png" => {
                let mut decoder = png::Decoder::new(Cursor::new(self.bytes));
                let info = decoder.read_header_info()?;
                (info.width, info.height)
            }
            "image/jpeg" => {
                let mut decoder = jpeg_decoder::Decoder::new(self.bytes);
                decoder.set_max_decoding_buffer_size((MAX_IMAGE_DIMENSION as usize).pow(2) * 4);
                decoder.read_info()?;
                let info = decoder.info().context("Missing JPEG image header")?;
                (u32::from(info.width), u32::from(info.height))
            }
            _ => anyhow::bail!("Only embedded PNG and JPEG images are supported"),
        };
        let mut budget = MAX_IMAGE_BYTES;
        dimensions(width, height, &mut budget)?;
        Ok(MAX_IMAGE_BYTES - budget)
    }
}

fn dimensions(width: u32, height: u32, budget: &mut usize) -> Result<u32> {
    ensure!(
        width > 0 && height > 0 && width <= MAX_IMAGE_DIMENSION && height <= MAX_IMAGE_DIMENSION,
        "Image dimensions exceed {MAX_IMAGE_DIMENSION} × {MAX_IMAGE_DIMENSION}"
    );
    let (mut w, mut h) = (width, height);
    let mut levels = 0;
    loop {
        let size = (w * h * 4) as usize;
        ensure!(size <= *budget, "Decoded images exceed 32 MiB");
        *budget -= size;
        levels += 1;
        if (w, h) == (1, 1) {
            break;
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    Ok(levels)
}

fn decode_image(
    image: &EmbeddedImage<'_>,
    budget: &mut usize,
    keep_alpha: bool,
) -> Result<TexturePixels> {
    let (width, height, levels, mut rgba) = match image.mime {
        "image/png" => {
            let mut decoder = png::Decoder::new(Cursor::new(image.bytes));
            let info = decoder.read_header_info()?;
            let (width, height) = (info.width, info.height);
            let levels = dimensions(width, height, budget)?;
            let (_, pixels) = crate::textures::read_png_pixels(decoder, width, height)?;
            (width, height, levels, pixels)
        }
        "image/jpeg" => {
            let mut decoder = jpeg_decoder::Decoder::new(image.bytes);
            decoder.set_max_decoding_buffer_size((MAX_IMAGE_DIMENSION as usize).pow(2) * 4);
            decoder.read_info()?;
            let info = decoder.info().context("Missing JPEG image header")?;
            let (width, height) = (u32::from(info.width), u32::from(info.height));
            let levels = dimensions(width, height, budget)?;
            let samples = decoder.decode()?;
            use jpeg_decoder::PixelFormat;
            let rgba = match info.pixel_format {
                PixelFormat::L8 => samples.iter().flat_map(|&v| [v, v, v, 255]).collect(),
                PixelFormat::RGB24 => samples
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect(),
                _ => anyhow::bail!("JPEG must use grayscale or RGB samples"),
            };
            (width, height, levels, rgba)
        }
        _ => anyhow::bail!("Only embedded PNG and JPEG images are supported"),
    };
    ensure!(
        rgba.len() == (width * height * 4) as usize,
        "Incomplete decoded image"
    );
    // In glTF OPAQUE mode the base-color alpha channel is ignored.
    if !keep_alpha {
        for pixel in rgba.as_chunks_mut::<4>().0.iter_mut() {
            pixel[3] = 255;
        }
    }
    Ok(TexturePixels::new(width, height, rgba, levels))
}

impl Asset {
    pub fn parts(&self) -> impl ExactSizeIterator<Item = &Part> {
        self.parts
            .iter()
            .map(|&index| &self.prepared.model.parts[index])
    }

    pub fn geometry(&self, material_index: impl Fn(usize) -> u16) -> ArticleGeometry {
        let primitives = self
            .parts()
            .map(|part| {
                let mut min = Vec3::splat(f32::INFINITY);
                let mut max = Vec3::splat(f32::NEG_INFINITY);
                for v in &part.vertices {
                    min = min.min(v.position);
                    max = max.max(v.position);
                }
                let centre = (min + max) * 0.5;
                let radius = max.distance(centre);
                Primitive {
                    lod: 0,
                    prim_type: prim_type::LIST,
                    flags: 0x0202,
                    material: material_index(part.material),
                    key_hi: 0x8000,
                    sphere: [centre.x, centre.y, centre.z, radius],
                    positions: part
                        .vertices
                        .iter()
                        .map(|v| v.position.to_array())
                        .collect(),
                    normals: part
                        .vertices
                        .iter()
                        .filter_map(|v| v.normal.map(|n| n.to_array()))
                        .collect(),
                    uvs: part.vertices.iter().map(|v| v.uv).collect(),
                    colors: vec![self.materials[&part.material].color; part.indices.len()],
                    vertex_indices: part.indices.clone(),
                    uv_indices: part.indices.clone(),
                    vt_first: 0,
                }
            })
            .collect();
        ArticleGeometry {
            name: self.library.name.clone(),
            base: None,
            transform: Some(Mat4::IDENTITY.to_cols_array()),
            transforms: Vec::new(),
            primitives,
        }
    }

    pub fn article(&self, material_index: impl Fn(usize) -> u16) -> ArticleMeshes {
        ArticleMeshes {
            name: self.library.name.clone(),
            lods: vec![(0, article_parts(&self.geometry(material_index), 0, &mut 0))],
            transform: Mat4::IDENTITY,
            tag: self.library.tag,
            animation: None,
            index: 0,
            collides: false,
        }
    }
}
