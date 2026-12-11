//! Pre-publication validation of a prepared circuit package.
//!
//! The validator is deliberately read-only with respect to game installations. It
//! collects every finding into a serializable report, keeps repeated continuity
//! findings bounded, and blocks publication on errors.

use crate::{
    circuit::{self, Slice},
    circuit_gameplay::{Direction, Gameplay, PreparedGameplay, contains},
    circuit_registration::{
        CATALOGUE, ENHANCED_LOCALE, LOCALE, RECORDS, SELECTOR_OFFSET, Target, display_name,
    },
    collision_edges::{CollisionEdges, EffectiveEdge},
    fsh_export::{
        CIRCUIT_TEXTURE_BUDGET, CIRCUIT_TEXTURE_COMFORT_DIMENSION, ENHANCED_MAX_DIMENSION,
        MAX_BLOCK_SIZE, MAX_FSH_DIMENSION,
    },
};
use anyhow::{Context, Result};
use glam::{Vec2, Vec3};
use nfs_assets::{GamePaths, mesh::article_parts, track::TrackAssets};
use nfs_formats::{
    ais::RacingLine,
    career::parse_track_table,
    crp::{Crp, tags},
    edg::EdgeFile,
    fsh::Fsh,
    loc::LocTable,
    refpack::maybe_decompress,
    scn::{ElementKind, Scene},
};
use nfs_physics::collision::TriangleGrid;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// Distance between dense route samples.
const SAMPLE_SPACING: f32 = 0.75;
/// Upper bound on dense route samples for very long routes.
const MAX_SAMPLES: usize = 24_000;
/// Upper bound on continuity diagnostics per code in one report.
const MAX_PER_CODE: usize = 24;
/// Match tolerance for a barrier record placed exactly on the section edge.
const BARRIER_MATCH: f32 = 0.75;
/// How far outside the road edge a wall may sit and still bound the section.
/// Stock tracks keep their walls on the shoulder rather than on the edge, so a
/// corridor is required; the wall must still cross the outward ray at every
/// sampled point of the section.
const BARRIER_CORRIDOR: f32 = 12.0;
/// When more than this share of checked section sides has no wall in the
/// corridor, the wall file does not follow the route at all. The package then
/// keeps its own walls, which the engine rebuilds from the track mesh, so the
/// finding is a single warning instead of per-section errors.
const BARRIER_ROUTE_SHARE: f32 = 0.25;
/// Height difference up to which an EDG record still counts as the section wall.
const BARRIER_HEIGHT: f32 = 3.0;
/// Cell size of the coarse segment index used by the barrier check.
const BARRIER_CELL: f32 = 16.0;
/// Height the start grid adds above the road when placing a car.
const GRID_SPAWN_LIFT: f32 = 0.5;
/// Default racer count used by the generator when no explicit count is supplied.
pub const DEFAULT_RACER_COUNT: usize = 8;
/// Largest supported start-grid request.
pub const MAX_RACER_COUNT: usize = 64;
/// Maximum supported EDG record count.
const MAX_EDG_RECORDS: usize = 65_535;
/// Maximum supported SCN element count.
const MAX_SCN_ELEMENTS: usize = 65_535;
/// Vertical tolerance between a route sample and its collision patch.
const HEIGHT_TOLERANCE: f32 = 0.5;
/// Vertical tolerance between a route sample and the visual road.
const VISUAL_TOLERANCE: f32 = 0.35;

const REPORT_RESOURCE: &str = "validation/report.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

/// One structured validation finding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Stable machine-readable identifier.
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// Catalogue, scene, or other record identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// Number of repeated findings represented by this diagnostic.
    pub count: usize,
}

impl Diagnostic {
    pub fn new(severity: Severity, code: &str, message: impl Into<String>) -> Self {
        Self {
            severity,
            code: code.to_owned(),
            message: message.into(),
            location: None,
            resource: None,
            object: None,
            record_id: None,
            edge_id: None,
            sample_index: None,
            measured: None,
            expected: None,
            suggestion: None,
            count: 1,
        }
    }

    pub fn error(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    pub fn warning(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, message)
    }

    pub fn at(mut self, location: [f32; 3]) -> Self {
        self.location = Some(location);
        self
    }

    pub fn resource(mut self, resource: impl Into<String>) -> Self {
        self.resource = Some(resource.into());
        self
    }

    pub fn object(mut self, object: impl Into<String>) -> Self {
        self.object = Some(object.into());
        self
    }

    pub fn record(mut self, record_id: impl Into<String>) -> Self {
        self.record_id = Some(record_id.into());
        self
    }

    pub fn edge(mut self, edge_id: usize) -> Self {
        self.edge_id = Some(edge_id);
        self
    }

    pub fn sample(mut self, sample_index: usize) -> Self {
        self.sample_index = Some(sample_index);
        self
    }

    pub fn measured(mut self, measured: f32) -> Self {
        self.measured = Some(measured);
        self
    }

    pub fn expected(mut self, expected: f32) -> Self {
        self.expected = Some(expected);
        self
    }

    pub fn suggest(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }
}

/// The complete validation result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub publishable: bool,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<Diagnostic>,
}

impl ValidationReport {
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "publishable": self.publishable,
            "error_count": self.error_count,
            "warning_count": self.warning_count,
            "codes": self.diagnostics.iter().map(|entry| entry.code.clone()).collect::<BTreeSet<_>>(),
        })
    }

    /// Appends another report's diagnostics, for example an installation-level
    /// identity check that runs after the package preflight.
    pub fn merge(&mut self, other: Self) {
        self.diagnostics.extend(other.diagnostics);
        self.error_count += other.error_count;
        self.warning_count += other.warning_count;
        self.publishable = self.error_count == 0;
    }

    /// Errors grouped by code, most frequent first, for a one-line summary.
    pub fn code_summary(&self) -> String {
        let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
        for diagnostic in self
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
        {
            *totals.entry(diagnostic.code.as_str()).or_default() += diagnostic.count;
        }
        let mut totals: Vec<_> = totals.into_iter().collect();
        totals.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
        totals
            .into_iter()
            .take(6)
            .map(|(code, count)| format!("{code} ×{count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Error returned by the publish gate while keeping the prepared package on disk.
#[derive(Debug)]
pub struct ValidationFailed {
    pub report: ValidationReport,
    pub package: PathBuf,
}

impl std::fmt::Display for ValidationFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Track package validation found {} error(s)",
            self.report.error_count
        )?;
        let summary = self.report.code_summary();
        if !summary.is_empty() {
            write!(formatter, ": {summary}")?;
        }
        write!(
            formatter,
            "; the prepared package is at {} (see {REPORT_RESOURCE})",
            self.package.display()
        )
    }
}

impl std::error::Error for ValidationFailed {}

impl ValidationFailed {
    pub fn new(report: ValidationReport, package: PathBuf) -> Self {
        Self { report, package }
    }
}

/// A visual triangle used by the static visual-road check.
#[derive(Clone, Debug)]
pub struct VisualTriangle {
    pub asset: String,
    pub points: [Vec3; 3],
}

/// Everything the validator needs for one prepared package.
pub struct PackageInput<'a> {
    pub root: &'a Path,
    pub track_id: &'a str,
    pub circuit: Option<&'a crate::circuit::Circuit>,
    pub slices: &'a [Slice],
    pub gameplay: Option<&'a Gameplay>,
    pub prepared: Option<&'a PreparedGameplay>,
    /// Installation holding the template/current track used to build collision geometry.
    pub source_installation: Option<&'a Path>,
    pub source_track_id: Option<&'a str>,
    /// The primary registration target, when the package registers a new circuit.
    pub primary_target: Option<&'a Target>,
    pub targets: &'a [Target],
    pub racer_count: usize,
    /// Test hook: use this collision grid instead of loading one from the package.
    pub collision: Option<&'a TriangleGrid>,
    /// Test hook: use these visual triangles instead of the package CRP.
    pub visual: Option<&'a [VisualTriangle]>,
}

// The qualified path above keeps `Circuit` in one place for readers of the public input.

/// The grid slot a racer starts in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSlot {
    pub index: usize,
    pub slice: usize,
    pub side: bool,
    pub position: Vec3,
}

/// Which files a prepared tree is expected to contain.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResourceScope {
    /// An editable track snapshot without circuit gameplay files.
    Track,
    /// A staged circuit package: scenes, both racing lines, gameplay resources.
    Circuit,
    /// The resources a loader package ships: geometry, textures, edges, the
    /// start scenes and both racing lines. Registration data stays in the editor.
    Distributable,
}

/// Validate a prepared package and return all findings.
pub fn validate(input: &PackageInput<'_>) -> ValidationReport {
    validate_inner(input)
}

/// Validate only the files a distributable loader package contains.
///
/// The archive carries `CustomTracks/<track-id>/` resources, both racing lines
/// included; it has no route metadata, catalogue or locale overlay. Route-relative
/// gameplay checks stay in the staging preflight, where the editor generated the
/// package from that route. Registration identity is checked separately by
/// [`validate_stock_identity`].
pub fn validate_distributable(input: &PackageInput<'_>) -> ValidationReport {
    let mut builder = Builder::default();
    check_resources(
        &mut builder,
        input.root,
        input.track_id,
        ResourceScope::Distributable,
    );
    builder.finish()
}

fn validate_inner(input: &PackageInput<'_>) -> ValidationReport {
    let mut builder = Builder::default();
    let circuit_package = input.circuit.is_some() || !input.slices.is_empty();
    let scope = if circuit_package {
        ResourceScope::Circuit
    } else {
        ResourceScope::Track
    };
    check_resources(&mut builder, input.root, input.track_id, scope);

    let edges = read_edges(input.root, input.track_id, &mut builder);

    let owned_collision = if input.slices.is_empty() || input.collision.is_some() {
        None
    } else {
        match load_collision(input) {
            Ok(grid) => Some(grid),
            Err(error) => {
                builder.push(
                    Diagnostic::error(
                        "collision_unavailable",
                        format!("Cannot build the collision grid: {error:#}"),
                    )
                    .resource(format!("GameData/Track/{}.crp", input.track_id))
                    .suggest("Verify the generated CRP and its material table"),
                );
                None
            }
        }
    };
    let collision = input.collision.or(owned_collision.as_ref());

    if let (Some(gameplay), Some(prepared)) = (input.gameplay, input.prepared) {
        if !input.slices.is_empty() {
            check_route(&mut builder, input.slices, gameplay, collision);
            check_barriers(&mut builder, input.slices, gameplay, edges.as_ref());
            check_grid(
                &mut builder,
                input.slices,
                gameplay,
                prepared,
                input.racer_count,
                collision,
                edges.as_ref(),
            );
            check_lines(
                &mut builder,
                input.root,
                input.track_id,
                input.slices,
                prepared,
                edges.as_ref(),
            );
            check_start_scenes(
                &mut builder,
                input.root,
                input.track_id,
                input.slices,
                prepared,
            );
            if input
                .circuit
                .is_some_and(|circuit| circuit.use_imported_road)
            {
                match input.visual {
                    Some(visual) => check_visual(&mut builder, input.slices, visual),
                    None => match read_visual_triangles(input.root, input.track_id) {
                        Ok(visual) => check_visual(&mut builder, input.slices, &visual),
                        Err(error) => builder.push(
                            Diagnostic::error(
                                "visual_unavailable",
                                format!("Cannot read the staged visual road: {error:#}"),
                            )
                            .resource(format!("GameData/Track/{}.crp", input.track_id)),
                        ),
                    },
                }
            }
        }
    }

    check_registration(&mut builder, input.root, input.track_id);

    let mut targets = Vec::new();
    if let Some(target) = input.primary_target {
        targets.push(target);
    }
    targets.extend(input.targets.iter());
    for target in targets {
        check_registration_target(&mut builder, target, input.track_id);
    }

    builder.finish()
}

/// Validate registration targets without writing any file.
pub fn validate_registration_targets(id: &str, targets: &[Target]) -> ValidationReport {
    let mut builder = Builder::default();
    for target in targets {
        check_registration_target(&mut builder, target, id);
    }
    builder.finish()
}

/// Check a package identity and display name against an installation catalogue.
///
/// Unlike [`check_registration_target`], this does not scan `GameData/Track`, so
/// it is safe for a staged package that already contains the circuit's own
/// resources. The loader reports a stock identity as an error and a duplicate
/// display name as a warning.
pub fn validate_stock_identity(id: &str, name: &str, installation: &Path) -> ValidationReport {
    let mut builder = Builder::default();
    check_stock_identity(&mut builder, id, name, installation);
    builder.finish()
}

