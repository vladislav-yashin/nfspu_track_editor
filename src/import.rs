use crate::{
    collision_edges::CollisionEdges, objects::MeshKey, textures::TextureCatalog,
    track_loader::InstalledPackage,
};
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
    pub camera_scene: Option<PathBuf>,
    pub object_scene: Option<PathBuf>,
    pub geometry: PathBuf,
    pub fsh: PathBuf,
    pub edg: Option<PathBuf>,
    pub package: Option<InstalledPackage>,
}

impl TrackFiles {
    fn from_package(package: InstalledPackage) -> Option<Self> {
        let resource = |suffix| {
            package
                .resource(&package_track_path(&package.manifest.id, suffix))
                .map(Path::to_owned)
        };
        Some(Self {
            id: package.manifest.id.clone(),
            camera_scene: resource("_cameras.scn"),
            object_scene: resource("_fstart.scn"),
            geometry: resource(".crp")?,
            fsh: resource(".fsh")?,
            edg: resource(".edg"),
            package: Some(package),
        })
    }

    pub fn marker(&self) -> PathBuf {
        self.package.as_ref().map_or_else(
            || crate::circuit::marker(&self.id),
            |package| package.directory.join(format!("{}.circuit.json", self.id)),
        )
    }

    pub fn source_path<'a>(&'a self, native: &'a Path) -> Option<&'a Path> {
        match &self.package {
            Some(package) => package.resource(native),
            None => Some(native),
        }
    }

    pub fn load_assets(&self, root: &Path) -> Result<TrackAssets> {
        if let Some(package) = &self.package {
            package.load_assets(root)
        } else {
            TrackAssets::load(
                &GamePaths {
                    root: root.to_owned(),
                },
                &self.id,
            )
            .with_context(|| format!("Cannot load the {} resource bundle", self.id))
        }
    }
}

pub fn package_track_path(id: &str, suffix: &str) -> PathBuf {
    Path::new("GameData/Track").join(format!("{id}{suffix}"))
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
        match fs::read_dir(&track_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if let Ok(name) = entry.file_name().into_string()
                        && entry.path().is_file()
                    {
                        files.insert(name.to_ascii_lowercase(), relative_dir.join(name));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Cannot list tracks in {}", track_dir.display()));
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
                    camera_scene: Some(camera_scene.clone()),
                    object_scene: files.get(&format!("{id}_fstart.scn")).cloned(),
                    geometry: files.get(&format!("{id}.crp"))?.clone(),
                    fsh: files.get(&format!("{id}.fsh"))?.clone(),
                    edg: files.get(&format!("{id}.edg")).cloned(),
                    package: None,
                })
            })
            .collect();
        let mut ids: BTreeSet<_> = files
            .keys()
            .filter_map(|name| name.strip_suffix(".crp").map(str::to_owned))
            .collect();
        tracks.extend(
            InstalledPackage::discover(&root)
                .into_iter()
                .filter(|package| ids.insert(package.manifest.id.to_ascii_lowercase()))
                .filter_map(TrackFiles::from_package),
        );
        ensure!(
            !tracks.is_empty(),
            "No editable tracks found in {} or {}",
            track_dir.display(),
            root.join(crate::enhanced_export::PACKAGE_ROOT).display()
        );
        tracks.sort_by_cached_key(|track| track.id.to_ascii_lowercase());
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
        let geometry_name = files.geometry.display();
        let (camera_bytes, scene) = if let Some(relative) = &files.camera_scene {
            let path = root.join(relative);
            let bytes =
                fs::read(&path).with_context(|| format!("Cannot read {}", path.display()))?;
            let scene = Scene::parse(
                std::str::from_utf8(&bytes)
                    .with_context(|| format!("{} is not UTF-8", path.display()))?,
            )
            .with_context(|| format!("Invalid camera scene {}", path.display()))?;
            ensure!(
                files.package.is_some()
                    || scene
                        .of_kind(&nfs_formats::scn::ElementKind::Camera)
                        .next()
                        .is_some(),
                "{} contains no camera records",
                path.display()
            );
            (bytes, scene)
        } else {
            (Vec::new(), Scene::parse("")?)
        };
        let track = files.load_assets(root)?;
        let mut geometry = track
            .build_geometry()
            .with_context(|| format!("Cannot decode geometry from {geometry_name}"))?;
        ensure!(
            !geometry.world.is_empty(),
            "{geometry_name} contains no world geometry"
        );
        if root.join(files.marker()).is_file() {
            geometry.world.retain(|article| {
                !crate::circuit::is_generated_road(&article.name, article.tag)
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
            root: root.to_owned(),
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
            coastal
                .camera_scene
                .as_deref()
                .unwrap()
                .file_name()
                .unwrap(),
            "Coastal_Cameras.SCN"
        );
        assert_eq!(coastal.geometry.file_name().unwrap(), "Coastal.CRP");
        assert_eq!(
            coastal.object_scene.as_ref().unwrap().file_name().unwrap(),
            "Coastal_FStart.SCN"
        );
    }
}
