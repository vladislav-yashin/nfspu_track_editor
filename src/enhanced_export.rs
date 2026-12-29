//! Enhanced custom-track package export.
//!
//! Writes the redistributable layout understood by `nfs5_track_loader`:
//! `CustomTracks/<track-id>/manifest.json` plus the circuit resources and a
//! README. The loader ASI is external and is never bundled.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use crate::fsh_export::CIRCUIT_TEXTURE_BUDGET;

const SCHEMA: u32 = 1;
const MAX_ID_LEN: usize = 19;
const MAX_NAME_LEN: usize = 19;
const MAX_VERSION_LEN: usize = 32;
const MAX_AUTHOR_LEN: usize = 64;
const TRACK_DIR: &str = "GameData/Track";
pub(crate) const PACKAGE_ROOT: &str = "CustomTracks";
pub(crate) const MANIFEST: &str = "manifest.json";
pub(crate) const README: &str = "README.txt";
pub(crate) const ALTERNATE_README: &str = "TRACK-LOADER-README.txt";
pub const LOADER: &str = "nfs5_track_loader.asi";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, rmcp::schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(crate = "rmcp::schemars")]
pub enum TrackType {
    Circuit,
    Sprint,
}

/// Author-supplied manifest metadata and per-export options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub track_type: Option<TrackType>,
    pub accelerate_rendering: Option<bool>,
    /// Opt in per export. Never serialized into the strict schema 1 manifest.
    pub preserve_texture_addressing: bool,
}

impl Metadata {
    /// Prefills the name from the stable track ID and a default version.
    #[must_use]
    pub fn for_id(id: &str) -> Self {
        Self {
            name: crate::circuit_registration::display_name(id)
                .trim()
                .to_owned(),
            version: Some("1.0.0".to_owned()),
            author: None,
            track_type: None,
            accelerate_rendering: None,
            preserve_texture_addressing: false,
        }
    }

    fn version(&self) -> Option<&str> {
        self.version.as_deref().filter(|value| !value.is_empty())
    }

    fn author(&self) -> Option<&str> {
        self.author.as_deref().filter(|value| !value.is_empty())
    }
}

/// A finished export.
#[derive(Debug)]
pub struct Export {
    pub archive: PathBuf,
    pub track_id: String,
    pub manifest: serde_json::Value,
    pub validation: crate::validation::ValidationReport,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    schema: u32,
    pub id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    track_type: Option<TrackType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accelerate_rendering: Option<bool>,
    resources: Resources,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Resources {
    geometry: String,
    textures: String,
    edges: String,
    environment: String,
    map: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cameras: Option<String>,
    start_forward: String,
    start_backward: String,
    racing_line_forward: String,
    racing_line_backward: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sky_textures: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sky_geometry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sky_config: Option<String>,
}

/// The optional sky group a staged circuit carries beside its other resources.
#[derive(Debug)]
struct Sky {
    textures: String,
    geometry: String,
    config: String,
}

/// Reads the staged sky group, which ships whole or not at all.
fn sky(staged: &Path, id: &str) -> Result<Option<Sky>> {
    let mut missing = Vec::new();
    for extension in crate::circuit::SKY_EXTENSIONS {
        if !staged
            .join(crate::circuit::sky_path(id, extension))
            .is_file()
        {
            missing.push(*extension);
        }
    }
    if missing.len() == crate::circuit::SKY_EXTENSIONS.len() {
        return Ok(None);
    }
    ensure!(
        missing.is_empty(),
        "The staged sky is incomplete: {} is missing, and the sky ships whole or not at all",
        crate::circuit::sky_path(id, missing[0]).display()
    );
    Ok(Some(Sky {
        textures: format!("{id}_sky.fsh"),
        geometry: format!("{id}_sky.bin"),
        config: format!("{id}_sky.txt"),
    }))
}

/// Validates the stable ID, display name and optional package metadata.
pub fn validate(id: &str, metadata: &Metadata) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= MAX_ID_LEN,
        "Track ID '{id}' must be 1-{MAX_ID_LEN} characters for a Track Loader package"
    );
    ensure!(
        id.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        "Track ID '{id}' must contain only ASCII letters, digits, '_' and '-'"
    );
    for (name, extension) in [
        (format!("{id}.crp"), "crp"),
        (format!("{id}.fsh"), "fsh"),
        (format!("{id}.edg"), "edg"),
        (format!("{id}.env"), "env"),
        (format!("{id}.map"), "map"),
        (format!("{id}_fstart.scn"), "scn"),
        (format!("{id}_bstart.scn"), "scn"),
        (format!("{id}_cameras.scn"), "scn"),
        (format!("{id}0.lsp"), "lsp"),
        (format!("{id}1.lsp"), "lsp"),
        (format!("{id}_sky.fsh"), "fsh"),
        (format!("{id}_sky.bin"), "bin"),
        (format!("{id}_sky.txt"), "txt"),
    ] {
        validate_resource_reference(&name, extension)?;
    }

    let name = &metadata.name;
    ensure!(!name.trim().is_empty(), "Display name must not be empty");
    ensure!(
        name.len() <= MAX_NAME_LEN,
        "Display name '{name}' is {} characters; the limit is {MAX_NAME_LEN}",
        name.len()
    );
    ensure!(
        name == name.trim(),
        "Display name '{name}' must not start or end with whitespace"
    );
    ensure!(
        name.chars().all(|c| c.is_ascii_graphic() || c == ' '),
        "Display name '{name}' contains a character the circuit list cannot store"
    );

    if let Some(version) = metadata.version() {
        validate_printable("Package version", version, MAX_VERSION_LEN)?;
    }
    if let Some(author) = metadata.author() {
        validate_printable("Author", author, MAX_AUTHOR_LEN)?;
    }
    Ok(())
}

fn validate_printable(field: &str, value: &str, limit: usize) -> Result<()> {
    ensure!(
        value.len() <= limit,
        "{field} '{value}' is {} characters; the limit is {limit}",
        value.len()
    );
    ensure!(
        value.chars().all(|c| c.is_ascii_graphic() || c == ' '),
        "{field} '{value}' contains an unprintable character"
    );
    Ok(())
}