fn check_stock_identity(builder: &mut Builder, id: &str, name: &str, installation: &Path) {
    let root = match installation.canonicalize() {
        Ok(root) => root,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_target_unreadable",
                    format!(
                        "Cannot open the source installation {}: {error}",
                        installation.display()
                    ),
                )
                .resource(installation.display().to_string()),
            );
            return;
        }
    };
    let catalogue_path = root.join(CATALOGUE);
    let catalogue = match fs::read(&catalogue_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_target_unreadable",
                    format!("Cannot read {}: {error}", catalogue_path.display()),
                )
                .resource(CATALOGUE),
            );
            return;
        }
    };
    let entries = match parse_track_table(&catalogue) {
        Ok(entries) => entries,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_invalid",
                    format!("Cannot parse {}: {error}", catalogue_path.display()),
                )
                .resource(CATALOGUE),
            );
            return;
        }
    };
    // A staged circuit appends its own record to the source catalogue. Subtract
    // that record before deciding whether the ID is a stock collision, so a
    // normal package does not conflict with itself.
    let own = crate::circuit_registration::registrations(&root)
        .map(|entries| {
            entries
                .iter()
                .any(|entry| entry.directory.as_os_str().is_empty())
        })
        .unwrap_or(false);
    let occurrences = entries
        .iter()
        .filter(|entry| entry.file.eq_ignore_ascii_case(id))
        .count();
    if occurrences.saturating_sub(usize::from(own)) > 0 {
        // The catalogue also holds rows the editor appended for earlier custom
        // circuits, so a match is not proof of a built-in conflict. The loader
        // rejects a package whose identity belongs to a built-in circuit.
        builder.push(
            Diagnostic::warning(
                "registration_duplicate_track_file",
                format!(
                    "The source catalogue already includes {id}; the loader rejects the package if a built-in circuit uses this identity"
                ),
            )
            .resource(CATALOGUE)
            .record(id),
        );
    }
    for entry in &entries {
        if own && entry.file.eq_ignore_ascii_case(id) {
            continue;
        }
        if entry.display_name.eq_ignore_ascii_case(name) {
            builder.push(
                Diagnostic::warning(
                    "registration_duplicate_name",
                    format!(
                        "The display name {name:?} matches built-in track {}",
                        entry.file
                    ),
                )
                .resource(CATALOGUE)
                .record(entry.file.clone())
                .object(name.to_owned()),
            );
        }
    }
}

/// Persist the report beside the prepared resources.
pub fn write_report(root: &Path, report: &ValidationReport) -> Result<()> {
    let path = root.join(REPORT_RESOURCE);
    fs::create_dir_all(path.parent().context("Invalid validation path")?)?;
    fs::write(&path, serde_json::to_vec_pretty(report)?)
        .with_context(|| format!("Cannot write {}", path.display()))
}

