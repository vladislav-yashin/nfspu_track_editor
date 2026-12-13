use crate::{
    collision_edges::CollisionEdges, object_import::AlphaMode, objects::MeshKey,
    textures::TextureCatalog, track_loader::InstalledPackage,
};
use anyhow::{Context, Result, ensure};
use nfs_assets::{
    GamePaths,
    texture::TextureImage,
    track::{ArticleMeshes, TrackAssets, TrackGeometry, render_states},
};
use nfs_formats::{
    career::parse_track_table,
    crp::{Material, RenderMethod, layer_class},
    scn::Scene,
};
use serde::Serialize;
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

/// Where an editable track comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackOrigin {
    Stock,
    TrackLoader,
}

/// One sorted track in an installation's catalogue snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CatalogueEntry {
    pub id: String,
    pub name: String,
    pub origin: TrackOrigin,
}

/// An opaque identity for one catalogue snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct CatalogueToken(String);

impl CatalogueToken {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for CatalogueToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The selected installation's editable tracks captured for one request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackCatalogue {
    pub token: CatalogueToken,
    pub entries: Vec<CatalogueEntry>,
}

impl TrackCatalogue {
    fn build(root: &Path, tracks: &[TrackFiles]) -> Self {
        let declared = stock_display_names(root);
        let entries = tracks
            .iter()
            .map(|files| {
                let (origin, name) = match &files.package {
                    Some(package) => (TrackOrigin::TrackLoader, package.manifest.metadata().name),
                    None => (
                        TrackOrigin::Stock,
                        declared
                            .get(&files.id.to_ascii_lowercase())
                            .cloned()
                            .unwrap_or_else(|| {
                                crate::circuit_registration::display_name(&files.id)
                            }),
                    ),
                };
                CatalogueEntry {
                    id: files.id.clone(),
                    name,
                    origin,
                }
            })
            .collect::<Vec<_>>();
        Self {
            token: catalogue_token(root, tracks, &entries),
            entries,
        }
    }
}

/// Controls whether loading a track may restore an interrupted save.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoadPolicy {
    recover: bool,
}

impl LoadPolicy {
    /// Builds a policy. `recover` selects desktop save restoration; `false`
    /// selects the read-only mode that reports a pending journal and writes nothing.
    #[must_use]
    pub const fn new(recover: bool) -> Self {
        Self { recover }
    }
}

pub struct Installation {
    pub root: PathBuf,
    pub tracks: Vec<TrackFiles>,
    catalogue: TrackCatalogue,
}

impl Installation {
    pub fn discover(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("Cannot open game installation {}", root.display()))?;
        let track_dir = GamePaths { root: root.clone() }.track_dir();
        let relative_dir = track_dir.strip_prefix(&root)?;
        let mut names = Vec::new();
        match fs::read_dir(&track_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if !entry.metadata()?.is_file() {
                        continue;
                    }
                    if let Ok(name) = entry.file_name().into_string() {
                        names.push(name);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Cannot list tracks in {}", track_dir.display()));
            }
        }
        let files = track_file_map(relative_dir, names);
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
        let catalogue = TrackCatalogue::build(&root, &tracks);
        let installation = Self {
            root,
            tracks,
            catalogue,
        };
        debug_assert!(!installation.catalogue().token.as_str().is_empty());
        debug_assert!(
            installation
                .catalogue()
                .entries
                .iter()
                .zip(&installation.tracks)
                .all(|(entry, track)| {
                    !entry.id.is_empty()
                        && !entry.name.is_empty()
                        && (entry.origin == TrackOrigin::TrackLoader) == track.package.is_some()
                })
        );
        Ok(installation)
    }

    pub fn load(&self, id: &str) -> Result<Track> {
        self.load_with(id, LoadPolicy::new(true))
    }

    /// Loads a track under the requested recovery policy.
    pub fn load_with(&self, id: &str, policy: LoadPolicy) -> Result<Track> {
        let files = self
            .track(id)
            .with_context(|| format!("Track {id:?} is not available in {}", self.root.display()))?;
        Track::load(&self.root, files, policy)
    }

    /// Finds an editable track without regard to ASCII case.
    #[must_use]
    pub fn track(&self, id: &str) -> Option<&TrackFiles> {
        self.tracks
            .iter()
            .find(|track| track.id.eq_ignore_ascii_case(id))
    }

    /// Sorted IDs, declared names and origins captured during discovery.
    #[must_use]
    pub fn catalogue(&self) -> &TrackCatalogue {
        &self.catalogue
    }
}

