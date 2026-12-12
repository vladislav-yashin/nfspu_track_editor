use crate::enhanced_export::{LOADER, MANIFEST, Manifest, PACKAGE_ROOT};
use anyhow::{Context, Result, ensure};
use nfs_assets::{
    GamePaths,
    mesh::article_parts,
    texture::{TextureImage, decode_pack_mipped},
    track::{
        ArticleMeshes, PropInstance, TrackAssets, TrackGeometry, ambient_colours, geom_scale,
        scn_transform,
    },
};
use nfs_formats::{
    crp::{BundleKind, Crp, Material},
    scn::{ElementKind, Scene},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const ENHANCED: &str = "nfs5_enhanced.asi";
pub const ENHANCED_RELEASES: &str = "https://github.com/iArtorias/nfs5_enhanced/releases";
pub(crate) const BUNDLED_LOADER: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/nfs5_custom_tracks.asi"));

#[derive(Debug)]
pub struct MissingEnhanced(PathBuf);

impl std::fmt::Display for MissingEnhanced {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let directory = self.0.to_string_lossy();
        let directory = if let Some(share) = directory.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{share}")
        } else {
            directory
                .strip_prefix(r"\\?\")
                .unwrap_or(&directory)
                .to_owned()
        };
        write!(
            formatter,
            "Install NFS5 Enhanced in {directory}. Place {ENHANCED} next to Porsche.exe, then try creating the circuit again."
        )
    }
}

impl std::error::Error for MissingEnhanced {}

pub fn require_enhanced(root: &Path) -> Result<()> {
    ensure!(
        root.join("Porsche.exe").is_file(),
        "Select the game folder containing Porsche.exe"
    );
    if !root.join(ENHANCED).is_file() {
        return Err(MissingEnhanced(root.to_owned()).into());
    }
    Ok(())
}

pub fn ensure_loader(root: &Path) -> Result<bool> {
    let destination = root.join(LOADER);
    if destination.is_file() {
        return Ok(false);
    }
    let sidecar;
    let bytes = if BUNDLED_LOADER.is_empty() {
        let exe = std::env::current_exe().context("Cannot locate the editor executable")?;
        sidecar = fs::read(exe.with_file_name(LOADER)).with_context(|| {
            format!("Track Loader was not supplied with this editor build. Put a compatible {LOADER} next to the editor or Porsche.exe, then try again")
        })?;
        &sidecar
    } else {
        BUNDLED_LOADER
    };
    ensure!(
        is_32_bit_windows_dll(bytes),
        "The supplied {LOADER} must be a 32-bit Windows ASI file"
    );

    let mut pending = tempfile::NamedTempFile::new_in(root)
        .with_context(|| format!("Cannot write Track Loader to {}", root.display()))?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    match pending.persist_noclobber(&destination) {
        Ok(_) => Ok(true),
        Err(error)
            if error.error.kind() == io::ErrorKind::AlreadyExists && destination.is_file() =>
        {
            Ok(false)
        }
        Err(error) => {
            Err(error.error).with_context(|| format!("Cannot install {}", destination.display()))
        }
    }
}

pub fn supports_track_type(root: &Path) -> bool {
    // Schema 1 predates this field. Loaders with strict manifest parsing reject it
    // unless they include the track-type parser. The parser embeds this diagnostic.
    const TRACK_TYPE_DIAGNOSTIC: &[u8] = b"invalid track_type";
    fs::read(root.join(LOADER)).is_ok_and(|bytes| {
        bytes
            .windows(TRACK_TYPE_DIAGNOSTIC.len())
            .any(|window| window == TRACK_TYPE_DIAGNOSTIC)
    })
}

fn is_32_bit_windows_dll(bytes: &[u8]) -> bool {
    let Some(offset) = bytes.get(60..64).and_then(|offset| offset.try_into().ok()) else {
        return false;
    };
    let offset = u32::from_le_bytes(offset) as usize;
    let Some(header) = bytes.get(offset..).and_then(|rest| rest.get(..24)) else {
        return false;
    };
    bytes.starts_with(b"MZ") && header.starts_with(b"PE\0\0\x4c\x01") && header[23] & 0x20 != 0
}

pub fn custom_root(root: &Path) -> Result<PathBuf> {
    let directory = root.join(PACKAGE_ROOT);
    fs::create_dir_all(&directory)
        .with_context(|| format!("Cannot create {}", directory.display()))?;
    let resolved = directory.canonicalize()?;
    ensure!(
        resolved.parent() == Some(root),
        "CustomTracks resolves outside the game folder"
    );
    Ok(resolved)
}