/// Read a report written into a package, when present.
pub fn read_report(root: &Path) -> Option<ValidationReport> {
    let bytes = fs::read(root.join(REPORT_RESOURCE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[derive(Default)]
struct Builder {
    diagnostics: Vec<Diagnostic>,
    per_code: BTreeMap<(Severity, String), usize>,
    overflow: BTreeMap<(Severity, String), usize>,
}

impl Builder {
    fn push(&mut self, mut diagnostic: Diagnostic) {
        let key = (diagnostic.severity, diagnostic.code.clone());
        let seen = self.per_code.entry(key.clone()).or_default();
        if *seen >= MAX_PER_CODE {
            *self.overflow.entry(key).or_default() += diagnostic.count;
            return;
        }
        let location = diagnostic
            .location
            .map(|point| point.map(|axis| axis.round()));
        if let Some(existing) = self.diagnostics.iter_mut().find(|existing| {
            existing.severity == diagnostic.severity
                && existing.code == diagnostic.code
                && existing.resource == diagnostic.resource
                && existing.object == diagnostic.object
                && existing.record_id == diagnostic.record_id
                && existing.edge_id == diagnostic.edge_id
                && existing.sample_index == diagnostic.sample_index
                && existing
                    .location
                    .map(|point| point.map(|axis| axis.round()))
                    == location
        }) {
            existing.count += diagnostic.count;
            return;
        }
        *seen += diagnostic.count;
        if diagnostic.count > 1 && diagnostic.message.contains("{count}") {
            diagnostic.message = diagnostic
                .message
                .replace("{count}", &diagnostic.count.to_string());
        }
        self.diagnostics.push(diagnostic);
    }

    fn finish(mut self) -> ValidationReport {
        for ((severity, code), count) in self.overflow {
            let mut diagnostic = Diagnostic::new(
                severity,
                &format!("{code}_summarized"),
                format!("{count} additional {code} findings were summarized"),
            );
            diagnostic.count = count;
            self.diagnostics.push(diagnostic);
        }
        self.diagnostics.sort_by(|left, right| {
            left.severity
                .cmp(&right.severity)
                .then_with(|| left.resource.cmp(&right.resource))
                .then_with(|| compare_locations(left.location, right.location))
                .then_with(|| left.record_id.cmp(&right.record_id))
                .then_with(|| left.edge_id.cmp(&right.edge_id))
                .then_with(|| left.code.cmp(&right.code))
        });
        let error_count = self
            .diagnostics
            .iter()
            .filter(|entry| entry.severity == Severity::Error)
            .map(|entry| entry.count)
            .sum();
        let warning_count = self
            .diagnostics
            .iter()
            .filter(|entry| entry.severity == Severity::Warning)
            .map(|entry| entry.count)
            .sum();
        ValidationReport {
            publishable: error_count == 0,
            error_count,
            warning_count,
            diagnostics: self.diagnostics,
        }
    }
}

fn compare_locations(left: Option<[f32; 3]>, right: Option<[f32; 3]>) -> std::cmp::Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left[0]
            .total_cmp(&right[0])
            .then_with(|| left[1].total_cmp(&right[1]))
            .then_with(|| left[2].total_cmp(&right[2])),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn check_resources(builder: &mut Builder, root: &Path, id: &str, scope: ResourceScope) {
    let track_dir = Path::new("GameData/Track");
    let required = scope != ResourceScope::Track;
    let crp_path = track_dir.join(format!("{id}.crp"));
    match fs::read(root.join(&crp_path)) {
        Ok(bytes) => check_crp(builder, &crp_path, &bytes),
        Err(error) => builder.push(
            Diagnostic::error(
                "missing_resource",
                format!("Cannot read the circuit geometry: {error}"),
            )
            .resource(crp_path.display().to_string()),
        ),
    }
    let fsh_path = track_dir.join(format!("{id}.fsh"));
    match fs::read(root.join(&fsh_path)) {
        Ok(bytes) => match scope {
            ResourceScope::Distributable => check_fsh_enhanced(builder, &fsh_path, &bytes),
            _ => check_fsh(builder, &fsh_path, &bytes),
        },
        Err(error) => builder.push(
            Diagnostic::error(
                "missing_resource",
                format!("Cannot read the circuit textures: {error}"),
            )
            .resource(fsh_path.display().to_string()),
        ),
    }
    let edg_path = track_dir.join(format!("{id}.edg"));
    match fs::read(root.join(&edg_path)) {
        Ok(bytes) => check_edg(builder, &edg_path, &bytes),
        Err(error) if required => builder.push(
            Diagnostic::error(
                "missing_resource",
                format!("Cannot read the circuit barriers: {error}"),
            )
            .resource(edg_path.display().to_string()),
        ),
        Err(_) => {}
    }
    if required {
        // A distributable package declares both start scenes. The camera scene
        // is optional.
        let scenes: &[&str] = match scope {
            ResourceScope::Circuit => &["_fstart.scn", "_bstart.scn", "_cameras.scn"],
            _ => &["_fstart.scn", "_bstart.scn"],
        };
        for suffix in scenes {
            let path = track_dir.join(format!("{id}{suffix}"));
            match fs::read(root.join(&path)) {
                Ok(bytes) => check_scn(builder, &path, &bytes),
                Err(error) => builder.push(
                    Diagnostic::error(
                        "missing_resource",
                        format!("Cannot read the circuit scene: {error}"),
                    )
                    .resource(path.display().to_string()),
                ),
            }
        }
        // The engine builds `GameData\Track\racer\work\<stem><0|1>.lsp` at race
        // start, so a package without both directions is incomplete.
        let lines = [(false, "forward"), (true, "backward")];
        for (backs, direction) in lines {
            let path = circuit::line_path(id, backs);
            if !root.join(&path).is_file() {
                builder.push(
                    Diagnostic::error(
                        "line_missing",
                        format!("The {direction} racing-line file is missing"),
                    )
                    .resource(path.display().to_string())
                    .object(direction)
                    .suggest("Stage the package again to regenerate both racing lines"),
                );
            }
        }
        // The engine loads the backdrop from `GameData\Track\Sky\<stem>.{fsh,bin,txt}`
        // as one set, so a package ships all three or none.
        let staged = crate::circuit::SKY_EXTENSIONS
            .iter()
            .filter(|extension| root.join(circuit::sky_path(id, extension)).is_file())
            .count();
        if staged > 0 && staged < crate::circuit::SKY_EXTENSIONS.len() {
            for extension in crate::circuit::SKY_EXTENSIONS {
                let path = circuit::sky_path(id, extension);
                if root.join(&path).is_file() {
                    continue;
                }
                builder.push(
                    Diagnostic::error(
                        "sky_incomplete",
                        format!(
                            "The sky group is incomplete: only {staged} of {} sky files are staged, so this package cannot render a sky",
                            crate::circuit::SKY_EXTENSIONS.len()
                        ),
                    )
                    .resource(path.display().to_string())
                    .object(*extension)
                    .suggest("Stage the package again to copy the whole sky group, or remove all three sky files"),
                );
            }
        }
    }
}

fn check_crp(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    let resource = path.display().to_string();
    let bytes = match maybe_decompress(bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot decompress the circuit geometry: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let crp = match Crp::parse(&bytes) {
        Ok(crp) => crp,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot parse the circuit geometry: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let articles = match crp.articles(&bytes) {
        Ok(articles) => articles,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot read the circuit articles: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    if articles.len() > usize::from(u16::MAX) {
        builder.push(
            Diagnostic::error(
                "crp_article_limit",
                format!(
                    "The circuit has {} articles; the limit is 65535",
                    articles.len()
                ),
            )
            .resource(resource.clone())
            .measured(articles.len() as f32)
            .expected(u16::MAX as f32),
        );
    }
    let materials = match crp.materials(&bytes) {
        Ok(materials) => materials,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot read the circuit materials: {error}"),
                )
                .resource(resource.clone()),
            );
            return;
        }
    };
    check_crp_counts(builder, &resource, articles.len(), materials.len());
    for (index, article) in articles.iter().enumerate() {
        let name = article
            .level(tags::NAME)
            .and_then(|entry| crp.entry_data(&bytes, entry).ok())
            .map(|data| {
                String::from_utf8_lossy(data)
                    .trim_end_matches('\0')
                    .to_owned()
            });
        let geometry = match crp.article_geometry(&bytes, article) {
            Ok(geometry) => geometry,
            Err(error) => {
                builder.push(
                    Diagnostic::error(
                        "invalid_crp_article",
                        format!("Article {index} cannot be read: {error}"),
                    )
                    .resource(resource.clone())
                    .record(index.to_string())
                    .object(name.unwrap_or_else(|| format!("Article {index}"))),
                );
                continue;
            }
        };
        for (primitive_id, primitive) in geometry.primitives.iter().enumerate() {
            let too_many = [
                primitive.positions.len(),
                primitive.uvs.len(),
                primitive.normals.len(),
                primitive.vertex_indices.len(),
                primitive.uv_indices.len(),
            ]
            .into_iter()
            .map(|count| (count, "vertices"))
            .chain(std::iter::once((
                usize::from(primitive.material),
                "material",
            )))
            .find(|(count, _)| *count > usize::from(u16::MAX));
            if let Some((count, what)) = too_many {
                builder.push(
                    Diagnostic::error(
                        "crp_primitive_limit",
                        format!(
                            "Article {index} primitive {primitive_id} has {count} {what} references; the limit is 65535"
                        ),
                    )
                    .resource(resource.clone())
                    .record(index.to_string())
                    .object(geometry.name.clone())
                    .sample(primitive_id)
                    .measured(count as f32)
                    .expected(u16::MAX as f32),
                );
            }
            if primitive.positions.len() > 0xff_ffff {
                builder.push(
                    Diagnostic::error(
                        "crp_part_limit",
                        format!(
                            "Article {index} primitive {primitive_id} exceeds the 24-bit part length"
                        ),
                    )
                    .resource(resource.clone())
                    .record(index.to_string())
                    .object(geometry.name.clone()),
                );
            }
        }
    }
}

fn check_crp_counts(builder: &mut Builder, resource: &str, articles: usize, materials: usize) {
    if articles > usize::from(u16::MAX) {
        builder.push(
            Diagnostic::error(
                "crp_article_limit",
                format!("The circuit has {articles} articles; the limit is 65535"),
            )
            .resource(resource)
            .measured(articles as f32)
            .expected(u16::MAX as f32),
        );
    }
    if materials > usize::from(u16::MAX) {
        builder.push(
            Diagnostic::error(
                "crp_material_limit",
                format!("The circuit has {materials} materials; the limit is 65535"),
            )
            .resource(resource)
            .measured(materials as f32)
            .expected(u16::MAX as f32),
        );
    }
}

fn check_fsh(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    check_fsh_with_limits(builder, path, bytes, false);
}

/// Check a texture archive the Enhanced package ships. The loader reads the
/// original archive and builds its own bounded native view, so the native
/// decoded-texture budget does not apply; the loader's dimension limit does.
fn check_fsh_enhanced(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    check_fsh_with_limits(builder, path, bytes, true);
}

fn check_fsh_with_limits(builder: &mut Builder, path: &Path, bytes: &[u8], enhanced: bool) {
    let resource = path.display().to_string();
    let bytes = match maybe_decompress(bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_fsh",
                    format!("Cannot decompress the circuit textures: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let fsh = match Fsh::parse(&bytes) {
        Ok(fsh) => fsh,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_fsh",
                    format!("Cannot parse the circuit textures: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let dimension_limit = if enhanced {
        ENHANCED_MAX_DIMENSION
    } else {
        MAX_FSH_DIMENSION
    };
    let mut budget = 0u64;
    for entry in &fsh.entries {
        let Some(block) = entry.blocks.first() else {
            continue;
        };
        let (width, height) = (u32::from(block.width), u32::from(block.height));
        if width == 0 || height == 0 {
            continue;
        }
        if width.max(height) > dimension_limit {
            builder.push(
                Diagnostic::error(
                    "fsh_dimension_limit",
                    format!(
                        "Texture {} is {width}×{height}; the limit is {dimension_limit} pixels",
                        entry.name,
                    ),
                )
                .resource(resource.clone())
                .object(entry.name.clone())
                .measured(width.max(height) as f32)
                .expected(dimension_limit as f32),
            );
        }
        if width.max(height) > CIRCUIT_TEXTURE_COMFORT_DIMENSION {
            builder.push(
                Diagnostic::warning(
                    "fsh_large_texture",
                    format!(
                        "Texture {} is {width}×{height}; the original PC v3.5 renderer is only verified up to {CIRCUIT_TEXTURE_COMFORT_DIMENSION}×{CIRCUIT_TEXTURE_COMFORT_DIMENSION} pixels",
                        entry.name,
                    ),
                )
                .resource(resource.clone())
                .object(entry.name.clone())
                .measured(width.max(height) as f32)
                .expected(CIRCUIT_TEXTURE_COMFORT_DIMENSION as f32)
                .suggest("Keep the texture only if OpenUnleashed is the intended target"),
            );
        }
        let levels = block.mip_levels().max(1);
        let (mut w, mut h) = (width, height);
        for _ in 0..levels {
            budget += u64::from(w) * u64::from(h) * 4;
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        if let Err(error) = crate::fsh_export::check_image_block_size(width, height, levels) {
            builder.push(
                Diagnostic::error(
                    "fsh_block_limit",
                    format!("Texture {}: {error}", entry.name),
                )
                .resource(resource.clone())
                .object(entry.name.clone())
                .measured(width.max(height) as f32)
                .expected(MAX_BLOCK_SIZE as f32),
            );
        }
    }
    if !enhanced && budget > CIRCUIT_TEXTURE_BUDGET {
        builder.push(
            Diagnostic::error(
                "texture_budget",
                format!(
                    "Decoded textures use {} MiB; the budget is {} MiB",
                    budget.div_ceil(1024 * 1024),
                    CIRCUIT_TEXTURE_BUDGET / (1024 * 1024)
                ),
            )
            .resource(resource)
            .measured(budget as f32)
            .expected(CIRCUIT_TEXTURE_BUDGET as f32),
        );
    }
}

fn check_edg(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    let resource = path.display().to_string();
    let edges = match EdgeFile::parse(bytes) {
        Ok(edges) => edges,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_edg",
                    format!("Cannot parse the circuit barriers: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    if edges.segments.len() > MAX_EDG_RECORDS {
        builder.push(
            Diagnostic::error(
                "edg_record_limit",
                format!(
                    "The circuit has {} edge records; the limit is {MAX_EDG_RECORDS}",
                    edges.segments.len()
                ),
            )
            .resource(resource.clone())
            .measured(edges.segments.len() as f32)
            .expected(MAX_EDG_RECORDS as f32),
        );
    }
    for (id, edge) in edges.segments.iter().enumerate() {
        let effective = EffectiveEdge::new(*edge);
        if effective
            .endpoints
            .into_iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            builder.push(
                Diagnostic::error(
                    "edg_non_finite",
                    format!("Edge {id} has non-finite endpoints"),
                )
                .resource(resource.clone())
                .edge(id),
            );
        } else if effective.collapsed {
            builder.push(
                Diagnostic::warning(
                    "edg_collapsed",
                    format!("Edge {id} exceeds the 100-unit extent and is collapsed"),
                )
                .resource(resource.clone())
                .edge(id)
                .suggest("Split the barrier into shorter edge records"),
            );
        } else if effective.filtered {
            builder.push(
                Diagnostic::warning(
                    "edg_filtered",
                    format!("Edge {id} has no usable XZ direction and is filtered"),
                )
                .resource(resource.clone())
                .edge(id),
            );
        }
    }
}

fn check_scn(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    let resource = path.display().to_string();
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            builder.push(
                Diagnostic::error("invalid_scn", format!("The scene is not UTF-8: {error}"))
                    .resource(resource),
            );
            return;
        }
    };
    match Scene::parse(text) {
        Ok(scene) if scene.elements.len() > MAX_SCN_ELEMENTS => builder.push(
            Diagnostic::error(
                "scn_element_limit",
                format!(
                    "The scene has {} elements; the limit is {MAX_SCN_ELEMENTS}",
                    scene.elements.len()
                ),
            )
            .resource(resource)
            .measured(scene.elements.len() as f32)
            .expected(MAX_SCN_ELEMENTS as f32),
        ),
        Ok(_) => {}
        Err(error) => builder.push(
            Diagnostic::error("invalid_scn", format!("Cannot parse the scene: {error}"))
                .resource(resource),
        ),
    }
}

fn read_edges(root: &Path, id: &str, builder: &mut Builder) -> Option<CollisionEdges> {
    let relative = format!("GameData/Track/{id}.edg");
    match fs::read(root.join(&relative)) {
        Ok(bytes) => match CollisionEdges::parse(bytes) {
            Ok(edges) => Some(edges),
            Err(error) => {
                builder.push(
                    Diagnostic::error("invalid_edg", format!("Cannot read barriers: {error}"))
                        .resource(relative),
                );
                None
            }
        },
        Err(_) => None,
    }
}

fn load_collision(input: &PackageInput<'_>) -> Result<TriangleGrid> {
    let crp_bytes = fs::read(
        input
            .root
            .join(format!("GameData/Track/{}.crp", input.track_id)),
    )?;
    let mut assets =
        if let (Some(root), Some(track_id)) = (input.source_installation, input.source_track_id) {
            TrackAssets::load(
                &GamePaths {
                    root: root.to_owned(),
                },
                track_id,
            )?
        } else {
            TrackAssets::load(
                &GamePaths {
                    root: input.root.to_owned(),
                },
                input.track_id,
            )?
        };
    assets.crp_data = maybe_decompress(&crp_bytes)?.into_owned();
    assets.crp = Crp::parse(&assets.crp_data)?;
    // Collision coverage is about the road surface, not scene props.
    assets.start_forward = None;
    assets.start_backward = None;
    assets.extra_scenes.clear();
    let materials = assets.materials()?;
    let geometry = assets.build_geometry()?;
    Ok(geometry.collision_grid(30.0, &|material| {
        materials
            .get(usize::from(material))
            .map_or(0, |material| material.flags)
    }))
}

#[derive(Clone, Copy)]
struct RouteSample {
    section: usize,
    center: Vec3,
    up: Vec3,
}

fn route_samples(slices: &[Slice]) -> Vec<RouteSample> {
    if slices.is_empty() {
        return Vec::new();
    }
    let count = slices.len();
    let lengths: Vec<f32> = (0..count)
        .map(|index| {
            slices[index]
                .center
                .distance(slices[(index + 1) % count].center)
        })
        .collect();
    let total: f32 = lengths.iter().sum();
    let spacing = (total / MAX_SAMPLES as f32).max(SAMPLE_SPACING);
    let mut samples = Vec::new();
    for section in 0..count {
        let steps = (lengths[section] / spacing).ceil().max(1.0) as usize;
        for step in 0..steps {
            let t = step as f32 / steps as f32;
            let next = slices[(section + 1) % count];
            let current = slices[section];
            samples.push(RouteSample {
                section,
                center: current.center.lerp(next.center, t),
                up: current.up.lerp(next.up, t).normalize_or_zero(),
            });
        }
    }
    samples
}

fn check_route(
    builder: &mut Builder,
    slices: &[Slice],
    _gameplay: &Gameplay,
    collision: Option<&TriangleGrid>,
) {
    let count = slices.len();
    for index in 0..count {
        let next = (index + 1) % count;
        let slice = slices[index];
        let half_width = slice.half_width();
        if !(4.0..=12.0).contains(&half_width) {
            builder.push(
                Diagnostic::error(
                    "route_width",
                    format!(
                        "Road section {index} is {:.1} m wide; supported widths are 8–24 m",
                        half_width * 2.0
                    ),
                )
                .at(slice.center.to_array())
                .sample(index)
                .measured(half_width * 2.0)
                .expected(8.0)
                .suggest("Adjust the width or road edges for this section"),
            );
        }
        let incoming =
            (slice.center - slices[(index + count - 1) % count].center).normalize_or_zero();
        let outgoing = (slices[next].center - slice.center).normalize_or_zero();
        if incoming.dot(outgoing) < 0.5 {
            builder.push(
                Diagnostic::error(
                    "route_fold",
                    format!("The route folds back on itself at section {index}"),
                )
                .at(slice.center.to_array())
                .sample(index)
                .measured(incoming.dot(outgoing))
                .expected(0.5)
                .suggest("Smooth the bend or reduce the road width"),
            );
        }
    }

    let samples = route_samples(slices);
    let mut coverage: BTreeMap<usize, (usize, Vec3, f32)> = BTreeMap::new();
    let mut grades: BTreeMap<usize, (usize, Vec3, f32)> = BTreeMap::new();
    let mut previous: Option<RouteSample> = None;
    for sample in &samples {
        if let Some(grid) = collision {
            let probe = sample.center + sample.up;
            match grid.find_patch_height(probe) {
                Some((flags, height)) if flags & 0xf != 0 => {
                    let delta = (height - sample.center.y).abs();
                    if delta > HEIGHT_TOLERANCE {
                        let entry =
                            coverage
                                .entry(sample.section)
                                .or_insert((0, sample.center, delta));
                        entry.0 += 1;
                        entry.2 = entry.2.max(delta);
                    }
                }
                _ => {
                    let entry = coverage.entry(sample.section).or_insert((
                        0,
                        sample.center,
                        HEIGHT_TOLERANCE,
                    ));
                    entry.0 += 1;
                }
            }
        }
        if let Some(previous) = previous {
            let horizontal = Vec2::new(
                sample.center.x - previous.center.x,
                sample.center.z - previous.center.z,
            )
            .length();
            let vertical = (sample.center.y - previous.center.y).abs();
            if horizontal > 0.05 && vertical / horizontal > 0.501 {
                let entry = grades.entry(sample.section).or_insert((
                    0,
                    sample.center,
                    vertical / horizontal,
                ));
                entry.0 += 1;
                entry.2 = entry.2.max(vertical / horizontal);
            }
        }
        previous = Some(*sample);
    }

    for (section, (found, location, measured)) in coverage {
        builder.push(
            Diagnostic::error(
                "route_coverage_gap",
                format!(
                    "Road section {section} has {found} dense sample(s) without drivable collision; first at {} {} {}",
                    location.x, location.y, location.z
                ),
            )
            .at(location.to_array())
            .sample(section)
            .measured(measured)
            .expected(HEIGHT_TOLERANCE)
            .suggest("Extend the drivable surface or fix the route height"),
        );
    }
    for (section, (found, location, measured)) in grades {
        builder.push(
            Diagnostic::error(
                "route_grade",
                format!(
                    "Road section {section} exceeds the supported 50% grade ({measured:.2}) in {found} dense sample(s) around {} {} {}",
                    location.x, location.y, location.z
                ),
            )
            .at(location.to_array())
            .sample(section)
            .measured(measured)
            .expected(0.5)
            .suggest("Smooth the height change between adjacent route points"),
        );
    }

    // Racer counts affect only the start grid, but the gameplay model must be readable.
}

fn check_barriers(
    builder: &mut Builder,
    slices: &[Slice],
    gameplay: &Gameplay,
    edges: Option<&CollisionEdges>,
) {
    let Some(edges) = edges else {
        return;
    };
    let barriers = gameplay.barrier_config();
    let (left_gaps, right_gaps) = gameplay.barrier_gaps();
    let mut gaps = [vec![false; slices.len()], vec![false; slices.len()]];
    for (side, ranges) in [right_gaps, left_gaps].into_iter().enumerate() {
        for range in ranges {
            if range.first_section < range.end_section && range.end_section <= slices.len() {
                gaps[side][range.first_section..range.end_section].fill(true);
            }
        }
    }
    let offsets = [barriers.right_offset, barriers.left_offset];
    let records: Vec<(usize, [Vec3; 2])> = edges
        .iter()
        .filter(|(_, edge)| !EffectiveEdge::new(*edge).filtered)
        .map(|(id, edge)| {
            let (a, b, _) = edge.loaded();
            (id, [Vec3::from(a), Vec3::from(b)])
        })
        .collect();
    let index = SegmentIndex::new(&records);
    if records.is_empty() {
        // An empty wall file is a real defect: the circuit ships no collision
        // walls at all.
        builder.push(
            Diagnostic::error(
                "barrier_missing",
                "The collision edge file has no usable records; the circuit ships no walls",
            )
            .suggest("Stage the package again or edit the collision edges"),
        );
        return;
    }
    let mut checked = 0usize;
    let mut missing = Vec::new();
    for section in 0..slices.len() {
        let current = slices[section];
        let next = slices[(section + 1) % slices.len()];
        for side in 0..2 {
            if gaps[side][section] {
                continue;
            }
            checked += 1;
            let outward = (current.right_edge - current.left_edge).normalize_or_zero();
            let point = |slice: Slice| {
                let slice_outward = (slice.right_edge - slice.left_edge).normalize_or_zero();
                let outward = if slice_outward.length_squared() > 0.0 {
                    slice_outward
                } else {
                    outward
                };
                if side == 0 {
                    slice.right_edge + outward * offsets[side]
                } else {
                    slice.left_edge - outward * offsets[side]
                }
            };
            let expected = [point(current), point(next)];
            let exact = records.iter().any(|(_, [a, b])| {
                (a.distance(expected[0]) <= BARRIER_MATCH
                    && b.distance(expected[1]) <= BARRIER_MATCH)
                    || (a.distance(expected[1]) <= BARRIER_MATCH
                        && b.distance(expected[0]) <= BARRIER_MATCH)
            });
            // Stock tracks and shaped shoulders keep their walls on the runoff
            // rather than exactly on the edge, so accept any record that crosses
            // the outward ray along the whole section.
            let direction = if side == 0 { outward } else { -outward };
            let bounded = exact
                || (direction.length_squared() > 0.0
                    && [0.25_f32, 0.5, 0.75].into_iter().all(|t| {
                        let probe = expected[0].lerp(expected[1], t);
                        index.crossing(&records, probe, direction, BARRIER_CORRIDOR)
                    }));
            if !bounded {
                missing.push((section, side, expected));
            }
        }
    }
    if checked == 0 {
        return;
    }
    // A wall file generated from the route bounds nearly every section. When
    // most sections have no wall in the corridor, the package keeps walls from
    // another geometry (a stock track, for example) and the engine rebuilds its
    // cache from the track mesh, so one warning describes it better than
    // hundreds of section errors.
    if missing.len() as f32 / checked as f32 > BARRIER_ROUTE_SHARE {
        builder.push(
            Diagnostic::warning(
                "barrier_coverage",
                format!(
                    "The wall file bounds {} of {checked} route sections; it does not follow this route. The package keeps its own walls.",
                    checked - missing.len()
                ),
            )
            .measured((checked - missing.len()) as f32)
            .expected(checked as f32)
            .suggest("Verify the walls in the game or edit the collision edges"),
        );
        return;
    }
    for (section, side, expected) in missing {
        builder.push(
            Diagnostic::error(
                "barrier_missing",
                format!(
                    "Road section {section} requires a {} barrier from {} {} {} to {} {} {} but has no matching EDG record within {BARRIER_CORRIDOR:.0} m of the edge",
                    if side == 0 { "right" } else { "left" },
                    expected[0].x,
                    expected[0].y,
                    expected[0].z,
                    expected[1].x,
                    expected[1].y,
                    expected[1].z
                ),
            )
            .at(expected[0].to_array())
            .sample(section)
            .object(if side == 0 { "right" } else { "left" })
            .measured(BARRIER_CORRIDOR)
            .expected(0.0)
            .suggest("Add the missing wall or remove the barrier gap, then stage the package again"),
        );
    }
}

/// Coarse uniform grid over EDG records, used to answer "is there a wall on this
/// outward ray" without scanning every segment for every section.
struct SegmentIndex {
    cells: BTreeMap<(i32, i32), Vec<usize>>,
}

impl SegmentIndex {
    fn new(records: &[(usize, [Vec3; 2])]) -> Self {
        let mut cells: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for (index, (_, [a, b])) in records.iter().enumerate() {
            let (min, max) = (
                Vec2::new(a.x.min(b.x), a.z.min(b.z)),
                Vec2::new(a.x.max(b.x), a.z.max(b.z)),
            );
            for x in Self::range(min.x, max.x) {
                for z in Self::range(min.y, max.y) {
                    cells.entry((x, z)).or_default().push(index);
                }
            }
        }
        Self { cells }
    }

    fn range(min: f32, max: f32) -> std::ops::RangeInclusive<i32> {
        let start = (min / BARRIER_CELL).floor() as i32;
        let end = (max / BARRIER_CELL).floor() as i32;
        start..=end
    }

    /// `true` when a record crosses the horizontal ray starting at `probe` and
    /// heading `direction` within `corridor` metres, at about the probe height.
    fn crossing(
        &self,
        records: &[(usize, [Vec3; 2])],
        probe: Vec3,
        direction: Vec3,
        corridor: f32,
    ) -> bool {
        let direction = Vec2::new(direction.x, direction.z).normalize_or_zero();
        if direction.length_squared() <= 0.0 {
            return false;
        }
        let origin = Vec2::new(probe.x, probe.z);
        for x in Self::range(probe.x - corridor, probe.x + corridor) {
            for z in Self::range(probe.z - corridor, probe.z + corridor) {
                let Some(candidates) = self.cells.get(&(x, z)) else {
                    continue;
                };
                for &candidate in candidates {
                    let (_, [start, end]) = records[candidate];
                    let a = Vec2::new(start.x, start.z);
                    let b = Vec2::new(end.x, end.z);
                    let segment = b - a;
                    let denominator = direction.perp_dot(segment);
                    if denominator.abs() < 1e-5 {
                        continue;
                    }
                    let delta = a - origin;
                    let along = delta.perp_dot(segment) / denominator;
                    let across = delta.perp_dot(direction) / denominator;
                    if !(-0.5..=corridor).contains(&along) || !(0.0..=1.0).contains(&across) {
                        continue;
                    }
                    let height = start.y + (end.y - start.y) * across;
                    if (height - probe.y).abs() <= BARRIER_HEIGHT {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Compute the start grid exactly as the pinned OpenUnleashed grid rule does.
pub fn grid_slots(slices: &[Slice], start: usize, racers: usize, backwards: bool) -> Vec<GridSlot> {
    if slices.is_empty() || racers == 0 {
        return Vec::new();
    }
    let count = slices.len();
    (0..racers)
        .map(|index| {
            let g = index as i32 + 1;
            let n = racers as i32;
            let k = if n > 2 { 3 * (n - g) + 1 } else { 1 };
            let slice_index = (start as i32 + k).rem_euclid(count as i32) as usize;
            let slice = slices[slice_index];
            let side = g & 1 == 1;
            let sign = if backwards { -1.0 } else { 1.0 };
            let lateral = if side {
                0.5 * slice.half_width()
            } else {
                -0.5 * slice.half_width()
            } * sign;
            let position = slice.center + slice.right * lateral + slice.up * GRID_SPAWN_LIFT;
            GridSlot {
                index,
                slice: slice_index,
                side,
                position,
            }
        })
        .collect()
}

fn check_grid(
    builder: &mut Builder,
    slices: &[Slice],
    gameplay: &Gameplay,
    prepared: &PreparedGameplay,
    racers: usize,
    collision: Option<&TriangleGrid>,
    edges: Option<&CollisionEdges>,
) {
    if racers == 0 || racers > MAX_RACER_COUNT {
        builder.push(
            Diagnostic::error(
                "invalid_racer_count",
                format!("Requested {racers} racers; the supported range is 1–{MAX_RACER_COUNT}"),
            )
            .measured(racers as f32)
            .expected(MAX_RACER_COUNT as f32),
        );
        return;
    }
    let backwards = gameplay.direction == Some(Direction::Backward);
    let slots = grid_slots(slices, prepared.start_slice, racers, backwards);
    for slot in &slots {
        if let Some(grid) = collision {
            // The slot carries the spawn lift; the road under it does not.
            let ground = slot.position - slices[slot.slice].up * GRID_SPAWN_LIFT;
            let drivable =
                grid.find_patch_height(slot.position + Vec3::Y)
                    .is_some_and(|(flags, height)| {
                        flags & 0xf != 0 && (height - ground.y).abs() <= HEIGHT_TOLERANCE
                    });
            if !drivable {
                builder.push(
                    Diagnostic::error(
                        "grid_off_road",
                        format!(
                            "Grid slot {} is not on the drivable road at {} {} {}",
                            slot.index, slot.position.x, slot.position.y, slot.position.z
                        ),
                    )
                    .at(slot.position.to_array())
                    .record(slot.index.to_string())
                    .sample(slot.slice)
                    .suggest("Move the start position or widen the road at the grid"),
                );
            }
        }
        if let Some(edges) = edges {
            let slice = slices[slot.slice];
            if let Some((edge_id, _)) =
                walls_crossed(slice.center, slot.position, slice.center.y, edges)
            {
                builder.push(
                    Diagnostic::error(
                        "grid_barrier_crossing",
                        format!("Grid slot {} crosses barrier edge {edge_id}", slot.index),
                    )
                    .at(slot.position.to_array())
                    .record(slot.index.to_string())
                    .edge(edge_id)
                    .sample(slot.slice),
                );
            }
        }
    }
    for left in 0..slots.len() {
        for right in left + 1..slots.len() {
            let distance = Vec2::new(
                slots[left].position.x - slots[right].position.x,
                slots[left].position.z - slots[right].position.z,
            )
            .length();
            if distance < 2.0 {
                builder.push(
                    Diagnostic::error(
                        "grid_overlap",
                        format!(
                            "Grid slots {} and {} overlap ({distance:.2} m apart)",
                            slots[left].index, slots[right].index
                        ),
                    )
                    .at(slots[left].position.to_array())
                    .record(slots[left].index.to_string())
                    .sample(slots[left].slice)
                    .measured(distance)
                    .expected(2.0),
                );
            }
        }
    }
}

fn check_lines(
    builder: &mut Builder,
    root: &Path,
    id: &str,
    slices: &[Slice],
    prepared: &PreparedGameplay,
    edges: Option<&CollisionEdges>,
) {
    let count = slices.len();
    for (backs, direction) in [(false, "forward"), (true, "backward")] {
        let relative = circuit::line_path(id, backs);
        let bytes = match fs::read(root.join(&relative)) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let line = match RacingLine::parse(&bytes) {
            Ok(line) => line,
            Err(error) => {
                builder.push(
                    Diagnostic::error(
                        "line_invalid",
                        format!("Cannot parse the {direction} racing line: {error}"),
                    )
                    .resource(relative.display().to_string())
                    .object(direction),
                );
                continue;
            }
        };
        if line.points.len() != count {
            builder.push(
                Diagnostic::error(
                    "line_point_count",
                    format!(
                        "The {direction} line has {} points; the route has {count} slices",
                        line.points.len()
                    ),
                )
                .resource(relative.display().to_string())
                .object(direction)
                .measured(line.points.len() as f32)
                .expected(count as f32)
                .suggest("Regenerate the line from the route slices"),
            );
        }
        let mut points = Vec::with_capacity(line.points.len());
        for (index, point) in line.points.iter().enumerate() {
            if !point[0].is_finite() || !point[1].is_finite() {
                builder.push(
                    Diagnostic::error(
                        "line_non_finite",
                        format!("The {direction} line point {index} is not finite"),
                    )
                    .resource(relative.display().to_string())
                    .object(direction)
                    .sample(index),
                );
                continue;
            }
            let section = (prepared.start_slice + index) % count.max(1);
            let slice = slices[section];
            let position = Vec3::new(point[0], slice.center.y, point[1]);
            points.push(position);
            if !contains(slices, section, position)
                && !contains(slices, (section + count - 1) % count, position)
            {
                builder.push(
                    Diagnostic::error(
                        "line_corridor",
                        format!("The {direction} line point {index} is outside the road corridor"),
                    )
                    .at(position.to_array())
                    .resource(relative.display().to_string())
                    .object(direction)
                    .sample(index)
                    .suggest("Move the point toward the road centre"),
                );
            }
        }
        for index in 0..points.len().saturating_sub(1) {
            let (a, b) = (points[index], points[index + 1]);
            if let Some(edges) = edges
                && let Some((edge_id, _)) = walls_crossed(a, b, a.y, edges)
            {
                builder.push(
                    Diagnostic::error(
                        "line_barrier",
                        format!(
                            "The {direction} line crosses barrier edge {edge_id} after point {index}"
                        ),
                    )
                    .at(a.to_array())
                    .resource(relative.display().to_string())
                    .object(direction)
                    .edge(edge_id)
                    .sample(index),
                );
            }
        }
        for index in 1..points.len() {
            let previous = points[index - 1];
            let current = points[index];
            let incoming = (current - previous).normalize_or_zero();
            let next = points.get(index + 1).copied().unwrap_or(points[0]);
            let outgoing = (next - current).normalize_or_zero();
            if incoming.dot(outgoing) < 0.5 && incoming.length_squared() > 0.0 {
                builder.push(
                    Diagnostic::error(
                        "line_abrupt_direction",
                        format!("The {direction} line changes direction abruptly at point {index}"),
                    )
                    .at(current.to_array())
                    .resource(relative.display().to_string())
                    .object(direction)
                    .sample(index)
                    .measured(incoming.dot(outgoing))
                    .expected(0.5),
                );
            }
            if (current.y - previous.y).abs() > 2.0 {
                builder.push(
                    Diagnostic::error(
                        "line_height",
                        format!(
                            "The {direction} line changes height by {:.1} m at point {index}",
                            (current.y - previous.y).abs()
                        ),
                    )
                    .at(current.to_array())
                    .resource(relative.display().to_string())
                    .object(direction)
                    .sample(index)
                    .measured((current.y - previous.y).abs())
                    .expected(2.0),
                );
            }
        }
        if points.len() > 1 {
            let first = points[0];
            let last = *points.last().unwrap();
            let gap = Vec2::new(first.x - last.x, first.z - last.z).length();
            if !(0.1..=40.0).contains(&gap) {
                builder.push(
                    Diagnostic::error(
                        "line_open",
                        format!("The {direction} line is not a closed loop ({gap:.1} m gap)"),
                    )
                    .at(last.to_array())
                    .resource(relative.display().to_string())
                    .object(direction)
                    .measured(gap)
                    .expected(6.0)
                    .suggest("Make the last point join the first point"),
                );
            }
        }
    }
}

fn check_start_scenes(
    builder: &mut Builder,
    root: &Path,
    id: &str,
    slices: &[Slice],
    prepared: &PreparedGameplay,
) {
    if slices.is_empty() {
        return;
    }
    for (direction, suffix) in [("forward", "_fstart.scn"), ("backward", "_bstart.scn")] {
        let relative = format!("GameData/Track/{id}{suffix}");
        let Ok(bytes) = fs::read(root.join(&relative)) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let Ok(scene) = Scene::parse(text) else {
            continue;
        };
        let trigger = scene
            .of_kind(&ElementKind::Trigger)
            .find(|element| element.params.iter().any(|line| line.first() == Some(&2.0)));
        let Some(trigger) = trigger else {
            continue;
        };
        let position = Vec3::from(trigger.position);
        let resolved = nearest_slice(slices, position);
        if resolved != prepared.start_slice {
            builder.push(
                Diagnostic::error(
                    "start_scene_mismatch",
                    format!(
                        "The {direction} start trigger resolves to slice {resolved}; the package starts at slice {}",
                        prepared.start_slice
                    ),
                )
                .at(trigger.position)
                .resource(relative)
                .object(direction)
                .sample(resolved)
                .expected(prepared.start_slice as f32),
            );
        }
    }
}

fn check_visual(builder: &mut Builder, slices: &[Slice], visual: &[VisualTriangle]) {
    if visual.is_empty() {
        builder.push(
            Diagnostic::error(
                "visual_road_missing",
                "The route uses imported visual road sections but the package has no visual geometry",
            )
            .suggest("Import the GLB road sections before staging"),
        );
        return;
    }
    let samples = route_samples(slices);
    let mut gaps: BTreeMap<usize, (usize, Vec3, String)> = BTreeMap::new();
    let mut offsets: BTreeMap<usize, (usize, Vec3, f32, String, f32)> = BTreeMap::new();
    for sample in samples {
        let mut nearest: Option<(&VisualTriangle, f32, f32, f32)> = None;
        for triangle in visual {
            let Some((distance, height)) = triangle_distance(triangle.points, sample.center) else {
                continue;
            };
            let delta = (height - sample.center.y).abs();
            if nearest.is_none_or(|(_, best_distance, _, _)| distance < best_distance) {
                nearest = Some((triangle, distance, delta, height));
            }
            if distance <= 1e-4 && delta <= VISUAL_TOLERANCE {
                nearest = None;
                break;
            }
        }
        match nearest {
            None => {}
            Some((triangle, distance, delta, height)) => {
                if distance > 0.75 {
                    let entry = gaps.entry(sample.section).or_insert((
                        0,
                        sample.center,
                        triangle.asset.clone(),
                    ));
                    entry.0 += 1;
                } else {
                    let entry = offsets.entry(sample.section).or_insert((
                        0,
                        sample.center,
                        delta,
                        triangle.asset.clone(),
                        height,
                    ));
                    entry.0 += 1;
                    if delta > entry.2 {
                        entry.2 = delta;
                        entry.3 = triangle.asset.clone();
                        entry.4 = height;
                    }
                }
            }
        }
    }
    for (section, (found, location, asset)) in gaps {
        builder.push(
            Diagnostic::error(
                "visual_gap",
                format!(
                    "Road section {section} has {found} sample(s) without visual road coverage; nearest asset is {asset}"
                ),
            )
            .at(location.to_array())
            .object(asset)
            .sample(section)
            .suggest("Extend the imported GLB road over this section"),
        );
    }
    for (section, (found, location, delta, asset, height)) in offsets {
        let severity = if delta <= 4.0 {
            Severity::Warning
        } else {
            Severity::Error
        };
        builder.push(
            Diagnostic::new(
                severity,
                if severity == Severity::Warning {
                    "visual_overhang"
                } else {
                    "visual_height_offset"
                },
                format!(
                    "Road section {section} visual {asset} is at {height:.2} m while the route is at {:.2} m ({delta:.2} m apart)",
                    location.y
                ),
            )
            .at(location.to_array())
            .object(asset)
            .sample(section)
            .measured(delta)
            .expected(VISUAL_TOLERANCE)
            .suggest("Check for an intentional bridge or align the visual road"),
        );
        let _ = found;
    }
}

fn read_visual_triangles(root: &Path, id: &str) -> Result<Vec<VisualTriangle>> {
    let bytes = fs::read(root.join(format!("GameData/Track/{id}.crp")))?;
    let bytes = maybe_decompress(&bytes)?;
    let crp = Crp::parse(&bytes)?;
    let mut triangles = Vec::new();
    for article in crp.articles(&bytes)? {
        let geometry = crp.article_geometry(&bytes, &article)?;
        let tag = geometry.base.as_ref().map_or(0, |base| base.tag_u32());
        if circuit::is_generated_road(&geometry.name, tag)
            || !geometry.name.starts_with("Circuit model ")
        {
            continue;
        }
        let mut skipped = 0;
        for part in article_parts(&geometry, 0, &mut skipped) {
            for indices in part.mesh.indices.chunks_exact(3) {
                let point = |index: u32| Vec3::from(part.mesh.vertices[index as usize].position);
                triangles.push(VisualTriangle {
                    asset: geometry.name.clone(),
                    points: [point(indices[0]), point(indices[1]), point(indices[2])],
                });
            }
        }
    }
    Ok(triangles)
}

fn triangle_distance(triangle: [Vec3; 3], point: Vec3) -> Option<(f32, f32)> {
    let [a, b, c] = triangle.map(|vertex| Vec2::new(vertex.x, vertex.z));
    let p = Vec2::new(point.x, point.z);
    let area = (b - a).perp_dot(c - a);
    if area.abs() <= 1e-6 {
        return None;
    }
    let weights = [
        (b - p).perp_dot(c - p) / area,
        (c - p).perp_dot(a - p) / area,
        (a - p).perp_dot(b - p) / area,
    ];
    let inside = weights.iter().all(|weight| *weight >= -1e-4);
    let (distance, height) = if inside {
        (
            0.0,
            weights
                .into_iter()
                .zip(triangle)
                .map(|(weight, vertex)| weight * vertex.y)
                .sum(),
        )
    } else {
        let mut best = (f32::MAX, 0.0);
        for (start, end) in [(0, 1), (1, 2), (2, 0)] {
            let (a, b) = (triangle[start], triangle[end]);
            let delta = Vec2::new(b.x - a.x, b.z - a.z);
            let t = ((p - Vec2::new(a.x, a.z)).dot(delta) / delta.length_squared()).clamp(0.0, 1.0);
            let projected = Vec2::new(a.x, a.z) + delta * t;
            let distance = projected.distance(p);
            if distance < best.0 {
                best = (distance, a.y + (b.y - a.y) * t);
            }
        }
        best
    };
    Some((distance, height))
}

fn check_registration(builder: &mut Builder, root: &Path, id: &str) {
    let catalogue_path = root.join(CATALOGUE);
    if !catalogue_path.is_file() {
        return;
    }
    check_track_name(builder, id);
    let resource = CATALOGUE.to_owned();
    let catalogue = match fs::read(&catalogue_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_unreadable",
                    format!("Cannot read the catalogue: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let entries = match parse_track_table(&catalogue) {
        Ok(entries) => entries,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_invalid",
                    format!("Cannot parse the catalogue: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    check_catalogue_duplicates(builder, &resource, &entries);
    let name = display_name(id);
    for other in &entries {
        if !other.file.eq_ignore_ascii_case(id) && other.display_name.eq_ignore_ascii_case(&name) {
            builder.push(
                Diagnostic::error(
                    "registration_duplicate_name",
                    format!(
                        "The display name {name:?} conflicts with existing track {}",
                        other.file
                    ),
                )
                .resource(CATALOGUE)
                .record(other.file.clone())
                .object(name.clone())
                .suggest("Choose a track ID whose display name is unique"),
            );
        }
    }
    let Some(record) = entries
        .iter()
        .find(|entry| entry.file.eq_ignore_ascii_case(id))
    else {
        builder.push(
            Diagnostic::error(
                "registration_track_missing",
                format!("The catalogue has no record for {id}"),
            )
            .resource(resource)
            .record(id),
        );
        return;
    };
    if record.display_name.eq_ignore_ascii_case(&name) == false && !record.display_name.is_empty() {
        builder.push(
            Diagnostic::warning(
                "registration_display_name",
                format!(
                    "The catalogue display name {:?} differs from the derived name {name:?}",
                    record.display_name
                ),
            )
            .resource(CATALOGUE)
            .record(record.file.clone()),
        );
    }
    for (file, required) in [(LOCALE, true), (ENHANCED_LOCALE, false)] {
        let path = root.join(file);
        if !path.is_file() {
            if required {
                builder.push(
                    Diagnostic::error(
                        "registration_locale_missing",
                        format!("The primary locale table {file} is missing"),
                    )
                    .resource(file),
                );
            }
            continue;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                builder.push(
                    Diagnostic::error(
                        "registration_locale_invalid",
                        format!("Cannot read {file}: {error}"),
                    )
                    .resource(file),
                );
                continue;
            }
        };
        let mut table = match LocTable::parse(bytes) {
            Ok(table) => table,
            Err(error) => {
                builder.push(
                    Diagnostic::error(
                        "registration_locale_invalid",
                        format!("Cannot parse {file}: {error}"),
                    )
                    .resource(file),
                );
                continue;
            }
        };
        for language in 0..table.language_count() {
            table.set_language(language);
            for (kind, string_id) in [
                ("title", record.name_string_id),
                (
                    "selector",
                    record.name_string_id + u32::from(SELECTOR_OFFSET),
                ),
            ] {
                if table.get(string_id).is_none() {
                    builder.push(
                        Diagnostic::error(
                            "registration_locale_entry",
                            format!(
                                "The {kind} string {string_id} is missing from {file} (language {language})"
                            ),
                        )
                        .resource(file)
                        .record(string_id.to_string()),
                    );
                }
            }
        }
    }
}

fn valid_track_id(id: &str) -> bool {
    (1..=19).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn check_track_name(builder: &mut Builder, id: &str) {
    if !valid_track_id(id) {
        builder.push(
            Diagnostic::error(
                "invalid_track_id",
                "Track ID must start with a lowercase letter and contain up to 19 lowercase letters, digits or underscores",
            )
            .record(id)
            .suggest("Choose a shorter lowercase track ID"),
        );
    }
    let name = display_name(id);
    if name.len() > 19 {
        builder.push(
            Diagnostic::error(
                "registration_name_limit",
                format!("The derived display name {name:?} exceeds 19 bytes"),
            )
            .record(id)
            .measured(name.len() as f32)
            .expected(19.0),
        );
    }
}

fn check_catalogue_duplicates(
    builder: &mut Builder,
    resource: &str,
    entries: &[nfs_formats::career::TrackInfo],
) {
    let mut ids = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut titles = BTreeSet::new();
    for entry in entries {
        if !ids.insert(entry.id) {
            builder.push(
                Diagnostic::error(
                    "registration_duplicate_catalogue_id",
                    format!("Catalogue ID {} is used more than once", entry.id),
                )
                .resource(resource)
                .record(entry.id.to_string()),
            );
        }
        let file = entry.file.to_ascii_lowercase();
        if !files.insert(file) {
            builder.push(
                Diagnostic::error(
                    "registration_duplicate_track_file",
                    format!("Track file {:?} is listed more than once", entry.file),
                )
                .resource(resource)
                .record(entry.file.clone()),
            );
        }
        if !titles.insert(entry.name_string_id) {
            builder.push(
                Diagnostic::error(
                    "registration_duplicate_title",
                    format!(
                        "Title string ID {} is used more than once",
                        entry.name_string_id
                    ),
                )
                .resource(resource)
                .record(entry.name_string_id.to_string()),
            );
        }
        if entry.name_string_id > u32::from(u16::MAX - SELECTOR_OFFSET) {
            builder.push(
                Diagnostic::error(
                    "registration_title_range",
                    format!(
                        "Title string ID {} leaves no room for selector {}",
                        entry.name_string_id,
                        u32::from(SELECTOR_OFFSET)
                    ),
                )
                .resource(resource)
                .record(entry.name_string_id.to_string()),
            );
        }
    }
}

fn check_registration_target(builder: &mut Builder, target: &Target, id: &str) {
    check_track_name(builder, id);
    let root = match target.installation.canonicalize() {
        Ok(root) => root,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_target_unreadable",
                    format!(
                        "Cannot open registration installation {}: {error}",
                        target.installation.display()
                    ),
                )
                .resource(target.installation.display().to_string()),
            );
            return;
        }
    };
    let paths = GamePaths { root: root.clone() };
    if TrackAssets::list(&paths)
        .iter()
        .any(|track| track.eq_ignore_ascii_case(id))
    {
        builder.push(
            Diagnostic::error(
                "registration_duplicate_track_file",
                format!(
                    "The registration installation {} already has a track named {id}",
                    root.display()
                ),
            )
            .resource("GameData/Track")
            .record(id),
        );
    }
    let catalogue_path = root.join(CATALOGUE);
    let catalogue = match fs::read(&catalogue_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_target_unreadable",
                    format!("Cannot read {}: {error}", catalogue_path.display()),
                )
                .resource(CATALOGUE),
            );
            return;
        }
    };
    let entries = match parse_track_table(&catalogue) {
        Ok(entries) => entries,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "registration_invalid",
                    format!("Cannot parse {}: {error}", catalogue_path.display()),
                )
                .resource(CATALOGUE),
            );
            return;
        }
    };
    check_catalogue_duplicates(builder, CATALOGUE, &entries);
    if entries
        .iter()
        .any(|entry| entry.file.eq_ignore_ascii_case(id))
    {
        builder.push(
            Diagnostic::error(
                "registration_duplicate_track_file",
                format!("The catalogue already includes {id}"),
            )
            .resource(CATALOGUE)
            .record(id),
        );
    }
    let name = display_name(id);
    for entry in &entries {
        if entry.display_name.eq_ignore_ascii_case(&name) {
            builder.push(
                Diagnostic::error(
                    "registration_duplicate_name",
                    format!(
                        "The display name {name:?} conflicts with existing track {}",
                        entry.file
                    ),
                )
                .resource(CATALOGUE)
                .record(entry.file.clone())
                .object(name.clone()),
            );
        }
    }
    let records_path = target
        .save_directory
        .as_ref()
        .map_or_else(|| root.join(RECORDS), |save| save.join("nfs5.trk"));
    match fs::read(&records_path) {
        Ok(saved) => match parse_track_table(&saved) {
            Ok(records) => {
                let mismatch = entries
                    .iter()
                    .zip(&records)
                    .enumerate()
                    .find(|(_, (catalogue, saved))| {
                        catalogue.id != saved.id
                            || !catalogue.file.eq_ignore_ascii_case(&saved.file)
                    })
                    .map(|(index, (catalogue, saved))| (index, catalogue, saved));
                if let Some((index, catalogue, saved)) = mismatch {
                    builder.push(
                        Diagnostic::error(
                            "saved_records_mismatch",
                            format!(
                                "Saved record {index} is {} ({}) but the catalogue expects {} ({})",
                                saved.file, saved.id, catalogue.file, catalogue.id
                            ),
                        )
                        .resource(RECORDS)
                        .record(index.to_string())
                        .suggest("Use a save directory matching this installation"),
                    );
                } else if entries.len() != records.len() {
                    let index = entries.len().min(records.len());
                    let (catalogue_id, saved_id) = (
                        entries.get(index).map_or("-", |entry| entry.file.as_str()),
                        records.get(index).map_or("-", |entry| entry.file.as_str()),
                    );
                    builder.push(
                        Diagnostic::error(
                            "saved_records_count",
                            format!(
                                "Saved records have {} entries but the catalogue has {}; first difference at {index} ({saved_id} vs {catalogue_id})",
                                records.len(),
                                entries.len()
                            ),
                        )
                        .resource(RECORDS)
                        .record(index.to_string())
                        .measured(records.len() as f32)
                        .expected(entries.len() as f32)
                        .suggest("Copy the saved records from this installation's profile"),
                    );
                }
            }
            Err(error) => builder.push(
                Diagnostic::error(
                    "saved_records_invalid",
                    format!("Cannot parse {}: {error}", records_path.display()),
                )
                .resource(RECORDS),
            ),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => builder.push(
            Diagnostic::error(
                "registration_target_unreadable",
                format!("Cannot read {}: {error}", records_path.display()),
            )
            .resource(RECORDS),
        ),
    }
    // The title and selector IDs must remain free in both locale tables.
    for file in [LOCALE, ENHANCED_LOCALE] {
        let path = root.join(file);
        if !path.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(mut table) = LocTable::parse(bytes) else {
            continue;
        };
        let used = table.ids().into_iter().collect::<BTreeSet<_>>();
        let free = (1u16..=u16::MAX - SELECTOR_OFFSET)
            .any(|number| !used.contains(&number) && !used.contains(&(number + SELECTOR_OFFSET)));
        if !free {
            builder.push(
                Diagnostic::error(
                    "registration_title_exhausted",
                    format!("No free title and selector IDs remain in {file}"),
                )
                .resource(file),
            );
        }
        table.set_language(0);
    }
}

fn nearest_slice(slices: &[Slice], point: Vec3) -> usize {
    slices
        .iter()
        .enumerate()
        .map(|(index, slice)| {
            (
                index,
                Vec2::new(slice.center.x, slice.center.z)
                    .distance_squared(Vec2::new(point.x, point.z)),
            )
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map_or(0, |(index, _)| index)
}

/// Return the first wall whose XZ segment intersects `from`-`to` near the given height.
fn walls_crossed(
    from: Vec3,
    to: Vec3,
    height: f32,
    edges: &CollisionEdges,
) -> Option<(usize, f32)> {
    let (start, end) = (Vec2::new(from.x, from.z), Vec2::new(to.x, to.z));
    edges
        .iter()
        .filter_map(|(id, edge)| {
            let effective = EffectiveEdge::new(edge);
            if effective.filtered || effective.collapsed {
                return None;
            }
            let [a, b] = effective.endpoints.map(Vec3::from);
            if (a.y - height).abs() > 3.0 && (b.y - height).abs() > 3.0 {
                return None;
            }
            let (p, q) = (Vec2::new(a.x, a.z), Vec2::new(b.x, b.z));
            let r = end - start;
            let s = q - p;
            let denominator = r.perp_dot(s);
            if denominator.abs() <= 1e-6 {
                return None;
            }
            let t = (p - start).perp_dot(s) / denominator;
            let u = (p - start).perp_dot(r) / denominator;
            (0.0..=1.0)
                .contains(&t)
                .then_some(())
                .filter(|_| (0.0..=1.0).contains(&u))
                .map(|_| (id, t))
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit_gameplay::road_triangles;
    use nfs_physics::collision::Triangle;

    fn slices() -> Vec<Slice> {
        crate::circuit::tests::oval().slices().unwrap()
    }

    fn flat_grid(slices: &[Slice]) -> TriangleGrid {
        let mut triangles = Vec::new();
        for section in 0..slices.len() {
            let [a, b, c] = road_triangles(slices, section)[0];
            let [d, e, f] = road_triangles(slices, section)[1];
            for (x, y, z) in [(a, b, c), (d, e, f)] {
                triangles.push(Triangle::new(x, y, z, 1));
            }
        }
        TriangleGrid::build(triangles, 30.0)
    }

    #[test]
    fn diagnostics_serialize_sort_and_deduplicate() {
        let mut builder = Builder::default();
        builder.push(
            Diagnostic::warning("b_warning", "warning")
                .resource("b")
                .at([1.0, 2.0, 3.0]),
        );
        builder.push(
            Diagnostic::error("z_error", "error")
                .resource("a")
                .at([1.0, 2.0, 3.0]),
        );
        builder.push(
            Diagnostic::error("z_error", "error")
                .resource("a")
                .at([1.0, 2.0, 3.0]),
        );
        let report = builder.finish();
        assert_eq!(report.error_count, 2);
        assert_eq!(report.warning_count, 1);
        assert!(!report.publishable);
        assert_eq!(report.diagnostics[0].severity, Severity::Error);
        assert_eq!(report.diagnostics[0].code, "z_error");
        assert_eq!(report.diagnostics[0].count, 2);
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["publishable"], false);
        assert_eq!(value["diagnostics"][0]["severity"], "error");
        assert_eq!(value["diagnostics"][0]["code"], "z_error");
        assert_eq!(value["diagnostics"][0]["count"], 2);
        assert!(value["diagnostics"][0].get("location").is_some());
        assert!(value["diagnostics"][0].get("record_id").is_none());
    }

    #[test]
    fn repeated_findings_for_one_hole_are_summarized() {
        let mut builder = Builder::default();
        for _ in 0..100 {
            builder.push(
                Diagnostic::error("route_coverage_gap", "gap")
                    .resource("GameData/Track/test.crp")
                    .sample(3),
            );
        }
        let report = builder.finish();
        assert_eq!(report.error_count, 100);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "route_coverage_gap" && entry.count == 100)
        );
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|entry| entry.code == "route_coverage_gap")
                .count(),
            1
        );
    }

    #[test]
    fn long_invalid_route_is_capped() {
        let mut builder = Builder::default();
        for index in 0..500 {
            builder.push(
                Diagnostic::error("route_grade", "grade")
                    .resource("GameData/Track/test.crp")
                    .sample(index),
            );
        }
        let report = builder.finish();
        assert!(report.diagnostics.len() <= MAX_PER_CODE + 1);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "route_grade_summarized")
        );
    }

    #[test]
    fn grid_uses_the_road_height_not_the_spawn_lift() {
        let slices = slices();
        let mut lowered = slices.clone();
        for slice in &mut lowered {
            slice.center.y -= 0.3;
            slice.left_edge.y -= 0.3;
            slice.right_edge.y -= 0.3;
        }
        let gameplay = Gameplay::default();
        let prepared = PreparedGameplay {
            surfaces: vec![1; slices.len()],
            scenes: Default::default(),
            lines: Default::default(),
            edges: Vec::new(),
            start_slice: 0,
        };
        let mut builder = Builder::default();
        check_grid(
            &mut builder,
            &slices,
            &gameplay,
            &prepared,
            8,
            Some(&flat_grid(&lowered)),
            None,
        );
        let report = builder.finish();
        assert!(report.publishable, "{report:#?}");
    }

    fn wall_edges(slices: &[Slice], offset: f32, skip: &[usize]) -> CollisionEdges {
        let mut bytes = 29087u32.to_le_bytes().to_vec();
        for index in 0..slices.len() {
            if skip.contains(&index) {
                continue;
            }
            let current = slices[index];
            let next = slices[(index + 1) % slices.len()];
            for side in 0..2 {
                let point = |slice: Slice| {
                    let outward = (slice.right_edge - slice.left_edge).normalize_or_zero();
                    if side == 0 {
                        slice.right_edge + outward * offset
                    } else {
                        slice.left_edge - outward * offset
                    }
                };
                bytes.extend(0x10u32.to_le_bytes());
                bytes.extend(crate::crp_export::floats(
                    point(current)
                        .to_array()
                        .into_iter()
                        .chain(point(next).to_array()),
                ));
            }
        }
        CollisionEdges::parse(bytes).unwrap()
    }

    #[test]
    fn barriers_may_sit_on_the_runoff() {
        let fixture = fixture();
        for offset in [0.0, 4.0, 10.0] {
            let edges = wall_edges(&fixture.slices, offset, &[]);
            let mut builder = Builder::default();
            check_barriers(
                &mut builder,
                &fixture.slices,
                &fixture.circuit.gameplay,
                Some(&edges),
            );
            let report = builder.finish();
            assert!(report.publishable, "offset {offset}: {report:#?}");
        }

        // A wall file that does not follow the route is one warning: the engine
        // rebuilds its cache from the track mesh and the package keeps its walls.
        let edges = wall_edges(&fixture.slices, 20.0, &[]);
        let mut builder = Builder::default();
        check_barriers(
            &mut builder,
            &fixture.slices,
            &fixture.circuit.gameplay,
            Some(&edges),
        );
        let report = builder.finish();
        assert!(report.publishable, "{report:#?}");
        assert!(
            report.diagnostics.iter().any(
                |entry| entry.code == "barrier_coverage" && entry.severity == Severity::Warning
            ),
            "{report:#?}"
        );

        // A local gap in a route-derived wall file stays an error.
        let edges = wall_edges(&fixture.slices, 0.0, &[3, 4]);
        let mut builder = Builder::default();
        check_barriers(
            &mut builder,
            &fixture.slices,
            &fixture.circuit.gameplay,
            Some(&edges),
        );
        let report = builder.finish();
        assert!(!report.publishable, "{report:#?}");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "barrier_missing" && entry.severity == Severity::Error),
            "{report:#?}"
        );
    }

    #[test]
    fn distributable_validation_checks_only_shipped_resources() {
        let fixture = fixture();
        let catalogue = fixture.root.path().join(CATALOGUE);
        fs::create_dir_all(catalogue.parent().unwrap()).unwrap();
        let record = |id: u32, title: u32, file: &[u8]| {
            let mut bytes = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
            bytes[0..4].copy_from_slice(&id.to_le_bytes());
            bytes[4..8].copy_from_slice(&title.to_le_bytes());
            bytes[8..8 + file.len()].copy_from_slice(file);
            bytes
        };
        let mut bytes = record(1, 5, b"stock");
        bytes.extend(record(2, 6, b"test_track"));
        fs::write(&catalogue, bytes).unwrap();

        let input = PackageInput {
            root: fixture.root.path(),
            track_id: "test_track",
            circuit: Some(&fixture.circuit),
            slices: &fixture.slices,
            gameplay: Some(&fixture.circuit.gameplay),
            prepared: Some(&fixture.prepared),
            source_installation: None,
            source_track_id: None,
            primary_target: None,
            targets: &[],
            racer_count: 4,
            collision: Some(&flat_grid(&fixture.slices)),
            visual: None,
        };
        let full = validate(&input);
        assert!(
            full.diagnostics
                .iter()
                .any(|entry| entry.code == "registration_locale_missing"),
            "{full:#?}"
        );

        let report = validate_distributable(&input);
        assert!(report.publishable, "{report:#?}");
        assert_eq!(report.error_count, 0);

        for index in 0..fixture.prepared.lines.len() {
            fs::remove_file(
                fixture
                    .root
                    .path()
                    .join(format!("GameData/Track/racer/work/test_track{index}.lsp")),
            )
            .unwrap();
        }
        assert!(!validate(&input).publishable);
        // The engine loads both lines at race start, so the archive ships them.
        let report = validate_distributable(&input);
        assert!(!report.publishable, "{report:#?}");
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|entry| entry.code == "line_missing")
                .count(),
            2,
            "{report:#?}"
        );

        fs::remove_file(
            fixture
                .root
                .path()
                .join("GameData/Track/test_track_bstart.scn"),
        )
        .unwrap();
        let report = validate_distributable(&input);
        assert!(report.diagnostics.iter().any(|entry| {
            entry.code == "missing_resource"
                && entry
                    .resource
                    .as_deref()
                    .is_some_and(|path| path.ends_with("test_track_bstart.scn"))
        }));
    }

    #[test]
    fn distributable_validation_requires_both_racing_lines() {
        let fixture = fixture();
        let input = PackageInput {
            root: fixture.root.path(),
            track_id: "test_track",
            circuit: Some(&fixture.circuit),
            slices: &fixture.slices,
            gameplay: Some(&fixture.circuit.gameplay),
            prepared: Some(&fixture.prepared),
            source_installation: None,
            source_track_id: None,
            primary_target: None,
            targets: &[],
            racer_count: 4,
            collision: Some(&flat_grid(&fixture.slices)),
            visual: None,
        };
        let report = validate_distributable(&input);
        assert!(report.publishable, "{report:#?}");

        fs::remove_file(
            fixture
                .root
                .path()
                .join("GameData/Track/racer/work/test_track1.lsp"),
        )
        .unwrap();
        let report = validate_distributable(&input);
        assert!(!report.publishable, "{report:#?}");
        assert_eq!(report.error_count, 1, "{report:#?}");
        assert!(report.diagnostics.iter().any(|entry| {
            entry.code == "line_missing"
                && entry.object.as_deref() == Some("backward")
                && entry
                    .resource
                    .as_deref()
                    .is_some_and(|path| path.ends_with("test_track1.lsp"))
        }));
    }

    #[test]
    fn distributable_validation_requires_a_whole_sky_group() {
        let fixture = fixture();
        let input = PackageInput {
            root: fixture.root.path(),
            track_id: "test_track",
            circuit: Some(&fixture.circuit),
            slices: &fixture.slices,
            gameplay: Some(&fixture.circuit.gameplay),
            prepared: Some(&fixture.prepared),
            source_installation: None,
            source_track_id: None,
            primary_target: None,
            targets: &[],
            racer_count: 4,
            collision: Some(&flat_grid(&fixture.slices)),
            visual: None,
        };
        // A circuit without a sky ships no sky files and stays publishable.
        assert!(validate_distributable(&input).publishable);

        for extension in crate::circuit::SKY_EXTENSIONS {
            let path = crate::circuit::sky_path("test_track", extension);
            write_file(fixture.root.path(), &path.display().to_string(), b"sky");
        }
        let report = validate_distributable(&input);
        assert!(report.publishable, "{report:#?}");

        fs::remove_file(
            fixture
                .root
                .path()
                .join(crate::circuit::sky_path("test_track", "bin")),
        )
        .unwrap();
        let report = validate_distributable(&input);
        assert!(!report.publishable, "{report:#?}");
        assert_eq!(report.error_count, 1, "{report:#?}");
        assert!(report.diagnostics.iter().any(|entry| {
            entry.code == "sky_incomplete"
                && entry.object.as_deref() == Some("bin")
                && entry
                    .resource
                    .as_deref()
                    .is_some_and(|path| path.ends_with("test_track.bin"))
        }));
    }

    #[test]
    fn grid_slots_follow_the_engine_rule() {
        let slices = slices();
        let slots = grid_slots(&slices, 10, 4, false);
        assert_eq!(slots.len(), 4);
        assert_eq!(slots[0].slice, (10 + 10) % slices.len());
        assert_eq!(slots[3].slice, (10 + 1) % slices.len());
        assert!(slots[0].side);
        assert!(!slots[1].side);
        assert!(
            (slots[0].position
                - (slices[slots[0].slice].center
                    + slices[slots[0].slice].right * slices[slots[0].slice].half_width() * 0.5
                    + Vec3::Y * 0.5))
                .length()
                < 1e-4
        );
        let backwards = grid_slots(&slices, 10, 4, true);
        assert_eq!(backwards[0].slice, slots[0].slice);
        assert_eq!(
            backwards[0].position,
            slices[slots[0].slice].center
                - slices[slots[0].slice].right * slices[slots[0].slice].half_width() * 0.5
                + Vec3::Y * 0.5
        );
    }

    #[test]
    fn grid_detects_off_road_and_overlap() {
        let slices = slices();
        let mut builder = Builder::default();
        let gameplay = Gameplay::default();
        let prepared = PreparedGameplay {
            surfaces: vec![1; slices.len()],
            scenes: Default::default(),
            lines: Default::default(),
            edges: Vec::new(),
            start_slice: 0,
        };
        // An empty grid has no drivable patches: every slot is off-road.
        let empty = TriangleGrid::build(Vec::new(), 30.0);
        check_grid(
            &mut builder,
            &slices,
            &gameplay,
            &prepared,
            4,
            Some(&empty),
            None,
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .filter(|entry| entry.code == "grid_off_road")
                .count()
                == 4
        );

        let mut builder = Builder::default();
        check_grid(
            &mut builder,
            &slices,
            &gameplay,
            &prepared,
            1,
            Some(&flat_grid(&slices)),
            None,
        );
        assert!(builder.finish().publishable);
    }

    #[test]
    fn route_gap_and_grade_include_coordinates() {
        let slices = slices();
        let grid = flat_grid(&slices);
        let gameplay = Gameplay::default();
        let mut builder = Builder::default();
        check_route(&mut builder, &slices, &gameplay, Some(&grid));
        let report = builder.finish();
        assert!(report.publishable, "{report:#?}");

        // A route with one raised section produces a height jump.
        let mut raised = slices.clone();
        raised[5].center.y += 1.5;
        let mut builder = Builder::default();
        check_route(&mut builder, &raised, &gameplay, Some(&flat_grid(&raised)));
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "route_grade" || entry.code == "route_coverage_gap")
        );

        // No collision at all is a coverage gap with the sample coordinate.
        let mut builder = Builder::default();
        let empty = TriangleGrid::build(Vec::new(), 30.0);
        check_route(&mut builder, &slices, &gameplay, Some(&empty));
        let report = builder.finish();
        let gap = report
            .diagnostics
            .iter()
            .find(|entry| entry.code == "route_coverage_gap")
            .unwrap();
        assert!(gap.location.is_some());
        assert!(gap.sample_index.is_some());
    }

    #[test]
    fn visual_coverage_reports_missing_triangles_and_offsets() {
        let slices = slices();
        let sample = slices[0].center;
        let triangle = |offset: f32, asset: &str| VisualTriangle {
            asset: asset.to_owned(),
            points: [
                sample + Vec3::new(-2.0, offset, -2.0),
                sample + Vec3::new(2.0, offset, -2.0),
                sample + Vec3::new(0.0, offset, 2.0),
            ],
        };
        let mut builder = Builder::default();
        check_visual(&mut builder, &slices, &[triangle(0.0, "road")]);
        let report = builder.finish();
        // Only the first section is covered; the rest is summarized by section.
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "visual_gap" && entry.object.as_deref() == Some("road"))
        );

        let mut builder = Builder::default();
        check_visual(&mut builder, &slices, &[triangle(1.0, "bridge")]);
        let report = builder.finish();
        assert!(
            report.diagnostics.iter().any(
                |entry| entry.code == "visual_overhang" || entry.code == "visual_height_offset"
            )
        );
    }

    #[test]
    fn stock_identity_checks_the_catalogue_without_scanning_track_files() {
        let root = tempfile::tempdir().unwrap();
        let mut catalogue = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
        catalogue[0..4].copy_from_slice(&1u32.to_le_bytes());
        catalogue[4..8].copy_from_slice(&5u32.to_le_bytes());
        catalogue[8..15].copy_from_slice(b"coastal");
        catalogue[0x30..0x37].copy_from_slice(b"Coastal");
        let path = root.path().join(CATALOGUE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &catalogue).unwrap();

        let report = validate_stock_identity("coastal", "Coastal", root.path());
        assert!(report.publishable, "{:?}", report.diagnostics);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_duplicate_track_file"
                    && entry.severity == Severity::Warning)
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_duplicate_name")
        );

        // A staged circuit appends its own record, so one matching row is not a
        // conflict when the package declares a primary registration.
        let manifest = root.path().join("registration/targets.json");
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        fs::write(&manifest, br#"[{"directory":"","files":[]}]"#).unwrap();
        let report = validate_stock_identity("coastal", "Coastal", root.path());
        assert!(report.publishable, "{:?}", report.diagnostics);
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);

        // Stock row plus the appended custom row still warns.
        let mut both = catalogue.clone();
        both.extend_from_slice(&catalogue);
        fs::write(&path, &both).unwrap();
        let report = validate_stock_identity("coastal", "Coastal", root.path());
        assert!(report.publishable, "{:?}", report.diagnostics);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_duplicate_track_file")
        );

        let report = validate_stock_identity("test_oval", "Test Oval", root.path());
        assert!(report.publishable);
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn registration_finds_duplicate_name_and_missing_locale_entries() {
        let root = tempfile::tempdir().unwrap();
        let mut catalogue = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
        catalogue[0..4].copy_from_slice(&1u32.to_le_bytes());
        catalogue[4..8].copy_from_slice(&5u32.to_le_bytes());
        catalogue[8..17].copy_from_slice(b"old_track");
        catalogue[0x30..0x3A].copy_from_slice(b"Test Track");
        catalogue[0x6e..0x70].copy_from_slice(&1u16.to_le_bytes());
        let path = root.path().join(CATALOGUE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &catalogue).unwrap();
        let locale = locale(5, [b"Old Track", b"Old Track"]);
        let path = root.path().join(LOCALE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &locale).unwrap();
        let mut builder = Builder::default();
        check_registration(&mut builder, root.path(), "test_track");
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_duplicate_name")
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_track_missing")
        );
    }

    #[test]
    fn old_profile_is_reported_and_left_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let installation = root.path().join("install");
        let save = root.path().join("save");
        fs::create_dir_all(installation.join("FEData/Data")).unwrap();
        fs::create_dir_all(&save).unwrap();
        let mut catalogue = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
        catalogue[0..4].copy_from_slice(&1u32.to_le_bytes());
        catalogue[8..13].copy_from_slice(b"stock");
        fs::write(installation.join(CATALOGUE), &catalogue).unwrap();
        let mut saved = catalogue.clone();
        saved[0..4].copy_from_slice(&42u32.to_le_bytes());
        let saved_path = save.join("nfs5.trk");
        fs::write(&saved_path, &saved).unwrap();
        let target = Target {
            installation: installation.clone(),
            save_directory: Some(save.clone()),
        };
        let mut builder = Builder::default();
        check_registration_target(&mut builder, &target, "new_track");
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "saved_records_mismatch")
        );
        assert_eq!(fs::read(&saved_path).unwrap(), saved);
    }

    struct Fixture {
        root: tempfile::TempDir,
        circuit: crate::circuit::Circuit,
        slices: Vec<Slice>,
        prepared: PreparedGameplay,
    }

    fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn fixture() -> Fixture {
        let mut circuit = crate::circuit::tests::oval();
        circuit.id = "test_track".to_owned();
        let slices = circuit.slices().unwrap();
        let prepared = circuit.prepare_gameplay().unwrap();
        let root = tempfile::tempdir().unwrap();
        write_file(
            root.path(),
            "GameData/Track/test_track.crp",
            &crate::document::tests::minimal_crp(),
        );
        write_file(
            root.path(),
            "GameData/Track/test_track.fsh",
            crate::textures::test_support::catalog().source(),
        );
        write_file(
            root.path(),
            "GameData/Track/test_track.edg",
            &prepared.edges,
        );
        let scene = b"CAMERA_ELEMENT 4\n0 0 0\n1 0 0 0 1 0 0 0 1\nCircuit camera\n";
        for suffix in ["_fstart.scn", "_bstart.scn", "_cameras.scn"] {
            write_file(
                root.path(),
                &format!("GameData/Track/test_track{suffix}"),
                scene,
            );
        }
        for (index, bytes) in prepared.lines.iter().enumerate() {
            write_file(
                root.path(),
                &format!("GameData/Track/racer/work/test_track{index}.lsp"),
                bytes,
            );
        }
        Fixture {
            root,
            circuit,
            slices,
            prepared,
        }
    }

    fn validate_fixture(fixture: &Fixture, racer_count: usize) -> ValidationReport {
        validate(&PackageInput {
            root: fixture.root.path(),
            track_id: "test_track",
            circuit: Some(&fixture.circuit),
            slices: &fixture.slices,
            gameplay: Some(&fixture.circuit.gameplay),
            prepared: Some(&fixture.prepared),
            source_installation: None,
            source_track_id: None,
            primary_target: None,
            targets: &[],
            racer_count,
            collision: Some(&flat_grid(&fixture.slices)),
            visual: None,
        })
    }

    #[test]
    fn valid_package_is_publishable() {
        let fixture = fixture();
        let report = validate_fixture(&fixture, 4);
        assert!(report.publishable, "{report:#?}");
        assert_eq!(report.error_count, 0);
    }

    #[test]
    fn package_report_finds_hole_grid_line_and_registration_problems() {
        let fixture = fixture();
        let empty = TriangleGrid::build(Vec::new(), 30.0);
        let report = validate(&PackageInput {
            root: fixture.root.path(),
            track_id: "test_track",
            circuit: Some(&fixture.circuit),
            slices: &fixture.slices,
            gameplay: Some(&fixture.circuit.gameplay),
            prepared: Some(&fixture.prepared),
            source_installation: None,
            source_track_id: None,
            primary_target: None,
            targets: &[],
            racer_count: 4,
            collision: Some(&empty),
            visual: None,
        });
        let codes: Vec<_> = report
            .diagnostics
            .iter()
            .map(|entry| entry.code.as_str())
            .collect();
        assert!(codes.contains(&"route_coverage_gap"), "{codes:?}");
        assert!(codes.contains(&"grid_off_road"), "{codes:?}");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "route_coverage_gap"
                    && entry.location.is_some()
                    && entry.sample_index.is_some())
        );
    }

    #[test]
    fn start_scene_mismatch_is_reported() {
        let fixture = fixture();
        let slice = fixture.slices[10];
        let trigger = format!(
            "TRIGGER_ELEMENT 5\n{} {} {}\n{} {} {} {} {} {}\n2 1 1 14 0.25 0 200 -1 -1 -1 -1 -1 -1 0 65535 0 0\n{} {} {} {} {} {}\n0 0 0 0 0 0 0 0\n",
            slice.center.x,
            slice.center.y,
            slice.center.z,
            slice.forward.x,
            slice.forward.y,
            slice.forward.z,
            slice.up.x,
            slice.up.y,
            slice.up.z,
            slice.left_edge.x,
            slice.left_edge.y,
            slice.left_edge.z,
            slice.right_edge.x,
            slice.right_edge.y,
            slice.right_edge.z,
        );
        write_file(
            fixture.root.path(),
            "GameData/Track/test_track_fstart.scn",
            trigger.as_bytes(),
        );
        let mut builder = Builder::default();
        check_start_scenes(
            &mut builder,
            fixture.root.path(),
            "test_track",
            &fixture.slices,
            &fixture.prepared,
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "start_scene_mismatch")
        );
    }

    #[test]
    fn fold_barrier_gap_and_grid_barrier_are_reported() {
        let fixture = fixture();
        let mut folded = fixture.slices.clone();
        folded[4].center = folded[3].center * 2.0 - folded[4].center;
        folded[6].left_edge = folded[6].center - folded[6].right * 2.0;
        folded[6].right_edge = folded[6].center + folded[6].right * 2.0;
        let mut builder = Builder::default();
        check_route(&mut builder, &folded, &fixture.circuit.gameplay, None);
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "route_fold")
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "route_width")
        );

        let empty = CollisionEdges::parse(4u32.to_le_bytes().to_vec()).unwrap();
        let mut builder = Builder::default();
        check_barriers(
            &mut builder,
            &fixture.slices,
            &fixture.circuit.gameplay,
            Some(&empty),
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "barrier_missing")
        );

        let start = fixture.prepared.start_slice;
        let slot_slice = (start + 1) % fixture.slices.len();
        let slice = fixture.slices[slot_slice];
        let mut edg = 29087u32.to_le_bytes().to_vec();
        let from = slice.center - slice.forward * 2.0 + slice.right * 0.1;
        let to = slice.center + slice.forward * 2.0 + slice.right * 0.1;
        edg.extend(0x10u32.to_le_bytes());
        edg.extend(crate::crp_export::floats(
            from.to_array().into_iter().chain(to.to_array()),
        ));
        let edges = CollisionEdges::parse(edg).unwrap();
        let mut builder = Builder::default();
        check_grid(
            &mut builder,
            &fixture.slices,
            &fixture.circuit.gameplay,
            &fixture.prepared,
            1,
            None,
            Some(&edges),
        );
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "grid_barrier_crossing")
        );

        let mut narrow = fixture.slices.clone();
        let start = fixture.prepared.start_slice;
        let slot_slice = (start + 1) % fixture.slices.len();
        narrow[slot_slice].left_edge = narrow[slot_slice].center - narrow[slot_slice].right * 0.5;
        narrow[slot_slice].right_edge = narrow[slot_slice].center + narrow[slot_slice].right * 0.5;
        let mut builder = Builder::default();
        check_grid(
            &mut builder,
            &narrow,
            &fixture.circuit.gameplay,
            &fixture.prepared,
            2,
            None,
            None,
        );
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "grid_overlap")
        );
    }

    #[test]
    fn line_checks_find_open_and_out_of_corridor_points() {
        let fixture = fixture();
        let count = fixture.slices.len();
        let encoded = |points: &[[f32; 2]]| {
            let mut bytes = 1u32.to_le_bytes().to_vec();
            for point in points {
                bytes.extend(point[0].to_le_bytes());
                bytes.extend(point[1].to_le_bytes());
            }
            bytes
        };
        let centers: Vec<_> = fixture
            .slices
            .iter()
            .map(|slice| [slice.center.x, slice.center.z])
            .collect();

        let mut outside = centers.clone();
        outside[5] = [10_000.0, 10_000.0];
        write_file(
            fixture.root.path(),
            "GameData/Track/racer/work/test_track0.lsp",
            &encoded(&outside),
        );
        let mut builder = Builder::default();
        check_lines(
            &mut builder,
            fixture.root.path(),
            "test_track",
            &fixture.slices,
            &fixture.prepared,
            None,
        );
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "line_corridor")
        );

        let mut open = centers.clone();
        open[count - 1] = [centers[0][0] + 50.0, centers[0][1]];
        write_file(
            fixture.root.path(),
            "GameData/Track/racer/work/test_track0.lsp",
            &encoded(&open),
        );
        let mut builder = Builder::default();
        check_lines(
            &mut builder,
            fixture.root.path(),
            "test_track",
            &fixture.slices,
            &fixture.prepared,
            None,
        );
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "line_open")
        );

        fs::remove_file(
            fixture
                .root
                .path()
                .join("GameData/Track/racer/work/test_track1.lsp"),
        )
        .unwrap();
        let mut builder = Builder::default();
        check_resources(
            &mut builder,
            fixture.root.path(),
            "test_track",
            ResourceScope::Circuit,
        );
        let report = builder.finish();
        assert!(report.diagnostics.iter().any(|entry| {
            entry.code == "line_missing"
                && entry.object.as_deref() == Some("backward")
                && entry
                    .resource
                    .as_deref()
                    .is_some_and(|path| path.ends_with("test_track1.lsp"))
        }));
    }

    #[test]
    fn own_catalogue_record_is_not_a_duplicate_name() {
        let fixture = fixture();
        let catalogue = catalogue(&[(1, 5, "test_track", "Test Track")]);
        write_file(fixture.root.path(), CATALOGUE, &catalogue);
        let mut builder = Builder::default();
        check_registration(&mut builder, fixture.root.path(), "test_track");
        let report = builder.finish();
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_duplicate_name"),
            "{report:#?}"
        );
    }

    #[test]
    fn missing_locale_selector_is_reported() {
        let fixture = fixture();
        let catalogue = catalogue(&[(1, 5, "test_track", "Test Track")]);
        write_file(fixture.root.path(), CATALOGUE, &catalogue);
        write_file(
            fixture.root.path(),
            LOCALE,
            &locale(5, [b"Test Track", b"Test Track"]),
        );
        let mut builder = Builder::default();
        check_registration(&mut builder, fixture.root.path(), "test_track");
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "registration_locale_entry")
        );
    }

    fn catalogue(records: &[(u32, u32, &str, &str)]) -> Vec<u8> {
        let mut bytes = vec![0; records.len() * nfs_formats::career::TRACK_RECORD_SIZE];
        for (index, &(id, title, file, name)) in records.iter().enumerate() {
            let record = &mut bytes[index * nfs_formats::career::TRACK_RECORD_SIZE..]
                [..nfs_formats::career::TRACK_RECORD_SIZE];
            record[0..4].copy_from_slice(&id.to_le_bytes());
            record[4..8].copy_from_slice(&title.to_le_bytes());
            record[8..8 + file.len()].copy_from_slice(file.as_bytes());
            record[0x30..0x30 + name.len()].copy_from_slice(name.as_bytes());
            record[0x6e..0x70].copy_from_slice(&1u16.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn large_textures_warn_without_blocking_publication() {
        let mut builder = Builder::default();
        check_fsh(
            &mut builder,
            Path::new("large.fsh"),
            &huge_fsh(1024, 1024, 0),
        );
        let report = builder.finish();
        assert!(report.publishable, "{report:#?}");
        assert_eq!(report.warning_count, 1, "{report:#?}");
        let warning = report
            .diagnostics
            .iter()
            .find(|entry| entry.code == "fsh_large_texture")
            .expect("large-texture warning");
        assert_eq!(warning.severity, Severity::Warning);
        assert_eq!(warning.object.as_deref(), Some("huge"));
        assert!(warning.message.contains("1024×1024"), "{warning:#?}");
        assert_eq!(warning.measured, Some(1024.0));

        let mut builder = Builder::default();
        check_fsh(&mut builder, Path::new("small.fsh"), &huge_fsh(256, 256, 0));
        let report = builder.finish();
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "fsh_large_texture"),
            "{report:#?}"
        );
    }

    #[test]
    fn resource_limits_are_reported() {
        let mut builder = Builder::default();
        check_fsh(
            &mut builder,
            Path::new("huge.fsh"),
            &huge_fsh(2049, 2049, 0),
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "fsh_dimension_limit")
        );

        let mut builder = Builder::default();
        check_fsh(
            &mut builder,
            Path::new("huge.fsh"),
            &huge_fsh(4096, 4096, 1),
        );
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "texture_budget")
        );

        let mut edg = 29087u32.to_le_bytes().to_vec();
        for index in 0..=MAX_EDG_RECORDS {
            edg.extend(0x10u32.to_le_bytes());
            edg.extend(crate::crp_export::floats(
                [index as f32, 0.0, 0.0, index as f32, 0.0, 1.0].into_iter(),
            ));
        }
        let mut builder = Builder::default();
        check_edg(&mut builder, Path::new("huge.edg"), &edg);
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "edg_record_limit")
        );

        let element = "CAMERA_ELEMENT 4\n0 0 0\n1 0 0 0 1 0 0 0 1\nCamera\n";
        let scene = element.repeat(MAX_SCN_ELEMENTS + 1);
        let mut builder = Builder::default();
        check_scn(&mut builder, Path::new("huge.scn"), scene.as_bytes());
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "scn_element_limit")
        );

        let mut builder = Builder::default();
        check_crp_counts(
            &mut builder,
            "huge.crp",
            usize::from(u16::MAX) + 1,
            usize::from(u16::MAX) + 1,
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "crp_material_limit")
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "crp_article_limit")
        );
    }

    fn huge_fsh(width: u16, height: u16, mips: u16) -> Vec<u8> {
        let mut data = b"SHPI".to_vec();
        data.extend(40u32.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend(b"GIMX");
        data.extend(b"huge");
        data.extend(24u32.to_le_bytes());
        data.push(0x7d);
        data.extend([0, 0, 0]);
        data.extend(width.to_le_bytes());
        data.extend(height.to_le_bytes());
        data.extend([0, 0, 0, 0, 0, 0]);
        data.extend((mips << 12).to_le_bytes());
        data
    }

    fn locale(id: u16, strings: [&[u8]; 2]) -> Vec<u8> {
        let mut bytes = vec![0; 24];
        bytes[..4].copy_from_slice(b"LOCH");
        bytes[4..8].copy_from_slice(&24u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..14].copy_from_slice(&2u16.to_le_bytes());
        bytes.extend(b"LOCI");
        bytes.extend(20u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(id.to_le_bytes());
        bytes.extend([0; 2]);
        for (language, string) in strings.into_iter().enumerate() {
            let offset = bytes.len();
            bytes[16 + 4 * language..20 + 4 * language]
                .copy_from_slice(&(offset as u32).to_le_bytes());
            bytes.extend(b"LOCL");
            bytes.extend((21 + string.len() as u32).to_le_bytes());
            bytes.extend([0; 4]);
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(20u32.to_le_bytes());
            bytes.extend(string);
            bytes.push(0);
        }
        bytes
    }
}
