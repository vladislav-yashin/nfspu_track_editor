//! Verified stock dynamic prefabs; no donor resources are embedded in the editor.
use crate::{crp_export::NewPart, objects::Transform, textures::TexturePixels};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use nfs_assets::{mesh::article_parts, texture::TextureImage, track::ArticleMeshes};
use nfs_formats::{
    crp::{Base, Crp, tags},
    fsh::Fsh,
    refpack::maybe_decompress,
};
use std::{fs, path::Path};

pub(crate) const CONE: u32 = u32::from_le_bytes(*b"CONE");
const DONOR_TEXTURE: [u8; 4] = *b"cone";
pub(crate) const NAME: &str = "Traffic cone";

pub(crate) struct Prefab {
    parts: Vec<NewPart>,
    base: usize,
    transform: usize,
    primitives: Vec<usize>,
    pub(crate) material: NewPart,
    preview: ArticleMeshes,
    pub(crate) pixels: TexturePixels,
}

impl Prefab {
    pub(crate) fn load(root: &Path) -> Result<Self> {
        let track = root.join("GameData/Track");
        let defs = fs::read(track.join("animdefs.txt"))
            .context("Stock animation definitions unavailable")?;
        let is_registered = String::from_utf8_lossy(&defs).split('}').any(|section| {
            let words: String = section.split_whitespace().collect();
            words.contains("tag=CONE;") && words.contains("collideType=kSmackable;")
        });
        ensure!(
            is_registered,
            "CONE is not registered as a native knockable prop in this installation"
        );
        let geometry =
            fs::read(track.join("skidpad.crp")).context("Stock Skidpad geometry unavailable")?;
        let pixels =
            fs::read(track.join("skidpad.fsh")).context("Stock Skidpad textures unavailable")?;
        Self::decode(&geometry, &pixels)
    }

    pub(crate) fn decode(geometry: &[u8], pixels: &[u8]) -> Result<Self> {
        let source = maybe_decompress(geometry)?;
        let crp = Crp::parse(&source)?;
        let articles = crp.articles(&source)?;
        let article = articles
            .iter()
            .find(|article| {
                article.level(tags::BASE).is_some_and(|entry| {
                    crp.entry_data(&source, entry)
                        .ok()
                        .and_then(|bytes| Base::parse(bytes, entry.data_offset()).ok())
                        .is_some_and(|base| base.is_library() && base.tag_u32() == CONE)
                })
            })
            .context("No verified stock cone article found")?;
        let index = |test: fn(&nfs_formats::crp::CrpEntry) -> bool| {
            article
                .parts
                .iter()
                .position(test)
                .context("Stock cone article is missing a required native part")
        };
        let base = index(|entry| entry.is_level(tags::BASE))?;
        let transform = index(|entry| entry.is_part(tags::TR))?;
        let primitives: Vec<_> = article
            .parts
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.is_part(tags::PR))
            .map(|(index, _)| index)
            .collect();
        ensure!(
            primitives.len() == 1,
            "Unsupported stock cone primitive layout"
        );
        let mut parts = article
            .parts
            .iter()
            .map(|entry| NewPart::copy(&crp, &source, entry))
            .collect::<Result<Vec<_>>>()?;
        let native = crp.article_geometry(&source, article)?;
        let matrix =
            Mat4::from_cols_array(&native.transform.context("Cone has no native transform")?);
        let scale = matrix.x_axis.x;
        ensure!(
            scale.is_finite() && scale > 0.0 && matrix == Mat4::from_scale(Vec3::splat(scale)),
            "Unsupported stock cone scale or orientation"
        );
        let pr = parts[primitives[0]].payload_mut();
        let material_slot = u16::from_le_bytes(pr[4..6].try_into()?);
        let material_entry = crp
            .material_entries
            .iter()
            .filter(|entry| entry.is_part(tags::MT))
            .nth(usize::from(material_slot))
            .context("Missing stock cone material")?;
        let mut material = NewPart::copy(&crp, &source, material_entry)?;
        let data = material.payload_mut();
        ensure!(
            data.get(40..44) == Some(b"cone"),
            "Unexpected stock cone texture"
        );

