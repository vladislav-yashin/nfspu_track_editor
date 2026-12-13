use anyhow::{Context, Result, ensure};
use nfs_assets::{texture::TextureImage, track::TrackGeometry};
use nfs_formats::{fsh::Fsh, refpack::maybe_decompress};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

use crate::{
    import::{SurfaceMaterial, drawable_articles},
    objects::MeshKey,
};

pub const MAX_PNG_BYTES: usize = 1024 * 1024;
const MAX_REPLACEMENT_DIMENSION: u32 = 2048;
/// Maximum mip levels an FSH image block can describe.
pub const MAX_MIP_LEVELS: u32 = 16;

pub type Replacements = BTreeMap<usize, Arc<TexturePixels>>;

/// Full mip chain length for the output dimensions, clamped to the FSH limit.
pub fn mip_levels(width: u32, height: u32) -> u32 {
    (width.max(height).max(1).ilog2() + 1).min(MAX_MIP_LEVELS)
}

#[derive(Debug, PartialEq, Eq)]
pub struct TexturePixels {
    pub width: u32,
    pub height: u32,
    pub mips: Vec<Vec<u8>>,
    pub has_alpha: bool,
}

struct TextureEntry {
    name: String,
    width: u32,
    height: u32,
    has_alpha: bool,
    has_attachments: bool,
    original: Box<[u8]>,
}

#[derive(Serialize)]
pub struct TextureState<'a> {
    pub name: &'a str,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub replaced: bool,
}

pub struct TexturePreview<'a> {
    pub state: TextureState<'a>,
    pub rgba: &'a [u8],
    pub replacement: Option<&'a Arc<TexturePixels>>,
}

pub struct TextureCatalog {
    source: Vec<u8>,
    source_count: usize,
    entries: BTreeMap<usize, TextureEntry>,
    names: HashMap<String, usize>,
    meshes: HashMap<MeshKey, Vec<usize>>,
}

impl TextureCatalog {
    pub fn new(
        source: Vec<u8>,
        track: &TrackGeometry,
        materials: &[SurfaceMaterial],
        images: &[TextureImage],
    ) -> Result<Self> {
        let archive = maybe_decompress(&source)?;
        let fsh = Fsh::parse(&archive)?;
        let mut meshes = HashMap::new();
        for (key, article) in drawable_articles(track) {
            let parts = article
                .meshes()
                .iter()
                .filter(|part| !part.mesh.indices.is_empty());
            let mut indices = BTreeSet::new();
            let mut has_geometry = false;
            for part in parts {
                has_geometry = true;
                if let Some(SurfaceMaterial::Textured(surface)) =
                    materials.get(usize::from(part.material))
                {
                    indices.insert(surface.image);
                }
            }
            if has_geometry {
                meshes
                    .entry(key)
                    .or_insert_with(|| indices.into_iter().collect::<Vec<_>>());
            }
        }
        let used = meshes.values().flatten().copied().collect::<BTreeSet<_>>();
        let mut counts = HashMap::new();
        for entry in &fsh.entries {
            *counts.entry(entry.name.as_str()).or_insert(0) += 1;
        }
        let mut entries = BTreeMap::new();
        let mut names = HashMap::new();
        for (index, image) in images.iter().enumerate() {
            let Some(entry) = fsh.entries.get(index) else {
                continue;
            };
            if entry.name != image.name || counts[entry.name.as_str()] != 1 {
                continue;
            }
            if !used.contains(&index) && image.has_alpha {
                continue;
            }
            names.insert(entry.name.clone(), index);
            entries.insert(
                index,
                TextureEntry {
                    name: entry.name.clone(),
                    width: image.width,
                    height: image.height,
                    has_alpha: image.has_alpha,
                    has_attachments: crate::fsh_export::attachments(entry).next().is_some(),
                    original: image.mips[0].clone().into_boxed_slice(),
                },
            );
        }
        for indices in meshes.values_mut() {
            indices.retain(|index| entries.contains_key(index));
        }
        Ok(Self {
            source_count: fsh.entries.len(),
            source,
            entries,
            names,
            meshes,
        })
    }

