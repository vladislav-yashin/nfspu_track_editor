use anyhow::{Context, Result, ensure};
use nfs_assets::{
    GamePaths,
    track::{TrackAssets, TrackGeometry},
};
use nfs_formats::scn::Scene;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const TRACK_ID: &str = "alps";
pub const SCENE_PATH: &str = "GameData/Track/alps_cameras.scn";

pub struct Alps {
    pub root: PathBuf,
    pub camera_bytes: Vec<u8>,
    pub scene: Scene,
    pub geometry: TrackGeometry,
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
        Ok(Self {
            root,
            camera_bytes,
            scene,
            geometry,
        })
    }
}