        for (index, entry) in article.parts.iter().enumerate() {
            let bytes = parts[index].payload_mut();
            if index == base {
                // Match a native world instance (stock SIGN), not a SCN library object.
                bytes[0..4].copy_from_slice(&0x601u32.to_le_bytes());
                scale_fields(bytes, [20, 24, 28, 32, 36, 40, 44, 48, 52, 60], scale)?;
            } else if entry.is_part(tags::PR) {
                scale_fields(bytes, [8, 12, 16, 20], scale)?;
            } else if entry.is_part(tags::VT) {
                ensure!(
                    bytes.len() % 16 == 0,
                    "Unsupported stock cone vertex records"
                );
                for vertex in bytes.chunks_exact_mut(16) {
                    scale_fields(vertex, [0, 4, 8], scale)?;
                }
            }
        }
        let mut rendered = native;
        for p in &mut rendered.primitives {
            p.material = 0;
        }
        let mut rejected = 0;
        let mut lods: Vec<_> = rendered.primitives.iter().map(|p| p.lod).collect();
        lods.sort_unstable();
        lods.dedup();
        let mut preview = ArticleMeshes {
            name: NAME.to_owned(),
            lods: lods
                .into_iter()
                .map(|lod| (lod, article_parts(&rendered, lod, &mut rejected)))
                .collect(),
            transform: Mat4::IDENTITY,
            tag: CONE,
            animation: None,
            index: 0,
            collides: false,
        };
        for (_, parts) in &mut preview.lods {
            for part in parts {
                for vertex in &mut part.mesh.vertices {
                    for coordinate in &mut vertex.position {
                        *coordinate *= scale;
                    }
                }
            }
        }
        ensure!(
            rejected == 0 && !preview.meshes().is_empty(),
            "Stock cone preview cannot be decoded"
        );
        let pixels = maybe_decompress(pixels)?;
        let fsh = Fsh::parse(&pixels)?;
        let entry = fsh
            .entries
            .iter()
            .position(|entry| entry.name == "cone")
            .context("Stock cone image is missing")?;
        let levels = fsh.entries[entry].blocks[0].mip_levels().max(1);
        let images = fsh.decode_levels(&pixels, entry, levels)?;
        let first = &images[0];
        let pixels = TexturePixels {
            width: first.width,
            height: first.height,
            has_alpha: first.rgba.chunks_exact(4).any(|pixel| pixel[3] < 255),
            mips: images.into_iter().map(|image| image.rgba).collect(),
        };
        Ok(Self {
            parts,
            base,
            transform,
            primitives,
            material,
            preview,
            pixels,
        })
    }

    pub(crate) fn placed(&self, transform: Transform, material: u16) -> Vec<NewPart> {
        let mut parts = self.parts.clone();
        let matrix =
            Mat4::from_mat3_translation(transform.rotation(), Vec3::from_array(transform.position));
        for (word, value) in parts[self.transform]
            .payload_mut()
            .chunks_exact_mut(4)
            .zip(matrix.to_cols_array())
        {
            word.copy_from_slice(&value.to_le_bytes());
        }
        for &index in &self.primitives {
            parts[index].payload_mut()[4..6].copy_from_slice(&material.to_le_bytes());
        }
        debug_assert_eq!(&parts[self.base].payload_mut()[68..72], b"CONE");
        parts
    }

    pub(crate) fn preview(&self, slot: u16) -> ArticleMeshes {
        let mut preview = self.preview.clone();
        for (_, parts) in &mut preview.lods {
            for part in parts {
                part.material = slot;
            }
        }
        preview
    }

    pub(crate) fn image(&self) -> TextureImage {
        TextureImage {
            name: String::from_utf8_lossy(&DONOR_TEXTURE).into_owned(),
            width: self.pixels.width,
            height: self.pixels.height,
            mips: self.pixels.mips.clone(),
            has_alpha: self.pixels.has_alpha,
            code: nfs_formats::fsh::block_code::ARGB8888,
            page: 0,
            x: 0,
            y: 0,
            place: [0; 2],
            text: None,
        }
    }

    /// Reuse an identical cone image (including one in an earlier export),
    /// otherwise reserve a free key without altering any existing entry.
    pub(crate) fn texture_choice(
        &self,
        archive: &[u8],
        reserved: &std::collections::BTreeSet<[u8; 4]>,
    ) -> Result<([u8; 4], bool)> {
        let bytes = maybe_decompress(archive)?;
        let fsh = Fsh::parse(&bytes)?;
        let candidate = |key: [u8; 4]| -> Result<Option<bool>> {
            if reserved.contains(&key) {
                return Ok(None);
            }
            let mut hits = fsh
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.name.as_bytes() == key);
            let Some((index, _)) = hits.next() else {
                return Ok(Some(true));
            };
            if hits.next().is_some() {
                return Ok(None);
            }
            let matches = fsh
                .decode_levels(&bytes, index, self.pixels.mips.len() as u32)
                .is_ok_and(|images| {
                    images.first().is_some_and(|image| {
                        (image.width, image.height) == (self.pixels.width, self.pixels.height)
                    }) && images
                        .iter()
                        .map(|image| &image.rgba)
                        .eq(self.pixels.mips.iter())
                });
            Ok(matches.then_some(false))
        };
        if let Some(append) = candidate(DONOR_TEXTURE)? {
            return Ok((DONOR_TEXTURE, append));
        }
        for b in b'0'..=b'9' {
            for c in b'0'..=b'9' {
                let key = [b'n', b'C', b, c];
                if let Some(append) = candidate(key)? {
                    return Ok((key, append));
                }
            }
        }
        anyhow::bail!("No free native cone texture keys remain")
    }
}