/// Folds files by ASCII-lowercased name. Names are ordered by that key and then
/// by exact spelling so case-colliding entries on a case-sensitive directory
/// resolve independently of the enumeration order.
fn track_file_map(
    relative_dir: &Path,
    names: impl IntoIterator<Item = String>,
) -> BTreeMap<String, PathBuf> {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_by(|left, right| {
        left.to_ascii_lowercase()
            .cmp(&right.to_ascii_lowercase())
            .then_with(|| left.cmp(right))
    });
    let mut files = BTreeMap::new();
    for name in names {
        files
            .entry(name.to_ascii_lowercase())
            .or_insert_with(|| relative_dir.join(name));
    }
    files
}

fn stock_display_names(root: &Path) -> HashMap<String, String> {
    let Ok(bytes) = fs::read(root.join(crate::circuit_registration::CATALOGUE)) else {
        return HashMap::new();
    };
    let Ok(records) = parse_track_table(&bytes) else {
        return HashMap::new();
    };
    records
        .into_iter()
        .filter_map(|record| {
            let name = record.display_name.trim();
            (!name.is_empty()).then(|| (record.file.to_ascii_lowercase(), name.to_owned()))
        })
        .collect()
}

fn catalogue_token(
    root: &Path,
    tracks: &[TrackFiles],
    entries: &[CatalogueEntry],
) -> CatalogueToken {
    fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    fn hash_path(hash: &mut u64, path: Option<&Path>) {
        if let Some(path) = path {
            hash_bytes(hash, path.to_string_lossy().as_bytes());
        }
        hash_bytes(hash, &[0]);
    }

    let mut hash = 0xcbf2_9ce4_8422_2325;
    hash_bytes(&mut hash, root.to_string_lossy().as_bytes());
    hash_bytes(&mut hash, &[0]);
    for (track, entry) in tracks.iter().zip(entries) {
        hash_bytes(&mut hash, entry.id.as_bytes());
        hash_bytes(&mut hash, &[0]);
        hash_bytes(&mut hash, entry.name.as_bytes());
        hash_bytes(&mut hash, &[0]);
        hash_bytes(
            &mut hash,
            match entry.origin {
                TrackOrigin::Stock => b"stock",
                TrackOrigin::TrackLoader => b"track_loader",
            },
        );
        hash_bytes(&mut hash, &[0]);
        hash_path(&mut hash, track.camera_scene.as_deref());
        hash_path(&mut hash, track.object_scene.as_deref());
        hash_path(&mut hash, Some(&track.geometry));
        hash_path(&mut hash, Some(&track.fsh));
        hash_path(&mut hash, track.edg.as_deref());
        if let Some(package) = &track.package {
            hash_path(&mut hash, Some(&package.directory));
            for (native, relative) in package.resources() {
                hash_path(&mut hash, Some(native));
                hash_path(&mut hash, Some(relative));
            }
        }
    }
    CatalogueToken(format!("{hash:016x}"))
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
    pub alpha_mode: AlphaMode,
}

#[derive(Clone)]
pub enum SurfaceMaterial {
    Untextured,
    Textured(SurfaceTexture),
    MissingTexture(String),
}

/// A CRP carries render states, not a glTF mode tag. Only use the continuous
/// alpha preview for proven regular passes, never for a name alone. Keep the
/// previous cutout behavior on other blended, biased or ambiguous surfaces.
pub(crate) fn crp_alpha_mode(methods: &[RenderMethod], material: &Material) -> AlphaMode {
    const TEXTURE_LAYER: u32 = 4;
    let states = render_states(methods, material);
    if !states.map_or(material.render_method != "Opaque", |s| s[1] == 2) {
        return AlphaMode::Opaque;
    }
    if material.class == 4
        && matches!(material.render_method.as_str(), "FullAmbient" | "Normal")
        && states == Some([1, 2, 0, 1, 0, -1])
        && let Some(method) = methods.iter().find(|m| m.name == material.render_method)
        && method.passes.len() == 1
    {
        let count = |class| {
            method
                .built_ops(0, material.op_mask)
                .filter(|op| op.class == class)
                .count()
        };
        if count(layer_class::STATE) == 1 && count(TEXTURE_LAYER) == 1 {
            return AlphaMode::Blend;
        }
    }
    AlphaMode::Mask
}