    pub fn for_mesh(&self, key: MeshKey) -> impl Iterator<Item = usize> + '_ {
        self.meshes.get(&key).into_iter().flatten().copied()
    }

    pub fn state(&self, index: usize, replacement: Option<&TexturePixels>) -> TextureState<'_> {
        let entry = &self.entries[&index];
        TextureState {
            name: &entry.name,
            width: replacement.map_or(entry.width, |image| image.width),
            height: replacement.map_or(entry.height, |image| image.height),
            original_width: entry.width,
            original_height: entry.height,
            replaced: replacement.is_some(),
        }
    }

    pub fn index(&self, name: &str) -> Result<usize> {
        self.names
            .get(name)
            .copied()
            .with_context(|| format!("Texture {name:?} cannot be replaced"))
    }

    pub fn preview<'a>(
        &'a self,
        index: usize,
        replacement: Option<&'a Arc<TexturePixels>>,
    ) -> TexturePreview<'a> {
        TexturePreview {
            state: self.state(index, replacement.map(Arc::as_ref)),
            rgba: replacement.map_or(&self.entries[&index].original, |image| &image.mips[0]),
            replacement,
        }
    }

    pub fn decode_replacement(
        &self,
        index: usize,
        png: &[u8],
        current: Option<&Arc<TexturePixels>>,
    ) -> Result<Option<Arc<TexturePixels>>> {
        let entry = &self.entries[&index];
        let ([width, height], rgba) = decode_png(png, entry)?;
        if let Some(image) = current
            && (width, height) == (image.width, image.height)
            && rgba == image.mips[0]
        {
            return Ok(Some(Arc::clone(image)));
        }
        if (width, height) == (entry.width, entry.height) && rgba.as_slice() == &*entry.original {
            return Ok(None);
        }
        Ok(Some(Arc::new(TexturePixels::new(
            width,
            height,
            rgba,
            mip_levels(width, height),
        ))))
    }

    pub fn source(&self) -> &[u8] {
        &self.source
    }

    pub fn source_count(&self) -> usize {
        self.source_count
    }

    pub fn register_asset(&mut self, asset: &crate::object_import::Asset, start: usize) {
        for (offset, (name, pixels)) in asset.textures.iter().enumerate() {
            let index = start + offset;
            let name = String::from_utf8_lossy(name).into_owned();
            self.names.insert(name.clone(), index);
            self.entries.insert(
                index,
                TextureEntry {
                    name,
                    width: pixels.width,
                    height: pixels.height,
                    has_alpha: pixels.has_alpha,
                    has_attachments: false,
                    original: pixels.mips[0].clone().into_boxed_slice(),
                },
            );
        }
        let mut indices: Vec<_> = asset
            .materials
            .values()
            .filter_map(|material| {
                self.names
                    .get(std::str::from_utf8(&material.texture).ok()?)
                    .copied()
            })
            .collect();
        indices.sort_unstable();
        indices.dedup();
        self.meshes.insert(MeshKey::Scn(asset.library.tag), indices);
    }

    pub fn unregister_asset(&mut self, asset: &crate::object_import::Asset) {
        self.meshes.remove(&MeshKey::Scn(asset.library.tag));
        for name in asset.textures.keys() {
            if let Some(index) = self.names.remove(String::from_utf8_lossy(name).as_ref()) {
                self.entries.remove(&index);
            }
        }
    }

    pub fn binding_is_compatible(
        &self,
        name: &str,
        replacements: &Replacements,
        mask: bool,
    ) -> bool {
        name.len() == 4
            && name.bytes().all(|b| b.is_ascii_graphic())
            && self.index(name).ok().is_some_and(|index| {
                mask || !replacements
                    .get(&index)
                    .map_or_else(|| self.entries[&index].has_alpha, |pixels| pixels.has_alpha)
            })
    }

    pub fn opaque_bindings(&self, replacements: &Replacements) -> Vec<&str> {
        self.import_bindings(replacements, false)
    }

    pub fn import_bindings(&self, replacements: &Replacements, mask: bool) -> Vec<&str> {
        let mut names: Vec<_> = self
            .entries
            .values()
            .filter(|entry| self.binding_is_compatible(&entry.name, replacements, mask))
            .map(|entry| entry.name.as_str())
            .collect();
        names.sort_unstable();
        names
    }
}