fn scale_fields(
    bytes: &mut [u8],
    offsets: impl IntoIterator<Item = usize>,
    scale: f32,
) -> Result<()> {
    for offset in offsets {
        let word = bytes
            .get_mut(offset..offset + 4)
            .context("Truncated cone spatial fields")?;
        let value = f32::from_le_bytes((&*word).try_into()?);
        ensure!(value.is_finite(), "Invalid cone local coordinates");
        word.copy_from_slice(&(value * scale).to_le_bytes());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the locally installed stock game; set TRACK_EDITOR_TEST_GAME_ROOT"]
    fn stock_cone_native_geometry_and_texture_round_trip() {
        let root =
            std::path::PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_GAME_ROOT").unwrap());
        let prefab = Prefab::load(&root).unwrap();
        let crp_path = std::env::var_os("TRACK_EDITOR_TEST_BASE_CRP")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| root.join("GameData/Track/alps.crp"));
        let original = fs::read(&crp_path).unwrap();
        let baseline = maybe_decompress(&original).unwrap();
        let before = Crp::parse(&baseline).unwrap();
        let placement = Transform {
            position: [10.0, 20.0, 30.0],
            rotation_degrees: [0.0, 32.0, 0.0],
        };
        let bytes = crate::crp_export::append_knockables(
            &original,
            &prefab,
            DONOR_TEXTURE,
            [placement].into_iter(),
        )
        .unwrap();
        let after = Crp::parse(&bytes).unwrap();
        let articles = after.articles(&bytes).unwrap();
        assert_eq!(
            articles.len(),
            before.articles(&baseline).unwrap().len() + 1
        );
        assert!(
            after.level[..articles.len()]
                .iter()
                .all(|e| e.is_level(tags::ARTI))
        );
        let geo = after
            .article_geometry(&bytes, articles.last().unwrap())
            .unwrap();
        let base = geo.base.unwrap();
        assert_eq!(base.tag_u32(), CONE);
        assert_eq!(base.flags, 0x601);
        assert!(!geo.name.starts_with("Circuit model "));
        assert_eq!(geo.transform.unwrap()[12..16], [10.0, 20.0, 30.0, 1.0]);
        let mt = &after.materials(&bytes).unwrap()[usize::from(geo.primitives[0].material)];
        assert_eq!(mt.texture, DONOR_TEXTURE);
        let natural = |crp: &Crp, source: &[u8]| {
            crp.level
                .iter()
                .filter(|e| !e.is_level(tags::ARTI))
                .map(|e| (e.tag_str(), crp.entry_data(source, e).unwrap().to_vec()))
                .collect::<Vec<_>>()
        };
        assert_eq!(natural(&before, &baseline), natural(&after, &bytes));
        let donor_fsh = fs::read(root.join("GameData/Track/skidpad.fsh")).unwrap();
        let reserved = std::collections::BTreeSet::new();
        assert_eq!(
            prefab.texture_choice(&donor_fsh, &reserved).unwrap(),
            (DONOR_TEXTURE, false)
        );
        let occupied = std::collections::BTreeSet::from([DONOR_TEXTURE]);
        let (key, append) = prefab.texture_choice(&donor_fsh, &occupied).unwrap();
        assert!(append);
        let fsh = crate::fsh_export::append_entries(&donor_fsh, [(&key, &prefab.pixels)]).unwrap();
        assert_eq!(
            prefab.texture_choice(&fsh, &occupied).unwrap(),
            (key, false)
        );
        if let Some(path) = std::env::var_os("TRACK_EDITOR_TEST_CONE_OUT") {
            let path = std::path::PathBuf::from(path);
            assert_ne!(path, crp_path);
            fs::write(path, bytes).unwrap();
        }
    }
}
