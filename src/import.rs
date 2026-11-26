use crate::{collision_edges::CollisionEdges, objects::MeshKey, textures::TextureCatalog};
use anyhow::{Context, Result, ensure};
use nfs_assets::{
    GamePaths,
    texture::TextureImage,
    track::{ArticleMeshes, TrackAssets, TrackGeometry, render_states},
};
use nfs_formats::{crp::Material, scn::Scene};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct TrackFiles {
    pub id: String,
    pub camera_scene: PathBuf,
    pub object_scene: Option<PathBuf>,
    pub geometry: PathBuf,
    pub fsh: PathBuf,
    pub edg: Option<PathBuf>,
}

pub struct Installation {
    pub root: PathBuf,
    pub tracks: Vec<TrackFiles>,
}

impl Installation {
    pub fn discover(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("Cannot open game installation {}", root.display()))?;
        let track_dir = GamePaths { root: root.clone() }.track_dir();
        let relative_dir = track_dir.strip_prefix(&root)?;
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(&track_dir)
            .with_context(|| format!("Cannot list tracks in {}", track_dir.display()))?
        {
            let entry = entry?;
            if let Ok(name) = entry.file_name().into_string()
                && entry.path().is_file()
            {
                files.insert(name.to_ascii_lowercase(), relative_dir.join(name));
            }
        }
        let mut tracks: Vec<_> = files
            .iter()
            .filter_map(|(name, camera_scene)| {
                let id = name.strip_suffix("_cameras.scn")?;
                if id.is_empty()
                    || !["fsh", "env", "map"]
                        .iter()
                        .all(|suffix| files.contains_key(&format!("{id}.{suffix}")))
                {
                    return None;
                }
                Some(TrackFiles {
                    id: id.to_owned(),
                    camera_scene: camera_scene.clone(),
                    object_scene: files.get(&format!("{id}_fstart.scn")).cloned(),
                    geometry: files.get(&format!("{id}.crp"))?.clone(),
                    fsh: files.get(&format!("{id}.fsh"))?.clone(),
                    edg: files.get(&format!("{id}.edg")).cloned(),
                })
            })
            .collect();
        ensure!(
            !tracks.is_empty(),
            "No editable tracks found in {}",
            track_dir.display()
        );
        tracks.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Self { root, tracks })
    }

    pub fn load(&self, id: &str) -> Result<Track> {
        let files = self
            .tracks
            .iter()
            .find(|track| track.id.eq_ignore_ascii_case(id))
            .with_context(|| format!("Track {id:?} is not available in {}", self.root.display()))?;
        Track::load(&self.root, files)
    }
}