impl TexturePixels {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>, levels: u32) -> Self {
        let has_alpha = rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] < 255);
        let levels = levels.clamp(1, MAX_MIP_LEVELS);
        let mut mips = vec![rgba];
        let (mut w, mut h) = (width as usize, height as usize);
        for _ in 1..levels {
            if w == 1 && h == 1 {
                break;
            }
            let next = downsample(mips.last().unwrap(), w, h);
            mips.push(next);
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        Self {
            width,
            height,
            mips,
            has_alpha,
        }
    }
}

pub fn read_png(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| format!("Cannot open {}", path.display()))?
        .take((MAX_PNG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .with_context(|| format!("Cannot read {}", path.display()))?;
    Ok(bytes)
}

fn decode_png(bytes: &[u8], entry: &TextureEntry) -> Result<([u32; 2], Vec<u8>)> {
    ensure!(bytes.len() <= MAX_PNG_BYTES, "PNG exceeds 1 MiB");
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    let header = decoder.read_header_info().context("Invalid PNG header")?;
    let (width, height) = (header.width, header.height);
    ensure!(
        width >= entry.width
            && height >= entry.height
            && u64::from(width) * u64::from(entry.height)
                == u64::from(height) * u64::from(entry.width),
        "PNG must be at least {} × {} pixels with the same aspect ratio",
        entry.width,
        entry.height
    );
    let max_width = MAX_REPLACEMENT_DIMENSION.max(entry.width);
    let max_height = MAX_REPLACEMENT_DIMENSION.max(entry.height);
    ensure!(
        width <= max_width && height <= max_height,
        "PNG exceeds the maximum dimensions of {max_width} × {max_height} pixels"
    );
    if entry.has_attachments {
        crate::fsh_export::check_image_block_size(width, height, mip_levels(width, height))?;
    }
    read_png_pixels(decoder, width, height)
}

pub fn read_png_pixels(
    mut decoder: png::Decoder<Cursor<&[u8]>>,
    width: u32,
    height: u32,
) -> Result<([u32; 2], Vec<u8>)> {
    let pixel_count = usize::try_from(u64::from(width) * u64::from(height))?;
    decoder.set_limits(png::Limits {
        bytes: MAX_PNG_BYTES.saturating_add(pixel_count.saturating_mul(8)),
    });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().context("Invalid PNG")?;
    ensure!(
        reader.info().animation_control.is_none(),
        "Choose a single-image PNG"
    );
    let size = reader.output_buffer_size().context("PNG is too large")?;
    ensure!(
        size <= pixel_count.checked_mul(4).context("PNG is too large")?,
        "PNG output exceeds the expected size"
    );
    let mut output = vec![0; size];
    let frame = reader
        .next_frame(&mut output)
        .context("Cannot decode PNG pixels")?;
    reader.finish().context("Invalid PNG data")?;
    output.truncate(frame.buffer_size());
    if frame.color_type == png::ColorType::Rgba {
        return Ok(([width, height], output));
    }
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for pixel in output.chunks_exact(frame.color_type.samples()) {
        let color = match *pixel {
            [gray] => [gray, gray, gray, 255],
            [gray, alpha] => [gray, gray, gray, alpha],
            [r, g, b] => [r, g, b, 255],
            _ => anyhow::bail!("Unsupported PNG color type"),
        };
        rgba.extend(color);
    }
    Ok(([width, height], rgba))
}

fn downsample(source: &[u8], width: usize, height: usize) -> Vec<u8> {
    let (w, h) = ((width / 2).max(1), (height / 2).max(1));
    let mut result = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let mut rgb = [0u32; 3];
            let mut alpha = 0u32;
            let mut count = 0u32;
            for sy in y * height / h..(y + 1) * height / h {
                for sx in x * width / w..(x + 1) * width / w {
                    let offset = (sy * width + sx) * 4;
                    let a = u32::from(source[offset + 3]);
                    for (total, value) in rgb.iter_mut().zip(&source[offset..offset + 3]) {
                        *total += u32::from(*value) * a;
                    }
                    alpha += a;
                    count += 1;
                }
            }
            result.extend(rgb.map(|value| ((value + alpha / 2) / alpha.max(1)) as u8));
            result.push(((alpha + count / 2) / count) as u8);
        }
    }
    result
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    use crate::{document::Document, import::SurfaceTexture};
    use glam::{Mat4, Vec3};
    use nfs_assets::{
        mesh::article_parts,
        texture::decode_pack_mipped,
        track::{ArticleMeshes, PropInstance},
    };
    use nfs_formats::crp::{ArticleGeometry, Primitive};
    use nfs_formats::scn::Scene;

    pub fn encode_png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixel.repeat((width * height) as usize))
            .unwrap();
        data
    }

    pub fn archive() -> Vec<u8> {
        let names = [b"base", b"othr", b"alia", b"same", b"same"];
        let first = (16 + 8 * names.len()) as u32;
        let offsets = [first, first + 36, first + 36, first + 36, first + 36];
        let mut data = b"SHPI".to_vec();
        data.extend((first + 2 * 36).to_le_bytes());
        data.extend((names.len() as u32).to_le_bytes());
        data.extend(b"GIMX");
        for (name, offset) in names.into_iter().zip(offsets) {
            data.extend(name);
            data.extend(offset.to_le_bytes());
        }
        for color in [[0, 0, 0, 255], [30, 20, 10, 255]] {
            data.extend([0x7D, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0x10]);
            data.extend(color.repeat(5));
        }
        data
    }

    pub fn sized_archive(width: u16, height: u16) -> Vec<u8> {
        use nfs_formats::fsh::block_code;
        let rgba = [10, 20, 30, 255].repeat(usize::from(width) * usize::from(height));
        let image = TexturePixels::new(
            u32::from(width),
            u32::from(height),
            rgba,
            mip_levels(u32::from(width), u32::from(height)),
        );
        let block_size = 16 + image.mips.iter().map(Vec::len).sum::<usize>();
        let first = 24u32;
        let mut data = b"SHPI".to_vec();
        data.extend((first + block_size as u32).to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend(b"GIMX");
        data.extend(b"base");
        data.extend(first.to_le_bytes());
        data.push(block_code::ARGB8888);
        data.extend([0, 0, 0]);
        data.extend(width.to_le_bytes());
        data.extend(height.to_le_bytes());
        data.extend([0, 0, 0, 0, 0, 0]);
        data.extend(((image.mips.len() as u16 - 1) << 12).to_le_bytes());
        for mip in &image.mips {
            for pixel in mip.as_chunks::<4>().0.iter() {
                data.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
        data
    }

    /// Seventeen 1024×1024 tiles, 68 MiB in total: above the native decoded
    /// texture budget while staying inside the compatible loader's contract.
    pub fn large_archive() -> Vec<u8> {
        use nfs_formats::fsh::block_code;
        const ENTRIES: usize = 17;
        const SIDE: usize = 1024;
        const TILE: usize = 16 + SIDE * SIDE * 4;
        let first = 16 + 8 * ENTRIES;
        let mut data = vec![0u8; first + ENTRIES * TILE];
        let length = data.len() as u32;
        data[..4].copy_from_slice(b"SHPI");
        data[4..8].copy_from_slice(&length.to_le_bytes());
        data[8..12].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
        data[12..16].copy_from_slice(b"GIMX");
        for index in 0..ENTRIES {
            let directory = 16 + index * 8;
            data[directory..directory + 4].copy_from_slice(format!("t{index:03}").as_bytes());
            let offset = first + index * TILE;
            data[directory + 4..directory + 8].copy_from_slice(&(offset as u32).to_le_bytes());
            data[offset] = block_code::ARGB8888;
            data[offset + 4..offset + 6].copy_from_slice(&(SIDE as u16).to_le_bytes());
            data[offset + 6..offset + 8].copy_from_slice(&(SIDE as u16).to_le_bytes());
        }
        data
    }

    pub fn catalog_from(source: Vec<u8>) -> TextureCatalog {
        let images = decode_pack_mipped(Path::new("fixture.fsh"), &source).unwrap();
        TextureCatalog::new(
            source,
            &TrackGeometry {
                world: Vec::new(),
                library: Vec::new(),
                instances: Vec::new(),
                skipped_primitives: 0,
            },
            &[],
            &images,
        )
        .unwrap()
    }

    pub fn catalog() -> TextureCatalog {
        let source = archive();
        let images = decode_pack_mipped(Path::new("fixture.fsh"), &source).unwrap();
        let materials = [0, 1, 3].map(|image| {
            SurfaceMaterial::Textured(SurfaceTexture {
                image,
                address: [0, 0],
                alpha_mode: crate::object_import::AlphaMode::Mask,
            })
        });
        let materials = [
            SurfaceMaterial::MissingTexture("miss".into()),
            SurfaceMaterial::Untextured,
        ]
        .into_iter()
        .chain(materials)
        .collect::<Vec<_>>();
        let article = ArticleGeometry {
            name: "fixture".into(),
            base: None,
            transform: None,
            transforms: vec![],
            primitives: (0..5)
                .map(|material| Primitive {
                    lod: 0,
                    prim_type: 3,
                    flags: 0,
                    material,
                    key_hi: 0,
                    sphere: [0.0; 4],
                    positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
                    normals: vec![],
                    uvs: vec![],
                    colors: vec![],
                    vertex_indices: vec![],
                    uv_indices: vec![],
                    vt_first: 0,
                })
                .collect(),
        };
        let tag = 1213419078;
        let world = ArticleMeshes {
            name: article.name.clone(),
            lods: vec![(0, article_parts(&article, 0, &mut 0))],
            transform: Mat4::IDENTITY,
            tag,
            animation: None,
            index: 7,
            collides: false,
        };
        let track = TrackGeometry {
            world: vec![world.clone()],
            library: vec![world],
            instances: vec![PropInstance {
                source: 0,
                element: 0,
                scale: Vec3::ONE,
                tag,
                transform: Mat4::IDENTITY,
            }],
            skipped_primitives: 0,
        };
        TextureCatalog::new(source, &track, &materials, &images).unwrap()
    }

    pub fn document(root: &Path) -> Document {
        let mut document = Document::new(
            root.to_owned(),
            crate::document::track_fixture(),
            Vec::new(),
            &Scene::default(),
        )
        .unwrap();
        const SCENE: &str =
            "GEOM_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\n0 1213419078 0 0 -1 1 1 100\nProp";
        let mut objects = Vec::new();
        crate::objects::read_scn(SCENE.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(SCENE.as_bytes().to_vec()), Vec::new());
        document.load_assets(vec![crate::objects::LibraryAsset {
            tag: 1213419078,
            name: "fixture".into(),
            fourcc: "FNSH".into(),
        }]);
        document.load_textures(catalog());
        document
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::document::ObjectEdit;

    #[test]
    fn mip_chains_follow_the_output_dimensions_without_duplicate_levels() {
        assert_eq!(mip_levels(1, 1), 1);
        assert_eq!(mip_levels(64, 64), 7);
        assert_eq!(mip_levels(256, 128), 9);
        assert_eq!(mip_levels(2048, 1024), 12);
        assert_eq!(mip_levels(65536, 1), MAX_MIP_LEVELS);

        let image = TexturePixels::new(4, 2, [1, 2, 3, 4].repeat(8), MAX_MIP_LEVELS);
        assert_eq!(image.mips.len(), 3);
        assert_eq!(image.mips[1].len(), 2 * 4);
        assert_eq!(image.mips[2], vec![1, 2, 3, 4]);

        let single = TexturePixels::new(1, 1, vec![1, 2, 3, 4], MAX_MIP_LEVELS);
        assert_eq!(single.mips, [vec![1, 2, 3, 4]]);
    }

    #[test]
    fn crp_and_scn_share_entries_and_omit_ambiguous_or_unresolved_textures() {
        let catalog = catalog();
        for key in [MeshKey::Crp(7), MeshKey::Scn(1213419078)] {
            assert_eq!(catalog.for_mesh(key).collect::<Vec<_>>(), [0, 1]);
        }
        assert!(catalog.index("same").is_err());
        assert!(catalog.index("miss").is_err());
    }

    #[test]
    fn texture_replacements_share_history_with_object_edits() {
        let mut document = document(Path::new(""));
        let first = encode_png(3, 3, [255, 0, 50, 120]);
        let second = encode_png(2, 2, [90, 240, 70, 255]);
        let original_first = encode_png(2, 2, [0, 0, 0, 255]);
        for invalid in [
            vec![0],
            vec![0; MAX_PNG_BYTES + 1],
            encode_png(1, 1, [0; 4]),
            encode_png(4, 3, [0; 4]),
        ] {
            assert!(document.replace_texture("base", &invalid).is_err());
        }
        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());
        assert_eq!(
            document.texture_preview("base").unwrap().rgba,
            [0, 0, 0, 255].repeat(4)
        );
        assert!(document.replace_texture("base", &first).unwrap().changed);
        assert!(!document.replace_texture("base", &first).unwrap().changed);
        assert_eq!(document.revision(), 1);
        let image = &document.replacements()[&0];
        assert!(image.has_alpha);
        let preview = document.texture_preview("base").unwrap();
        assert_eq!((preview.state.width, preview.state.height), (3, 3));
        assert_eq!(preview.rgba, [255, 0, 50, 120].repeat(9));
        assert_eq!(image.mips[1], [255, 0, 50, 120]);
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        assert!(document.replace_texture("othr", &second).unwrap().changed);
        assert!(
            document
                .replace_texture("base", &original_first)
                .unwrap()
                .changed
        );
        assert!(!document.object_textures(0).unwrap()[0].replaced);
        assert_eq!(document.object_textures(0).unwrap()[0].width, 2);
        assert_eq!(
            document.texture_preview("base").unwrap().rgba,
            [0, 0, 0, 255].repeat(4)
        );
        document.undo();
        assert!(document.object_textures(0).unwrap()[0].replaced);
        assert_eq!(document.object_textures(0).unwrap()[0].width, 3);
        assert_eq!(
            document.texture_preview("base").unwrap().rgba,
            [255, 0, 50, 120].repeat(9)
        );
        document.undo();
        assert!(!document.object_textures(0).unwrap()[1].replaced);
        document.undo();
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [1.0, 2.0, 3.0]
        );
        document.redo();
        document.redo();
        assert!(document.object_textures(0).unwrap()[1].replaced);
        assert_eq!(
            document.texture_preview("othr").unwrap().rgba,
            [90, 240, 70, 255].repeat(4)
        );
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [4.0, 5.0, 6.0]
        );
    }
}