fn validate_resource_reference(name: &str, extension: &str) -> Result<()> {
    ensure!(
        name.len() <= 96,
        "Package resource '{name}' exceeds the 96-character file name limit"
    );
    ensure!(
        !name.chars().any(
            |c| matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') || c.is_control()
        ),
        "Package resource '{name}' must be a single plain file name"
    );
    ensure!(
        name == name.trim() && !name.ends_with('.'),
        "Package resource '{name}' has surrounding whitespace or a trailing dot"
    );
    ensure!(
        !is_reserved_device_name(name),
        "Package resource '{name}' uses a reserved Windows device name"
    );
    ensure!(
        name.rsplit_once('.')
            .is_some_and(|(_, actual)| actual.eq_ignore_ascii_case(extension)),
        "Package resource '{name}' must have the '.{extension}' extension"
    );
    Ok(())
}

fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem[3..].bytes().all(|b| b.is_ascii_digit()))
}

impl Manifest {
    pub fn parse(json: &str) -> Result<Self> {
        let manifest: Self = serde_json::from_str(json.trim_start_matches('\u{feff}'))?;
        ensure!(
            manifest.schema == SCHEMA,
            "Unsupported Track Loader package schema {}",
            manifest.schema
        );
        validate(&manifest.id, &manifest.metadata())?;
        let sky_count = [
            &manifest.resources.sky_textures,
            &manifest.resources.sky_geometry,
            &manifest.resources.sky_config,
        ]
        .into_iter()
        .filter(|name| name.is_some())
        .count();
        ensure!(
            matches!(sky_count, 0 | 3),
            "Incomplete Track Loader sky resources"
        );
        for (native, name) in manifest.files() {
            let extension = native
                .extension()
                .and_then(|ext| ext.to_str())
                .expect("resource extension");
            validate_resource_reference(name, extension)?;
        }
        Ok(manifest)
    }

    pub(crate) fn with_sky(mut self, selection: &crate::sky::Selection) -> Result<Self> {
        use crate::sky::Selection;
        let resources = &mut self.resources;
        match selection {
            Selection::Inherit => {}
            Selection::Cleared => {
                resources.sky_textures = None;
                resources.sky_geometry = None;
                resources.sky_config = None;
            }
            Selection::Replace(_) => {
                // Preserve installed aliases. ZIP deduplicates shared filenames,
                // so refuse an alias shared with a non-sky resource.
                for (field, ext) in [
                    (&mut resources.sky_textures, "fsh"),
                    (&mut resources.sky_geometry, "bin"),
                    (&mut resources.sky_config, "txt"),
                ] {
                    field.get_or_insert_with(|| format!("{}_sky.{ext}", self.id));
                }
                for sky in [
                    &self.resources.sky_textures,
                    &self.resources.sky_geometry,
                    &self.resources.sky_config,
                ]
                .into_iter()
                .flatten()
                {
                    ensure!(
                        self.files()
                            .filter(|(_, name)| name.eq_ignore_ascii_case(sky))
                            .count()
                            == 1,
                        "A sky filename is shared with another resource"
                    );
                }
            }
        }
        Ok(self)
    }

    pub fn metadata(&self) -> Metadata {
        Metadata {
            name: self.name.clone(),
            version: self.version.clone(),
            author: self.author.clone(),
            track_type: self.track_type,
            accelerate_rendering: self.accelerate_rendering,
            preserve_texture_addressing: false,
        }
    }

    fn with_metadata(mut self, metadata: &Metadata) -> Self {
        self.name = metadata.name.clone();
        self.version = metadata.version().map(str::to_owned);
        self.author = metadata.author().map(str::to_owned);
        self.track_type = metadata.track_type;
        self.accelerate_rendering = metadata.accelerate_rendering;
        self
    }

    /// Maps the engine's native resource paths to the filenames in the package.
    pub fn files(&self) -> impl Iterator<Item = (PathBuf, &str)> {
        let id = &self.id;
        let resources = &self.resources;
        [
            (".crp", Some(resources.geometry.as_str())),
            (".fsh", Some(resources.textures.as_str())),
            (".edg", Some(resources.edges.as_str())),
            (".env", Some(resources.environment.as_str())),
            (".map", Some(resources.map.as_str())),
            ("_fstart.scn", Some(resources.start_forward.as_str())),
            ("_bstart.scn", Some(resources.start_backward.as_str())),
            ("_cameras.scn", resources.cameras.as_deref()),
        ]
        .into_iter()
        .map(move |(suffix, name)| (crate::import::package_track_path(id, suffix), name))
        .chain([
            (
                crate::circuit::line_path(id, false),
                Some(resources.racing_line_forward.as_str()),
            ),
            (
                crate::circuit::line_path(id, true),
                Some(resources.racing_line_backward.as_str()),
            ),
            (
                crate::circuit::sky_path(id, "fsh"),
                resources.sky_textures.as_deref(),
            ),
            (
                crate::circuit::sky_path(id, "bin"),
                resources.sky_geometry.as_deref(),
            ),
            (
                crate::circuit::sky_path(id, "txt"),
                resources.sky_config.as_deref(),
            ),
        ])
        .filter_map(|(path, name)| Some((path, name?)))
    }
}

fn manifest(id: &str, metadata: &Metadata, staged: &Path) -> Result<Manifest> {
    let cameras = format!("{id}_cameras.scn");
    let cameras = staged
        .join(TRACK_DIR)
        .join(&cameras)
        .is_file()
        .then_some(cameras);
    let sky = sky(staged, id)?;
    Ok(Manifest {
        schema: SCHEMA,
        id: id.to_owned(),
        name: metadata.name.clone(),
        version: metadata.version().map(str::to_owned),
        author: metadata.author().map(str::to_owned),
        track_type: metadata.track_type,
        accelerate_rendering: metadata.accelerate_rendering,
        resources: Resources {
            geometry: format!("{id}.crp"),
            textures: format!("{id}.fsh"),
            edges: format!("{id}.edg"),
            environment: format!("{id}.env"),
            map: format!("{id}.map"),
            cameras,
            start_forward: format!("{id}_fstart.scn"),
            start_backward: format!("{id}_bstart.scn"),
            racing_line_forward: format!("{id}0.lsp"),
            racing_line_backward: format!("{id}1.lsp"),
            sky_textures: sky.as_ref().map(|sky| sky.textures.clone()),
            sky_geometry: sky.as_ref().map(|sky| sky.geometry.clone()),
            sky_config: sky.as_ref().map(|sky| sky.config.clone()),
        },
    })
}