#[derive(Clone)]
pub struct InstalledPackage {
    pub(crate) manifest: Manifest,
    pub directory: PathBuf,
    resources: BTreeMap<PathBuf, PathBuf>,
}

impl InstalledPackage {
    pub fn discover(root: &Path) -> Vec<Self> {
        let Ok(container) = root.join(PACKAGE_ROOT).canonicalize() else {
            return Vec::new();
        };
        if container.parent() != Some(root) {
            return Vec::new();
        }
        let mut packages: Vec<_> = fs::read_dir(&container)
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .collect();
        packages.sort();
        packages
            .into_iter()
            .filter_map(|path| Self::read(root, &container, &path).ok())
            .collect()
    }

    fn read(root: &Path, container: &Path, path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        ensure!(
            path.parent() == Some(container) && path.is_dir(),
            "Package must be inside CustomTracks"
        );
        let resolve = |name| -> Result<PathBuf> {
            let file = GamePaths::find_file(&path, name)
                .with_context(|| format!("Missing package file {name}"))?;
            let resolved = file.canonicalize()?;
            ensure!(
                resolved.parent() == Some(&path) && resolved.is_file(),
                "Package resource must be a file inside its package directory"
            );
            Ok(resolved.strip_prefix(root)?.to_owned())
        };
        let manifest = Manifest::parse(&fs::read_to_string(root.join(resolve(MANIFEST)?))?)?;
        let resources = manifest
            .files()
            .map(|(native, name)| Ok((native, resolve(name)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            manifest,
            directory: path.strip_prefix(root)?.to_owned(),
            resources,
        })
    }

    pub fn refresh(&self, root: &Path) -> Result<Self> {
        let container = root.join(PACKAGE_ROOT).canonicalize()?;
        ensure!(
            container.parent() == Some(root),
            "CustomTracks resolves outside the game folder"
        );
        let package = Self::read(root, &container, &root.join(&self.directory))
            .context("Cannot read the installed Track Loader package")?;
        ensure!(
            package.manifest.id == self.manifest.id && package.resources == self.resources,
            "The installed manifest changed its resource layout. Reopen the track before exporting."
        );
        Ok(package)
    }

    pub fn resource(&self, native: &Path) -> Option<&Path> {
        self.resources.get(native).map(PathBuf::as_path)
    }

    /// The manifest's native-to-package candidate mapping in deterministic key order.
    pub(crate) fn resources(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.resources
            .iter()
            .map(|(native, relative)| (native.as_path(), relative.as_path()))
    }

    /// Decodes the assets the editor reads without materializing a package layout.
    ///
    /// The shared asset reader only accepts a game root and names tracks by ID.
    /// The desktop loader therefore hard-links or copies package resources into a
    /// temporary `GameData/Track` tree. Read-only callers must not write to disk or
    /// change source link counts, so this path resolves the declared mapping in
    /// memory and decodes only what [`crate::import::Track::load`] consumes.
    pub(crate) fn load_assets_read_only(&self, root: &Path) -> Result<ReadOnlyAssets> {
        let native_path =
            |suffix: &str| crate::import::package_track_path(&self.manifest.id, suffix);
        let read = |suffix: &str| -> Result<(PathBuf, Vec<u8>)> {
            let native = native_path(suffix);
            let relative = self.resource(&native).with_context(|| {
                format!(
                    "Track Loader package {} does not declare {}",
                    self.manifest.id,
                    native.display()
                )
            })?;
            let path = root.join(relative);
            let bytes =
                fs::read(&path).with_context(|| format!("Cannot read {}", path.display()))?;
            Ok((path, bytes))
        };
        let unpack = |suffix: &str| -> Result<(PathBuf, Vec<u8>)> {
            let (path, bytes) = read(suffix)?;
            let bytes = nfs_formats::refpack::decompress_vec(bytes)
                .with_context(|| format!("Cannot unpack {}", path.display()))?;
            Ok((path, bytes))
        };

        let (crp_path, crp_data) = unpack(".crp")?;
        let crp = Crp::parse(&crp_data)
            .with_context(|| format!("Invalid track geometry {}", crp_path.display()))?;
        let (fsh_path, fsh_data) = unpack(".fsh")?;
        let textures = decode_pack_mipped(&fsh_path, &fsh_data)
            .with_context(|| format!("Cannot decode textures from {}", fsh_path.display()))?;
        let materials = crp
            .materials(&crp_data)
            .with_context(|| format!("Cannot decode materials from {}", crp_path.display()))?;
        let forward = match self.resource(&native_path("_fstart.scn")) {
            Some(relative) => {
                let path = root.join(relative);
                let bytes =
                    fs::read(&path).with_context(|| format!("Cannot read {}", path.display()))?;
                Some(
                    Scene::parse(&String::from_utf8_lossy(&bytes))
                        .with_context(|| format!("Invalid start scene {}", path.display()))?,
                )
            }
            None => None,
        };
        let geometry = build_geometry(&crp, &crp_data, forward.as_ref())
            .with_context(|| format!("Cannot decode geometry from {}", crp_path.display()))?;

        Ok(ReadOnlyAssets {
            crp,
            crp_data,
            textures,
            geometry,
            materials,
        })
    }

    pub fn load_assets(&self, root: &Path) -> Result<TrackAssets> {
        // The shared asset reader expects GameData/Track and names by track ID.
        // Hard links give it the expected layout without duplicating large FSH archives.
        let layout = tempfile::tempdir()?;
        for (native, relative) in &self.resources {
            let source = root.join(relative);
            let target = layout.path().join(native);
            fs::create_dir_all(target.parent().context("Invalid native resource path")?)?;
            if fs::hard_link(&source, &target).is_err() {
                fs::copy(&source, &target)?;
            }
        }
        let paths = GamePaths {
            root: root.to_owned(),
        };
        if let Some(animdefs) = GamePaths::find_file(&paths.track_dir(), "animdefs.txt") {
            fs::copy(animdefs, layout.path().join("GameData/Track/animdefs.txt"))?;
        }
        TrackAssets::load(
            &GamePaths {
                root: layout.path().to_owned(),
            },
            &self.manifest.id,
        )
        .with_context(|| format!("Cannot load Track Loader package {}", self.manifest.id))
    }
}

/// Assets decoded from a package's declared resources without a scratch layout.
pub(crate) struct ReadOnlyAssets {
    pub(crate) crp: Crp,
    pub(crate) crp_data: Vec<u8>,
    pub(crate) textures: Vec<TextureImage>,
    pub(crate) geometry: TrackGeometry,
    pub(crate) materials: Vec<Material>,
}

/// Mirrors the `nfs-assets` track builder for the decoded package inputs.
fn build_geometry(crp: &Crp, data: &[u8], forward: Option<&Scene>) -> Result<TrackGeometry> {
    let articles = crp.articles(data)?;
    let mut world = Vec::new();
    let mut library = Vec::new();
    let mut skipped = 0usize;
    let flat = ambient_colours(crp, data);
    for (index, article) in articles.iter().enumerate() {
        let geometry = crp.article_geometry(data, article)?;
        let mut lod_numbers: Vec<u8> = geometry.primitives.iter().map(|part| part.lod).collect();
        lod_numbers.sort_unstable();
        lod_numbers.dedup();
        if lod_numbers.is_empty() {
            continue;
        }
        let mut lods = Vec::new();
        for &lod in &lod_numbers {
            let mut meshes = article_parts(&geometry, lod, &mut skipped);
            for mesh in &mut meshes {
                if let Some(colour) = flat.get(&mesh.material) {
                    let [b, g, r, a] = colour.to_le_bytes();
                    let colour = [r, g, b, a].map(|channel| f32::from(channel) / 255.0);
                    mesh.mesh
                        .vertices
                        .iter_mut()
                        .for_each(|vertex| vertex.color = colour);
                }
            }
            lods.push((lod, meshes));
        }
        let transform = geometry
            .transform
            .as_ref()
            .map(glam::Mat4::from_cols_array)
            .unwrap_or(glam::Mat4::IDENTITY);
        let (is_library, tag) = geometry
            .base
            .as_ref()
            .map(|base| (base.is_library(), base.tag_u32()))
            .unwrap_or((false, 0));
        let animation = crp.article_animation(data, article);
        let collides = !matches!(
            crp.bundle_of(data, article),
            Ok(BundleKind::Anim | BundleKind::MidGround)
        );
        let item = ArticleMeshes {
            name: geometry.name.clone(),
            lods,
            transform,
            tag,
            animation,
            index,
            collides,
        };
        if is_library {
            library.push(item);
        } else {
            world.push(item);
        }
    }
    let mut instances = Vec::new();
    if let Some(scene) = forward {
        for element in scene.of_kind(&ElementKind::Geom) {
            let Some(tag) = Scene::param_u32(element, 0, 1) else {
                continue;
            };
            instances.push(PropInstance {
                source: 0,
                element: 0,
                scale: geom_scale(element),
                tag,
                transform: scn_transform(element),
            });
        }
    }
    Ok(TrackGeometry {
        world,
        library,
        instances,
        skipped_primitives: skipped,
    })
}