pub struct Track {
    pub root: PathBuf,
    pub files: TrackFiles,
    pub camera_bytes: Vec<u8>,
    pub scene: Scene,
    pub geometry: TrackGeometry,
    pub materials: Vec<SurfaceMaterial>,
    pub textures: Vec<TextureImage>,
    pub texture_catalog: TextureCatalog,
    pub object_scene: Option<Vec<u8>>,
    pub track_geometry: Vec<u8>,
    pub edges: Option<CollisionEdges>,
    pub objects: Vec<crate::objects::Object>,
    pub assets: Vec<crate::objects::LibraryAsset>,
    pub imported_tags: BTreeSet<u32>,
    pub recovered: bool,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SurfaceTexture {
    pub image: usize,
    pub address: [u32; 2],
    pub blend: bool,
}

#[derive(Clone)]
pub enum SurfaceMaterial {
    Untextured,
    Textured(SurfaceTexture),
    MissingTexture(String),
}

impl SurfaceMaterial {
    fn resolve(material: &Material, blend: bool, images: &HashMap<&str, usize>) -> Self {
        let name = material.texture_name();
        if let Some(&image) = images.get(name.as_str()) {
            Self::Textured(SurfaceTexture {
                image,
                address: material.address,
                blend,
            })
        } else if material.texture.iter().all(u8::is_ascii_graphic) {
            Self::MissingTexture(name)
        } else {
            Self::Untextured
        }
    }
}

pub fn drawable_articles(track: &TrackGeometry) -> impl Iterator<Item = (MeshKey, &ArticleMeshes)> {
    track
        .world
        .iter()
        .map(|article| (MeshKey::Crp(article.index), article))
        .chain(
            track
                .library
                .iter()
                .filter(|article| {
                    article
                        .meshes()
                        .iter()
                        .any(|mesh| !mesh.mesh.indices.is_empty())
                })
                .map(|article| (MeshKey::Scn(article.tag), article)),
        )
}

impl Track {
    fn load(root: &Path, files: &TrackFiles) -> Result<Self> {
        let track_dir = root
            .join(&files.geometry)
            .parent()
            .map(Path::to_owned)
            .context("Invalid track resource path")?;
        let recovered = crate::file_transaction::recover(root, &track_dir)?;
        let paths = GamePaths {
            root: root.to_owned(),
        };
        let camera_path = root.join(&files.camera_scene);
        let camera_name = files.camera_scene.display();
        let geometry_name = files.geometry.display();
        let camera_bytes = fs::read(&camera_path)
            .with_context(|| format!("Cannot read {}", camera_path.display()))?;
        let scene = Scene::parse(
            std::str::from_utf8(&camera_bytes)
                .with_context(|| format!("{camera_name} is not UTF-8"))?,
        )
        .with_context(|| format!("Invalid camera scene {camera_name}"))?;
        ensure!(
            scene
                .of_kind(&nfs_formats::scn::ElementKind::Camera)
                .next()
                .is_some(),
            "{camera_name} contains no camera records"
        );
        let track = TrackAssets::load(&paths, &files.id)
            .with_context(|| format!("Cannot load the {} resource bundle", files.id))?;
        let mut geometry = track
            .build_geometry()
            .with_context(|| format!("Cannot decode geometry from {geometry_name}"))?;
        ensure!(
            !geometry.world.is_empty(),
            "{geometry_name} contains no world geometry"
        );
        if root.join(crate::circuit::marker(&files.id)).is_file() {
            let road_tag = u32::from_le_bytes(crate::circuit::ROAD_TAG);
            geometry.world.retain(|article| {
                article.tag != road_tag
                    || article
                        .meshes()
                        .iter()
                        .any(|mesh| mesh.flags & crate::circuit::ROAD_DRAW_FLAGS != 0)
            });
        }
        let images: HashMap<_, _> = track
            .textures
            .iter()
            .enumerate()
            .map(|(index, image)| (image.name.as_str(), index))
            .collect();
        let methods = track
            .crp
            .render_methods(&track.crp_data)
            .unwrap_or_default();
        let materials: Vec<_> = track
            .materials()
            .with_context(|| format!("Cannot decode materials from {geometry_name}"))?
            .iter()
            .map(|material| {
                let blend = render_states(&methods, material)
                    .map_or(material.render_method != "Opaque", |states| states[1] == 2);
                SurfaceMaterial::resolve(material, blend, &images)
            })
            .collect();
        let fsh = fs::read(root.join(&files.fsh))
            .with_context(|| format!("Cannot read {}", files.fsh.display()))?;
        let texture_catalog = TextureCatalog::new(fsh, &geometry, &materials, &track.textures)?;
        let object_scene = files
            .object_scene
            .as_ref()
            .map(|path| {
                fs::read(root.join(path)).with_context(|| format!("Cannot read {}", path.display()))
            })
            .transpose()?;
        let track_geometry = fs::read(root.join(&files.geometry))
            .with_context(|| format!("Cannot read {geometry_name}"))?;
        let edges = CollisionEdges::load(root, files.edg.as_deref())?;
        let mut objects = Vec::new();
        if let Some((path, source)) = files.object_scene.as_ref().zip(object_scene.as_ref()) {
            crate::objects::read_scn(source, &mut objects)
                .with_context(|| format!("Cannot import {}", path.display()))?;
        }
        crate::objects::read_crp(&track.crp, &track.crp_data, &geometry, &mut objects)
            .context("Cannot import CRP articles")?;
        let assets = crate::objects::read_assets(&geometry);
        let imported_tags = crate::crp_export::imported_asset_tags(&track.crp, &track.crp_data)?;
        Ok(Self {
            root: paths.root,
            files: files.clone(),
            camera_bytes,
            scene,
            geometry,
            materials,
            textures: track.textures,
            texture_catalog,
            object_scene,
            track_geometry,
            edges,
            objects,
            assets,
            imported_tags,
            recovered,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_complete_tracks_and_preserves_resource_case() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("GameData/Track");
        fs::create_dir_all(&dir).unwrap();
        assert!(Installation::discover(root.path()).is_err());
        for id in ["Coastal", "Castle", "Incomplete"] {
            for suffix in [".CRP", ".fsh", ".ENV", ".map", "_Cameras.SCN"] {
                if (id, suffix) != ("Incomplete", ".ENV") {
                    fs::write(dir.join(format!("{id}{suffix}")), []).unwrap();
                }
            }
        }
        fs::write(dir.join("Coastal_FStart.SCN"), []).unwrap();
        let mut edg = 123u32.to_le_bytes().to_vec();
        edg.extend([0; 56]);
        fs::write(dir.join("Coastal.EdG"), &edg).unwrap();
        let installation = Installation::discover(root.path()).unwrap();
        let ids: Vec<_> = installation
            .tracks
            .iter()
            .map(|track| track.id.as_str())
            .collect();
        assert_eq!(ids, ["castle", "coastal"]);
        assert!(installation.tracks[0].object_scene.is_none());
        assert!(
            CollisionEdges::load(root.path(), installation.tracks[0].edg.as_deref())
                .unwrap()
                .is_none()
        );
        let coastal = &installation.tracks[1];
        assert_eq!(
            coastal.edg.as_ref().unwrap().file_name().unwrap(),
            "Coastal.EdG"
        );
        let edges = CollisionEdges::load(root.path(), coastal.edg.as_deref())
            .unwrap()
            .unwrap();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges.get(0), edges.get(1));
        assert_eq!(edges.serialize().unwrap(), edg);
        assert_eq!(
            coastal.camera_scene.file_name().unwrap(),
            "Coastal_Cameras.SCN"
        );
        assert_eq!(coastal.geometry.file_name().unwrap(), "Coastal.CRP");
        assert_eq!(
            coastal.object_scene.as_ref().unwrap().file_name().unwrap(),
            "Coastal_FStart.SCN"
        );
    }
}
