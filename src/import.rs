use anyhow::{Context, Result, ensure};
use nfs_assets::{
    GamePaths,
    texture::TextureImage,
    track::{TrackAssets, TrackGeometry, render_states},
};
use nfs_formats::{crp::Material, scn::Scene};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

pub const TRACK_ID: &str = "alps";
pub const SCENE_PATH: &str = "GameData/Track/alps_cameras.scn";
pub const OBJECT_SCENE_PATH: &str = "GameData/Track/alps_fstart.scn";
pub const TRACK_GEOMETRY_PATH: &str = "GameData/Track/alps.crp";

pub struct Alps {
    pub root: PathBuf,
    pub camera_bytes: Vec<u8>,
    pub scene: Scene,
    pub geometry: TrackGeometry,
    pub materials: Vec<SurfaceMaterial>,
    pub textures: Vec<TextureImage>,
    pub object_scene: Option<Vec<u8>>,
    pub track_geometry: Vec<u8>,
    pub objects: Vec<crate::objects::Object>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SurfaceTexture {
    pub image: usize,
    pub address: [u32; 2],
    pub cutout: bool,
}

pub enum SurfaceMaterial {
    Untextured,
    Textured(SurfaceTexture),
    MissingTexture(String),
}

impl SurfaceMaterial {
    fn resolve(material: &Material, blend: bool, images: &HashMap<&str, (usize, bool)>) -> Self {
        let name = material.texture_name();
        if let Some(&(image, has_alpha)) = images.get(name.as_str()) {
            Self::Textured(SurfaceTexture {
                image,
                address: material.address,
                cutout: has_alpha && blend,
            })
        } else if material.texture.iter().all(u8::is_ascii_graphic) {
            Self::MissingTexture(name)
        } else {
            Self::Untextured
        }
    }
}

impl Alps {
    pub fn load(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("Cannot open game installation {}", root.display()))?;
        let paths = GamePaths { root: root.clone() };
        let camera_path = GamePaths::find_file(&paths.track_dir(), "alps_cameras.scn")
            .with_context(|| format!("Missing required resource {SCENE_PATH}"))?;
        let camera_bytes = fs::read(&camera_path)
            .with_context(|| format!("Cannot read {}", camera_path.display()))?;
        let scene = Scene::parse(
            std::str::from_utf8(&camera_bytes)
                .with_context(|| format!("{SCENE_PATH} is not UTF-8"))?,
        )
        .with_context(|| format!("Invalid camera scene {SCENE_PATH}"))?;
        ensure!(
            scene
                .of_kind(&nfs_formats::scn::ElementKind::Camera)
                .next()
                .is_some(),
            "{SCENE_PATH} contains no camera records"
        );
        let track =
            TrackAssets::load(&paths, TRACK_ID).context("Cannot load the Alps resource bundle")?;
        let geometry = track
            .build_geometry()
            .context("Cannot decode Alps geometry from alps.crp")?;
        ensure!(
            !geometry.world.is_empty(),
            "alps.crp contains no world geometry"
        );
        let images: HashMap<_, _> = track
            .textures
            .iter()
            .enumerate()
            .map(|(index, image)| (image.name.as_str(), (index, image.has_alpha)))
            .collect();
        let methods = track
            .crp
            .render_methods(&track.crp_data)
            .unwrap_or_default();
        let materials = track
            .materials()
            .context("Cannot decode Alps materials from alps.crp")?
            .iter()
            .map(|material| {
                let blend = render_states(&methods, material)
                    .map_or(material.render_method != "Opaque", |states| states[1] == 2);
                SurfaceMaterial::resolve(material, blend, &images)
            })
            .collect();
        let object_scene = GamePaths::find_file(&paths.track_dir(), "alps_fstart.scn")
            .map(fs::read)
            .transpose()
            .context("Cannot read forward object scene")?;
        let track_geometry = fs::read(
            GamePaths::find_file(&paths.track_dir(), "alps.crp").context("Cannot find alps.crp")?,
        )
        .context("Cannot read alps.crp")?;
        let mut objects = Vec::new();
        if let Some(source) = &object_scene {
            crate::objects::read_scn(source, &mut objects)
                .context("Cannot import forward scene objects")?;
        }
        crate::objects::read_crp(&track.crp, &track.crp_data, &geometry, &mut objects)
            .context("Cannot import CRP articles")?;
        Ok(Self {
            root,
            camera_bytes,
            scene,
            geometry,
            materials,
            textures: track.textures,
            object_scene,
            track_geometry,
            objects,
        })
    }
}