fn readme(id: &str, metadata: &Metadata, large_textures: bool) -> String {
    let mut details = format!("Track ID: {id}\n");
    if let Some(version) = metadata.version() {
        details.push_str(&format!("Version: {version}\n"));
    }
    if let Some(author) = metadata.author() {
        details.push_str(&format!("Author: {author}\n"));
    }
    let track_type_requirement = if metadata.track_type.is_some() {
        "- A loader build with `track_type` support from nfs5_track_loader's\n  load-custom-track-type change or a later compatible release.\n"
    } else {
        ""
    };
    let acceleration_requirement = if metadata.accelerate_rendering.is_some() {
        "- A loader build with the `accelerate_rendering` package preference from\n  nfs5_track_loader's accelerate-custom-track-rendering work or a later\n  compatible release.\n"
    } else {
        ""
    };
    let sampler_requirement = if metadata.preserve_texture_addressing {
        "- For per-material clamp/repeat addressing in accelerated rendering, use a\n  loader supporting NFS5-CRP-SAMPLERS-1. Keep the .samplers file next to\n  its matching geometry. Older loaders may repeat both texture axes.\n"
    } else {
        ""
    };
    let large_texture_requirement = if large_textures {
        "- A loader build with single-archive HD texture support from\n  nfs5_track_loader's prototype-external-track-backend work or a later\n  compatible release. The track texture archive is larger than 64 MiB.\n"
    } else {
        ""
    };
    let native_texture_note = if large_textures && metadata.accelerate_rendering == Some(false) {
        "\nNative texture compatibility\n\
         ----------------------------\n\
         This package disables accelerated rendering. The loader prepares a native\n\
         view of large or non-square textures for the original renderer; native\n\
         texture compatibility is the author's responsibility.\n"
    } else {
        ""
    };
    format!(
        "{name}\n\
         ============================================================\n\
         {details}\n\
         Requirements\n\
         ------------\n\
         - Need for Speed: Porsche Unleashed (PC v3.5).\n\
         - NFS5 Enhanced.\n\
         - A compatible {LOADER} loader (not included in this archive).\n\
         - A loader build that supports custom track package schema {SCHEMA} and serves\n\
           the racing_line_forward and racing_line_backward resources this package\n\
           declares, next to the geometry, textures, edges and start scenes.\n\
         {track_type_requirement}{acceleration_requirement}{large_texture_requirement}{sampler_requirement}\n\
         Installation\n\
         ------------\n\
         1. Close the game.\n\
         2. Extract this archive into the game root, next to Porsche.exe, so that\n\
            {PACKAGE_ROOT}/{id}/{MANIFEST} exists.\n\
         3. Install {LOADER} into the game root if it is not installed yet.\n\
         4. Start the game and select the track beside the built-in tracks.\n\
         {native_texture_note}\n\
         This package does not modify stock GameData, FEData, locale or save files.\n\
         Remove the {PACKAGE_ROOT}/{id} folder to uninstall the track.\n",
        name = metadata.name,
    )
}

pub(crate) const GEOMETRY_MARKERS: [(&str, &str); 2] = [
    ("samplers", "NFS5-CRP-SAMPLERS-1"),
    ("diffuse", "NFS5-CRP-DIFFUSE-1"),
];

fn geometry_sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{suffix}"));
    name.into()
}

pub(crate) fn geometry_bytes_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn geometry_digest(path: &Path) -> Result<String> {
    use std::fmt::Write as _;
    let mut input = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let mut hex = String::new();
    for byte in hash.finalize() {
        write!(&mut hex, "{byte:02x}").expect("String write");
    }
    Ok(hex)
}

fn verified_geometry_markers(geometry: &Path) -> Result<Vec<(&'static str, String)>> {
    if !GEOMETRY_MARKERS
        .iter()
        .any(|(suffix, _)| geometry_sidecar(geometry, suffix).is_file())
    {
        return Ok(Vec::new());
    }
    let hash = geometry_digest(geometry)?;
    let mut result = Vec::new();
    for (suffix, prefix) in GEOMETRY_MARKERS {
        let text = format!("{prefix} {hash}\n");
        let path = geometry_sidecar(geometry, suffix);
        if path
            .symlink_metadata()
            .is_ok_and(|info| info.file_type().is_file() && info.len() == text.len() as u64)
            && fs::read(&path).is_ok_and(|bytes| bytes == text.as_bytes())
        {
            result.push((suffix, text));
        }
    }
    Ok(result)
}

/// Rebind only markers valid for both the on-disk input and the actual
/// immutable snapshot that produced this output. A concurrent package swap
/// must not confer marker eligibility on an unrelated editor document.
pub(crate) fn preserve_geometry_markers_from_snapshot(
    source: &Path,
    snapshot: &[u8],
    destination: &Path,
    allow_rebind: bool,
) -> Result<()> {
    let markers = verified_geometry_markers(source)?;
    if markers.is_empty() {
        return Ok(());
    }
    let snapshot_hash = geometry_bytes_digest(snapshot);
    let hash = geometry_digest(destination)?;
    // Identity is proof even for a pipeline that may otherwise author new materials.
    if !allow_rebind && hash != snapshot_hash {
        return Ok(());
    }
    for (suffix, source_text) in markers {
        if !source_text.ends_with(&format!(" {snapshot_hash}\n")) {
            continue;
        }
        let (_, prefix) = GEOMETRY_MARKERS
            .iter()
            .find(|(kind, _)| *kind == suffix)
            .unwrap();
        fs::write(
            geometry_sidecar(destination, suffix),
            format!("{prefix} {hash}\n"),
        )?;
    }
    Ok(())
}

/// Bind the material address fields to these exact bytes, not a document ID.
fn sampler_marker(geometry: Sha256) -> String {
    use std::fmt::Write as _;
    let mut marker = String::with_capacity(85);
    marker.push_str("NFS5-CRP-SAMPLERS-1 ");
    for byte in geometry.finalize() {
        write!(&mut marker, "{byte:02x}").expect("writing to a String");
    }
    marker.push('\n');
    marker
}

