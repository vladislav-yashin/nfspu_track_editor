use anyhow::{Context, Result, ensure};
use glam::{Mat3, Mat4, Vec3};
use gltf::{
    Accessor,
    accessor::{DataType, Dimensions},
    mesh::{Mode, Semantic},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    io::Read,
    path::Path,
};

pub const MAX_GLB_BYTES: usize = 8 * 1024 * 1024;
const MAX_VERTICES: usize = 262_144;
const MAX_CORNERS: usize = 786_432;
const MAX_PARTS: usize = 4096;
const MAX_NODES: usize = 4096;
const MAX_MATERIALS: usize = 256;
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
}

#[derive(Debug)]
pub struct EmbeddedImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct Model {
    pub name: String,
    pub min: Vec3,
    pub max: Vec3,
    pub parts: Vec<Part>,
    pub materials: BTreeMap<usize, Material>,
    pub images: BTreeMap<usize, EmbeddedImage>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_GLB_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_GLB_BYTES, "GLB exceeds 8 MiB");
    Ok(bytes)
}

pub fn decode(bytes: &[u8]) -> Result<Model> {
    ensure!(bytes.len() <= MAX_GLB_BYTES, "GLB exceeds 8 MiB");
    ensure!(
        bytes.len() >= 20
            && &bytes[..8] == b"glTF\x02\0\0\0"
            && u32::from_le_bytes(bytes[8..12].try_into()?) as usize == bytes.len(),
        "Expected a self-contained glTF 2.0 binary file"
    );
    let file = gltf::Gltf::from_slice(bytes).context("Invalid GLB")?;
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
    let blob = file.blob.as_deref().context("GLB has no embedded buffer")?;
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
        materials: BTreeMap::new(),
        images: BTreeMap::new(),
        diagnostics: file
            .extensions_used()
            .map(|name| Diagnostic {
                code: "omitted_extension",
                message: format!("Optional glTF extension {name} was omitted"),
            })
            .collect(),
    };
    let mut stack: Vec<_> = scene.nodes().map(|node| (node, Mat4::IDENTITY)).collect();
    stack.reverse();
    let mut seen = BTreeSet::new();
    let mut omitted_vertex_colors = false;
    let (mut vertex_count, mut corner_count, mut image_bytes) = (0, 0, 0);
    while let Some((node, parent)) = stack.pop() {
        ensure!(
            seen.len() < MAX_NODES && seen.insert(node.index()),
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
        for primitive in mesh.primitives() {
            omitted_vertex_colors |= primitive.get(&Semantic::Colors(0)).is_some();
            ensure!(
                primitive.mode() == Mode::Triangles && primitive.morph_targets().len() == 0,
                "Only static triangle lists are supported"
            );
            let material = primitive.material();
            let slot = material.index().map_or(0, |index| index + 1);
            if !model.materials.contains_key(&slot) {
                ensure!(
                    model.materials.len() < MAX_MATERIALS,
                    "Model has too many materials"
                );
                let converted = convert_material(&material, slot)?;
                if let Some(info) = material.pbr_metallic_roughness().base_color_texture() {
                    let image = info.texture().source();
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        model.images.entry(image.index())
                    {
                        let gltf::image::Source::View { view, mime_type } = image.source() else {
                            unreachable!("buffer-view images checked above")
                        };
                        // Views may alias the same input bytes. Bound the aggregate copies.
                        ensure!(
                            view.length() <= MAX_GLB_BYTES - image_bytes,
                            "Embedded image views exceed 8 MiB"
                        );
                        image_bytes += view.length();
                        entry.insert(EmbeddedImage {
                            mime: mime_type.into(),
                            bytes: blob[view.offset()..view.offset() + view.length()].to_vec(),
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
                count <= MAX_VERTICES - vertex_count,
                "Model exceeds the vertex limit"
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
                index_count % 3 == 0 && index_count <= MAX_CORNERS - corner_count,
                "Invalid or oversized triangle list"
            );
            corner_count += index_count;
            let reader = primitive.reader(|_| Some(blob));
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
            partition(
                &mut model.parts,
                slot,
                &vertices,
                &indices,
                determinant < 0.0,
                model.materials[&slot].double_sided,
                uv.is_some(),
            )?;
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
    Ok(model)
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
    ensure!(
        material.alpha_mode() == gltf::material::AlphaMode::Opaque,
        "Material {slot} uses an unsupported alpha mode"
    );
    let pbr = material.pbr_metallic_roughness();
    let [r, g, b, _] = pbr.base_color_factor();
    ensure!(
        [r, g, b].iter().all(|c| (0.0..=1.0).contains(c)),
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
    if channels.is_empty() {
        return Vec::new();
    }
    vec![Diagnostic {
        code: "omitted_material_channels",
        message: format!("{name}: omitted {}", channels.join(", ")),
    }]
}

fn partition(
    parts: &mut Vec<Part>,
    material: usize,
    vertices: &[Vertex],
    indices: &[u32],
    mirrored: bool,
    double_sided: bool,
    has_uv: bool,
) -> Result<()> {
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
    for tri in indices.chunks_exact(3) {
        let new_vertices = tri
            .iter()
            .filter(|index| !remap.contains_key(*index))
            .count();
        if part.vertices.len() + new_vertices > 256
            || part.indices.len() + corners > MAX_PART_CORNERS
        {
            ensure!(parts.len() < MAX_PARTS, "Model has too many CRP primitives");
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
        ensure!(parts.len() < MAX_PARTS, "Model has too many CRP primitives");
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
                mime: "image/jpeg".into(),
                bytes: jpeg,
            },
            &mut 20,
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
                    mime: "image/png".into(),
                    bytes: png.clone()
                },
                &mut 19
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
            1,
            &vertices,
            &(0..258).collect::<Vec<_>>(),
            true,
            false,
            false,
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
        partition(&mut parts, 1, &vertices, &indices, true, false, false).unwrap();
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

pub type Bindings = BTreeMap<usize, String>;

#[derive(Debug)]
pub struct Prepared {
    pub model: Model,
    images: BTreeMap<usize, Arc<TexturePixels>>,
}

#[derive(Clone, Debug)]
pub struct TrackMaterial {
    pub texture: [u8; 4],
    pub address: [u32; 2],
    pub color: u32,
}

#[derive(Debug)]
pub struct Asset {
    pub library: LibraryAsset,
    pub prepared: Arc<Prepared>,
    pub textures: BTreeMap<[u8; 4], Arc<TexturePixels>>,
    pub materials: BTreeMap<usize, TrackMaterial>,
}

impl Prepared {
    pub fn new(bytes: &[u8]) -> Result<Self> {
        let mut model = decode(bytes)?;
        let mut images = BTreeMap::new();
        let mut budget = MAX_IMAGE_BYTES;
        for (index, source) in std::mem::take(&mut model.images) {
            let image = decode_image(&source, &mut budget)
                .with_context(|| format!("Invalid embedded image {index}"))?;
            images.insert(index, Arc::new(image));
        }
        Ok(Self { model, images })
    }

    pub fn texture_names(
        &self,
        bindings: &Bindings,
        catalog: &TextureCatalog,
        replacements: &Replacements,
    ) -> Result<()> {
        let names = catalog.opaque_bindings(replacements);
        for (&slot, name) in bindings {
            ensure!(
                self.model.materials.contains_key(&slot),
                "Unknown material slot {slot}"
            );
            ensure!(
                names.binary_search(&name.as_str()).is_ok(),
                "Texture {name:?} is unavailable or has alpha"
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
        let mut textures = BTreeMap::new();
        let mut materials = BTreeMap::new();
        let mut assigned = BTreeMap::new();
        for (&slot, material) in &self.model.materials {
            let texture = if let Some(name) = bindings.get(&slot) {
                <[u8; 4]>::try_from(name.as_bytes()).context("Expected a four-byte texture name")?
            } else if let Some(&name) = assigned.get(&material.image) {
                name
            } else {
                let name = allocate_name(b'i', |value| names.contains(&value))?;
                names.insert(name);
                let pixels = material.image.map_or_else(
                    || Arc::new(TexturePixels::new(1, 1, vec![255; 4], 1)),
                    |index| self.images[&index].clone(),
                );
                textures.insert(name, pixels);
                assigned.insert(material.image, name);
                name
            };
            let [r, g, b] = material.base_color.map(|linear| {
                let srgb = if linear <= 0.0031308 {
                    linear * 12.92
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                (srgb * 255.0).round() as u8
            });
            materials.insert(
                slot,
                TrackMaterial {
                    texture,
                    address: material.address,
                    color: u32::from_le_bytes([b, g, r, 255]),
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

fn decode_image(image: &EmbeddedImage, budget: &mut usize) -> Result<TexturePixels> {
    let dimensions = |width, height, budget: &mut usize| -> Result<u32> {
        ensure!(
            width > 0
                && height > 0
                && width <= MAX_IMAGE_DIMENSION
                && height <= MAX_IMAGE_DIMENSION,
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
    };
    let (width, height, levels, mut rgba) = match image.mime.as_str() {
        "image/png" => {
            let mut decoder = png::Decoder::new(Cursor::new(image.bytes.as_slice()));
            let info = decoder.read_header_info()?;
            let (width, height) = (info.width, info.height);
            let levels = dimensions(width, height, budget)?;
            let (_, pixels) = crate::textures::read_png_pixels(decoder, width, height)?;
            (width, height, levels, pixels)
        }
        "image/jpeg" => {
            let mut decoder = jpeg_decoder::Decoder::new(image.bytes.as_slice());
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
                    .chunks_exact(3)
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
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    Ok(TexturePixels::new(width, height, rgba, levels))
}

impl Asset {
    pub fn geometry(&self, material_index: impl Fn(usize) -> u16) -> ArticleGeometry {
        let primitives = self
            .prepared
            .model
            .parts
            .iter()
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
