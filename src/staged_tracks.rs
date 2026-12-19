//! Reversible local Track Loader staging. Neither root comes from an MCP request.
mod archive;
mod storage;
mod transaction;
pub(crate) use transaction::{install, uninstall};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use storage::{Dir, identity};

const STATE: &str = ".track-editor";
const MIB: u64 = 1024 * 1024;
const MAX_TOTAL: u64 = 2048 * MIB;
const MAX_ENTRY: u64 = 1024 * MIB;
const MAX_METADATA: u64 = 64 * 1024;
const MAX_FILES: usize = 15 + crate::enhanced_export::GEOMETRY_MARKERS.len();

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Config {
    pub root: PathBuf,
    pub inbox: PathBuf,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, rmcp::schemars::JsonSchema, PartialEq)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Profile {
    Legacy,
    Typed,
    Enhanced,
    Hd,
}

#[derive(Clone, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub(crate) struct Install {
    /// Plain ZIP filename in the configured inbox.
    pub filename: String,
    /// Expected SHA-256 of the entire ZIP, in hexadecimal.
    pub sha256: String,
    pub profile: Profile,
}

#[derive(Clone, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub(crate) struct Uninstall {
    pub track_id: String,
    pub receipt: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct OwnedFile {
    identity: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    root: PathBuf,
    root_identity: String,
    directory_identity: String,
    track_id: String,
    receipt: String,
    files: BTreeMap<String, OwnedFile>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Code(pub &'static str);
impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

fn plain(name: &str) -> Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && name.trim() == name
            && !name.ends_with('.')
            && !name
                .chars()
                .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
            && !matches!(
                stem.as_str(),
                "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
            )
            && !["COM", "LPT"]
                .iter()
                .any(|prefix| stem
                    .strip_prefix(prefix)
                    .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit()
                        || matches!(s, "¹" | "²" | "³")))
            && !name
                .split('.')
                .next()
                .unwrap_or("")
                .rsplit_once('~')
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())),
        "Unsafe Windows filename {name:?}"
    );
    Ok(())
}

fn digest(file: &mut File, limit: u64) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 65536];
    let mut input = file.take(limit + 1);
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    ensure!(input.limit() > 0, "File exceeds {limit} bytes");
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Install {
    fn check(&self) -> Result<()> {
        plain(&self.filename)?;
        ensure!(
            self.filename.len() > 4 && self.filename.to_ascii_lowercase().ends_with(".zip"),
            "Expected a ZIP filename"
        );
        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|c| c.is_ascii_hexdigit()),
            "Expected 64 hexadecimal SHA-256 digits"
        );
        Ok(())
    }
}

struct Roots {
    root: Dir,
    inbox: Dir,
    path: PathBuf,
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let fold = |p: &Path| PathBuf::from(p.to_string_lossy().to_uppercase());
    let (a, b) = (fold(a), fold(b));
    a.starts_with(&b) || b.starts_with(a)
}

impl Roots {
    fn open(config: Option<&Config>, installation: Option<&Path>) -> Result<Self> {
        let config = config
            .context("Configure track_staging.root and track_staging.inbox in local settings")?;
        let root = Dir::open(&config.root)?;
        let inbox = Dir::open(&config.inbox)?;
        let path = config.root.canonicalize()?;
        let source = config.inbox.canonicalize()?;
        ensure!(
            !overlaps(&path, &source) && root.id()? != inbox.id()?,
            "Staging and inbox must be separate"
        );
        if let Some(game) = installation {
            let game = game.canonicalize()?;
            ensure!(
                !overlaps(&path, &game) && !overlaps(&source, &game),
                "Staging and inbox must be outside the active installation"
            );
        }
        for directory in [&path, &source] {
            for ancestor in directory.ancestors() {
                for marker in [
                    "Porsche.exe",
                    "GameData",
                    "FEData",
                    "nfs5_enhanced.asi",
                    crate::enhanced_export::LOADER,
                ] {
                    ensure!(
                        !ancestor.join(marker).try_exists()?,
                        "A configured path overlaps game data ({marker})"
                    );
                }
            }
        }
        Ok(Self { root, inbox, path })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::enhanced_export::{
        self as export, Manifest, Metadata,
        tests::{unzip, zip},
    };
    use archive::Package;
    use serde_json::json;
    use std::fs;

    fn stage(config: &Config, req: &Install) -> Uninstall {
        let response = install(Some(config), None, req.clone()).unwrap();
        Uninstall {
            track_id: response["track_id"].as_str().unwrap().into(),
            receipt: response["receipt"].as_str().unwrap().into(),
        }
    }

    #[test]
    fn receipt_and_drift() {
        let (_base, config, req) = fixture();
        let package = config.root.join("CustomTracks/coastal");
        let remove = stage(&config, &req);
        let reject = || assert!(uninstall(Some(&config), None, remove.clone()).is_err());
        assert!(install(Some(&config), None, req.clone()).is_err());
        let mut wrong = remove.clone();
        wrong.track_id = "other".into();
        assert!(uninstall(Some(&config), None, wrong).is_err());
        let extra = package.join("extra");
        fs::write(&extra, "foreign").unwrap();
        reject();
        fs::remove_file(extra).unwrap();
        let path = package.join("README.txt");
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, "changed").unwrap();
        reject();
        fs::write(&path, &bytes).unwrap();
        let backup = config.root.join("backup");
        fs::rename(&path, &backup).unwrap();
        reject();
        fs::write(&path, &bytes).unwrap();
        reject();
        fs::remove_file(&path).unwrap();
        fs::rename(&backup, &path).unwrap();
        let sibling = config.root.join("CustomTracks/sibling");
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("keep"), "keep").unwrap();
        uninstall(Some(&config), None, remove.clone()).unwrap();
        reject();
        assert!(!package.exists());
        assert_eq!(fs::read(sibling.join("keep")).unwrap(), b"keep");
        fs::write(sibling.join("manifest.json"), br#"{"id":"Coastal"}"#).unwrap();
        assert!(install(Some(&config), None, req).is_err());
    }