impl SurfaceMaterial {
    pub(crate) fn resolve(
        material: &Material,
        alpha_mode: AlphaMode,
        images: &HashMap<&str, usize>,
    ) -> Self {
        let name = material.texture_name();
        if let Some(&image) = images.get(name.as_str()) {
            Self::Textured(SurfaceTexture {
                image,
                address: material.address,
                alpha_mode,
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
    fn load(root: &Path, files: &TrackFiles, policy: LoadPolicy) -> Result<Self> {
        let track_dir = root
            .join(&files.geometry)
            .parent()
            .map(Path::to_owned)
            .context("Invalid track resource path")?;
        let recovered = if policy.recover {
            crate::file_transaction::recover(root, &track_dir)?
        } else {
            if let Some(pending) = crate::file_transaction::pending_recovery(&track_dir)? {
                return Err(pending.into());
            }
            false
        };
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
        let (crp, crp_data, textures, mut geometry, materials) = if let Some(package) =
            &files.package
            && !policy.recover
        {
            let assets = package.load_assets_read_only(root)?;
            (
                assets.crp,
                assets.crp_data,
                assets.textures,
                assets.geometry,
                assets.materials,
            )
        } else {
            let track = files.load_assets(root)?;
            let geometry = track
                .build_geometry()
                .with_context(|| format!("Cannot decode geometry from {geometry_name}"))?;
            let materials = track
                .materials()
                .with_context(|| format!("Cannot decode materials from {geometry_name}"))?;
            (
                track.crp,
                track.crp_data,
                track.textures,
                geometry,
                materials,
            )
        };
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
        let images: HashMap<_, _> = textures
            .iter()
            .enumerate()
            .map(|(index, image)| (image.name.as_str(), index))
            .collect();
        let methods = crp.render_methods(&crp_data).unwrap_or_default();
        let materials: Vec<_> = materials
            .iter()
            .map(|material| {
                SurfaceMaterial::resolve(material, crp_alpha_mode(&methods, material), &images)
            })
            .collect();
        let fsh = fs::read(root.join(&files.fsh))
            .with_context(|| format!("Cannot read {}", files.fsh.display()))?;
        let texture_catalog = TextureCatalog::new(fsh, &geometry, &materials, &textures)?;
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
        crate::objects::read_crp(&crp, &crp_data, &geometry, &mut objects)
            .context("Cannot import CRP articles")?;
        let assets = crate::objects::read_assets(&geometry);
        let imported_tags = crate::crp_export::imported_asset_tags(&crp, &crp_data)?;
        Ok(Self {
            root: root.to_owned(),
            files: files.clone(),
            camera_bytes,
            scene,
            geometry,
            materials,
            textures,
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

    fn stock_track(root: &Path, id: &str) {
        let dir = root.join("GameData/Track");
        fs::create_dir_all(&dir).unwrap();
        for suffix in [".CRP", ".fsh", ".ENV", ".map", "_Cameras.SCN"] {
            fs::write(dir.join(format!("{id}{suffix}")), []).unwrap();
        }
    }

    fn package_track(root: &Path, id: &str, name: &str) {
        let dir = root.join("CustomTracks").join(id);
        fs::create_dir_all(&dir).unwrap();
        let resource = |suffix| format!("{id}{suffix}");
        let manifest = serde_json::json!({
            "schema": 1,
            "id": id,
            "name": name,
            "resources": {
                "geometry": resource(".crp"),
                "textures": resource(".fsh"),
                "edges": resource(".edg"),
                "environment": resource(".env"),
                "map": resource(".map"),
                "start_forward": resource("_fstart.scn"),
                "start_backward": resource("_bstart.scn"),
                "racing_line_forward": resource("0.lsp"),
                "racing_line_backward": resource("1.lsp"),
            },
        });
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        for suffix in [
            ".crp",
            ".fsh",
            ".edg",
            ".env",
            ".map",
            "_fstart.scn",
            "_bstart.scn",
            "0.lsp",
            "1.lsp",
        ] {
            fs::write(dir.join(resource(suffix)), []).unwrap();
        }
    }

    fn set_package_resource(root: &Path, id: &str, key: &str, file: &str) {
        let dir = root.join("CustomTracks").join(id);
        let manifest_path = dir.join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["resources"][key] = serde_json::Value::String(file.to_owned());
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        if !dir.join(file).exists() {
            fs::write(dir.join(file), []).unwrap();
        }
    }

    fn directory_snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                (name, fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    fn stock_catalogue(root: &Path, records: &[(&str, &str)]) {
        let mut bytes = Vec::new();
        for (file, name) in records {
            let mut record = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
            record[0..4].copy_from_slice(&1u32.to_le_bytes());
            record[8..8 + file.len()].copy_from_slice(file.as_bytes());
            assert!(name.len() < 20);
            record[0x30..0x30 + name.len()].copy_from_slice(name.as_bytes());
            bytes.extend(record);
        }
        let path = root.join(crate::circuit_registration::CATALOGUE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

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

    #[test]
    fn catalogue_sorts_mixed_case_stock_tracks_and_uses_declared_names() {
        let root = tempfile::tempdir().unwrap();
        stock_track(root.path(), "Coastal");
        stock_track(root.path(), "Castle");
        stock_catalogue(
            root.path(),
            &[("castle", "Castle Keep"), ("Coastal", "Coastal Run")],
        );
        package_track(root.path(), "harbor", "Harbor Loop");

        let installation = Installation::discover(root.path()).unwrap();
        let catalogue = installation.catalogue();
        assert_eq!(catalogue.token, installation.catalogue().token);

        let ids: Vec<_> = catalogue
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect();
        assert_eq!(ids, ["castle", "coastal", "harbor"]);
        assert_eq!(catalogue.entries[0].name, "Castle Keep");
        assert_eq!(catalogue.entries[0].origin, TrackOrigin::Stock);
        assert_eq!(catalogue.entries[1].name, "Coastal Run");
        assert_eq!(catalogue.entries[2].name, "Harbor Loop");
        assert_eq!(catalogue.entries[2].origin, TrackOrigin::TrackLoader);
        assert_eq!(installation.track("CoAsTaL").unwrap().id, "coastal");
    }

    #[test]
    fn catalogue_keeps_stock_when_a_package_conflicts_and_skips_malformed_packages() {
        let root = tempfile::tempdir().unwrap();
        stock_track(root.path(), "Coastal");
        package_track(root.path(), "Coastal", "Shadow Coastal");
        package_track(root.path(), "harbor", "Harbor Loop");
        let broken = root.path().join("CustomTracks/broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("manifest.json"), b"{").unwrap();

        let installation = Installation::discover(root.path()).unwrap();
        let catalogue = installation.catalogue();
        assert_eq!(catalogue.entries.len(), 2);
        assert_eq!(catalogue.entries[0].id, "coastal");
        assert_eq!(catalogue.entries[0].origin, TrackOrigin::Stock);
        assert_eq!(catalogue.entries[0].name, "Coastal");
        assert_eq!(catalogue.entries[1].id, "harbor");
        assert_eq!(catalogue.entries[1].origin, TrackOrigin::TrackLoader);
    }

    #[test]
    fn catalogue_token_changes_when_the_snapshot_changes() {
        let root = tempfile::tempdir().unwrap();
        stock_track(root.path(), "Coastal");
        let before = Installation::discover(root.path()).unwrap();
        let before = before.catalogue().token.clone();
        package_track(root.path(), "harbor", "Harbor Loop");
        let after = Installation::discover(root.path()).unwrap();
        let after = after.catalogue().token.clone();
        assert_ne!(before, after);
    }

    #[test]
    fn catalogue_token_covers_the_complete_package_resource_mapping() {
        let root = tempfile::tempdir().unwrap();
        package_track(root.path(), "harbor", "Harbor Loop");
        let first = Installation::discover(root.path())
            .unwrap()
            .catalogue()
            .token
            .clone();

        set_package_resource(root.path(), "harbor", "map", "alternate.map");
        let second = Installation::discover(root.path())
            .unwrap()
            .catalogue()
            .token
            .clone();
        assert_ne!(first, second, "a map reference must change the token");

        set_package_resource(root.path(), "harbor", "environment", "alternate.env");
        let third = Installation::discover(root.path())
            .unwrap()
            .catalogue()
            .token
            .clone();
        assert_ne!(
            second, third,
            "an environment reference must change the token"
        );

        let rediscovered = Installation::discover(root.path())
            .unwrap()
            .catalogue()
            .token
            .clone();
        assert_eq!(third, rediscovered, "the same mapping must keep its token");
    }

    #[test]
    fn case_colliding_track_files_resolve_deterministically() {
        let names = ["Coastal.CRP".to_owned(), "coastal.crp".to_owned()];
        let forward = track_file_map(Path::new("GameData/Track"), names.iter().cloned());
        let backward = track_file_map(Path::new("GameData/Track"), names.iter().rev().cloned());
        assert_eq!(forward, backward);
        assert_eq!(
            forward.get("coastal.crp").unwrap(),
            &Path::new("GameData/Track").join("Coastal.CRP")
        );
    }

    #[test]
    fn discovery_requires_an_installation_with_editable_tracks() {
        let root = tempfile::tempdir().unwrap();
        let error = match Installation::discover(root.path()) {
            Ok(_) => panic!("an empty folder must not produce an installation"),
            Err(error) => error,
        };
        assert!(format!("{error:#}").contains("No editable tracks"));
    }

    #[test]
    fn read_only_package_load_resolves_the_mapping_without_writing() {
        let root = tempfile::tempdir().unwrap();
        stock_track(root.path(), "Coastal");
        package_track(root.path(), "harbor", "Harbor Loop");
        set_package_resource(root.path(), "harbor", "geometry", "custom_geometry.crp");
        let package_dir = root.path().join("CustomTracks/harbor");
        let before = directory_snapshot(&package_dir);

        let installation = Installation::discover(root.path()).unwrap();
        let error = match installation.load_with("harbor", LoadPolicy::new(false)) {
            Ok(_) => panic!("empty package resources cannot be decoded"),
            Err(error) => error,
        };
        let message = format!("{error:#}");
        assert!(
            message.contains("custom_geometry.crp"),
            "read-only loading must resolve the declared file: {message}"
        );
        assert_eq!(directory_snapshot(&package_dir), before);
    }

    #[test]
    fn read_only_load_preserves_a_pending_recovery_journal() {
        let root = tempfile::tempdir().unwrap();
        stock_track(root.path(), "Coastal");
        let track_dir = root.path().join("GameData/Track");
        let geometry = track_dir.join("Coastal.CRP");
        fs::write(&geometry, b"partial publish").unwrap();
        let staging = track_dir.join(".track-editor-save-test");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("backup-0"), b"previous complete").unwrap();
        fs::write(
            staging.join("journal.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "entries": [{
                    "target": "GameData/Track/Coastal.CRP",
                    "backup": "backup-0",
                }],
            }))
            .unwrap(),
        )
        .unwrap();
        let abandoned = track_dir.join(".track-editor-save-abandoned");
        fs::create_dir_all(&abandoned).unwrap();

        let installation = Installation::discover(root.path()).unwrap();
        let error = match installation.load_with("CoAsTaL", LoadPolicy::new(false)) {
            Ok(_) => panic!("a pending journal must refuse a read-only load"),
            Err(error) => error,
        };
        let pending = error
            .downcast_ref::<crate::file_transaction::RecoveryPending>()
            .expect("read-only loading reports pending recovery");
        assert!(
            pending
                .journal
                .ends_with("GameData/Track/.track-editor-save-test/journal.json")
        );
        assert_eq!(fs::read(&geometry).unwrap(), b"partial publish");
        assert!(staging.join("journal.json").is_file());
        assert!(staging.join("backup-0").is_file());
        assert!(abandoned.is_dir());

        assert!(installation.load("coastal").is_err());
        assert_eq!(fs::read(&geometry).unwrap(), b"previous complete");
        assert!(!staging.exists());
        assert!(!abandoned.exists());
    }
}