pub(crate) fn write_directory(
    staged: &Path,
    id: &str,
    metadata: &Metadata,
    directory: &Path,
) -> Result<()> {
    let manifest = manifest(id, metadata, staged)?;
    for (native, name) in manifest.files() {
        fs::copy(staged.join(&native), directory.join(name))
            .with_context(|| format!("Cannot package {}", native.display()))?;
    }
    let geometry = staged.join(crate::import::package_track_path(id, ".crp"));
    for (suffix, marker) in verified_geometry_markers(&geometry)? {
        fs::write(
            geometry_sidecar(&directory.join(&manifest.resources.geometry), suffix),
            marker,
        )?;
    }
    if metadata.preserve_texture_addressing {
        let name = &manifest.resources.geometry;
        let mut file = fs::File::open(directory.join(name))?;
        let mut geometry = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            geometry.update(&buffer[..n]);
        }
        fs::write(
            directory.join(format!("{name}.samplers")),
            sampler_marker(geometry),
        )
        .context("Cannot write the geometry sampler marker")?;
    }
    let large_textures =
        fs::metadata(directory.join(&manifest.resources.textures))?.len() > CIRCUIT_TEXTURE_BUDGET;
    fs::write(directory.join(README), readme(id, metadata, large_textures))?;
    fs::write(
        directory.join(MANIFEST),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

/// Builds the archive from a validated staging snapshot.
pub fn export(
    staged: &Path,
    id: &str,
    metadata: &Metadata,
    parent: &Path,
    validation: crate::validation::ValidationReport,
) -> Result<Export> {
    validate(id, metadata)?;
    let staged = staged
        .canonicalize()
        .context("Cannot open the staged circuit")?;
    write_archive(
        &staged,
        &manifest(id, metadata, &staged)?,
        metadata,
        parent,
        validation,
    )
}

pub(crate) fn export_installed(
    staged: &Path,
    manifest: Manifest,
    metadata: &Metadata,
    parent: &Path,
    validation: crate::validation::ValidationReport,
) -> Result<Export> {
    validate(&manifest.id, metadata)?;
    write_archive(
        staged,
        &manifest.with_metadata(metadata),
        metadata,
        parent,
        validation,
    )
}

fn write_archive(
    staged: &Path,
    manifest: &Manifest,
    metadata: &Metadata,
    parent: &Path,
    validation: crate::validation::ValidationReport,
) -> Result<Export> {
    let id = &manifest.id;
    let parent = parent
        .canonicalize()
        .context("Cannot open the export directory")?;
    let manifest_bytes =
        serde_json::to_vec_pretty(manifest).context("Cannot serialize the package manifest")?;
    let manifest_value =
        serde_json::to_value(manifest).context("Cannot serialize the package manifest")?;
    let package = format!("{PACKAGE_ROOT}/{id}");
    let textures_path = staged.join(crate::import::package_track_path(id, ".fsh"));
    let large_textures = fs::metadata(&textures_path)
        .with_context(|| {
            format!(
                "The staged package is missing required resource {}",
                textures_path.display()
            )
        })?
        .len()
        > CIRCUIT_TEXTURE_BUDGET;

    let temporary =
        tempfile::NamedTempFile::new_in(&parent).context("Cannot create the package archive")?;
    let mut zip = ZipWriter::new(BufWriter::new(temporary.as_file()));
    let readme_name = if manifest
        .files()
        .any(|(_, name)| name.eq_ignore_ascii_case(README))
    {
        ALTERNATE_README
    } else {
        README
    };
    zip.add(
        &format!("{package}/{readme_name}"),
        readme(id, metadata, large_textures).as_bytes(),
    )
    .context("Cannot write the package README")?;
    zip.add(&format!("{package}/{MANIFEST}"), &manifest_bytes)
        .context("Cannot write the package manifest")?;

    let mut archived = BTreeSet::new();
    for (native, name) in manifest.files() {
        if !archived.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let path = staged.join(native);
        let mut sampler = (metadata.preserve_texture_addressing
            && name == manifest.resources.geometry)
            .then(Sha256::new);
        zip.add_file(&format!("{package}/{name}"), &path, sampler.as_mut())
            .with_context(|| {
                format!(
                    "The staged package is missing required resource {}",
                    path.display()
                )
            })?;
        if name == manifest.resources.geometry {
            for (suffix, marker) in verified_geometry_markers(&path)? {
                if suffix != "samplers" || sampler.is_none() {
                    zip.add(&format!("{package}/{name}.{suffix}"), marker.as_bytes())?;
                }
            }
        }
        if let Some(hash) = sampler {
            zip.add(
                &format!("{package}/{name}.samplers"),
                sampler_marker(hash).as_bytes(),
            )
            .context("Cannot archive the geometry sampler marker")?;
        }
    }
    let mut writer = zip.finish().context("Cannot finish the package archive")?;
    writer.flush().context("Cannot flush the package archive")?;
    drop(writer);
    temporary
        .as_file()
        .sync_all()
        .context("Cannot flush the package archive")?;
    let archive = parent.join(format!("{id}-enhanced-{}.zip", uuid::Uuid::new_v4()));
    temporary
        .persist_noclobber(&archive)
        .map_err(|error| error.error)
        .context("Cannot publish the package archive")?;
    Ok(Export {
        archive,
        track_id: id.to_owned(),
        manifest: manifest_value,
        validation,
    })
}

struct CentralEntry {
    name: Vec<u8>,
    crc: u32,
    size: u32,
    offset: u32,
}

struct ZipWriter<W> {
    writer: W,
    entries: Vec<CentralEntry>,
    offset: u32,
}

impl<W: Write> ZipWriter<W> {
    fn new(writer: W) -> Self {
        Self {
            writer,
            entries: Vec::new(),
            offset: 0,
        }
    }

    fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let size =
            u32::try_from(data.len()).context("A package file exceeds the ZIP size limit")?;
        self.start_entry(name, size, crc32(data))?;
        self.writer.write_all(data)?;
        Ok(())
    }

    /// Add a file without holding it in memory. The first pass computes the
    /// CRC and the second copies the bytes, both through a fixed-size buffer.
    fn add_file(&mut self, name: &str, path: &Path, mut hash: Option<&mut Sha256>) -> Result<()> {
        let mut file =
            fs::File::open(path).with_context(|| format!("Cannot read {}", path.display()))?;
        let length = file
            .metadata()
            .with_context(|| format!("Cannot read {}", path.display()))?
            .len();
        let size = u32::try_from(length).context("A package file exceeds the ZIP size limit")?;
        let mut buffer = [0u8; 64 * 1024];
        let mut state = !0_u32;
        let mut total = 0u64;
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            state = crc32_update(state, &buffer[..read]);
            total += read as u64;
        }
        ensure!(
            total == length,
            "The package file changed while it was being read: {}",
            path.display()
        );
        let crc = !state;
        let mut file =
            fs::File::open(path).with_context(|| format!("Cannot read {}", path.display()))?;
        self.start_entry(name, size, crc)?;
        let mut state = !0_u32;
        let mut total = 0u64;
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            state = crc32_update(state, &buffer[..read]);
            self.writer.write_all(&buffer[..read])?;
            // Hash the final stream sent to the ZIP, not the CRC pre-pass.
            if let Some(digest) = hash.as_mut() {
                digest.update(&buffer[..read]);
            }
            total += read as u64;
        }
        ensure!(
            total == length && !state == crc,
            "The package file changed while it was being read: {}",
            path.display()
        );
        Ok(())
    }

    fn start_entry(&mut self, name: &str, size: u32, crc: u32) -> Result<()> {
        ensure!(
            self.entries.len() < usize::from(u16::MAX),
            "The package has too many files for a ZIP archive"
        );
        ensure!(
            name.len() <= usize::from(u16::MAX),
            "The package file name is too long: {name}"
        );
        let offset = self.offset;
        let name = name.as_bytes();
        let next = offset
            .checked_add(30)
            .and_then(|value| value.checked_add(u32::try_from(name.len()).ok()?))
            .and_then(|value| value.checked_add(size))
            .context("The package archive exceeds the ZIP size limit")?;

        self.write_u32(0x0403_4b50)?;
        self.write_u16(20)?;
        self.write_u16(0x0800)?;
        self.write_u16(0)?;
        self.write_u16(0)?;
        self.write_u16(0x0021)?;
        self.write_u32(crc)?;
        self.write_u32(size)?;
        self.write_u32(size)?;
        self.write_u16(u16::try_from(name.len())?)?;
        self.write_u16(0)?;
        self.writer.write_all(name)?;

        self.entries.push(CentralEntry {
            name: name.to_vec(),
            crc,
            size,
            offset,
        });
        self.offset = next;
        Ok(())
    }

    fn finish(mut self) -> Result<W> {
        let start = self.offset;
        for index in 0..self.entries.len() {
            let crc = self.entries[index].crc;
            let size = self.entries[index].size;
            let offset = self.entries[index].offset;
            let name_len = u16::try_from(self.entries[index].name.len())?;
            // Fixed central header plus the UTF-8 name; no extra field or comment.
            self.offset = self
                .offset
                .checked_add(46 + u32::from(name_len))
                .context("The package archive exceeds the ZIP size limit")?;
            self.write_u32(0x0201_4b50)?;
            self.write_u16(20)?;
            self.write_u16(20)?;
            self.write_u16(0x0800)?;
            self.write_u16(0)?;
            self.write_u16(0)?;
            self.write_u16(0x0021)?;
            self.write_u32(crc)?;
            self.write_u32(size)?;
            self.write_u32(size)?;
            self.write_u16(name_len)?;
            self.write_u16(0)?;
            self.write_u16(0)?;
            self.write_u16(0)?;
            self.write_u16(0)?;
            self.write_u32(0)?;
            self.write_u32(offset)?;
            self.writer.write_all(&self.entries[index].name)?;
        }
        let size = self.offset - start;
        // The 22-byte end record counts toward the ZIP32 limit, not the directory.
        self.offset
            .checked_add(22)
            .context("The package archive exceeds the ZIP size limit")?;
        let count = u16::try_from(self.entries.len()).context("Too many package files")?;
        self.write_u32(0x0605_4b50)?;
        self.write_u16(0)?;
        self.write_u16(0)?;
        self.write_u16(count)?;
        self.write_u16(count)?;
        self.write_u32(size)?;
        self.write_u32(start)?;
        self.write_u16(0)?;
        Ok(self.writer)
    }

    fn write_u16(&mut self, value: u16) -> io::Result<()> {
        self.writer.write_all(&value.to_le_bytes())
    }

    fn write_u32(&mut self, value: u32) -> io::Result<()> {
        self.writer.write_all(&value.to_le_bytes())
    }
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