    fn interrupt(point: &'static str, call: impl FnOnce() -> Result<serde_json::Value>) {
        transaction::FAIL_POINT.with(|fail| fail.set(point));
        let error = call().unwrap_err();
        transaction::FAIL_POINT.with(|fail| fail.set(""));
        assert!(format!("{error:#}").contains("Interrupted"), "{error:#}");
    }

    #[test]
    fn restart_at_publication_quarantine_and_retirement_boundaries() {
        for point in [
            "prepared",
            "pending",
            "published",
            "active",
            "verified",
            "removing",
            "quarantined",
            "deleting",
            "file_removed",
            "removed",
            "retired",
        ] {
            let (_base, config, req) = fixture();
            let package = config.root.join("CustomTracks/coastal");
            let state = config.root.join(STATE);
            let publishing = matches!(point, "prepared" | "pending" | "published" | "active");
            let mut remove = Uninstall {
                track_id: "coastal".into(),
                receipt: uuid::Uuid::new_v4().to_string(),
            };
            if publishing {
                interrupt(point, || install(Some(&config), None, req.clone()));
            } else {
                remove = stage(&config, &req);
                interrupt(point, || uninstall(Some(&config), None, remove.clone()));
            }
            // The first subsequent operation reconciles the journal under the root lock.
            let unknown = Uninstall {
                track_id: "unknown".into(),
                receipt: uuid::Uuid::new_v4().to_string(),
            };
            assert!(uninstall(Some(&config), None, unknown).is_err());
            if matches!(point, "published" | "active" | "verified" | "removing") {
                assert!(package.join("manifest.json").is_file(), "{point}");
                if publishing {
                    remove.receipt = fs::read_dir(&state)
                        .unwrap()
                        .find_map(|e| {
                            e.unwrap()
                                .file_name()
                                .to_str()
                                .unwrap()
                                .strip_suffix(".active")
                                .map(String::from)
                        })
                        .unwrap();
                }
                uninstall(Some(&config), None, remove).unwrap();
            }
            assert!(!package.exists(), "{point}");
            assert!(
                fs::read_dir(&state)
                    .unwrap()
                    .all(|entry| entry.unwrap().file_name() == "lock"),
                "{point}"
            );
            let new = stage(&config, &req);
            uninstall(Some(&config), None, new).unwrap();
        }
    }

    #[test]
    fn concurrent_drift_during_quarantine_and_lock_contention() {
        let (_base, config, req) = fixture();
        let remove = stage(&config, &req);
        let state = config.root.join(STATE);
        let lock = File::open(state.join("lock")).unwrap();
        lock.try_lock().unwrap();
        let err = uninstall(Some(&config), None, remove.clone()).unwrap_err();
        assert_eq!(err.downcast_ref::<Code>().unwrap().0, "staging_busy");
        drop(lock);
        interrupt("quarantined", || {
            uninstall(Some(&config), None, remove.clone())
        });
        let path = state.join(&remove.receipt);
        fs::write(path.join("foreign"), "keep").unwrap();
        let count = fs::read_dir(&path).unwrap().count();
        assert!(install(Some(&config), None, req).is_err());
        assert_eq!(fs::read_dir(path).unwrap().count(), count);
    }

    #[test]
    fn links_and_root_replacement_are_rejected() {
        let (base, mut config, req) = fixture();
        let remove = stage(&config, &req);
        let package = config.root.join("CustomTracks/coastal");
        let readme = package.join("README.txt");
        let original = base.path().join("original");
        fs::rename(&readme, &original).unwrap();
        fs::hard_link(&original, &readme).unwrap();
        assert!(uninstall(Some(&config), None, remove.clone()).is_err());
        fs::remove_file(&readme).unwrap();
        #[cfg(unix)]
        let link = std::os::unix::fs::symlink(&original, &readme);
        #[cfg(windows)]
        let link = std::os::windows::fs::symlink_file(&original, &readme);
        if let Err(error) = link {
            assert_eq!(error.raw_os_error(), Some(1314));
        } else {
            assert!(uninstall(Some(&config), None, remove.clone()).is_err());
            fs::remove_file(&readme).unwrap();
        }
        fs::rename(&original, &readme).unwrap();
        let moved = base.path().join("moved");
        fs::rename(&config.root, &moved).unwrap();
        config.root = moved;
        assert!(uninstall(Some(&config), None, remove).is_err());
        assert!(config.root.join("CustomTracks/coastal/README.txt").exists());
    }

    fn fixture() -> (tempfile::TempDir, Config, Install) {
        let base = tempfile::tempdir().unwrap();
        let make = |name| {
            let p = base.path().join(name);
            fs::create_dir(&p).unwrap();
            p
        };
        let config = Config {
            root: make("root"),
            inbox: make("inbox"),
        };
        let doc = export_document(&make("game"));
        let archive = doc
            .export_enhanced_package(&config.inbox, &Metadata::for_id("coastal"))
            .unwrap()
            .archive;
        let req = Install {
            filename: archive.file_name().unwrap().to_str().unwrap().into(),
            sha256: digest(&mut File::open(archive).unwrap(), MAX_TOTAL).unwrap(),
            profile: Profile::Legacy,
        };
        (base, config, req)
    }