pub(crate) fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc = CRC32_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(!0, bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::validation::ValidationReport;

    fn report() -> ValidationReport {
        ValidationReport {
            publishable: true,
            error_count: 0,
            warning_count: 0,
            diagnostics: Vec::new(),
        }
    }

    fn staged() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let track = root.path().join(TRACK_DIR);
        fs::create_dir_all(&track).unwrap();
        for name in [
            "test_oval.crp",
            "test_oval.fsh",
            "test_oval.edg",
            "test_oval.env",
            "test_oval.map",
            "test_oval_fstart.scn",
            "test_oval_bstart.scn",
            "test_oval_cameras.scn",
        ] {
            fs::write(track.join(name), name.as_bytes()).unwrap();
        }
        let work = track.join("racer/work");
        fs::create_dir_all(&work).unwrap();
        for backwards in [false, true] {
            fs::write(
                root.path()
                    .join(crate::circuit::line_path("test_oval", backwards)),
                line_bytes(backwards),
            )
            .unwrap();
        }
        for extension in crate::circuit::SKY_EXTENSIONS {
            let path = root
                .path()
                .join(crate::circuit::sky_path("test_oval", extension));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("sky {extension}").as_bytes()).unwrap();
        }
        root
    }

    fn line_bytes(backwards: bool) -> Vec<u8> {
        let mut bytes = 1u32.to_le_bytes().to_vec();
        for step in 0..3 {
            let offset = (step as f32 + u8::from(backwards) as f32) * 10.0;
            bytes.extend(offset.to_le_bytes());
            bytes.extend((offset + 1.0).to_le_bytes());
        }
        bytes
    }

    fn metadata(name: &str) -> Metadata {
        Metadata {
            name: name.to_owned(),
            version: Some("2.3".to_owned()),
            author: Some("Circuit Author".to_owned()),
            track_type: None,
            accelerate_rendering: None,
            preserve_texture_addressing: false,
        }
    }

    pub(crate) fn zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Vec::new());
        for (path, data) in entries {
            zip.add(path, data).unwrap();
        }
        zip.finish().unwrap()
    }

    pub(crate) fn unzip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let end = bytes.len() - 22;
        assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
        let count = u16::from_le_bytes(bytes[end + 10..end + 12].try_into().unwrap()) as usize;
        let directory_size =
            u32::from_le_bytes(bytes[end + 12..end + 16].try_into().unwrap()) as usize;
        let start = u32::from_le_bytes(bytes[end + 16..end + 20].try_into().unwrap()) as usize;
        assert!(count > 0);
        assert_eq!(start.checked_add(directory_size), Some(end));
        let mut at = start;
        let mut entries = Vec::new();
        for _ in 0..count {
            assert_eq!(&bytes[at..at + 4], b"PK\x01\x02");
            let crc = u32::from_le_bytes(bytes[at + 16..at + 20].try_into().unwrap());
            let size = u32::from_le_bytes(bytes[at + 24..at + 28].try_into().unwrap()) as usize;
            let name_len = u16::from_le_bytes(bytes[at + 28..at + 30].try_into().unwrap()) as usize;
            let extra = u16::from_le_bytes(bytes[at + 30..at + 32].try_into().unwrap()) as usize;
            let comment = u16::from_le_bytes(bytes[at + 32..at + 34].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(bytes[at + 42..at + 46].try_into().unwrap()) as usize;
            let name = std::str::from_utf8(&bytes[at + 46..at + 46 + name_len])
                .unwrap()
                .to_owned();
            let local = offset;
            assert_eq!(&bytes[local..local + 4], b"PK\x03\x04");
            let local_name =
                u16::from_le_bytes(bytes[local + 26..local + 28].try_into().unwrap()) as usize;
            let local_extra =
                u16::from_le_bytes(bytes[local + 28..local + 30].try_into().unwrap()) as usize;
            assert_eq!(&bytes[local + 30..local + 30 + local_name], name.as_bytes());
            assert_eq!(&bytes[local + 14..local + 18], &crc.to_le_bytes());
            let data = local + 30 + local_name + local_extra;
            assert_eq!(crc32(&bytes[data..data + size]), crc, "{name}");
            entries.push((name, bytes[data..data + size].to_vec()));
            at += 46 + name_len + extra + comment;
        }
        assert_eq!(at, end);
        entries
    }

    #[test]
    fn crc32_matches_the_reference_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn sampler_marker_matches_the_shipped_crp_in_zip_and_published_directory() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let crp = staged.path().join(TRACK_DIR).join("test_oval.crp");
        // SHA-256 reference vector longer than a streaming buffer.
        fs::write(&crp, vec![b'a'; 1_000_000]).unwrap();
        fs::write(crp.with_extension("crp.samplers"), b"stale").unwrap();
        let expected = b"NFS5-CRP-SAMPLERS-1 cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0\n";
        const MARKER: &str = "test_oval.crp.samplers";
        for enabled in [false, true] {
            let mut options = metadata("Test Oval");
            options.preserve_texture_addressing = enabled;
            let pending = tempfile::tempdir_in(parent.path()).unwrap();
            write_directory(staged.path(), "test_oval", &options, pending.path()).unwrap();
            let root = parent.path().join(format!("published-{enabled}"));
            let dest = root.join(PACKAGE_ROOT).join("test_oval");
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            crate::file_transaction::publish_snapshot(pending.path(), &dest).unwrap();
            let reopened = crate::import::Installation::discover(&root).unwrap();
            assert!(reopened.track("test_oval").is_some());
            let dir_manifest = fs::read_to_string(dest.join(MANIFEST)).unwrap();
            Manifest::parse(&dir_manifest).unwrap();
            let archive = export(
                staged.path(),
                "test_oval",
                &options,
                parent.path(),
                report(),
            )
            .unwrap();
            assert_eq!(archive.manifest["schema"], 1);
            let entries = unzip(&fs::read(archive.archive).unwrap());
            assert_eq!(entries.len(), fs::read_dir(&dest).unwrap().count());
            for (path, bytes) in entries {
                let file = path.strip_prefix("CustomTracks/test_oval/").unwrap();
                assert_eq!(bytes, fs::read(dest.join(file)).unwrap(), "{file}");
            }
            assert_eq!(
                fs::read(&crp).unwrap(),
                fs::read(dest.join("test_oval.crp")).unwrap()
            );
            assert_eq!(dest.join(MARKER).exists(), enabled);
            assert_eq!(
                fs::read_to_string(dest.join(README))
                    .unwrap()
                    .contains("NFS5-CRP-SAMPLERS-1"),
                enabled
            );
            if enabled {
                assert_eq!(fs::read(dest.join(MARKER)).unwrap(), expected);
            }
        }
    }

    #[test]
    #[ignore = "requires TRACK_EDITOR_TEST_CRP with a known-good adjacent .samplers marker"]
    fn sampler_marker_matches_external_loader_fixture() {
        let crp = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_CRP").unwrap());
        let mut marker_path = crp.as_os_str().to_owned();
        marker_path.push(".samplers");
        let expected = fs::read(marker_path).unwrap();
        assert_eq!(expected.len(), 85);
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let mut options = metadata("Test Oval");
        options.preserve_texture_addressing = true;
        fs::copy(crp, staged.path().join(TRACK_DIR).join("test_oval.crp")).unwrap();
        write_directory(staged.path(), "test_oval", &options, parent.path()).unwrap();
        assert_eq!(
            fs::read(parent.path().join("test_oval.crp.samplers")).unwrap(),
            expected
        );
        let archive = export(
            staged.path(),
            "test_oval",
            &options,
            parent.path(),
            report(),
        )
        .unwrap();
        let entries = unzip(&fs::read(archive.archive).unwrap());
        let entry = entries
            .iter()
            .find(|(name, _)| name == "CustomTracks/test_oval/test_oval.crp.samplers")
            .unwrap();
        assert_eq!(entry.1, expected);
    }

    #[test]
    fn installed_sampler_marker_uses_the_declared_name_and_final_snapshot() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let mut options = metadata("Test Oval");
        options.preserve_texture_addressing = true;
        let mut source = manifest("test_oval", &options, staged.path()).unwrap();
        source.resources.geometry = "Authored-Road.CRP".to_owned();
        let source = Manifest::parse(&serde_json::to_string(&source).unwrap()).unwrap();
        fs::write(staged.path().join(TRACK_DIR).join("test_oval.crp"), b"abc").unwrap();
        let zip =
            export_installed(staged.path(), source, &options, parent.path(), report()).unwrap();
        let entries = unzip(&fs::read(zip.archive).unwrap());
        let marker = entries
            .iter()
            .filter(|(name, _)| name.ends_with(".samplers"))
            .collect::<Vec<_>>();
        assert_eq!(marker.len(), 1);
        assert_eq!(
            marker[0].0,
            "CustomTracks/test_oval/Authored-Road.CRP.samplers"
        );
        assert_eq!(marker[0].1, b"NFS5-CRP-SAMPLERS-1 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n");
    }

    #[test]
    fn zip32_limit_includes_the_directory_and_end_record() {
        // Simulate the end of a large payload without allocating it.
        let finish = |start| {
            let mut zip = ZipWriter::new(Vec::new());
            zip.add("a", b"").unwrap();
            zip.offset = start;
            zip.finish()
        };
        let last_start = u32::MAX - (46 + 1 + 22);
        finish(last_start).unwrap();
        assert!(finish(last_start + 1).is_err());
        assert!(finish(u32::MAX - 46).is_err());
    }

    #[test]
    fn export_writes_the_contract_layout_without_a_loader_binary() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let export = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .unwrap();
        assert_eq!(export.track_id, "test_oval");
        assert_eq!(export.manifest["schema"], 1);
        assert_eq!(export.manifest["id"], "test_oval");
        assert_eq!(export.manifest["name"], "Test Oval");
        assert_eq!(export.manifest["version"], "2.3");
        assert_eq!(export.manifest["author"], "Circuit Author");
        assert_eq!(export.manifest["resources"]["geometry"], "test_oval.crp");
        assert_eq!(
            export.manifest["resources"]["start_backward"],
            "test_oval_bstart.scn"
        );
        assert_eq!(
            export.manifest["resources"]["racing_line_forward"],
            "test_oval0.lsp"
        );
        assert_eq!(
            export.manifest["resources"]["racing_line_backward"],
            "test_oval1.lsp"
        );
        assert_eq!(
            export.manifest["resources"]["sky_textures"],
            "test_oval_sky.fsh"
        );
        assert_eq!(
            export.manifest["resources"]["sky_geometry"],
            "test_oval_sky.bin"
        );
        assert_eq!(
            export.manifest["resources"]["sky_config"],
            "test_oval_sky.txt"
        );

        let entries = unzip(&fs::read(&export.archive).unwrap());
        let expected = [
            "README.txt",
            "manifest.json",
            "test_oval.crp",
            "test_oval.fsh",
            "test_oval.edg",
            "test_oval.env",
            "test_oval.map",
            "test_oval_cameras.scn",
            "test_oval_fstart.scn",
            "test_oval_bstart.scn",
            "test_oval0.lsp",
            "test_oval1.lsp",
            "test_oval_sky.fsh",
            "test_oval_sky.bin",
            "test_oval_sky.txt",
        ]
        .map(|name| format!("CustomTracks/test_oval/{name}"));
        assert_eq!(entries.len(), expected.len());
        let names: BTreeSet<_> = entries.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, expected.iter().map(String::as_str).collect());
        for (native, name) in manifest("test_oval", &metadata("Test Oval"), staged.path())
            .unwrap()
            .files()
        {
            let path = format!("CustomTracks/test_oval/{name}");
            let (_, bytes) = entries.iter().find(|(entry, _)| *entry == path).unwrap();
            assert_eq!(
                *bytes,
                fs::read(staged.path().join(native)).unwrap(),
                "{path}"
            );
        }
        assert!(
            entries
                .iter()
                .find(|(name, _)| name == "CustomTracks/test_oval/README.txt")
                .unwrap()
                .1
                .windows(LOADER.len())
                .any(|window| window == LOADER.as_bytes())
        );
        let readme = std::str::from_utf8(
            &entries
                .iter()
                .find(|(name, _)| name == "CustomTracks/test_oval/README.txt")
                .unwrap()
                .1,
        )
        .unwrap();
        assert!(readme.contains("NFS5 Enhanced"), "{readme}");
        assert!(readme.contains("schema 1"), "{readme}");
        assert!(
            readme.contains("Extract this archive into the game root"),
            "{readme}"
        );
        let saved: serde_json::Value = serde_json::from_slice(
            &entries
                .iter()
                .find(|(name, _)| name == "CustomTracks/test_oval/manifest.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(saved, export.manifest);
    }

    #[test]
    fn acceleration_preference_is_serialized_and_documented() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        for enabled in [true, false] {
            let mut metadata = metadata("Test Oval");
            metadata.accelerate_rendering = Some(enabled);
            let export = export(
                staged.path(),
                "test_oval",
                &metadata,
                parent.path(),
                report(),
            )
            .unwrap();
            assert_eq!(export.manifest["accelerate_rendering"], enabled);
            let entries = unzip(&fs::read(&export.archive).unwrap());
            let saved: serde_json::Value = serde_json::from_slice(
                &entries
                    .iter()
                    .find(|(name, _)| name == "CustomTracks/test_oval/manifest.json")
                    .unwrap()
                    .1,
            )
            .unwrap();
            assert_eq!(saved["accelerate_rendering"], enabled);
            let readme = std::str::from_utf8(
                &entries
                    .iter()
                    .find(|(name, _)| name == "CustomTracks/test_oval/README.txt")
                    .unwrap()
                    .1,
            )
            .unwrap();
            assert!(
                readme.contains("`accelerate_rendering` package preference"),
                "{readme}"
            );
            assert!(
                readme.contains("accelerate-custom-track-rendering"),
                "{readme}"
            );
        }
    }

    #[test]
    fn omitted_acceleration_preference_keeps_the_manifest_shape() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let export = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .unwrap();
        assert!(export.manifest.get("accelerate_rendering").is_none());
        let entries = unzip(&fs::read(&export.archive).unwrap());
        let readme = std::str::from_utf8(
            &entries
                .iter()
                .find(|(name, _)| name == "CustomTracks/test_oval/README.txt")
                .unwrap()
                .1,
        )
        .unwrap();
        assert!(!readme.contains("accelerate_rendering"), "{readme}");
    }

    #[test]
    fn repeated_exports_are_identical_and_keep_the_identity() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let first = export(
            staged.path(),
            "test_oval",
            &metadata("First Name"),
            parent.path(),
            report(),
        )
        .unwrap();
        let second = export(
            staged.path(),
            "test_oval",
            &metadata("Second Name"),
            parent.path(),
            report(),
        )
        .unwrap();
        assert_ne!(first.archive, second.archive);
        assert_eq!(first.manifest["id"], second.manifest["id"]);
        assert_eq!(first.manifest["name"], "First Name");
        assert_eq!(second.manifest["name"], "Second Name");
        let first_names = unzip(&fs::read(&first.archive).unwrap())
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        let second_names = unzip(&fs::read(second.archive).unwrap())
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        assert_eq!(first_names, second_names);

        let repeat = export(
            staged.path(),
            "test_oval",
            &metadata("First Name"),
            parent.path(),
            report(),
        )
        .unwrap();
        assert_eq!(
            fs::read(&first.archive).unwrap(),
            fs::read(&repeat.archive).unwrap()
        );
    }

    #[test]
    fn invalid_metadata_is_rejected_before_writing() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let cases = [
            ("", "Display name"),
            ("  Padded", "whitespace"),
            ("Twenty characters ok?", "limit"),
            ("Abc\u{7}", "circuit list"),
        ];
        for (name, expected) in cases {
            let error = export(
                staged.path(),
                "test_oval",
                &metadata(name),
                parent.path(),
                report(),
            )
            .err()
            .unwrap();
            assert!(
                format!("{error:#}").contains(expected),
                "{name:?}: {error:#}"
            );
        }
        let mut long_version = metadata("Test Oval");
        long_version.version = Some("v".repeat(MAX_VERSION_LEN + 1));
        assert!(
            export(
                staged.path(),
                "test_oval",
                &long_version,
                parent.path(),
                report()
            )
            .is_err()
        );
        let mut long_author = metadata("Test Oval");
        long_author.author = Some("a".repeat(MAX_AUTHOR_LEN + 1));
        assert!(
            export(
                staged.path(),
                "test_oval",
                &long_author,
                parent.path(),
                report()
            )
            .is_err()
        );
        let reserved = export(
            staged.path(),
            "con",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .err()
        .unwrap();
        assert!(
            format!("{reserved:#}").contains("reserved Windows device name"),
            "{reserved:#}"
        );
        assert!(
            export(
                staged.path(),
                &"a".repeat(20),
                &metadata("Test Oval"),
                parent.path(),
                report()
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn missing_required_resource_keeps_the_archive_unwritten() {
        let staged = staged();
        fs::remove_file(staged.path().join(TRACK_DIR).join("test_oval.edg")).unwrap();
        let parent = tempfile::tempdir().unwrap();
        let error = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("test_oval.edg"), "{error:#}");
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn both_racing_lines_are_copied_from_the_staged_package() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        let export = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .unwrap();
        let entries = unzip(&fs::read(&export.archive).unwrap());
        for backwards in [false, true] {
            let name = format!(
                "CustomTracks/test_oval/test_oval{}.lsp",
                u8::from(backwards)
            );
            let bytes = entries
                .iter()
                .find(|(entry, _)| *entry == name)
                .unwrap_or_else(|| panic!("{name} is missing from the archive"))
                .1
                .clone();
            assert_eq!(bytes, line_bytes(backwards), "{name}");
        }
        assert!(
            entries.iter().all(|(name, _)| !name.contains("racer/work")),
            "{entries:?}"
        );
    }

    #[test]
    fn a_package_without_racing_lines_is_reported_incomplete() {
        let staged = staged();
        fs::remove_file(
            staged
                .path()
                .join(crate::circuit::line_path("test_oval", false)),
        )
        .unwrap();
        let parent = tempfile::tempdir().unwrap();
        let error = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("test_oval0.lsp"), "{error:#}");
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }

    #[test]
    fn optional_metadata_is_omitted_and_cameras_are_optional() {
        let staged = staged();
        fs::remove_file(staged.path().join(TRACK_DIR).join("test_oval_cameras.scn")).unwrap();
        let parent = tempfile::tempdir().unwrap();
        let export = export(
            staged.path(),
            "test_oval",
            &Metadata {
                name: "Test Oval".to_owned(),
                version: Some(String::new()),
                author: None,
                track_type: None,
                accelerate_rendering: None,
                preserve_texture_addressing: false,
            },
            parent.path(),
            report(),
        )
        .unwrap();
        assert!(export.manifest.get("version").is_none());
        assert!(export.manifest.get("author").is_none());
        assert!(export.manifest["resources"].get("cameras").is_none());
    }

    #[test]
    fn the_sky_group_ships_whole_or_not_at_all() {
        let staged = staged();
        let parent = tempfile::tempdir().unwrap();
        for extension in crate::circuit::SKY_EXTENSIONS {
            fs::remove_file(
                staged
                    .path()
                    .join(crate::circuit::sky_path("test_oval", extension)),
            )
            .unwrap();
        }
        let export = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .unwrap();
        for key in ["sky_textures", "sky_geometry", "sky_config"] {
            assert!(
                export.manifest["resources"].get(key).is_none(),
                "{key} is declared for a circuit without a sky"
            );
        }
        let names = unzip(&fs::read(&export.archive).unwrap())
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        assert!(
            names.iter().all(|name| !name.contains("_sky.")),
            "{names:?}"
        );
    }

    #[test]
    fn a_partial_sky_group_keeps_the_archive_unwritten() {
        let staged = staged();
        fs::remove_file(
            staged
                .path()
                .join(crate::circuit::sky_path("test_oval", "bin")),
        )
        .unwrap();
        let parent = tempfile::tempdir().unwrap();
        let error = export(
            staged.path(),
            "test_oval",
            &metadata("Test Oval"),
            parent.path(),
            report(),
        )
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("test_oval.bin"), "{error:#}");
        assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
    }
}