    pub(crate) fn export_document(game: &Path) -> crate::document::Document {
        let doc = crate::document::tests::enhanced_export_fixture(game, &[]);
        for backward in [false, true] {
            fs::write(
                game.join(crate::circuit::line_path("coastal", backward)),
                [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            )
            .unwrap();
        }
        doc
    }

    fn read(path: &Path, profile: Profile) -> Result<Package> {
        let req = Install {
            filename: "test.zip".into(),
            sha256: digest(&mut File::open(path)?, MAX_TOTAL)?,
            profile,
        };
        Package::read(File::open(path)?, &req)
    }

    #[test]
    fn exporter_round_trip_and_profiles() -> Result<()> {
        let (base, config, req) = fixture();
        let input = config.inbox.join(&req.filename);
        let original = read(&input, Profile::Legacy)?;
        let entries = unzip(&fs::read(input)?);
        let staged = base.path().join("resources");
        for (native, name) in original.manifest.files() {
            let path = staged.join(native);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(
                path,
                &entries
                    .iter()
                    .find(|(p, _)| p.ends_with(&format!("/{name}")))
                    .unwrap()
                    .1,
            )?;
        }
        let mut value = serde_json::to_value(&original.manifest)?;
        let resources = &mut value["resources"];
        resources["geometry"] = json!("My Road.crp");
        resources["sky_textures"] = json!("sky.fsh");
        resources["sky_geometry"] = json!("sky.bin");
        resources["sky_config"] = json!("README.txt");
        resources.as_object_mut().unwrap().remove("cameras");
        let manifest = Manifest::parse(&value.to_string())?;
        for extension in crate::circuit::SKY_EXTENSIONS {
            let path = staged.join(crate::circuit::sky_path("coastal", extension));
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, extension.as_bytes())?;
        }
        let repack = |meta: &Metadata| {
            export::export_installed(
                &staged,
                manifest.clone(),
                meta,
                &config.inbox,
                crate::validation::validate_distributable(&staged, "coastal"),
            )
        };
        let geometry = staged.join(crate::import::package_track_path("coastal", ".crp"));
        let hash = digest(&mut File::open(&geometry)?, MAX_ENTRY)?;
        fs::write(
            geometry.with_extension("crp.diffuse"),
            format!("NFS5-CRP-DIFFUSE-1 {hash}\n"),
        )?;
        let mut meta = manifest.metadata();
        meta.preserve_texture_addressing = true;
        meta.track_type = Some(export::TrackType::Sprint);
        let path = repack(&meta)?.archive;
        assert!(
            format!("{:#}", read(&path, Profile::Legacy).err().unwrap()).contains("track_type")
        );
        let mut package = read(&path, Profile::Typed)?;
        let dir = Dir::open(&config.root)?;
        package.extract(&dir, &mut BTreeMap::new())?;
        for (name, bytes) in unzip(&fs::read(&path)?) {
            assert_eq!(
                fs::read(config.root.join(name.rsplit('/').next().unwrap()))?,
                bytes
            );
        }
        assert!(config.root.join(export::ALTERNATE_README).is_file());
        assert!(config.root.join("My Road.crp.samplers").is_file());
        assert!(config.root.join("My Road.crp.diffuse").is_file());
        for suffix in ["samplers", "diffuse"] {
            let mut entries = unzip(&fs::read(&path)?);
            let (_, marker) = entries
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!(".{suffix}")))
                .unwrap();
            let last_digit = marker.len() - 2;
            marker[last_digit] ^= 1;
            let invalid = config.inbox.join(format!("invalid-{suffix}.zip"));
            fs::write(&invalid, zip(&entries))?;
            let error = read(&invalid, Profile::Typed).err().unwrap();
            assert!(format!("{error:#}").contains("Invalid geometry marker"));
        }
        meta.accelerate_rendering = Some(false);
        let path = repack(&meta)?.archive;
        assert!(
            format!("{:#}", read(&path, Profile::Typed).err().unwrap())
                .contains("accelerate_rendering")
        );
        read(&path, Profile::Enhanced)?;
        fs::write(
            staged.join(crate::import::package_track_path("coastal", ".fsh")),
            crate::textures::test_support::sized_archive(4096, 4),
        )?;
        let path = repack(&meta)?.archive;
        assert!(
            format!("{:#}", read(&path, Profile::Enhanced).err().unwrap()).contains("HD support")
        );
        let package = read(&path, Profile::Hd)?;
        assert!(package.requires_hd && !package.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_corruption_aliases_partial_and_escaping_archives() {
        let (_base, config, mut req) = fixture();
        let path = config.inbox.join(&req.filename);
        req.sha256 = "0".repeat(64);
        assert!(Package::read(File::open(&path).unwrap(), &req).is_err());
        let bytes = fs::read(&path).unwrap();
        let entries = unzip(&bytes);
        let reject = |data: &[u8]| {
            fs::write(&path, data).unwrap();
            assert!(read(&path, Profile::Hd).is_err());
        };
        reject(&bytes[..bytes.len() - 1]);
        let central = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        for index in [8, 14, 65, central + 38, central + 42, central + 46] {
            let mut bad = bytes.clone();
            bad[index] ^= 1;
            reject(&bad);
        }
        let mut oversized = bytes.clone();
        oversized[18..26].fill(255);
        reject(&oversized);
        for extra in [
            "../escape",
            "CustomTracks/coastal/../escape",
            "CustomTracks/coastal/readme.TXT",
            "CustomTracks/coastal/extra",
            "CustomTracks/coastal/NUL.txt",
        ] {
            let mut bad = entries.clone();
            bad.push((extra.into(), vec![]));
            reject(&zip(&bad));
        }
        for suffix in [".crp", ".fsh", ".edg", ".lsp", "manifest.json"] {
            let mut bad = entries.clone();
            bad.iter_mut()
                .find(|(path, _)| path.ends_with(suffix))
                .unwrap()
                .1 = vec![0];
            reject(&zip(&bad));
        }
        let mut partial = entries.clone();
        let mut value: serde_json::Value = serde_json::from_slice(&partial[1].1).unwrap();
        value["resources"]["sky_config"] = json!("sky.txt");
        partial[1].1 = serde_json::to_vec(&value).unwrap();
        reject(&zip(&partial));
        reject(&zip(&entries[..entries.len() - 1]));
    }

    #[test]
    fn configuration_and_windows_aliases() {
        let base = tempfile::tempdir().unwrap();
        let make = |name| {
            let p = base.path().join(name);
            fs::create_dir_all(&p).unwrap();
            p
        };
        let mut config = Config {
            root: make("root"),
            inbox: make("inbox"),
        };
        let game = make("game");
        assert!(Roots::open(None, None).is_err());
        assert!(Roots::open(Some(&config), Some(&game)).is_ok());
        assert!(Roots::open(Some(&config), Some(base.path())).is_err());
        config.inbox = make("root/nested");
        assert!(Roots::open(Some(&config), None).is_err());
        config.inbox = make("inbox");
        config.root = make("game/sub");
        assert!(Roots::open(Some(&config), Some(&game)).is_err());
        fs::write(game.join("Porsche.exe"), []).unwrap();
        assert!(Roots::open(Some(&config), None).is_err());
        assert!(!game.join("sub").join(STATE).exists());
        for name in [
            "..",
            "../a.zip",
            r"C:\a.zip",
            "NUL.zip",
            "CON .zip",
            "com¹.zip",
            "b.zip:alt",
            "x.zip.",
            "x.zip ",
            "LONGFI~1.zip",
            "foo.txt",
        ] {
            assert!(
                Install {
                    filename: name.into(),
                    sha256: "0".repeat(64),
                    profile: Profile::Hd
                }
                .check()
                .is_err(),
                "{name}"
            );
        }
    }
}
