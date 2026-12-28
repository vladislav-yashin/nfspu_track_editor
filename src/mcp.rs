use crate::{
    asset_preview::{
        AssetPreviewError, AssetPreviewSnapshot, PreviewSnapshot, PreviewTargetRequest,
    },
    circuit::{self, Circuit},
    circuit_gameplay::{
        Barriers, Direction, EffectiveRacingLine, Gameplay, GameplayError,
        PrimitiveSurfaceAssignment, RacingLineSource, SectionRange, SurfaceAssignment,
    },
    collision_edges::{self, EdgeAddition, EdgeEditError, EdgeReplacement, EffectiveEdge},
    collision_probe::CarBox,
    document::{
        Document, EditConflict, HistoryAction, HistoryResult, InvalidObjectEdit, MissingObject,
        MoveRequest, ObjectEdit, Position, SnapError,
        circuit_update::{CircuitUpdateGameplay, IndexedReplacements},
    },
    mesh_edit::{
        InspectionSection, MAX_MESH_COORDINATE, MAX_MESH_OPERATIONS, MAX_MESH_PAGE_BYTES,
        MAX_MESH_PAGE_ENTRIES, MAX_MESH_POLYGONS, MAX_MESH_PRIMITIVES, MAX_MESH_VERTICES,
        MeshError, MeshOperation, MeshTriangleFace, MeshVertexMove, PlacementMesh,
    },
    object_import::{Bindings, MAX_GLB_BYTES, Prepared},
    objects::ScaleError,
    staged_tracks,
    surface_material::{
        MAX_SURFACE_PRIMITIVES, MAX_UV_EDITS, SurfaceEditDocument, SurfaceError, SurfaceTarget,
        UvEdit,
    },
    terrain_edit::{
        self, BoundaryStatus, MAX_TERRAIN_HEIGHTS, MAX_TERRAIN_TILES, TerrainError,
        TerrainHeightAssignment, TerrainHeightRequest, TerrainInspection, TerrainTile,
        TerrainVertexRef,
    },
    textures::MAX_PNG_BYTES,
    track_geometry::{self, SliceAvailability, SliceSource, TrackSnapshot},
    viewport::{
        CaptureFailure, CapturedFrame, IsolatedPreviewFailure,
        mcp_image::{ImageResponse, PngImage, RgbaView, resolve_max_dimension},
    },
};
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use eframe::egui;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::runtime::{Builder, Runtime};

pub type SharedDocument = Arc<Mutex<Option<Document>>>;
type PendingUi = Arc<Mutex<Option<UiCommand>>>;
type PendingHistory = Arc<Mutex<Option<HistoryCommand>>>;
type PendingViewport = Arc<Mutex<Option<ViewportRequest>>>;
type PendingAssetPreview = Arc<Mutex<Option<AssetPreviewCommand>>>;
pub(crate) type HistoryCancellation = Arc<dyn Fn() -> bool + Send + Sync>;

const DEFAULT_VIEWPORT_MAX_DIMENSION: u32 = 1280;
const DEFAULT_ASSET_PREVIEW_MAX_DIMENSION: u32 = 512;
const VIEWPORT_DEADLINE: Duration = Duration::from_secs(5);
const ASSET_PREVIEW_DEADLINE: Duration = Duration::from_secs(5);

/// The projection cached for one document revision. The cache keeps exactly
/// one slot, so reading many pages of the same revision projects the effective
/// geometry once.
#[derive(Clone)]
struct GeometrySnapshot {
    document_id: String,
    revision: u64,
    snapshot: Arc<TrackSnapshot>,
}

type GeometrySnapshotCache = Arc<Mutex<Option<GeometrySnapshot>>>;

#[derive(Clone, Debug)]
pub(crate) struct OpenTrackCommand {
    pub track_id: String,
    pub catalogue_token: String,
    pub target: OpenTrackTarget,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OpenTrackTarget {
    Empty,
    Current {
        document_id: String,
        expected_revision: u64,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum UiCommandKind {
    ListTracks,
    OpenCircuit { package: PathBuf },
    OpenTrack(OpenTrackCommand),
}

pub(crate) struct UiCommand {
    pub(crate) kind: UiCommandKind,
    result: tokio::sync::oneshot::Sender<Result<serde_json::Value>>,
    cancelled: HistoryCancellation,
    identity: Arc<()>,
}

impl UiCommand {
    pub(crate) fn is_cancelled(&self) -> bool {
        (self.cancelled)() || self.result.is_closed()
    }

    pub(crate) fn respond(self, result: Result<serde_json::Value>) {
        let _ = self.result.send(result);
    }
}

#[derive(Debug)]
pub(crate) struct UiFailure {
    pub(crate) code: &'static str,
    message: String,
    details: serde_json::Map<String, serde_json::Value>,
}

impl UiFailure {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: serde_json::Map::new(),
        }
    }

    pub(crate) fn detail(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.details.insert(key.to_owned(), value.into());
        self
    }
}

impl std::fmt::Display for UiFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for UiFailure {}

#[derive(Debug)]
pub(crate) struct HistoryCancelled;

impl std::fmt::Display for HistoryCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("The history change was cancelled before the editor applied it")
    }
}

impl std::error::Error for HistoryCancelled {}

pub struct HistoryCommand {
    action: HistoryAction,
    document_id: String,
    expected_revision: u64,
    result: tokio::sync::oneshot::Sender<Result<HistoryResult>>,
    cancelled: HistoryCancellation,
    identity: Arc<()>,
}

impl HistoryCommand {
    pub(crate) fn is_cancelled(&self) -> bool {
        (self.cancelled)() || self.result.is_closed()
    }

    pub(crate) fn execute(&self, document: &SharedDocument) -> Result<HistoryResult> {
        let mut active = document.lock().expect("editor state");
        ensure!(!self.is_cancelled(), HistoryCancelled);
        let document = active.as_mut().ok_or(EditConflict)?;
        document.history_from_mcp(self.action, &self.document_id, self.expected_revision)
    }

    pub(crate) fn respond(self, result: Result<HistoryResult>) {
        let _ = self.result.send(result);
    }
}

#[cfg(test)]
pub(crate) fn history_command_for_test(
    action: HistoryAction,
    document_id: String,
    expected_revision: u64,
    cancelled: HistoryCancellation,
) -> (
    HistoryCommand,
    tokio::sync::oneshot::Receiver<Result<HistoryResult>>,
) {
    let (result, receive) = tokio::sync::oneshot::channel();
    (
        HistoryCommand {
            action,
            document_id,
            expected_revision,
            result,
            cancelled,
            identity: Arc::new(()),
        },
        receive,
    )
}

pub(crate) struct ViewportRequest {
    document_id: Option<String>,
    expected_revision: Option<u64>,
    max_dimension: u32,
    result: tokio::sync::oneshot::Sender<Result<CapturedViewport, CaptureFailure>>,
    cancelled: HistoryCancellation,
    identity: Arc<()>,
}

pub(crate) struct BoundViewport {
    document_id: String,
    track_id: Option<String>,
    revision: u64,
    max_dimension: u32,
    result: tokio::sync::oneshot::Sender<Result<CapturedViewport, CaptureFailure>>,
}

#[derive(Debug)]
pub(crate) struct CapturedViewport {
    frame: CapturedFrame,
    document_id: String,
    track_id: Option<String>,
    revision: u64,
    max_dimension: u32,
}

impl ViewportRequest {
    pub(crate) fn is_cancelled(&self) -> bool {
        (self.cancelled)() || self.result.is_closed()
    }

    pub(crate) fn bind(self, document: &SharedDocument) -> Option<BoundViewport> {
        if self.is_cancelled() {
            return None;
        }
        let active = document.lock().expect("editor state");
        let Some(active) = active.as_ref() else {
            let _ = self.result.send(Err(CaptureFailure::Unavailable(
                "Open a track before capturing the viewport".to_owned(),
            )));
            return None;
        };
        let context = Document::context(Some(active));
        let Some(document_id) = context.document_id else {
            let _ = self.result.send(Err(CaptureFailure::Unavailable(
                "Open a track before capturing the viewport".to_owned(),
            )));
            return None;
        };
        if self
            .document_id
            .as_deref()
            .is_some_and(|requested| requested != document_id)
            || self
                .expected_revision
                .is_some_and(|revision| revision != active.revision())
        {
            let _ = self.result.send(Err(CaptureFailure::Stale));
            return None;
        }
        Some(BoundViewport {
            document_id,
            track_id: context.track_id.map(ToOwned::to_owned),
            revision: active.revision(),
            max_dimension: self.max_dimension,
            result: self.result,
        })
    }

    pub(crate) fn fail_unavailable(self, message: impl Into<String>) {
        let _ = self
            .result
            .send(Err(CaptureFailure::Unavailable(message.into())));
    }

    pub(crate) fn fail_busy(self, message: impl Into<String>) {
        let _ = self.result.send(Err(CaptureFailure::Busy(message.into())));
    }
}

impl BoundViewport {
    pub(crate) fn target(&self) -> (&str, u64) {
        (&self.document_id, self.revision)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.result.is_closed()
    }

    pub(crate) fn deliver_frame(self, frame: CapturedFrame) {
        let _ = self.result.send(Ok(CapturedViewport {
            frame,
            document_id: self.document_id,
            track_id: self.track_id,
            revision: self.revision,
            max_dimension: self.max_dimension,
        }));
    }

    pub(crate) fn deliver_failure(self, failure: CaptureFailure) {
        let _ = self.result.send(Err(failure));
    }
}

#[cfg(test)]
pub(crate) fn viewport_request_for_test(
    document_id: Option<String>,
    expected_revision: Option<u64>,
    max_dimension: u32,
    cancelled: HistoryCancellation,
) -> (
    ViewportRequest,
    tokio::sync::oneshot::Receiver<Result<CapturedViewport, CaptureFailure>>,
) {
    let (result, receive) = tokio::sync::oneshot::channel();
    (
        ViewportRequest {
            document_id,
            expected_revision,
            max_dimension,
            result,
            cancelled,
            identity: Arc::new(()),
        },
        receive,
    )
}

pub(crate) struct AssetPreviewCommand {
    snapshot: AssetPreviewSnapshot,
    max_dimension: u32,
    result: tokio::sync::oneshot::Sender<Result<CapturedFrame, IsolatedPreviewFailure>>,
    cancelled: HistoryCancellation,
    identity: Arc<()>,
}

pub(crate) struct BoundAssetPreview {
    snapshot: AssetPreviewSnapshot,
    max_dimension: u32,
    result: tokio::sync::oneshot::Sender<Result<CapturedFrame, IsolatedPreviewFailure>>,
}

impl AssetPreviewCommand {
    pub(crate) fn is_cancelled(&self) -> bool {
        (self.cancelled)() || self.result.is_closed()
    }

    pub(crate) fn bind(self, document: &SharedDocument) -> Option<BoundAssetPreview> {
        if self.is_cancelled() {
            return None;
        }
        let active = document.lock().expect("editor state");
        let Some(active) = active.as_ref() else {
            let _ = self.result.send(Err(IsolatedPreviewFailure::Unavailable(
                "Open a track before previewing a model".to_owned(),
            )));
            return None;
        };
        if self.snapshot.check_current(active).is_err() {
            let _ = self.result.send(Err(IsolatedPreviewFailure::Stale));
            return None;
        }
        Some(BoundAssetPreview {
            snapshot: self.snapshot,
            max_dimension: self.max_dimension,
            result: self.result,
        })
    }

    pub(crate) fn fail_unavailable(self, message: impl Into<String>) {
        let _ = self
            .result
            .send(Err(IsolatedPreviewFailure::Unavailable(message.into())));
    }

    pub(crate) fn fail_busy(self, message: impl Into<String>) {
        let _ = self
            .result
            .send(Err(IsolatedPreviewFailure::Busy(message.into())));
    }
}

impl BoundAssetPreview {
    pub(crate) fn snapshot(&self) -> &AssetPreviewSnapshot {
        &self.snapshot
    }

    pub(crate) fn max_dimension(&self) -> u32 {
        self.max_dimension
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.result.is_closed()
    }

    pub(crate) fn deliver_frame(self, frame: CapturedFrame) {
        let _ = self.result.send(Ok(frame));
    }

    pub(crate) fn deliver_failure(self, failure: IsolatedPreviewFailure) {
        let _ = self.result.send(Err(failure));
    }
}

#[cfg(test)]
pub(crate) fn ui_command_for_test(
    kind: UiCommandKind,
    cancelled: HistoryCancellation,
) -> (
    UiCommand,
    tokio::sync::oneshot::Receiver<Result<serde_json::Value>>,
) {
    let (result, receive) = tokio::sync::oneshot::channel();
    (
        UiCommand {
            kind,
            result,
            cancelled,
            identity: Arc::new(()),
        },
        receive,
    )
}

fn capture_error(code: &str, message: impl Into<String>) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": code,
        "message": message.into(),
    }))
}

fn complete_viewport(capture: CapturedViewport, document: &SharedDocument) -> CallToolResult {
    let current = {
        let active = document.lock().expect("editor state");
        active.as_ref().is_some_and(|document| {
            document.revision() == capture.revision
                && Document::context(Some(document)).document_id.as_deref()
                    == Some(capture.document_id.as_str())
        })
    };
    if !current {
        return capture_error(
            "conflict",
            "The document changed before the viewport frame was delivered",
        );
    }
    let image = RgbaView::new(
        capture.frame.width,
        capture.frame.height,
        &capture.frame.pixels,
        capture.frame.row_order,
    )
    .and_then(|view| PngImage::encode(view, capture.max_dimension));
    match image {
        Ok(image) => ImageResponse::new(
            image,
            capture.document_id,
            capture.track_id,
            capture.revision,
        )
        .into_call_tool_result(),
        Err(error) => capture_error("capture_failed", format!("{error:#}")),
    }
}

async fn dispatch_viewport(
    pending: PendingViewport,
    ui: egui::Context,
    document: SharedDocument,
    request: ViewportRequest,
    receive: tokio::sync::oneshot::Receiver<Result<CapturedViewport, CaptureFailure>>,
    cancelled: impl std::future::Future<Output = ()>,
) -> CallToolResult {
    let identity = request.identity.clone();
    {
        let mut queued = pending.lock().expect("editor state");
        if queued.as_ref().is_some_and(ViewportRequest::is_cancelled) {
            *queued = None;
        }
        if queued.is_some() {
            return capture_error(
                "editor_busy",
                "Another viewport capture is queued. Wait for it to finish before retrying.",
            );
        }
        *queued = Some(request);
    }
    ui.request_repaint();
    let received = tokio::select! {
        received = tokio::time::timeout(VIEWPORT_DEADLINE, receive) => Some(received),
        _ = cancelled => None,
    };
    {
        let mut queued = pending.lock().expect("editor state");
        if queued
            .as_ref()
            .is_some_and(|queued| Arc::ptr_eq(&queued.identity, &identity))
        {
            *queued = None;
        }
    }
    let received = match received {
        None => {
            return capture_error(
                "cancelled",
                "The viewport capture was cancelled before the editor produced a frame",
            );
        }
        Some(Err(_)) => {
            return capture_error(
                "timeout",
                "The editor did not produce a complete viewport frame within five seconds",
            );
        }
        Some(Ok(received)) => received,
    };
    match received {
        Ok(Ok(capture)) => complete_viewport(capture, &document),
        Ok(Err(failure)) => capture_failure_result(failure),
        Err(error) => capture_error(
            "capture_unavailable",
            format!("Editor stopped handling the viewport capture: {error}"),
        ),
    }
}

fn capture_failure_result(failure: CaptureFailure) -> CallToolResult {
    match failure {
        CaptureFailure::Stale => capture_error(
            "conflict",
            "The document changed before the viewport frame was captured",
        ),
        CaptureFailure::Busy(message) => capture_error("editor_busy", message),
        CaptureFailure::Unavailable(message) => capture_error("capture_unavailable", message),
    }
}

fn asset_preview_error(error: &AssetPreviewError) -> CallToolResult {
    CallToolResult::structured_error(error.to_json())
}

fn preview_error(code: &str, message: impl Into<String>) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": code,
        "message": message.into(),
    }))
}

fn asset_preview_is_current(snapshot: &AssetPreviewSnapshot, document: &SharedDocument) -> bool {
    let active = document.lock().expect("editor state");
    active
        .as_ref()
        .is_some_and(|document| snapshot.check_current(document).is_ok())
}

fn image_response(image: PngImage, snapshot: &AssetPreviewSnapshot) -> CallToolResult {
    let mut response = ImageResponse::new(
        image,
        snapshot.document_id.clone(),
        Some(snapshot.track_id.clone()),
        snapshot.revision,
    );
    response.details = snapshot.details();
    response.into_call_tool_result()
}

fn complete_texture_preview(
    snapshot: AssetPreviewSnapshot,
    max_dimension: u32,
    document: &SharedDocument,
) -> CallToolResult {
    let PreviewSnapshot::Texture(texture) = &snapshot.target else {
        return preview_error("preview_failed", "The resolved target is not a texture");
    };
    let image = match texture.png(max_dimension) {
        Ok(image) => image,
        Err(error) => return preview_error("preview_failed", format!("{error:#}")),
    };
    if !asset_preview_is_current(&snapshot, document) {
        return asset_preview_error(&AssetPreviewError::Conflict);
    }
    image_response(image, &snapshot)
}

fn complete_model_preview(
    snapshot: AssetPreviewSnapshot,
    frame: CapturedFrame,
    max_dimension: u32,
    document: &SharedDocument,
) -> CallToolResult {
    let image = RgbaView::new(frame.width, frame.height, &frame.pixels, frame.row_order)
        .and_then(|view| PngImage::encode(view, max_dimension));
    let image = match image {
        Ok(image) => image,
        Err(error) => return preview_error("preview_failed", format!("{error:#}")),
    };
    if !asset_preview_is_current(&snapshot, document) {
        return asset_preview_error(&AssetPreviewError::Conflict);
    }
    image_response(image, &snapshot)
}

fn asset_preview_failure_result(asset_tag: u32, failure: IsolatedPreviewFailure) -> CallToolResult {
    match failure {
        IsolatedPreviewFailure::Stale => asset_preview_error(&AssetPreviewError::Conflict),
        IsolatedPreviewFailure::Busy(message) => preview_error("editor_busy", message),
        IsolatedPreviewFailure::Undrawable => {
            asset_preview_error(&AssetPreviewError::MeshUndrawable(asset_tag))
        }
        IsolatedPreviewFailure::Unavailable(message) => {
            preview_error("preview_unavailable", message)
        }
    }
}

async fn dispatch_asset_preview(
    pending: PendingAssetPreview,
    ui: egui::Context,
    document: SharedDocument,
    snapshot: AssetPreviewSnapshot,
    request: AssetPreviewCommand,
    receive: tokio::sync::oneshot::Receiver<Result<CapturedFrame, IsolatedPreviewFailure>>,
    cancelled: impl std::future::Future<Output = ()>,
) -> CallToolResult {
    let identity = request.identity.clone();
    let max_dimension = request.max_dimension;
    let asset_tag = snapshot.asset_tag().unwrap_or_default();
    {
        let mut queued = pending.lock().expect("editor state");
        if queued
            .as_ref()
            .is_some_and(AssetPreviewCommand::is_cancelled)
        {
            *queued = None;
        }
        if queued.is_some() {
            return preview_error(
                "editor_busy",
                "Another asset preview is queued. Wait for it to finish before retrying.",
            );
        }
        *queued = Some(request);
    }
    ui.request_repaint();
    let received = tokio::select! {
        received = tokio::time::timeout(ASSET_PREVIEW_DEADLINE, receive) => Some(received),
        _ = cancelled => None,
    };
    {
        let mut queued = pending.lock().expect("editor state");
        if queued
            .as_ref()
            .is_some_and(|queued| Arc::ptr_eq(&queued.identity, &identity))
        {
            *queued = None;
        }
    }
    let received = match received {
        None => {
            return preview_error(
                "cancelled",
                "The asset preview was cancelled before the editor framed the model",
            );
        }
        Some(Err(_)) => {
            return preview_error(
                "timeout",
                "The editor did not frame the model within five seconds",
            );
        }
        Some(Ok(received)) => received,
    };
    match received {
        Ok(Ok(frame)) => complete_model_preview(snapshot, frame, max_dimension, &document),
        Ok(Err(failure)) => asset_preview_failure_result(asset_tag, failure),
        Err(error) => preview_error(
            "preview_unavailable",
            format!("Editor stopped framing the model: {error}"),
        ),
    }
}

async fn dispatch_history(
    pending: PendingHistory,
    ui: egui::Context,
    command: HistoryCommand,
    receive: tokio::sync::oneshot::Receiver<Result<HistoryResult>>,
    cancelled: impl std::future::Future<Output = ()>,
) -> CallToolResult {
    let identity = command.identity.clone();
    {
        let mut queued = pending.lock().expect("editor state");
        if queued.as_ref().is_some_and(HistoryCommand::is_cancelled) {
            *queued = None;
        }
        if queued.is_some() {
            return CallToolResult::structured_error(json!({
                "code": "editor_busy",
                "message": "Another history change is queued. Read the editor context before retrying.",
            }));
        }
        *queued = Some(command);
    }
    ui.request_repaint();
    let received = tokio::select! {
        received = receive => Some(received),
        _ = cancelled => None,
    };
    match received {
        Some(Ok(Ok(result))) => CallToolResult::structured(json!(result)),
        Some(Ok(Err(error))) => history_error(error),
        Some(Err(error)) => CallToolResult::structured_error(json!({
            "code": "history_unavailable",
            "message": format!("Editor stopped handling the history change: {error}"),
        })),
        None => {
            let mut queued = pending.lock().expect("editor state");
            if queued
                .as_ref()
                .is_some_and(|queued| Arc::ptr_eq(&queued.identity, &identity))
            {
                *queued = None;
            }
            CallToolResult::structured_error(json!({
                "code": "cancelled",
                "message": "The history change was cancelled before the editor applied it. Read the editor context before retrying.",
            }))
        }
    }
}

async fn dispatch_ui(
    pending: PendingUi,
    ui: egui::Context,
    command: UiCommand,
    receive: tokio::sync::oneshot::Receiver<Result<serde_json::Value>>,
    cancelled: impl std::future::Future<Output = ()>,
    fallback_code: &'static str,
) -> CallToolResult {
    let identity = command.identity.clone();
    {
        let mut queued = pending.lock().expect("editor state");
        if queued.as_ref().is_some_and(UiCommand::is_cancelled) {
            *queued = None;
        }
        if queued.is_some() {
            return CallToolResult::structured_error(json!({
                "code": "editor_busy",
                "message": "Another editor request is queued. Read the editor context before retrying.",
            }));
        }
        *queued = Some(command);
    }
    ui.request_repaint();
    let received = tokio::select! {
        received = receive => Some(received),
        _ = cancelled => None,
    };
    match received {
        Some(Ok(Ok(result))) => CallToolResult::structured(result),
        Some(Ok(Err(error))) => ui_error(error, fallback_code),
        Some(Err(error)) => CallToolResult::structured_error(json!({
            "code": "editor_unavailable",
            "message": format!("Editor stopped handling the request: {error}"),
        })),
        None => {
            let mut queued = pending.lock().expect("editor state");
            if queued
                .as_ref()
                .is_some_and(|queued| Arc::ptr_eq(&queued.identity, &identity))
            {
                *queued = None;
            }
            CallToolResult::structured_error(json!({
                "code": "cancelled",
                "message": "The editor request was cancelled before the editor applied it. Read the editor context before retrying.",
            }))
        }
    }
}

fn ui_error(error: anyhow::Error, fallback_code: &'static str) -> CallToolResult {
    let (code, message, mut payload) = if let Some(failure) = error.downcast_ref::<UiFailure>() {
        (
            failure.code,
            failure.message.clone(),
            failure.details.clone(),
        )
    } else if let Some(pending) = error.downcast_ref::<crate::file_transaction::RecoveryPending>() {
        (
            "recovery_pending",
            format!("{error:#}"),
            serde_json::Map::from_iter([("journal".to_owned(), json!(pending.journal))]),
        )
    } else if error.is::<EditConflict>() {
        ("conflict", format!("{error:#}"), serde_json::Map::new())
    } else {
        (fallback_code, format!("{error:#}"), serde_json::Map::new())
    };
    payload.insert("code".to_owned(), json!(code));
    payload.insert("message".to_owned(), json!(message));
    CallToolResult::structured_error(serde_json::Value::Object(payload))
}

#[derive(Clone)]
struct EditorTools {
    track_staging: Option<staged_tracks::Config>,
    document: SharedDocument,
    pending_ui: PendingUi,
    pending_history: PendingHistory,
    pending_viewport: PendingViewport,
    pending_asset_preview: PendingAssetPreview,
    geometry_cache: GeometrySnapshotCache,
    path_import: Arc<Mutex<()>>,
    ui: egui::Context,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct GenerateCircuitRequest {
    source_installation: PathBuf,
    template_track_id: String,
    staging_directory: PathBuf,
    circuit: Circuit,
    #[serde(default)]
    registration_targets: Vec<crate::circuit_registration::Target>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct UpdateCircuitRequest {
    document_id: String,
    expected_revision: u64,
    /// Full ordered centerline in game-space metres. Supply width with it.
    #[serde(default)]
    centerline: Vec<Position>,
    width: Option<f32>,
    /// Full ordered left/right edge pairs, instead of centerline and width.
    #[serde(default)]
    road_edges: Vec<[Position; 2]>,
    surfaces: Option<Vec<SurfaceAssignment>>,
    #[serde(default, deserialize_with = "present")]
    start_position: Option<Option<Position>>,
    #[serde(default, deserialize_with = "present")]
    direction: Option<Option<Direction>>,
    #[serde(default, deserialize_with = "present")]
    forward_line: Option<Option<Vec<Position>>>,
    #[serde(default, deserialize_with = "present")]
    backward_line: Option<Option<Vec<Position>>>,
    #[serde(default, deserialize_with = "present")]
    barriers: Option<Option<Barriers>>,
    left_barrier_gaps: Option<Vec<SectionRange>>,
    right_barrier_gaps: Option<Vec<SectionRange>>,
}

/// Omission preserves an authored value; explicit null restores its default.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[cfg(test)]
type CircuitPreparationHook = (String, Box<dyn FnOnce() + Send>);
#[cfg(test)]
static CIRCUIT_PREPARED: Mutex<Option<CircuitPreparationHook>> = Mutex::new(None);

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct OpenCircuitRequest {
    package: PathBuf,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct OpenTrackRequest {
    /// Track ID from list_tracks.
    #[serde(alias = "id")]
    track_id: String,
    /// Catalogue token from the same list_tracks response.
    catalogue_token: String,
    /// Active document UUID from get_editor_context. Omit both this and
    /// expected_revision only when no document is open.
    #[serde(default, alias = "expected_document_id")]
    document_id: Option<String>,
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SaveInstalledRequest {
    document_id: String,
    expected_revision: u64,
    /// False previews the exact existing files; true overwrites them in the game.
    confirm_overwrite: bool,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct HistoryTarget {
    document_id: String,
    expected_revision: u64,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct CreateSkyRequest {
    document_id: String,
    expected_revision: u64,
    /// Optional RGB8 (red, green, blue) at the top of the dome.
    #[serde(default, deserialize_with = "present")]
    zenith: Option<[u8; 3]>,
    /// Optional RGB8 at the horizon.
    #[serde(default, deserialize_with = "present")]
    horizon: Option<[u8; 3]>,
    /// Absolute local 256x256 8-bit RGB/RGBA PNG in native 4-by-2 atlas layout.
    #[serde(default, deserialize_with = "present")]
    horizon_png_path: Option<PathBuf>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct InspectIntroCameraRequest {
    document_id: String,
    expected_revision: Option<u64>,
    slot: Option<usize>,
    first_key: Option<usize>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SetIntroCameraRequest {
    document_id: String,
    expected_revision: u64,
    slot: usize,
    edit: IntroCameraEdit,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum IntroCameraEdit {
    Preset {},
    TwoPoses {
        name: String,
        duration_seconds: f32,
        start: IntroPose,
        end: IntroPose,
    },
    PatchKeys {
        name: Option<String>,
        keys: Vec<IntroKeyPatch>,
    },
    Reset {},
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct IntroPose {
    /// Car-local XYZ position in metres (+Y up, +Z forwards).
    position: [f32; 3],
    /// Native XYZW quaternion; rotation takes local -Y to camera forward and +Z to up.
    rotation: [f32; 4],
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct IntroKeyPatch {
    index: usize,
    pose: IntroPose,
}

fn intro_camera_inspection(
    document: &Document,
    slot: Option<usize>,
    first_key: usize,
) -> Result<Value> {
    let clips = document.intro_cameras()?;
    let summaries: Vec<_> = clips
        .iter()
        .enumerate()
        .map(|(slot, clip)| {
            json!({
                "slot": slot, "name": clip.name, "key_count": clip.frames.len(),
                "duration_seconds": clip.duration_seconds(),
            })
        })
        .collect();
    let mut result = json!({
        "document_id": Document::context(Some(document)).document_id,
        "revision": document.revision(),
        "axes": "car-local XYZ metres: +Y up, +Z forward; quaternion XYZW, native -Y forward and +Z up",
        "keys_per_second": 28,
        "clips": summaries,
    });
    if let Some(slot) = slot {
        let clip = clips
            .get(slot)
            .context("Intro camera slot does not exist")?;
        ensure!(
            first_key < clip.frames.len(),
            "Intro camera key is out of range"
        );
        let page: Vec<_> = clip
            .frames
            .iter()
            .enumerate()
            .skip(first_key)
            .take(128)
            .map(|(index, key)| {
                json!({"index": index,
                    "time_seconds": index as f32 / 28.0,
                    "position": key.position, "rotation": key.rotation, "scale": key.scale
                })
            })
            .collect();
        let next = first_key + page.len();
        result["keys"] = json!(page);
        result["slot"] = json!(slot);
        result["next_key"] = json!((next < clip.frames.len()).then_some(next));
    } else {
        ensure!(first_key == 0, "first_key requires a slot");
    }
    Ok(result)
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct InspectSkyRequest {
    document_id: String,
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SetSkyRequest {
    document_id: String,
    expected_revision: u64,
    source: SkySource,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SkySource {
    /// Three regular local files with absolute paths: .fsh, .bin and .txt.
    Files {
        textures: PathBuf,
        geometry: PathBuf,
        config: PathBuf,
    },
    /// A discovered donor. Omit installation to use the active document root.
    Track {
        track_id: String,
        #[serde(default)]
        installation: Option<PathBuf>,
    },
    /// Omit this optional group in exported snapshots.
    Clear {},
    /// Follow the source track's original sky policy again.
    Reset {},
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ViewportScreenshotRequest {
    /// Optional document ID to check together with expected_revision.
    document_id: Option<String>,
    /// Optional revision to check together with document_id.
    expected_revision: Option<u64>,
    /// Longest side of the returned PNG in pixels. Defaults to 1280.
    max_dimension: Option<u32>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct AssetPreviewRequest {
    document_id: String,
    expected_revision: u64,
    /// `model` or `texture`.
    kind: String,
    /// Library asset tag for `kind=model`, from list_track_assets.
    asset_tag: Option<u32>,
    /// Exact replaceable texture name for `kind=texture`, from list_object_textures.
    texture_name: Option<String>,
    /// Longest side of the returned PNG in pixels. Defaults to 512.
    max_dimension: Option<u32>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct NativeRoadRequest {
    document_id: String,
    expected_revision: u64,
    #[serde(flatten)]
    action: NativeRoadAction,
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum NativeRoadAction {
    Inspect {
        article_id: usize,
        primitive_id: usize,
    },
    Preview {
        grids: Vec<crate::native_road::GridEdit>,
    },
    Apply {
        grids: Vec<crate::native_road::GridEdit>,
    },
}
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct TrackGeometryRequest {
    document_id: String,
    expected_revision: u64,
    /// One of `slices`, `vertices`, `polygons` or `instances`.
    section: String,
    /// Zero-based entry index within the section.
    offset: u64,
    /// Number of entries to return, from 1 to 256.
    limit: u64,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct EditMeshRequest {
    document_id: String,
    expected_revision: u64,
    /// Live placement ID from list_objects.
    object_id: usize,
    /// Inspect mode: one of `meshes`, `vertices`, `polygons` or `corners`.
    /// Omit together with offset, limit, mesh_id and operations for write mode.
    section: Option<String>,
    /// Inspect mode: zero-based entry index across the placement.
    offset: Option<u64>,
    /// Inspect mode: number of entries to return, from 1 to 256.
    limit: Option<u64>,
    /// Write mode: mesh ID from an inspect page at expected_revision.
    mesh_id: Option<usize>,
    /// Write mode: ordered operations against the inspected snapshot.
    operations: Option<Vec<EditMeshOperationRequest>>,
}

/// One typed mesh operation in a write-mode batch.
///
/// Every reference names the inspected snapshot, so an operation cannot target
/// a triangle added or replaced earlier in the same batch.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EditMeshOperationRequest {
    /// Move one existing position to an absolute asset-local XYZ coordinate.
    MoveVertex {
        vertex_id: usize,
        position: Position,
    },
    /// Append a triangle that references three existing positions.
    AddTriangle {
        vertex_ids: [usize; 3],
        material: u16,
        uvs: [[f32; 2]; 3],
    },
    /// Replace one source triangle with a new triangle and attributes.
    ReplaceTriangle {
        polygon_id: usize,
        vertex_ids: [usize; 3],
        material: u16,
        uvs: [[f32; 2]; 3],
    },
    /// Remove one source triangle. Remaining polygons renumber densely.
    RemoveTriangle { polygon_id: usize },
}

impl EditMeshOperationRequest {
    fn operation(&self) -> MeshOperation {
        match *self {
            Self::MoveVertex {
                vertex_id,
                position,
            } => MeshOperation::MoveVertex(MeshVertexMove {
                vertex_id,
                position,
            }),
            Self::AddTriangle {
                vertex_ids,
                material,
                uvs,
            } => MeshOperation::AddTriangle(MeshTriangleFace {
                vertex_ids,
                material,
                uvs,
            }),
            Self::ReplaceTriangle {
                polygon_id,
                vertex_ids,
                material,
                uvs,
            } => MeshOperation::ReplaceTriangle {
                polygon_id,
                face: MeshTriangleFace {
                    vertex_ids,
                    material,
                    uvs,
                },
            },
            Self::RemoveTriangle { polygon_id } => MeshOperation::RemoveTriangle { polygon_id },
        }
    }
}

/// One typed surface operation in an `assign_texture` request.
///
/// A polygon target names its inspected mesh and polygon explicitly, so a
/// stale address cannot silently retarget a different triangle. A serde tag
/// enum silently ignores fields that belong to the other variant, so the
/// leftover fields and missing polygon addresses are kept for the handler to
/// reject before any document work.
#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AssignTextureTargetRequest {
    Placement {
        #[serde(flatten)]
        extra: BTreeMap<String, serde_json::Value>,
    },
    Polygon {
        #[serde(default)]
        mesh_id: Option<usize>,
        #[serde(default)]
        polygon_id: Option<usize>,
        #[serde(flatten)]
        extra: BTreeMap<String, serde_json::Value>,
    },
}

/// Advertises the two accepted target shapes.
///
/// The runtime shape check lives in `AssignTextureTargetRequest::target`,
/// because internally tagged serde enums ignore fields that belong to another
/// variant before the handler can inspect them.
impl rmcp::schemars::JsonSchema for AssignTextureTargetRequest {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "AssignTextureTargetRequest".into()
    }

    fn json_schema(generator: &mut rmcp::schemars::SchemaGenerator) -> rmcp::schemars::Schema {
        use rmcp::schemars::json_schema;

        let mesh_id = generator.subschema_for::<usize>();
        let polygon_id = generator.subschema_for::<usize>();
        json_schema!({
            "oneOf": [
                {
                    "type": "object",
                    "description": "Every triangle of the placement.",
                    "properties": {
                        "kind": {"const": "placement", "type": "string"}
                    },
                    "required": ["kind"]
                },
                {
                    "type": "object",
                    "description": "One triangle from an `edit_mesh` inspect page at `expected_revision`.",
                    "properties": {
                        "kind": {"const": "polygon", "type": "string"},
                        "mesh_id": mesh_id,
                        "polygon_id": polygon_id
                    },
                    "required": ["kind", "mesh_id", "polygon_id"]
                }
            ]
        })
    }
}

impl AssignTextureTargetRequest {
    fn target(&self) -> Result<SurfaceTarget> {
        let extra = match self {
            Self::Placement { extra } => extra,
            Self::Polygon { extra, .. } => extra,
        };
        if !extra.is_empty() {
            let fields = extra.keys().cloned().collect::<Vec<_>>().join(", ");
            let kind = match self {
                Self::Placement { .. } => "placement",
                Self::Polygon { .. } => "polygon",
            };
            return Err(mesh_request_error(
                "invalid_request",
                format!(
                    "A {kind} target does not accept {fields}; use one target shape per request"
                ),
            ));
        }
        match self {
            Self::Placement { .. } => Ok(SurfaceTarget::Placement),
            Self::Polygon {
                mesh_id,
                polygon_id,
                ..
            } => {
                let (Some(mesh_id), Some(polygon_id)) = (*mesh_id, *polygon_id) else {
                    return Err(mesh_request_error(
                        "invalid_request",
                        "A polygon target requires mesh_id and polygon_id",
                    ));
                };
                Ok(SurfaceTarget::Polygon {
                    mesh_id,
                    polygon_id,
                })
            }
        }
    }
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct AssignTextureRequest {
    document_id: String,
    expected_revision: u64,
    /// Live placement ID from list_objects.
    object_id: usize,
    /// Exact four-character texture name from list_object_textures or a pending import.
    texture_name: String,
    /// Explicit whole-placement or single-polygon target.
    target: AssignTextureTargetRequest,
}

/// One absolute UV0 update for an ordered polygon corner.
#[derive(Clone, Copy, Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct EditUvEntryRequest {
    /// Polygon ID from an `edit_mesh` inspect page at `expected_revision`.
    polygon_id: usize,
    /// Ordered corner index 0 through 2.
    corner: usize,
    /// Absolute UV0 pair; values outside [0, 1] are kept for repeating materials.
    uv: [f32; 2],
}

impl EditUvEntryRequest {
    fn edit(self) -> UvEdit {
        UvEdit {
            polygon_id: self.polygon_id,
            corner: self.corner,
            uv: self.uv,
        }
    }
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct EditUvRequest {
    document_id: String,
    expected_revision: u64,
    /// Live placement ID from list_objects.
    object_id: usize,
    /// Mesh ID from an `edit_mesh` inspect page at `expected_revision`.
    mesh_id: usize,
    /// Bounded absolute UV0 updates addressed by polygon and ordered corner.
    edits: Vec<EditUvEntryRequest>,
}

/// A request-shape failure kept separate from mesh address and edit failures so
/// it can be returned with its own structured code. Surface targets share this
/// type so both tool families map shape errors identically.
#[derive(Debug)]
struct MeshRequestError {
    code: &'static str,
    message: String,
}

impl std::fmt::Display for MeshRequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for MeshRequestError {}

fn mesh_request_error(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    MeshRequestError {
        code,
        message: message.into(),
    }
    .into()
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct EditTerrainRequest {
    document_id: String,
    expected_revision: u64,
    /// Explicit terrain tile selection from list_objects. Every tile and
    /// vertex reference in the request is scoped to these object IDs.
    object_ids: Vec<usize>,
    /// Inspect mode: one of `tiles`, `meshes`, `vertices`, `boundaries` or
    /// `seams`. Omit together with offset and limit for write mode.
    section: Option<String>,
    /// Inspect mode: zero-based entry index across the whole selection.
    offset: Option<u64>,
    /// Inspect mode: number of entries to return, from 1 to 256.
    limit: Option<u64>,
    /// Write mode: bounded absolute world-Y assignments by inspected vertex ID.
    heights: Option<Vec<EditTerrainHeightRequest>>,
}

/// One typed absolute world height in a write-mode batch.
///
/// `world_y` stays a raw JSON value until the handler validates it, so a
/// non-number or non-finite input becomes a structured `invalid_height`
/// instead of a protocol-level parameter error.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct EditTerrainHeightRequest {
    object_id: usize,
    mesh_id: usize,
    vertex_id: usize,
    /// Absolute world-space Y in metres.
    #[schemars(with = "f64")]
    world_y: Value,
}

impl EditTerrainHeightRequest {
    fn assignment(&self) -> Result<TerrainHeightAssignment> {
        let vertex = TerrainVertexRef {
            object_id: self.object_id,
            mesh_id: self.mesh_id,
            vertex_id: self.vertex_id,
        };
        let Some(world_y) = self.world_y.as_f64() else {
            return Err(invalid_terrain_height(
                &vertex,
                "non_finite",
                format!(
                    "Vertex {} of mesh {} in object {} was assigned a non-finite world height",
                    self.vertex_id, self.mesh_id, self.object_id
                ),
            ));
        };
        if !world_y.is_finite() {
            return Err(invalid_terrain_height(
                &vertex,
                "non_finite",
                format!(
                    "Vertex {} of mesh {} in object {} was assigned a non-finite world height",
                    self.vertex_id, self.mesh_id, self.object_id
                ),
            ));
        }
        if world_y.abs() > f64::from(MAX_MESH_COORDINATE) {
            return Err(invalid_terrain_height(
                &vertex,
                "out_of_bounds",
                format!(
                    "World height {world_y} for vertex {} of mesh {} in object {} is outside the ±{MAX_MESH_COORDINATE} metre terrain envelope",
                    self.vertex_id, self.mesh_id, self.object_id
                ),
            ));
        }
        Ok(TerrainHeightAssignment {
            vertex,
            world_y: world_y as f32,
        })
    }
}

fn invalid_terrain_height(
    vertex: &TerrainVertexRef,
    reason: &'static str,
    message: String,
) -> anyhow::Error {
    TerrainError {
        code: "invalid_height",
        message,
        object_id: Some(vertex.object_id),
        mesh_id: Some(vertex.mesh_id),
        edge_id: None,
        vertex_id: Some(vertex.vertex_id),
        reason: Some(reason),
        limit: None,
        max: None,
        found: None,
    }
    .into()
}

/// A terrain request-shape failure kept separate from inspection and height
/// failures so it can be returned with its own structured code.
#[derive(Debug)]
struct TerrainRequestError {
    code: &'static str,
    message: String,
}

impl std::fmt::Display for TerrainRequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TerrainRequestError {}

fn terrain_request_error(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    TerrainRequestError {
        code,
        message: message.into(),
    }
    .into()
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct StageCircuitRequest {
    document_id: String,
    expected_revision: u64,
    staging_directory: PathBuf,
    #[serde(default)]
    registration_targets: Vec<crate::circuit_registration::Target>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ExportEnhancedRequest {
    document_id: String,
    expected_revision: u64,
    /// Folder that receives the ZIP archive.
    staging_directory: PathBuf,
    /// Display name stored in the manifest, 1-19 printable ASCII characters.
    name: String,
    /// Optional informational package version, up to 32 printable ASCII characters.
    #[serde(default)]
    version: Option<String>,
    /// Optional informational author, up to 64 printable ASCII characters.
    #[serde(default)]
    author: Option<String>,
    /// Optional track type. Omit to keep the loader's default sprint behavior.
    #[serde(default)]
    track_type: Option<crate::enhanced_export::TrackType>,
    /// Optional accelerated-rendering preference. Omit to keep the loader's enabled default.
    #[serde(default)]
    accelerate_rendering: Option<bool>,
    /// Opt into per-material clamp/repeat on compatible accelerated loaders.
    /// Adds a .samplers marker next to the final CRP. Defaults to false.
    #[serde(default)]
    preserve_texture_addressing: bool,
    /// Generated circuits only: replace the snapshot's EDG and build drivable
    /// shoulders from a local collision sidecar. Omit to preserve current walls.
    #[serde(default)]
    collision: Option<crate::runoff::Options>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ValidatePackageRequest {
    /// Prepared package to validate. Omit to validate the active document's staged output.
    package: Option<PathBuf>,
    /// Folder used for the active document's scratch output when `package` is omitted.
    staging_directory: Option<PathBuf>,
    document_id: Option<String>,
    expected_revision: Option<u64>,
    /// Number of racers whose start grid is checked.
    racer_count: Option<usize>,
    #[serde(default)]
    registration_targets: Vec<crate::circuit_registration::Target>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ValidateRegistrationRequest {
    track_id: String,
    #[serde(default)]
    registration_targets: Vec<crate::circuit_registration::Target>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct GameplayTarget {
    document_id: String,
    expected_revision: u64,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ReplaceEdgesRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    replacements: Vec<EdgeReplacement>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct CreateEdgesRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    /// Ordered records to append. Each receives the next dense ID for this revision.
    edges: Vec<EdgeAddition>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct DeleteEdgesRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    /// Unique dense IDs from list_collision_edges at expected_revision.
    ids: Vec<usize>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct AssignSurfacesRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    #[serde(default)]
    sections: Vec<SurfaceAssignment>,
    #[serde(default)]
    primitives: Vec<PrimitiveSurfaceAssignment>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SetEnvironmentRequest {
    document_id: String,
    expected_revision: u64,
    patch: crate::environment::Patch,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct SetStartRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    /// Game-space XYZ metres on the road.
    position: Option<Position>,
    /// Forward or backward. Omit to keep the current direction.
    direction: Option<String>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct SetRacingLineRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    /// Forward or backward. Supply points in original route order.
    direction: String,
    /// XYZ metres, one point per slice. Omit to restore the derived line.
    points: Option<Vec<Position>>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct GetRacingLineRequest {
    #[serde(flatten)]
    target: GameplayTarget,
    /// Forward or backward.
    direction: String,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ProbeCollisionRequest {
    position: Position,
    velocity: Option<Position>,
    car_box: Option<CarBox>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ObjectTarget {
    document_id: String,
    expected_revision: u64,
    object_id: usize,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct MoveObjectRequest {
    #[serde(flatten)]
    target: ObjectTarget,
    position: Position,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct RotateObjectRequest {
    #[serde(flatten)]
    target: ObjectTarget,
    rotation_degrees: Position,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ScaleObjectRequest {
    #[serde(flatten)]
    target: ObjectTarget,
    /// Absolute local XYZ scale multiplier. Every value must be finite and positive.
    scale: Position,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct DuplicateObjectRequest {
    #[serde(flatten)]
    target: ObjectTarget,
    /// World-space XYZ offset applied to every clone. Defaults to zero.
    #[serde(default)]
    offset: Position,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ObjectTexturesRequest {
    document_id: String,
    object_id: usize,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct CreateObjectRequest {
    document_id: String,
    expected_revision: u64,
    /// Library asset tag from list_track_assets.
    asset_tag: u32,
    position: Position,
    /// World-axis rotation offsets in degrees; omitted means zero.
    #[serde(default)]
    rotation_degrees: Position,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ReplaceTextureRequest {
    document_id: String,
    expected_revision: u64,
    texture_name: String,
    /// Standard Base64 encoding of a single PNG of up to 1 MiB.
    png_base64: String,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct InspectObjectImportRequest {
    /// Standard Base64 of a self-contained GLB of up to 8 MiB.
    glb_base64: String,
    /// Optional material slot to exact FSH texture name.
    #[serde(default)]
    texture_bindings: Bindings,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ImportObjectRequest {
    document_id: String,
    expected_revision: u64,
    position: Position,
    #[serde(default)]
    rotation_degrees: Position,
    #[serde(flatten)]
    model: InspectObjectImportRequest,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct InspectObjectImportPathRequest {
    document_id: String,
    expected_revision: u64,
    /// Local path to a self-contained GLB. Read as the current user.
    glb_path: std::path::PathBuf,
    #[serde(default)]
    texture_bindings: Bindings,
    #[serde(default)]
    split: crate::object_import::SplitOptions,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct ImportObjectPathRequest {
    position: Position,
    #[serde(default)]
    rotation_degrees: Position,
    #[serde(flatten)]
    model: InspectObjectImportPathRequest,
}

/// Largest number of ordered operations accepted in one batch envelope.
const MAX_BATCH_OPERATIONS: usize = 256;
/// Aggregate EDG replacement, addition and deletion budget, matching the
/// 16-bit record limit.
const MAX_BATCH_EDGE_EDITS: usize = 65_535;
/// Aggregate surface assignment budget, matching the 16-bit primitive limit.
const MAX_BATCH_SURFACE_ASSIGNMENTS: usize = 65_535;

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct BatchEditRequest {
    document_id: String,
    expected_revision: u64,
    /// Ordered operations, from 1 to 256.
    #[serde(default)]
    operations: Vec<BatchOperationRequest>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct BatchOperationRequest {
    /// One of: move_camera, move_object, rotate_object, delete_object,
    /// replace_collision_edges, create_collision_edges,
    /// delete_collision_edges, assign_surfaces.
    tool: String,
    /// Tool arguments without `document_id` and `expected_revision`.
    #[serde(default = "empty_arguments")]
    arguments: Value,
}

fn empty_arguments() -> Value {
    json!({})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchCameraMove {
    camera_id: usize,
    position: Position,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchObjectMove {
    object_id: usize,
    position: Position,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchObjectRotate {
    object_id: usize,
    rotation_degrees: Position,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchObjectDelete {
    object_id: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchEdgeReplacements {
    replacements: Vec<EdgeReplacement>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchEdgeAdditions {
    edges: Vec<EdgeAddition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchEdgeDeletions {
    ids: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchSurfaceAssignments {
    #[serde(default)]
    sections: Vec<SurfaceAssignment>,
    #[serde(default)]
    primitives: Vec<PrimitiveSurfaceAssignment>,
}

/// Closed tagged union of the operations a batch envelope may contain. The
/// common document ID and revision are supplied by the envelope instead.
enum BatchOperation {
    MoveCamera(BatchCameraMove),
    MoveObject(BatchObjectMove),
    RotateObject(BatchObjectRotate),
    DeleteObject(BatchObjectDelete),
    ReplaceCollisionEdges(BatchEdgeReplacements),
    CreateCollisionEdges(BatchEdgeAdditions),
    DeleteCollisionEdges(BatchEdgeDeletions),
    AssignSurfaces(BatchSurfaceAssignments),
}

impl BatchOperation {
    fn tool(&self) -> &'static str {
        match self {
            Self::MoveCamera(_) => "move_camera",
            Self::MoveObject(_) => "move_object",
            Self::RotateObject(_) => "rotate_object",
            Self::DeleteObject(_) => "delete_object",
            Self::ReplaceCollisionEdges(_) => "replace_collision_edges",
            Self::CreateCollisionEdges(_) => "create_collision_edges",
            Self::DeleteCollisionEdges(_) => "delete_collision_edges",
            Self::AssignSurfaces(_) => "assign_surfaces",
        }
    }
}

const BATCH_TOOLS: [&str; 8] = [
    "move_camera",
    "move_object",
    "rotate_object",
    "delete_object",
    "replace_collision_edges",
    "create_collision_edges",
    "delete_collision_edges",
    "assign_surfaces",
];

const MAX_BASE64_GLB: usize = MAX_GLB_BYTES.div_ceil(3) * 4;
const MAX_MCP_BODY: usize = MAX_BASE64_GLB + 64 * 1024;

fn prepare_glb(base64: &str) -> Result<Arc<Prepared>> {
    ensure!(base64.len() <= MAX_BASE64_GLB, "GLB exceeds 8 MiB");
    let bytes = STANDARD.decode(base64).context("Invalid Base64 GLB")?;
    Ok(Arc::new(Prepared::new(&bytes)?))
}

async fn limit_mcp_body(request: Request, next: Next) -> Response {
    if request.method() != Method::POST {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    match to_bytes(body, MAX_MCP_BODY).await {
        Ok(body) => next.run(Request::from_parts(parts, Body::from(body))).await,
        Err(_) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "MCP request exceeds the body limit",
        )
            .into_response(),
    }
}

fn texture_error(error: anyhow::Error, code: &str) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": if error.is::<EditConflict>() { "conflict" } else { code },
        "message": format!("{error:#}"),
    }))
}

fn history_error(error: anyhow::Error) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": if error.is::<EditConflict>() {
            "conflict"
        } else if error.is::<HistoryCancelled>() {
            "cancelled"
        } else {
            "history_unavailable"
        },
        "message": error.to_string(),
    }))
}

fn gameplay_error(error: anyhow::Error, code: &str) -> CallToolResult {
    if let Some(failed) = error.downcast_ref::<crate::validation::ValidationFailed>() {
        return CallToolResult::structured_error(json!({
            "code": "validation_failed",
            "message": failed.to_string(),
            "package": failed.package,
            "publishable": false,
            "diagnostics": failed.report.diagnostics,
            "error_count": failed.report.error_count,
            "warning_count": failed.report.warning_count,
        }));
    }
    if let Some(error) = error.downcast_ref::<GameplayError>() {
        return CallToolResult::structured_error(json!(error));
    }
    if let Some(error) = error.downcast_ref::<EdgeEditError>() {
        return CallToolResult::structured_error(json!({
            "code": "invalid_edge", "edge_id": error.edge_id, "message": error.message,
        }));
    }
    texture_error(error, code)
}

fn batch_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": "invalid_batch",
        "message": message.into(),
    }))
}

fn batch_error_at(index: usize, tool: &str, message: impl Into<String>) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": "invalid_batch",
        "message": message.into(),
        "index": index,
        "tool": tool,
    }))
}

fn batch_error_cause(error: &anyhow::Error) -> Value {
    if let Some(error) = error.downcast_ref::<GameplayError>() {
        return json!(error);
    }
    if let Some(error) = error.downcast_ref::<EdgeEditError>() {
        return json!({
            "code": "invalid_edge",
            "edge_id": error.edge_id,
            "message": error.message,
        });
    }
    json!({
        "code": if error.is::<EditConflict>() { "conflict" } else { "invalid_batch" },
        "message": format!("{error:#}"),
    })
}

fn batch_step_error(index: usize, tool: &str, error: anyhow::Error) -> CallToolResult {
    let cause = batch_error_cause(&error);
    let code = cause["code"].as_str().unwrap_or("invalid_batch").to_owned();
    CallToolResult::structured_error(json!({
        "code": code,
        "message": format!("Operation {index} ({tool}) failed: {error:#}"),
        "index": index,
        "tool": tool,
        "cause": cause,
    }))
}

fn parse_batch_arguments<T>(arguments: &Value) -> std::result::Result<T, serde_json::Error>
where
    T: for<'de> Deserialize<'de>,
{
    T::deserialize(arguments)
}

fn parse_batch_operations(
    operations: Vec<BatchOperationRequest>,
) -> std::result::Result<Vec<BatchOperation>, CallToolResult> {
    if !(1..=MAX_BATCH_OPERATIONS).contains(&operations.len()) {
        return Err(batch_error(format!(
            "A batch needs 1 to {MAX_BATCH_OPERATIONS} operations; received {}",
            operations.len()
        )));
    }
    let mut parsed = Vec::with_capacity(operations.len());
    let mut edge_edits = 0usize;
    let mut surface_assignments = 0usize;
    for (index, request) in operations.into_iter().enumerate() {
        let tool = request.tool;
        let arguments = request.arguments;
        let invalid_arguments = |error: serde_json::Error| {
            batch_error_at(index, &tool, format!("Invalid arguments: {error}"))
        };
        let operation = match tool.as_str() {
            "move_camera" => BatchOperation::MoveCamera(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "move_object" => BatchOperation::MoveObject(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "rotate_object" => BatchOperation::RotateObject(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "delete_object" => BatchOperation::DeleteObject(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "replace_collision_edges" => BatchOperation::ReplaceCollisionEdges(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "create_collision_edges" => BatchOperation::CreateCollisionEdges(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "delete_collision_edges" => BatchOperation::DeleteCollisionEdges(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            "assign_surfaces" => BatchOperation::AssignSurfaces(
                parse_batch_arguments(&arguments).map_err(invalid_arguments)?,
            ),
            _ => {
                return Err(batch_error_at(
                    index,
                    &tool,
                    format!(
                        "Unsupported tool. Allowed tools: {}.",
                        BATCH_TOOLS.join(", ")
                    ),
                ));
            }
        };
        match &operation {
            BatchOperation::ReplaceCollisionEdges(replacements) => {
                edge_edits = edge_edits.saturating_add(replacements.replacements.len());
            }
            BatchOperation::CreateCollisionEdges(additions) => {
                edge_edits = edge_edits.saturating_add(additions.edges.len());
            }
            BatchOperation::DeleteCollisionEdges(deletions) => {
                edge_edits = edge_edits.saturating_add(deletions.ids.len());
            }
            BatchOperation::AssignSurfaces(surfaces) => {
                surface_assignments = surface_assignments
                    .saturating_add(surfaces.sections.len())
                    .saturating_add(surfaces.primitives.len());
                if surface_assignments > MAX_BATCH_SURFACE_ASSIGNMENTS {
                    return Err(batch_error_at(
                        index,
                        operation.tool(),
                        format!(
                            "At most {MAX_BATCH_SURFACE_ASSIGNMENTS} surface assignments are accepted across one batch"
                        ),
                    ));
                }
            }
            _ => {}
        }
        if edge_edits > MAX_BATCH_EDGE_EDITS {
            return Err(batch_error_at(
                index,
                operation.tool(),
                format!("At most {MAX_BATCH_EDGE_EDITS} edge edits are accepted across one batch"),
            ));
        }
        parsed.push(operation);
    }
    Ok(parsed)
}

fn parse_direction(direction: &str, position: Option<Position>) -> Result<Direction> {
    match direction {
        "forward" => Ok(Direction::Forward),
        "backward" => Ok(Direction::Backward),
        _ => Err(GameplayError {
            position: position.map(Box::new),
            ..GameplayError::new(
                "invalid_direction",
                format!("Unsupported race direction {direction:?}; use forward or backward"),
            )
        }
        .into()),
    }
}

fn racing_line_payload(
    document: &Document,
    direction: Direction,
    line: EffectiveRacingLine,
) -> serde_json::Value {
    let context = Document::context(Some(document));
    match line {
        EffectiveRacingLine::Generated(line) => json!({
            "document_id": context.document_id,
            "track_id": context.track_id,
            "revision": context.revision,
            "direction": direction,
            "point_count": line.points.len(),
            "points": line.points,
            "source": line.source,
            "dimensions": "xyz",
            "heights": "available",
            "index_convention": "route_slice",
            "start_slice": line.start_slice,
            "crp_indices": line.crp_indices,
        }),
        EffectiveRacingLine::Native(line) => json!({
            "document_id": context.document_id,
            "track_id": context.track_id,
            "revision": context.revision,
            "direction": direction,
            "point_count": line.points.len(),
            "points": line.points,
            "source": RacingLineSource::Native,
            "dimensions": "xz",
            "heights": "unavailable",
            "index_convention": "crp_point",
            "resource": line.path,
        }),
    }
}

#[derive(Debug)]
struct ImportCancelled;

impl std::fmt::Display for ImportCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The local GLB operation was cancelled before publication")
    }
}

impl std::error::Error for ImportCancelled {}

fn path_import_error(error: anyhow::Error, path: &std::path::Path) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": if error.is::<EditConflict>() { "conflict" }
            else if error.is::<ImportCancelled>() { "cancelled" }
            else { "invalid_import" },
        "message": format!("{error:#}"),
        "glb_path": path,
        "max_glb_bytes": crate::object_import::MAX_PATH_GLB_BYTES,
    }))
}

const MAX_GEOMETRY_PAGE_ENTRIES: u64 = 256;
const MAX_GEOMETRY_PAGE_BYTES: usize = 256 * 1024;
const GEOMETRY_METADATA_RESERVE: usize = 4 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GeometrySection {
    Slices,
    Vertices,
    Polygons,
    Instances,
}

impl GeometrySection {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "slices" => Some(Self::Slices),
            "vertices" => Some(Self::Vertices),
            "polygons" => Some(Self::Polygons),
            "instances" => Some(Self::Instances),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Slices => "slices",
            Self::Vertices => "vertices",
            Self::Polygons => "polygons",
            Self::Instances => "instances",
        }
    }

    fn total(self, snapshot: &TrackSnapshot) -> usize {
        match self {
            Self::Slices => snapshot.slices.len(),
            Self::Vertices => snapshot.projection.vertices.len(),
            Self::Polygons => snapshot.projection.polygons.len(),
            Self::Instances => snapshot.projection.instances.len(),
        }
    }

    fn complete(self, snapshot: &TrackSnapshot) -> bool {
        let diagnostics = snapshot.projection.diagnostics;
        match self {
            Self::Slices => snapshot.slice_availability != SliceAvailability::Unavailable,
            Self::Vertices => diagnostics.skipped_primitives == 0,
            Self::Polygons => {
                diagnostics.skipped_primitives == 0
                    && diagnostics.omitted_corners == 0
                    && diagnostics.omitted_uv_polygons == 0
            }
            Self::Instances => diagnostics.missing_instances == 0,
        }
    }
}

fn geometry_error(code: &str, message: impl Into<String>) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": code,
        "message": message.into(),
    }))
}

fn geometry_entry(section: GeometrySection, snapshot: &TrackSnapshot, index: usize) -> Value {
    match section {
        GeometrySection::Slices => {
            let slice = &snapshot.slices[index];
            let source = match slice.source {
                SliceSource::Authored => "authored",
                SliceSource::Native => "native",
            };
            json!({
                "source": source,
                "source_index": slice.source_index,
                "crp_index": slice.crp_index,
                "center": slice.center.to_array(),
                "left_edge": slice.left_edge.to_array(),
                "right_edge": slice.right_edge.to_array(),
                "width": slice.width,
                "elevation": slice.elevation,
            })
        }
        GeometrySection::Vertices => {
            let vertex = &snapshot.projection.vertices[index];
            json!({
                "mesh_id": vertex.mesh_id,
                "vertex_id": vertex.vertex_id,
                "position": vertex.position.to_array(),
            })
        }
        GeometrySection::Polygons => {
            let polygon = &snapshot.projection.polygons[index];
            json!({
                "mesh_id": polygon.mesh_id,
                "polygon_id": polygon.polygon_id,
                "vertex_ids": polygon.vertex_ids,
                "uvs": polygon.uvs,
                "material": polygon.material,
                "primitive_id": polygon.primitive_index,
                "visual": polygon.visual,
                "collision": polygon.collision,
            })
        }
        GeometrySection::Instances => {
            let instance = &snapshot.projection.instances[index];
            json!({
                "object_id": instance.object_id,
                "mesh_id": instance.mesh_id,
                "transform": instance.transform.to_cols_array(),
            })
        }
    }
}

fn geometry_diagnostics(section: GeometrySection, snapshot: &TrackSnapshot) -> Value {
    let diagnostics = snapshot.projection.diagnostics;
    let (slice_source, derived_edges, reason) = match snapshot.slice_availability {
        SliceAvailability::Authored => ("authored", false, None),
        SliceAvailability::Native => ("native", true, None),
        SliceAvailability::Unavailable => (
            "unavailable",
            false,
            Some("The track has no authored circuit route or native SimD slice table"),
        ),
    };
    json!({
        "slices": {
            "source": slice_source,
            "derived_edges": derived_edges,
            "reason": reason,
        },
        "geometry": {
            "complete": diagnostics.is_complete(),
            "skipped_primitives": diagnostics.skipped_primitives,
            "missing_instances": diagnostics.missing_instances,
            "omitted_corners": diagnostics.omitted_corners,
            "omitted_uv_polygons": diagnostics.omitted_uv_polygons,
        },
        "complete": section.complete(snapshot),
    })
}

fn next_geometry_offset(offset: usize, page: usize, total: usize) -> Option<u64> {
    let next = offset.checked_add(page)?;
    if next >= total {
        return None;
    }
    u64::try_from(next).ok()
}

struct GeometryPage<'a> {
    document_id: &'a str,
    track_id: &'a str,
    revision: u64,
    section: GeometrySection,
    offset: u64,
    limit: u64,
    snapshot: &'a TrackSnapshot,
}

fn geometry_page(page: GeometryPage<'_>) -> Result<Value> {
    let GeometryPage {
        document_id,
        track_id,
        revision,
        section,
        offset,
        limit,
        snapshot,
    } = page;
    let total = section.total(snapshot);
    let offset = usize::try_from(offset).context("Page offset is not addressable")?;
    let limit = usize::try_from(limit).context("Page limit is not addressable")?;
    let end = total.min(offset.saturating_add(limit));
    let mut entries = Vec::new();
    let mut entry_bytes = 0usize;
    for index in offset..end {
        let entry = geometry_entry(section, snapshot, index);
        let size = serde_json::to_vec(&entry)
            .context("Cannot size a geometry entry")?
            .len();
        if !entries.is_empty()
            && entry_bytes.saturating_add(size)
                > MAX_GEOMETRY_PAGE_BYTES - GEOMETRY_METADATA_RESERVE
        {
            break;
        }
        entry_bytes = entry_bytes.saturating_add(size);
        entries.push(entry);
    }
    loop {
        let response = json!({
            "document_id": document_id,
            "track_id": track_id,
            "revision": revision,
            "section": section.name(),
            "offset": offset,
            "limit": limit,
            "total": total,
            "entries": entries,
            "next_offset": next_geometry_offset(offset, entries.len(), total),
            "max_limit": MAX_GEOMETRY_PAGE_ENTRIES,
            "max_bytes": MAX_GEOMETRY_PAGE_BYTES,
            "complete": section.complete(snapshot),
            "diagnostics": geometry_diagnostics(section, snapshot),
        });
        let bytes = serde_json::to_vec(&response).context("Cannot size a geometry page")?;
        if bytes.len() <= MAX_GEOMETRY_PAGE_BYTES {
            return Ok(response);
        }
        if entries.len() <= 1 {
            anyhow::bail!(
                "A single entry in the {} section at offset {offset} exceeds the {MAX_GEOMETRY_PAGE_BYTES}-byte page limit and cannot be returned",
                section.name()
            );
        }
        entries.pop();
    }
}

fn mesh_limits() -> Value {
    json!({
        "max_operations": MAX_MESH_OPERATIONS,
        "max_vertices": MAX_MESH_VERTICES,
        "max_polygons": MAX_MESH_POLYGONS,
        "max_primitives": MAX_MESH_PRIMITIVES,
        "max_coordinate": MAX_MESH_COORDINATE,
        "max_page_entries": MAX_MESH_PAGE_ENTRIES,
        "max_page_bytes": MAX_MESH_PAGE_BYTES,
    })
}

fn mesh_totals(placement: &PlacementMesh) -> Value {
    let vertices: usize = placement
        .meshes
        .iter()
        .map(|mesh| mesh.vertices.len())
        .sum();
    let polygons: usize = placement
        .meshes
        .iter()
        .map(|mesh| mesh.polygons.len())
        .sum();
    json!({
        "meshes": placement.meshes.len(),
        "vertices": vertices,
        "polygons": polygons,
        "corners": polygons.saturating_mul(3),
    })
}

fn mesh_capabilities(placement: &PlacementMesh) -> Value {
    let blocker = placement
        .meshes
        .iter()
        .find_map(|mesh| mesh.write_blocker());
    let mut capabilities = json!({
        "write": blocker.is_none(),
        "operations": ["move_vertex", "add_triangle", "replace_triangle", "remove_triangle"],
    });
    if let Some((reason, primitive)) = blocker {
        capabilities["reason"] = json!(reason);
        if let Some(primitive) = primitive {
            capabilities["primitive_id"] = json!(primitive);
        }
    }
    capabilities
}

/// Writer bounds a surface request is planned against.
///
/// The request batch bound and split-run count are read from the surface layer;
/// the remaining values mirror the private writer's `u8` index streams and
/// corner stream bound, which it enforces before any output is built.
fn surface_limits() -> Value {
    json!({
        "max_uv_edits": MAX_UV_EDITS,
        "max_primitives": MAX_SURFACE_PRIMITIVES,
        "max_material_slots": usize::from(u16::MAX) + 1,
        "max_primitive_vertices": usize::from(u8::MAX),
        "max_primitive_uvs": usize::from(u8::MAX),
        "max_primitive_corners": 4096,
        "corners_per_polygon": 3,
    })
}

/// Maps mesh failures onto the documented error codes. Stale document
/// contexts and request-shape failures take precedence over address errors,
/// and a structured [`MeshError`] is returned with its target fields intact.
fn mesh_error(error: anyhow::Error, fallback: &'static str) -> CallToolResult {
    if error.is::<EditConflict>() {
        return CallToolResult::structured_error(json!({
            "code": "conflict",
            "message": format!("{error:#}"),
        }));
    }
    if let Some(request) = error.downcast_ref::<MeshRequestError>() {
        return CallToolResult::structured_error(json!({
            "code": request.code,
            "message": request.message,
        }));
    }
    if let Some(mesh) = error.downcast_ref::<MeshError>() {
        return CallToolResult::structured_error(json!(mesh));
    }
    CallToolResult::structured_error(json!({
        "code": fallback,
        "message": format!("{error:#}"),
    }))
}

fn terrain_error(error: anyhow::Error, fallback: &'static str) -> CallToolResult {
    if error.is::<EditConflict>() {
        return CallToolResult::structured_error(json!({
            "code": "conflict",
            "message": format!("{error:#}"),
        }));
    }
    if let Some(request) = error.downcast_ref::<TerrainRequestError>() {
        return CallToolResult::structured_error(json!({
            "code": request.code,
            "message": request.message,
        }));
    }
    if let Some(terrain) = error.downcast_ref::<TerrainError>() {
        return CallToolResult::structured_error(json!(terrain));
    }
    CallToolResult::structured_error(json!({
        "code": fallback,
        "message": format!("{error:#}"),
    }))
}

/// Maps surface failures onto the documented error codes.
///
/// Stale document contexts take precedence over every target error, matching
/// the mesh tools. A structured [`SurfaceError`] is returned with its target,
/// reason and limit fields intact; object addressing failures from the shared
/// mesh decoder keep their own code instead of collapsing into the fallback.
fn surface_error(error: anyhow::Error, fallback: &'static str) -> CallToolResult {
    if error.is::<EditConflict>() {
        return CallToolResult::structured_error(json!({
            "code": "conflict",
            "message": format!("{error:#}"),
        }));
    }
    if let Some(request) = error.downcast_ref::<MeshRequestError>() {
        return CallToolResult::structured_error(json!({
            "code": request.code,
            "message": request.message,
        }));
    }
    if let Some(surface) = error.downcast_ref::<SurfaceError>() {
        return CallToolResult::structured_error(json!(surface));
    }
    if let Some(mesh) = error.downcast_ref::<MeshError>() {
        return CallToolResult::structured_error(json!(mesh));
    }
    CallToolResult::structured_error(json!({
        "code": fallback,
        "message": format!("{error:#}"),
    }))
}

const MAX_TERRAIN_PAGE_ENTRIES: u64 = 256;
const MAX_TERRAIN_PAGE_BYTES: usize = 256 * 1024;
const TERRAIN_PAGE_METADATA_RESERVE: usize = 4 * 1024;

fn terrain_limits() -> Value {
    json!({
        "max_tiles": MAX_TERRAIN_TILES,
        "max_heights": MAX_TERRAIN_HEIGHTS,
        "max_moves_per_mesh": MAX_MESH_OPERATIONS,
        "max_vertices_per_asset": MAX_MESH_VERTICES,
        "max_polygons_per_asset": MAX_MESH_POLYGONS,
        "max_primitives_per_asset": MAX_MESH_PRIMITIVES,
        "max_coordinate": MAX_MESH_COORDINATE,
        "max_page_entries": MAX_TERRAIN_PAGE_ENTRIES,
        "max_page_bytes": MAX_TERRAIN_PAGE_BYTES,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TerrainInspectionSection {
    Tiles,
    Meshes,
    Vertices,
    Boundaries,
    Seams,
}

impl TerrainInspectionSection {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "tiles" => Some(Self::Tiles),
            "meshes" => Some(Self::Meshes),
            "vertices" => Some(Self::Vertices),
            "boundaries" => Some(Self::Boundaries),
            "seams" => Some(Self::Seams),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Tiles => "tiles",
            Self::Meshes => "meshes",
            Self::Vertices => "vertices",
            Self::Boundaries => "boundaries",
            Self::Seams => "seams",
        }
    }

    fn total(self, inspection: &TerrainInspection) -> usize {
        match self {
            Self::Tiles => inspection.tiles.len(),
            Self::Seams => inspection.seams.len(),
            Self::Meshes => inspection.tiles.iter().map(|tile| tile.meshes.len()).sum(),
            Self::Vertices => inspection
                .tiles
                .iter()
                .flat_map(|tile| &tile.meshes)
                .map(|mesh| mesh.vertices.len())
                .sum(),
            Self::Boundaries => inspection
                .tiles
                .iter()
                .flat_map(|tile| &tile.meshes)
                .map(|mesh| mesh.boundaries.len())
                .sum(),
        }
    }
}

fn locate_terrain_entry(
    inspection: &TerrainInspection,
    section: TerrainInspectionSection,
    mut index: usize,
) -> Option<(&TerrainTile, &terrain_edit::TerrainMesh, usize)> {
    for tile in &inspection.tiles {
        for mesh in &tile.meshes {
            let count = match section {
                TerrainInspectionSection::Meshes => 1,
                TerrainInspectionSection::Vertices => mesh.vertices.len(),
                TerrainInspectionSection::Boundaries => mesh.boundaries.len(),
                TerrainInspectionSection::Tiles | TerrainInspectionSection::Seams => return None,
            };
            if index < count {
                return Some((tile, mesh, index));
            }
            index -= count;
        }
    }
    None
}

fn terrain_tile_entry(tile: &TerrainTile) -> Value {
    let vertex_count: usize = tile.meshes.iter().map(|mesh| mesh.vertices.len()).sum();
    let boundary_count: usize = tile.meshes.iter().map(|mesh| mesh.boundaries.len()).sum();
    let mut entry = json!({
        "object_id": tile.object_id,
        "editable": tile.editable,
        "meshes": tile.meshes.len(),
        "vertices": vertex_count,
        "boundaries": boundary_count,
    });
    if let Some(tag) = tile.asset_tag {
        entry["asset_tag"] = json!(tag);
    }
    if let Some(code) = tile.code {
        entry["code"] = json!(code);
    }
    if let Some(reason) = tile.reason {
        entry["reason"] = json!(reason);
    }
    if let Some(message) = &tile.message {
        entry["message"] = json!(message);
    }
    entry
}

fn terrain_boundary_reason(status: BoundaryStatus) -> Option<&'static str> {
    match status {
        BoundaryStatus::Open => Some("open_boundary"),
        BoundaryStatus::Seam => None,
        BoundaryStatus::Protected => Some("protected_neighbor"),
        BoundaryStatus::Ambiguous => Some("ambiguous_adjacency"),
    }
}

fn terrain_seam_membership(
    inspection: &TerrainInspection,
) -> BTreeMap<TerrainVertexRef, Vec<usize>> {
    let mut membership = BTreeMap::<TerrainVertexRef, Vec<usize>>::new();
    for (seam_id, seam) in inspection.seams.iter().enumerate() {
        for edge in &seam.edges {
            let Some(tile) = inspection.tile(edge.object_id) else {
                continue;
            };
            let Some(mesh) = tile.meshes.iter().find(|mesh| mesh.mesh_id == edge.mesh_id) else {
                continue;
            };
            let Some(boundary) = mesh
                .boundaries
                .iter()
                .find(|boundary| boundary.edge_id == edge.edge_id)
            else {
                continue;
            };
            for &vertex_id in &boundary.vertex_ids {
                let entry = membership
                    .entry(TerrainVertexRef {
                        object_id: edge.object_id,
                        mesh_id: edge.mesh_id,
                        vertex_id,
                    })
                    .or_default();
                if entry.last() != Some(&seam_id) {
                    entry.push(seam_id);
                }
            }
        }
    }
    membership
}

fn terrain_inspection_entry(
    inspection: &TerrainInspection,
    section: TerrainInspectionSection,
    index: usize,
    membership: &BTreeMap<TerrainVertexRef, Vec<usize>>,
) -> Value {
    match section {
        TerrainInspectionSection::Tiles => terrain_tile_entry(&inspection.tiles[index]),
        TerrainInspectionSection::Seams => {
            let seam = &inspection.seams[index];
            json!({
                "seam_id": index,
                "edges": seam.edges,
                "world": seam.world,
                "length": seam.length,
            })
        }
        TerrainInspectionSection::Meshes => {
            let (tile, mesh, _) = locate_terrain_entry(inspection, section, index)
                .expect("terrain page index within mesh total");
            let mut entry = json!({
                "object_id": tile.object_id,
                "mesh_id": mesh.mesh_id,
                "article_index": mesh.article_index,
                "vertex_count": mesh.vertices.len(),
                "boundary_count": mesh.boundaries.len(),
            });
            if let Some(tag) = tile.asset_tag {
                entry["asset_tag"] = json!(tag);
            }
            entry
        }
        TerrainInspectionSection::Vertices => {
            let (tile, mesh, local) = locate_terrain_entry(inspection, section, index)
                .expect("terrain page index within vertex total");
            let vertex = &mesh.vertices[local];
            let mut entry = json!({
                "object_id": tile.object_id,
                "mesh_id": mesh.mesh_id,
                "vertex_id": vertex.vertex_id,
                "local": vertex.local,
                "world": vertex.world,
                "boundary": vertex.boundary,
                "editable": vertex.editable,
            });
            if let Some(tag) = tile.asset_tag {
                entry["asset_tag"] = json!(tag);
            }
            if let Some(protection) = vertex.protection {
                entry["protection"] = json!(protection);
            }
            let seam_ids = membership
                .get(&TerrainVertexRef {
                    object_id: tile.object_id,
                    mesh_id: mesh.mesh_id,
                    vertex_id: vertex.vertex_id,
                })
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if !seam_ids.is_empty() {
                entry["seam_ids"] = json!(seam_ids);
            }
            entry
        }
        TerrainInspectionSection::Boundaries => {
            let (tile, mesh, local) = locate_terrain_entry(inspection, section, index)
                .expect("terrain page index within boundary total");
            let boundary = &mesh.boundaries[local];
            let mut entry = json!({
                "object_id": tile.object_id,
                "mesh_id": mesh.mesh_id,
                "edge_id": boundary.edge_id,
                "vertex_ids": boundary.vertex_ids,
                "world": boundary.world,
                "status": boundary.status,
                "neighbors": boundary.neighbors,
            });
            if let Some(tag) = tile.asset_tag {
                entry["asset_tag"] = json!(tag);
            }
            if let Some(reason) = terrain_boundary_reason(boundary.status) {
                entry["reason"] = json!(reason);
            }
            entry
        }
    }
}

fn terrain_selection_summary(inspection: &TerrainInspection) -> Value {
    let editable_tiles = inspection.tiles.iter().filter(|tile| tile.editable).count();
    let mut protected_boundaries = 0usize;
    let mut ambiguous_boundaries = 0usize;
    let mut open_boundaries = 0usize;
    for boundary in inspection
        .tiles
        .iter()
        .flat_map(|tile| &tile.meshes)
        .flat_map(|mesh| &mesh.boundaries)
    {
        match boundary.status {
            BoundaryStatus::Seam => {}
            BoundaryStatus::Open => open_boundaries += 1,
            BoundaryStatus::Protected => protected_boundaries += 1,
            BoundaryStatus::Ambiguous => ambiguous_boundaries += 1,
        }
    }
    json!({
        "editable_tiles": editable_tiles,
        "read_only_tiles": inspection.tiles.len() - editable_tiles,
        "open_boundaries": open_boundaries,
        "protected_boundaries": protected_boundaries,
        "ambiguous_boundaries": ambiguous_boundaries,
    })
}

fn terrain_capabilities(selection: &Value) -> Value {
    let ambiguous = selection["ambiguous_boundaries"].as_u64().unwrap_or(0) > 0;
    let editable = selection["editable_tiles"].as_u64().unwrap_or(0) > 0;
    let write = editable && !ambiguous;
    let mut capabilities = json!({
        "write": write,
        "operations": ["set_world_height"],
    });
    if !write {
        capabilities["reason"] = json!(if ambiguous {
            "ambiguous_adjacency"
        } else {
            "read_only"
        });
    }
    capabilities
}

fn terrain_inspection_page(
    document_id: &str,
    track_id: &str,
    revision: u64,
    inspection: &TerrainInspection,
    section: TerrainInspectionSection,
    offset: u64,
    limit: u64,
) -> Result<Value> {
    if limit == 0 {
        return Err(terrain_request_error(
            "invalid_bounds",
            "limit must be at least 1",
        ));
    }
    if limit > MAX_TERRAIN_PAGE_ENTRIES {
        return Err(TerrainError {
            code: "limit_exceeded",
            message: format!("limit must not exceed {MAX_TERRAIN_PAGE_ENTRIES} entries per page"),
            object_id: None,
            mesh_id: None,
            edge_id: None,
            vertex_id: None,
            reason: None,
            limit: Some("page_entries"),
            max: Some(MAX_TERRAIN_PAGE_ENTRIES),
            found: Some(limit),
        }
        .into());
    }
    let total_entries = section.total(inspection);
    let total = u64::try_from(total_entries).context("Terrain page total is not addressable")?;
    if offset > total {
        return Err(terrain_request_error(
            "invalid_bounds",
            format!(
                "offset {offset} is outside the {total} entries in {}",
                section.name()
            ),
        ));
    }
    let offset_index = usize::try_from(offset).context("Terrain page offset is not addressable")?;
    let limit_index = usize::try_from(limit).context("Terrain page limit is not addressable")?;
    let end = total_entries.min(offset_index.saturating_add(limit_index));
    let membership = terrain_seam_membership(inspection);
    let mut entries = Vec::new();
    let mut entry_bytes = 0usize;
    for index in offset_index..end {
        let entry = terrain_inspection_entry(inspection, section, index, &membership);
        let size = serde_json::to_vec(&entry)
            .context("Cannot size a terrain inspection entry")?
            .len();
        if !entries.is_empty()
            && entry_bytes.saturating_add(size)
                > MAX_TERRAIN_PAGE_BYTES - TERRAIN_PAGE_METADATA_RESERVE
        {
            break;
        }
        entry_bytes = entry_bytes.saturating_add(size);
        entries.push(entry);
    }
    let selection = terrain_selection_summary(inspection);
    let capabilities = terrain_capabilities(&selection);
    let totals = json!({
        "tiles": inspection.tiles.len(),
        "meshes": TerrainInspectionSection::Meshes.total(inspection),
        "vertices": TerrainInspectionSection::Vertices.total(inspection),
        "boundaries": TerrainInspectionSection::Boundaries.total(inspection),
        "seams": inspection.seams.len(),
    });
    loop {
        let next = offset_index
            .checked_add(entries.len())
            .context("Terrain page offset overflows")?;
        let next_offset = if next < total_entries {
            Some(u64::try_from(next).context("Terrain page offset is not addressable")?)
        } else {
            None
        };
        let payload = json!({
            "document_id": document_id,
            "track_id": track_id,
            "revision": revision,
            "mode": "inspect",
            "object_ids": inspection.tiles.iter().map(|tile| tile.object_id).collect::<Vec<_>>(),
            "coordinate_space": inspection.coordinate_space,
            "tolerance_m": inspection.tolerance_m,
            "relative_tolerance": inspection.relative_tolerance,
            "section": section.name(),
            "offset": offset,
            "limit": limit,
            "total": total,
            "entries": &entries,
            "next_offset": next_offset,
            "max_limit": MAX_TERRAIN_PAGE_ENTRIES,
            "max_bytes": MAX_TERRAIN_PAGE_BYTES,
            "selection": &selection,
            "totals": &totals,
            "limits": terrain_limits(),
            "capabilities": &capabilities,
        });
        let size = serde_json::to_vec(&payload)
            .context("Cannot size a terrain inspection page")?
            .len();
        if size <= MAX_TERRAIN_PAGE_BYTES {
            return Ok(payload);
        }
        if entries.len() <= 1 {
            return Err(terrain_request_error(
                "page_too_large",
                format!(
                    "A single {} entry at offset {offset} exceeds the {MAX_TERRAIN_PAGE_BYTES}-byte page limit and cannot be returned",
                    section.name()
                ),
            ));
        }
        entries.pop();
    }
}

fn inspection(document: &Document, prepared: &Prepared, bindings: &Bindings) -> serde_json::Value {
    let model = &prepared.model;
    let materials: Vec<_> = model.materials.values().map(|material| json!({
        "slot": material.slot,
        "name": material.name,
        "base_color": material.base_color,
        "alpha_mode": material.alpha_mode,
        "alpha_factor": material.alpha_factor,
        "alpha_cutoff": material.alpha_cutoff,
        "texture": bindings.get(&material.slot).map_or_else(
            || material.image.map_or(json!({"source":"base_color"}), |index| json!({"source":"embedded","image":index})),
            |name| json!({"source":"track","name": name}),
        ),
    })).collect();
    let mut summary = json!({
        "document_id": Document::context(Some(document)).document_id,
        "revision": document.revision(),
        "name": model.name,
        "dimensions": (model.max - model.min).to_array(),
        "pivot": [0.0, 0.0, 0.0],
        "materials": materials,
        "compatible_textures": document.import_bindings(),
        "compatible_mask_textures": document.mask_import_bindings(),
        "diagnostics": model.diagnostics,
    });
    let serde_json::Value::Object(fields) = json!(model.summary()) else {
        unreachable!()
    };
    summary.as_object_mut().unwrap().extend(fields);
    summary
}

impl EditorTools {
    async fn staged_operation<T: Send + 'static>(
        &self,
        request: T,
        operation: fn(Option<&staged_tracks::Config>, Option<&std::path::Path>, T) -> Result<Value>,
        fallback: &'static str,
    ) -> CallToolResult {
        let config = self.track_staging.clone();
        let installation = self
            .document
            .lock()
            .expect("editor state")
            .as_ref()
            .map(|doc| doc.installation().to_owned());
        let result = tokio::task::spawn_blocking(move || {
            operation(config.as_ref(), installation.as_deref(), request)
        })
        .await
        .context("Staging operation stopped")
        .and_then(|result| result);
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => CallToolResult::structured_error(json!({
                "code": error.downcast_ref::<staged_tracks::Code>().map_or(fallback, |code| code.0),
                "message": format!("{error:#}"),
            })),
        }
    }

    /// Returns the projection for `document_id` at `revision`, reusing the
    /// single cached slot while it still matches. The caller holds the editor
    /// lock, so no edit can change the revision before the cache is updated.
    fn geometry_snapshot(
        &self,
        document: &Document,
        document_id: &str,
        revision: u64,
    ) -> Result<Arc<TrackSnapshot>> {
        let cached = {
            let cache = self.geometry_cache.lock().expect("geometry cache");
            cache
                .as_ref()
                .filter(|cached| cached.document_id == document_id && cached.revision == revision)
                .map(|cached| Arc::clone(&cached.snapshot))
        };
        if let Some(snapshot) = cached {
            return Ok(snapshot);
        }
        let (geometry, circuit) = document.geometry_read_snapshot()?;
        let objects: Vec<_> = document.objects().collect();
        let snapshot = Arc::new(track_geometry::project_track(
            circuit.as_deref(),
            &geometry,
            &objects,
        )?);
        *self.geometry_cache.lock().expect("geometry cache") = Some(GeometrySnapshot {
            document_id: document_id.to_owned(),
            revision,
            snapshot: Arc::clone(&snapshot),
        });
        Ok(snapshot)
    }

    fn read_gameplay(
        &self,
        read: impl FnOnce(&Document) -> Result<serde_json::Value>,
    ) -> CallToolResult {
        let active = self.document.lock().expect("editor state");
        let result = active
            .as_ref()
            .ok_or_else(|| GameplayError::new("no_document", "Open a track first").into())
            .and_then(read);
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => gameplay_error(error, "cannot_read_gameplay"),
        }
    }

    fn edit_gameplay(
        &self,
        target: GameplayTarget,
        edit: impl FnOnce(&mut Document) -> Result<serde_json::Value>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&target.document_id, target.expected_revision)?;
            edit(document)
        })();
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(result)
            }
            Err(error) => gameplay_error(error, "invalid_gameplay_edit"),
        }
    }

    async fn edit_sky(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        document_id: String,
        expected_revision: u64,
        prepare: impl FnOnce(&std::path::Path) -> Result<crate::sky::Selection> + Send + 'static,
    ) -> CallToolResult {
        let token = context.ct.child_token();
        let _cancel_on_drop = token.clone().drop_guard();
        let shared = self.document.clone();
        let gate = self.path_import.clone();
        let ui = self.ui.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<Value> {
            let _guard = gate
                .try_lock()
                .ok()
                .context("Another local import is in progress")?;
            let root = {
                let active = shared.lock().expect("editor state");
                let document = active.as_ref().ok_or(EditConflict)?;
                document.check_revision(&document_id, expected_revision)?;
                document.sky_snapshot().root
            };
            ensure!(!token.is_cancelled(), "Cancelled before sky import");
            let selection = prepare(&root)?;
            let (changed, snapshot) = {
                let mut active = shared.lock().expect("editor state");
                let document = active.as_mut().ok_or(EditConflict)?;
                document.check_revision(&document_id, expected_revision)?;
                ensure!(!token.is_cancelled(), "Cancelled before sky publication");
                (document.set_sky(selection)?, document.sky_snapshot())
            };
            if changed {
                ui.request_repaint();
            }
            let mut response = snapshot.info();
            response["changed"] = json!(changed);
            Ok(response)
        })
        .await
        .context("Sky import worker stopped")
        .and_then(|result| result);
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => texture_error(
                error,
                if context.ct.is_cancelled() {
                    "cancelled"
                } else {
                    "invalid_sky"
                },
            ),
        }
    }

    async fn path_import(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        request: InspectObjectImportPathRequest,
        placement: Option<crate::objects::Transform>,
    ) -> CallToolResult {
        let token = context.ct.child_token();
        let _cancel_on_drop = token.clone().drop_guard();
        let path = request.glb_path.clone();
        let shared = self.document.clone();
        let gate = self.path_import.clone();
        let ui = self.ui.clone();
        let result = tokio::task::spawn_blocking(move || {
            let check = || {
                ensure!(!token.is_cancelled(), ImportCancelled);
                Ok(())
            };
            check()?;
            let _guard = gate
                .try_lock()
                .ok()
                .context("Another local GLB operation is in progress")?;
            {
                let active = shared.lock().expect("editor state");
                active
                    .as_ref()
                    .ok_or(EditConflict)?
                    .check_revision(&request.document_id, request.expected_revision)?;
            }
            let prepared = Arc::new(Prepared::from_path_checked(&request.glb_path, &check)?);
            let mut active = shared.lock().expect("editor state");
            let document = active.as_mut().ok_or(EditConflict)?;
            let mut response = if let Some(transform) = placement {
                let (asset_tags, placement_ids, plan) = document.import_object_groups(
                    (&request.document_id, request.expected_revision),
                    &prepared,
                    &request.texture_bindings,
                    request.split,
                    transform,
                    &check,
                )?;
                ui.request_repaint();
                json!({
                    "asset_tags": asset_tags,
                    "placement_ids": placement_ids,
                    "revision": document.revision(),
                    "split_plan": plan,
                    "diagnostics": prepared.model.diagnostics,
                })
            } else {
                document.check_revision(&request.document_id, request.expected_revision)?;
                document.check_import(&prepared, &request.texture_bindings)?;
                let plan = prepared
                    .model
                    .split_plan(&request.texture_bindings, request.split)?;
                check()?;
                let mut summary = inspection(document, &prepared, &request.texture_bindings);
                summary["split_plan"] = json!(plan);
                summary["max_glb_bytes"] = json!(crate::object_import::MAX_PATH_GLB_BYTES);
                summary
            };
            response["decoded_mip_bytes"] = json!(prepared.mip_bytes);
            response["image_windows"] = json!(prepared.image_windows);
            Ok(response)
        })
        .await
        .context("GLB preparation worker stopped")
        .and_then(|result| result);
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => path_import_error(error, &path),
        }
    }

    fn apply_object_edit(&self, target: ObjectTarget, edit: ObjectEdit) -> CallToolResult {
        let (result, accepted) = apply_object_edit_to(&self.document, target, edit);
        if accepted {
            self.ui.request_repaint();
        }
        result
    }

    async fn request_history(
        &self,
        action: HistoryAction,
        target: HistoryTarget,
        context: RequestContext<rmcp::RoleServer>,
    ) -> CallToolResult {
        let (send, receive) = tokio::sync::oneshot::channel();
        let token = context.ct.clone();
        dispatch_history(
            self.pending_history.clone(),
            self.ui.clone(),
            HistoryCommand {
                action,
                document_id: target.document_id,
                expected_revision: target.expected_revision,
                result: send,
                cancelled: Arc::new(move || token.is_cancelled()),
                identity: Arc::new(()),
            },
            receive,
            context.ct.cancelled(),
        )
        .await
    }
}

/// Applies a revision-checked object edit to the shared document.
///
/// The caller owns the repaint decision so tests and the tool handler share the
/// same validation and history path.
fn apply_object_edit_to(
    document: &SharedDocument,
    target: ObjectTarget,
    edit: ObjectEdit,
) -> (CallToolResult, bool) {
    let mut document = document.lock().expect("editor state");
    let result = (|| -> Result<serde_json::Value> {
        let document = document.as_mut().ok_or(EditConflict)?;
        document.check_revision(&target.document_id, target.expected_revision)?;
        let mut working = document.working_state();
        let step = working.edit_object(target.object_id, edit)?;
        working.finish().commit(document);
        Ok(json!({
            "revision": document.revision(),
            "object": step.object,
            "changed": step.changed,
        }))
    })();
    match result {
        Ok(result) => (CallToolResult::structured(result), true),
        Err(error) => (
            CallToolResult::structured_error(json!({
                "code": if error.is::<EditConflict>() { "conflict" } else { "invalid_object_edit" },
                "message": error.to_string(),
            })),
            false,
        ),
    }
}

#[cfg(test)]
pub(crate) fn object_edit_for_test(
    document: &SharedDocument,
    document_id: &str,
    expected_revision: u64,
    object_id: usize,
    position: Position,
) -> CallToolResult {
    apply_object_edit_to(
        document,
        ObjectTarget {
            document_id: document_id.to_owned(),
            expected_revision,
            object_id,
        },
        ObjectEdit::Move(position),
    )
    .0
}

/// Maps object transform failures onto the structured error codes documented
/// for the placement tools.
fn object_transform_error(error: anyhow::Error, fallback: &'static str) -> CallToolResult {
    let code = if error.is::<EditConflict>() {
        "conflict"
    } else if error.is::<MissingObject>() {
        "invalid_object"
    } else if error.is::<InvalidObjectEdit>() {
        "invalid_object_edit"
    } else if let Some(scale) = error.downcast_ref::<ScaleError>() {
        if *scale == ScaleError::Unsupported {
            "unsupported_target"
        } else {
            "invalid_scale"
        }
    } else if let Some(snap) = error.downcast_ref::<SnapError>() {
        match snap {
            SnapError::Unsupported => "unsupported_target",
            SnapError::NoSurface => "no_surface",
            SnapError::NoBounds => "no_bounds",
            SnapError::UnsupportedNumericalConfiguration => "unsupported_numerical_configuration",
        }
    } else if let Some(gameplay) = error.downcast_ref::<crate::circuit_gameplay::GameplayError>() {
        return CallToolResult::structured_error(json!(gameplay));
    } else {
        fallback
    };
    CallToolResult::structured_error(json!({
        "code": code,
        "message": error.to_string(),
    }))
}

#[tool_router]
impl EditorTools {
    #[tool(
        description = "Validate an editor ZIP against a target Track Loader profile and stage it in the locally configured isolated root. Save the returned receipt for uninstall_track. No game or document changes."
    )]
    async fn install_track(
        &self,
        Parameters(request): Parameters<staged_tracks::Install>,
    ) -> CallToolResult {
        self.staged_operation(request, staged_tracks::install, "cannot_install_track")
            .await
    }

    #[tool(
        description = "Remove an intact staged copy using its exact track ID and install_track receipt. Refuses any changed inventory. Staging only."
    )]
    async fn uninstall_track(
        &self,
        Parameters(request): Parameters<staged_tracks::Uninstall>,
    ) -> CallToolResult {
        self.staged_operation(request, staged_tracks::uninstall, "cannot_uninstall_track")
            .await
    }

    #[tool(
        description = "Build a playable circuit from an ordered XYZ centerline. Use an installed track for road textures and stage the result outside the source installation."
    )]
    async fn create_circuit(
        &self,
        Parameters(request): Parameters<GenerateCircuitRequest>,
    ) -> CallToolResult {
        let result = tokio::task::spawn_blocking(move || {
            let path = circuit::generate(
                &request.circuit,
                &request.source_installation,
                &request.template_track_id,
                &request.staging_directory,
                &request.registration_targets,
            )?;
            let registration = crate::circuit_registration::registrations(&path)?;
            Ok(json!({ "package": path, "track_id": request.circuit.id, "track_resources": "GameData/Track", "registration": registration, "direction": request.circuit.gameplay.direction.unwrap_or_default(), "validation": crate::validation::read_report(&path).map(|report| report.summary()) }))
        })
        .await
        .context("Circuit generator stopped")
        .and_then(|result| result);
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => gameplay_error(error, "invalid_circuit"),
        }
    }

    #[tool(
        description = "Replace the active generated circuit's route in game-space metres as one undoable edit. Omitted gameplay fields retain authored settings. Does not stage or publish files."
    )]
    async fn update_circuit(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<UpdateCircuitRequest>,
    ) -> CallToolResult {
        let shared = self.document.clone();
        let result = tokio::task::spawn_blocking(move || {
            let snapshot = {
                let active = shared.lock().expect("editor state");
                let document = active.as_ref().ok_or(EditConflict)?;
                document.check_revision(&request.document_id, request.expected_revision)?;
                document.detached_edit_snapshot()
            };
            let route = Circuit {
                id: String::new(),
                centerline: request.centerline,
                width: request.width,
                road_edges: request.road_edges,
                use_imported_road: false,
                gameplay: Gameplay::default(),
            };
            let prepared =
                snapshot.prepare_circuit_replacement(route, |current| CircuitUpdateGameplay {
                    indexed: IndexedReplacements {
                        surfaces: request.surfaces.is_some(),
                        left_barrier_gaps: request.left_barrier_gaps.is_some(),
                        right_barrier_gaps: request.right_barrier_gaps.is_some(),
                    },
                    effective: Gameplay {
                        surfaces: request.surfaces.unwrap_or_else(|| current.surfaces.clone()),
                        start_position: request.start_position.unwrap_or(current.start_position),
                        direction: request.direction.unwrap_or(current.direction),
                        forward_line: request
                            .forward_line
                            .unwrap_or_else(|| current.forward_line.clone()),
                        backward_line: request
                            .backward_line
                            .unwrap_or_else(|| current.backward_line.clone()),
                        barriers: request.barriers.unwrap_or(current.barriers),
                        left_barrier_gaps: request
                            .left_barrier_gaps
                            .unwrap_or_else(|| current.left_barrier_gaps.clone()),
                        right_barrier_gaps: request
                            .right_barrier_gaps
                            .unwrap_or_else(|| current.right_barrier_gaps.clone()),
                    },
                });
            #[cfg(test)]
            {
                let hook = {
                    let mut hook = CIRCUIT_PREPARED.lock().unwrap();
                    if hook
                        .as_ref()
                        .is_some_and(|(id, _)| id == &request.document_id)
                    {
                        hook.take()
                    } else {
                        None
                    }
                };
                if let Some((_, hook)) = hook {
                    hook();
                }
            }
            let mut active = shared.lock().expect("editor state");
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            ensure!(
                !context.ct.is_cancelled(),
                GameplayError::new("cancelled", "Circuit update was cancelled")
            );
            document.commit_circuit_replacement(prepared?)
        })
        .await
        .context("Circuit update worker stopped")
        .and_then(|result| result);
        match result {
            Ok(result) => {
                if result.changed {
                    self.ui.request_repaint();
                }
                CallToolResult::structured(json!(result))
            }
            Err(error) => gameplay_error(error, "invalid_circuit_update"),
        }
    }

    #[tool(
        description = "List the selected installation's editable tracks with IDs, display names, origins, the active track ID, and a catalogue token. Does not open a track or change the editor."
    )]
    async fn list_tracks(&self, context: RequestContext<rmcp::RoleServer>) -> CallToolResult {
        let (send, receive) = tokio::sync::oneshot::channel();
        let token = context.ct.clone();
        dispatch_ui(
            self.pending_ui.clone(),
            self.ui.clone(),
            UiCommand {
                kind: UiCommandKind::ListTracks,
                result: send,
                cancelled: Arc::new(move || token.is_cancelled()),
                identity: Arc::new(()),
            },
            receive,
            context.ct.cancelled(),
            "cannot_list_tracks",
        )
        .await
    }

    #[tool(
        description = "Open a track from list_tracks as a fresh editor document. Requires the current catalogue token and either the active document ID and revision or no active document. The editor must be clean and idle."
    )]
    async fn open_track(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<OpenTrackRequest>,
    ) -> CallToolResult {
        let target = match (request.document_id, request.expected_revision) {
            (None, None) => OpenTrackTarget::Empty,
            (Some(document_id), Some(expected_revision)) => OpenTrackTarget::Current {
                document_id,
                expected_revision,
            },
            _ => {
                return CallToolResult::structured_error(json!({
                    "code": "invalid_target",
                    "message": "Supply both document_id and expected_revision, or omit both when no document is open.",
                }));
            }
        };
        if self
            .pending_history
            .lock()
            .expect("editor state")
            .as_ref()
            .is_some_and(|queued| !queued.is_cancelled())
        {
            return CallToolResult::structured_error(json!({
                "code": "editor_busy",
                "message": "Another editor change is queued. Read the editor context before retrying.",
            }));
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        let token = context.ct.clone();
        dispatch_ui(
            self.pending_ui.clone(),
            self.ui.clone(),
            UiCommand {
                kind: UiCommandKind::OpenTrack(OpenTrackCommand {
                    track_id: request.track_id,
                    catalogue_token: request.catalogue_token,
                    target,
                }),
                result: send,
                cancelled: Arc::new(move || token.is_cancelled()),
                identity: Arc::new(()),
            },
            receive,
            context.ct.cancelled(),
            "cannot_open_track",
        )
        .await
    }

    #[tool(
        description = "Open a staged circuit as the active editor document. Resolve any unsaved changes first."
    )]
    async fn open_circuit(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<OpenCircuitRequest>,
    ) -> CallToolResult {
        let (send, receive) = tokio::sync::oneshot::channel();
        let token = context.ct.clone();
        dispatch_ui(
            self.pending_ui.clone(),
            self.ui.clone(),
            UiCommand {
                kind: UiCommandKind::OpenCircuit {
                    package: request.package,
                },
                result: send,
                cancelled: Arc::new(move || token.is_cancelled()),
                identity: Arc::new(()),
            },
            receive,
            context.ct.cancelled(),
            "cannot_open_circuit",
        )
        .await
    }

    #[tool(
        description = "Stage the active track and its pending edits in a separate directory. Includes gameplay data for generated circuits."
    )]
    async fn stage_track(
        &self,
        Parameters(request): Parameters<StageCircuitRequest>,
    ) -> CallToolResult {
        let document = self.document.clone();
        let result = tokio::task::spawn_blocking(move || {
            let active = document.lock().expect("editor state");
            let doc = active.as_ref().ok_or(EditConflict)?;
            doc.check_revision(&request.document_id, request.expected_revision)?;
            let path = doc.stage_track_for(&request.staging_directory, &request.registration_targets)?;
            let registration = crate::circuit_registration::registrations(&path)?;
            Ok(json!({ "package": path, "track_id": doc.track_id(), "revision": doc.revision(), "track_resources": "GameData/Track", "registration": registration, "validation": crate::validation::read_report(&path).map(|report| report.summary()) }))
        })
        .await
        .context("Staging stopped")
        .and_then(|result| result);
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => gameplay_error(error, "cannot_stage_track"),
        }
    }

    #[tool(
        description = "Export the active generated circuit or installed CustomTracks package as a redistributable Track Loader ZIP. Validates the package before writing CustomTracks/<track-id>/manifest.json, its resources and installation instructions."
    )]
    async fn export_enhanced_package(
        &self,
        Parameters(request): Parameters<ExportEnhancedRequest>,
    ) -> CallToolResult {
        let document = self.document.clone();
        let result = tokio::task::spawn_blocking(move || {
            let active = document.lock().expect("editor state");
            let doc = active.as_ref().ok_or(EditConflict)?;
            doc.check_revision(&request.document_id, request.expected_revision)?;
            let metadata = crate::enhanced_export::Metadata {
                name: request.name,
                version: request.version,
                author: request.author,
                track_type: request.track_type,
                accelerate_rendering: request.accelerate_rendering,
                preserve_texture_addressing: request.preserve_texture_addressing,
            };
            let (exported, collision) = doc.export_with_collision(
                &request.staging_directory,
                &metadata,
                request.collision.as_ref(),
            )?;
            let package_path = format!("CustomTracks/{}/", exported.track_id);
            let mut answer = json!({
                "code": "exported",
                "archive": exported.archive,
                "track_id": exported.track_id,
                "package_path": package_path,
                "manifest": exported.manifest,
                "loader_required": crate::enhanced_export::LOADER,
                "validation": exported.validation.summary(),
            });
            if let Some(stats) = collision {
                answer["collision"] = json!(stats);
            }
            Ok(answer)
        })
        .await
        .context("Enhanced package export stopped")
        .and_then(|result| result);
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => gameplay_error(error, "cannot_export_enhanced_package"),
        }
    }

    #[tool(
        description = "Validate a prepared circuit package or the active document's staged output. Returns every diagnostic, the publishable state, and the package location."
    )]
    async fn validate_track_package(
        &self,
        Parameters(request): Parameters<ValidatePackageRequest>,
    ) -> CallToolResult {
        let document = self.document.clone();
        let result = tokio::task::spawn_blocking(move || {
            let racer_count = request
                .racer_count
                .unwrap_or(crate::validation::DEFAULT_RACER_COUNT);
            if let Some(package) = request.package {
                let (_, id) = circuit::open_package(&package)?;
                let circuit = Circuit::read(&package.join(circuit::marker(&id)))?;
                let slices = circuit.slices()?;
                let prepared = circuit.prepare_gameplay()?;
                let report = crate::validation::validate(&crate::validation::PackageInput {
                    root: &package,
                    track_id: &id,
                    circuit: Some(&circuit),
                    slices: &slices,
                    gameplay: Some(&circuit.gameplay),
                    prepared: Some(&prepared),
                    source_installation: None,
                    source_track_id: None,
                    primary_target: None,
                    targets: &request.registration_targets,
                    racer_count,
                    collision: None,
                    visual: None,
                });
                return Ok((report, package));
            }
            let staging = request
                .staging_directory
                .context("Provide a package or a staging_directory")?;
            let mut active = document.lock().expect("editor state");
            let doc = active.as_mut().ok_or(EditConflict)?;
            if let (Some(id), Some(revision)) =
                (request.document_id.as_deref(), request.expected_revision)
            {
                doc.check_revision(id, revision)?;
            }
            doc.validate_staged_for(&staging, &request.registration_targets, racer_count)
        })
        .await
        .context("Validation stopped")
        .and_then(|result| result);
        match result {
            Ok((report, package)) => {
                let payload = json!({
                    "code": if report.publishable { "valid" } else { "validation_failed" },
                    "package": package,
                    "publishable": report.publishable,
                    "error_count": report.error_count,
                    "warning_count": report.warning_count,
                    "summary": report.summary(),
                    "diagnostics": report.diagnostics,
                });
                if report.publishable {
                    CallToolResult::structured(payload)
                } else {
                    CallToolResult::structured_error(payload)
                }
            }
            Err(error) => gameplay_error(error, "cannot_validate_package"),
        }
    }

    #[tool(
        description = "Check track ID, catalogue ID, display name, locale, and saved-record compatibility for registration targets without writing files."
    )]
    fn validate_registration_targets(
        &self,
        Parameters(request): Parameters<ValidateRegistrationRequest>,
    ) -> CallToolResult {
        let report = crate::validation::validate_registration_targets(
            &request.track_id,
            &request.registration_targets,
        );
        let payload = json!({
            "code": if report.publishable { "compatible" } else { "validation_failed" },
            "track_id": request.track_id,
            "compatible": report.publishable,
            "error_count": report.error_count,
            "warning_count": report.warning_count,
            "summary": report.summary(),
            "diagnostics": report.diagnostics,
        });
        if report.publishable {
            CallToolResult::structured(payload)
        } else {
            CallToolResult::structured_error(payload)
        }
    }

    #[tool(
        description = "List the active track's existing EDG records, material bytes, and effective endpoints."
    )]
    fn list_collision_edges(&self) -> CallToolResult {
        self.read_gameplay(|document| {
            let edges = document.edges.as_ref().ok_or_else(|| GameplayError::new("no_collision_data", "The active track has no EDG data"))?;
            let records = edges.iter().map(|(id, edge)| {
                let effective = EffectiveEdge::new(edge);
                let material = edge.loaded().2 as u8;
                json!({
                    "id": id, "endpoints": [edge.p1, edge.p2], "material": material,
                    "material_name": collision_edges::material_name(material),
                    "effective_endpoints": effective.endpoints, "filtered": effective.filtered,
                    "collapsed": effective.collapsed,
                })
            }).collect::<Vec<_>>();
            Ok(json!({ "document_id": Document::context(Some(document)).document_id, "revision": document.revision(), "edges": records }))
        })
    }

    #[tool(
        description = "Replace endpoints or material on existing EDG records in one undoable edit."
    )]
    fn replace_collision_edges(
        &self,
        Parameters(request): Parameters<ReplaceEdgesRequest>,
    ) -> CallToolResult {
        self.edit_gameplay(request.target, |document| {
            let mut working = document.working_state();
            let ids = working.replace_edges(&request.replacements)?;
            working.finish().commit(document);
            Ok(json!({ "revision": document.revision(), "changed": !ids.is_empty(), "affected_ids": ids }))
        })
    }

    #[tool(
        description = "Append ordered EDG collision walls from finite endpoints and a supported material. New IDs are valid for this revision; one undo step removes the batch."
    )]
    fn create_collision_edges(
        &self,
        Parameters(request): Parameters<CreateEdgesRequest>,
    ) -> CallToolResult {
        self.edit_gameplay(request.target, |document| {
            let ids = document.add_edges(&request.edges)?;
            let count = document.edges.as_ref().map_or(0, |edges| edges.len());
            Ok(
                json!({ "revision": document.revision(), "changed": true, "affected_ids": ids, "count": count }),
            )
        })
    }

    #[tool(
        description = "Delete existing EDG collision walls by unique IDs from the current revision. Survivors compact in order; one undo step restores the records and selection."
    )]
    fn delete_collision_edges(
        &self,
        Parameters(request): Parameters<DeleteEdgesRequest>,
    ) -> CallToolResult {
        self.edit_gameplay(request.target, |document| {
            let ids = document.delete_edges(&request.ids)?;
            let count = document.edges.as_ref().map_or(0, |edges| edges.len());
            Ok(
                json!({ "revision": document.revision(), "changed": true, "affected_ids": ids, "count": count }),
            )
        })
    }

    #[tool(
        description = "List current road surface types with route section or CRP primitive IDs."
    )]
    fn get_surface_map(&self) -> CallToolResult {
        self.read_gameplay(|document| {
            Ok(json!({ "document_id": Document::context(Some(document)).document_id, "revision": document.revision(), "surfaces": document.surface_map()? }))
        })
    }

    #[tool(
        description = "Assign surface types 0–15 to generated circuit sections or existing road primitives as one undoable edit."
    )]
    fn assign_surfaces(
        &self,
        Parameters(request): Parameters<AssignSurfacesRequest>,
    ) -> CallToolResult {
        self.edit_gameplay(request.target, |document| {
            let mut working = document.working_state();
            let (changed, surfaces) =
                working.assign_surfaces(&request.sections, &request.primitives)?;
            working.finish().commit(document);
            Ok(json!({ "revision": document.revision(), "changed": changed, "surfaces": surfaces }))
        })
    }

    #[tool(
        description = "Set a generated circuit's on-road start position and preferred race direction."
    )]
    fn set_circuit_start(
        &self,
        Parameters(request): Parameters<SetStartRequest>,
    ) -> CallToolResult {
        self.edit_gameplay(request.target, |document| {
            let direction = request
                .direction
                .as_deref()
                .map(|direction| parse_direction(direction, request.position))
                .transpose()?;
            let (changed, start) = document.set_start(request.position, direction)?;
            Ok(json!({ "revision": document.revision(), "changed": changed, "start": start }))
        })
    }

    #[tool(
        description = "Read the effective forward or backward racing line with the active document ID and revision. Generated circuits return XYZ points in original route order; installed tracks return native CRP-order XZ points without heights. Does not change editor state."
    )]
    fn get_racing_line(
        &self,
        Parameters(request): Parameters<GetRacingLineRequest>,
    ) -> CallToolResult {
        let active = self.document.lock().expect("editor state");
        let result: Result<serde_json::Value> = (|| {
            let document = active
                .as_ref()
                .ok_or_else(|| GameplayError::new("no_document", "Open a track first"))?;
            document.check_revision(
                &request.target.document_id,
                request.target.expected_revision,
            )?;
            let direction = parse_direction(&request.direction, None)?;
            document
                .racing_line(direction)
                .map(|line| racing_line_payload(document, direction, line))
        })();
        match result {
            Ok(payload) => CallToolResult::structured(payload),
            Err(error) => gameplay_error(error, "cannot_read_racing_line"),
        }
    }

    #[tool(
        description = "Set a generated circuit's forward or backward racing line using original route slice order."
    )]
    fn set_racing_line(
        &self,
        Parameters(request): Parameters<SetRacingLineRequest>,
    ) -> CallToolResult {
        self.edit_gameplay(request.target, |document| {
            let direction = parse_direction(&request.direction, None)?;
            let (changed, line) = document.set_racing_line(direction, request.points)?;
            Ok(json!({ "revision": document.revision(), "changed": changed, "line": line }))
        })
    }

    #[tool(
        description = "Probe patch and wall contact at a game-space point or for an oriented car box. Does not edit the document."
    )]
    fn probe_collision(
        &self,
        Parameters(request): Parameters<ProbeCollisionRequest>,
    ) -> CallToolResult {
        self.read_gameplay(|document| {
            let probes = document.probe_collision(request.position, request.velocity, request.car_box)?;
            Ok(json!({ "document_id": Document::context(Some(document)).document_id, "revision": document.revision(), "probes": probes }))
        })
    }

    #[tool(
        description = "Patch existing Sky v9 sun offsets, sky colours and weather keys as one edit. Use selectors and bounds from get_editor_context.environment. Stage or export to publish."
    )]
    fn set_environment(
        &self,
        Parameters(request): Parameters<SetEnvironmentRequest>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result: Result<_> = (|| {
            let document = active
                .as_mut()
                .ok_or_else(|| GameplayError::new("no_document", "Open a track first"))?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            let changed = document.set_environment(request.patch)?;
            if changed {
                self.ui.request_repaint();
            }
            Ok(
                json!({"document_id": request.document_id, "revision": document.revision(),
                "changed": changed, "environment": document.environment_context()}),
            )
        })();
        match result {
            Ok(payload) => CallToolResult::structured(payload),
            Err(error) => gameplay_error(error, "invalid_environment_edit"),
        }
    }

    #[tool(
        description = "Read the active track document, revision, selected camera and environment controls, selectors and values."
    )]
    fn get_editor_context(&self) -> CallToolResult {
        let document = self.document.lock().expect("editor state");
        let mut context = json!(Document::context(document.as_ref()));
        if let Some(document) = document.as_ref() {
            context["environment"] = document.environment_context();
            context["in_place_save"] = json!({"tool":"save_installed_track","target_directory":document.installed_save_target(),"available_for_document":document.installed_save_target().is_some(),"effect":"overwrite existing files inside this installed CustomTracks package"});
        }
        CallToolResult::structured(context)
    }

    #[tool(
        description = "Inspect native pre-race camera clips, not replay cameras. Supply active document_id and optionally expected_revision. Supply slot for up to 128 car-local pose keys and next_key; use first_key to continue."
    )]
    fn inspect_intro_camera(
        &self,
        Parameters(request): Parameters<InspectIntroCameraRequest>,
    ) -> CallToolResult {
        let active = self.document.lock().expect("editor state");
        let result = (|| {
            let doc = active.as_ref().ok_or(EditConflict)?;
            doc.check_revision(
                &request.document_id,
                request.expected_revision.unwrap_or(doc.revision()),
            )?;
            intro_camera_inspection(doc, request.slot, request.first_key.unwrap_or(0))
        })();
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => texture_error(error, "cannot_read_intro_camera"),
        }
    }

    #[tool(
        description = "Edit one native pre-race opening shot in memory, undoable as one step. Requires active document_id, expected_revision and zero-based slot (use 0 to create on an empty track). edit.kind: preset creates the editor's 4.25-second sweep; two_poses replaces with a 1/28–6 second clip from two car-local position/rotation poses; patch_keys updates indexed poses and optional name; reset removes a new shot or restores the original native shot. Stage or export to publish. Other stock slots remain untouched."
    )]
    fn set_intro_camera(
        &self,
        Parameters(request): Parameters<SetIntroCameraRequest>,
    ) -> CallToolResult {
        use crate::intro_camera::{IntroClip, IntroKeyframe};
        let mut active = self.document.lock().expect("editor state");
        let result = (|| {
            let doc = active.as_mut().ok_or(EditConflict)?;
            doc.check_revision(&request.document_id, request.expected_revision)?;
            let slot = request.slot;
            let changed = match request.edit {
                IntroCameraEdit::Preset {} => {
                    doc.set_intro_camera(slot, crate::app::opening_camera_preset()?)?
                }
                IntroCameraEdit::TwoPoses {
                    name,
                    duration_seconds,
                    start,
                    end,
                } => {
                    let start = IntroKeyframe::new(start.position, start.rotation);
                    let end = IntroKeyframe::new(end.position, end.rotation);
                    doc.set_intro_camera(
                        slot,
                        IntroClip::from_two_poses(name, duration_seconds, start, end)?,
                    )?
                }
                IntroCameraEdit::PatchKeys { name, keys } => {
                    ensure!(keys.len() <= 128, "At most 128 key patches per edit");
                    let mut clip = doc
                        .intro_cameras()?
                        .into_iter()
                        .nth(slot)
                        .context("Intro camera slot does not exist")?;
                    if let Some(name) = name {
                        clip.name = name;
                    }
                    let mut seen = std::collections::BTreeSet::new();
                    for IntroKeyPatch { index, pose } in keys {
                        ensure!(seen.insert(index), "Duplicate intro camera key {index}");
                        let frame = clip
                            .frames
                            .get_mut(index)
                            .context("Intro camera key is out of range")?;
                        let q = glam::Quat::from_array(pose.rotation);
                        ensure!(
                            (q.length_squared() - 1.0).abs() <= 0.001,
                            "Expected a unit XYZW quaternion"
                        );
                        frame.position = pose.position;
                        frame.rotation = pose.rotation;
                    }
                    for &index in &seen {
                        for start in [index.saturating_sub(1), index] {
                            if let Some(pair) = clip.frames.get(start..start + 2) {
                                let dot = glam::Quat::from_array(pair[0].rotation)
                                    .dot(glam::Quat::from_array(pair[1].rotation));
                                ensure!(
                                    dot >= 0.0,
                                    "Quaternion sign differs from an adjacent key; negate the quaternion or patch adjacent keys"
                                );
                            }
                        }
                    }
                    doc.set_intro_camera(slot, clip)?
                }
                IntroCameraEdit::Reset {} => doc.reset_intro_camera(slot)?,
            };
            let mut result = intro_camera_inspection(doc, None, 0)?;
            result["changed"] = json!(changed);
            result["slot"] = json!(slot);
            Ok(result)
        })();
        match result {
            Ok(value) => {
                self.ui.request_repaint();
                CallToolResult::structured(value)
            }
            Err(error) => texture_error(error, "invalid_intro_camera"),
        }
    }

    #[tool(
        description = "Inspect the active track's effective sky: absent, inherited, override, cleared or invalid. Returns file sizes and SHA-256 digests, maps, geometry version, tiles and level counts. No blobs or paths. Requires document_id; expected_revision is optional."
    )]
    async fn inspect_sky(
        &self,
        Parameters(request): Parameters<InspectSkyRequest>,
    ) -> CallToolResult {
        let shared = self.document.clone();
        let gate = self.path_import.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<Value> {
            let _guard = gate
                .try_lock()
                .ok()
                .context("Another local import is in progress")?;
            let snapshot = {
                let active = shared.lock().expect("editor state");
                let doc = active.as_ref().ok_or(EditConflict)?;
                doc.check_revision(
                    &request.document_id,
                    request.expected_revision.unwrap_or(doc.revision()),
                )?;
                doc.sky_snapshot()
            };
            Ok(snapshot.info())
        })
        .await
        .context("Sky inspection worker stopped")
        .and_then(|result| result);
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => texture_error(error, "cannot_read_sky"),
        }
    }

    #[tool(
        description = "Set the active track's sky in one undoable edit. source.kind=files takes absolute textures (.fsh), geometry (.bin), config (.txt) paths; track takes track_id and optional installation; clear omits the group; reset inherits. In memory only: stage_track or export_enhanced_package to publish."
    )]
    async fn set_sky(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<SetSkyRequest>,
    ) -> CallToolResult {
        use crate::sky::{Selection, SkyGroup};
        self.edit_sky(
            context,
            request.document_id,
            request.expected_revision,
            move |root| {
                let group = match request.source {
                    SkySource::Files {
                        textures,
                        geometry,
                        config,
                    } => SkyGroup::from_files(&textures, &geometry, &config)?,
                    SkySource::Track {
                        track_id,
                        installation,
                    } => SkyGroup::donor(installation.as_deref().unwrap_or(root), &track_id)?,
                    SkySource::Clear {} => return Ok(Selection::Cleared),
                    SkySource::Reset {} => return Ok(Selection::Inherit),
                };
                Ok(Selection::Replace(Arc::new(group)))
            },
        )
        .await
    }

    #[tool(
        description = "Create a static dry sky on the active track in one undoable edit. Optional zenith and horizon RGB8 arrays; optional absolute horizon_png_path to a 256x256 8-bit RGB/RGBA PNG (native 4x2 grid, not a panorama; max 1 MiB). Omit all three for the default procedural sky. Changes no gameplay environment or source files. Use stage_track or export_enhanced_package to publish."
    )]
    async fn create_sky(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<CreateSkyRequest>,
    ) -> CallToolResult {
        use crate::{sky, sky_builder};
        self.edit_sky(
            context,
            request.document_id,
            request.expected_revision,
            move |_| {
                let png = request
                    .horizon_png_path
                    .as_deref()
                    .map(|path| sky::read_local(path, "png", MAX_PNG_BYTES))
                    .transpose()?;
                let defaults = sky_builder::Options::default();
                let (fsh, bin, txt) = sky_builder::build(sky_builder::Options {
                    zenith: request.zenith.unwrap_or(defaults.zenith),
                    horizon: request.horizon.unwrap_or(defaults.horizon),
                    horizon_png: png.as_deref(),
                })?;
                let group = sky::SkyGroup::new(fsh, bin, txt)?;
                Ok(sky::Selection::Replace(Arc::new(group)))
            },
        )
        .await
    }

    #[tool(
        description = "Capture the next complete active 3D viewport as one inline PNG. Returns document_id, track_id, revision, width and height, and excludes panels and dialogs. Optional document_id and expected_revision are checked together; max_dimension defaults to 1280 and allows 1-2048."
    )]
    async fn get_viewport_screenshot(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<ViewportScreenshotRequest>,
    ) -> CallToolResult {
        let max_dimension =
            match resolve_max_dimension(request.max_dimension, DEFAULT_VIEWPORT_MAX_DIMENSION) {
                Ok(max_dimension) => max_dimension,
                Err(error) => return capture_error("invalid_max_dimension", format!("{error:#}")),
            };
        let (result, receive) = tokio::sync::oneshot::channel();
        let token = context.ct.clone();
        dispatch_viewport(
            self.pending_viewport.clone(),
            self.ui.clone(),
            self.document.clone(),
            ViewportRequest {
                document_id: request.document_id,
                expected_revision: request.expected_revision,
                max_dimension,
                result,
                cancelled: Arc::new(move || token.is_cancelled()),
                identity: Arc::new(()),
            },
            receive,
            context.ct.cancelled(),
        )
        .await
    }

    #[tool(
        description = "Return one inline PNG of an isolated library model or a named texture's effective pixels with alpha preserved. Requires the active document ID and revision. max_dimension defaults to 512 and allows 1-2048. Does not change the viewport, selection, document, history, or files."
    )]
    async fn get_asset_preview(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<AssetPreviewRequest>,
    ) -> CallToolResult {
        let max_dimension =
            match resolve_max_dimension(request.max_dimension, DEFAULT_ASSET_PREVIEW_MAX_DIMENSION)
            {
                Ok(max_dimension) => max_dimension,
                Err(error) => return preview_error("invalid_max_dimension", format!("{error:#}")),
            };
        let target = PreviewTargetRequest {
            kind: request.kind,
            asset_tag: request.asset_tag,
            texture_name: request.texture_name,
        };
        let snapshot = {
            let active = self.document.lock().expect("editor state");
            let Some(document) = active.as_ref() else {
                return asset_preview_error(&AssetPreviewError::NoDocument);
            };
            match AssetPreviewSnapshot::resolve(
                document,
                &request.document_id,
                request.expected_revision,
                &target,
            ) {
                Ok(snapshot) => snapshot,
                Err(error) => return asset_preview_error(&error),
            }
        };
        if matches!(&snapshot.target, PreviewSnapshot::Texture(_)) {
            return complete_texture_preview(snapshot, max_dimension, &self.document);
        }
        let completion = snapshot.clone();
        let (result, receive) = tokio::sync::oneshot::channel();
        let token = context.ct.clone();
        dispatch_asset_preview(
            self.pending_asset_preview.clone(),
            self.ui.clone(),
            self.document.clone(),
            completion,
            AssetPreviewCommand {
                snapshot,
                max_dimension,
                result,
                cancelled: Arc::new(move || token.is_cancelled()),
                identity: Arc::new(()),
            },
            receive,
            context.ct.cancelled(),
        )
        .await
    }

    #[tool(
        description = "Read one bounded page of track slices, vertices, polygons or instances. Requires the active document ID and revision and does not change editor state."
    )]
    fn get_track_geometry(
        &self,
        Parameters(request): Parameters<TrackGeometryRequest>,
    ) -> CallToolResult {
        let Some(section) = GeometrySection::parse(&request.section) else {
            return geometry_error(
                "invalid_section",
                "Use one of: slices, vertices, polygons, instances",
            );
        };
        if request.limit == 0 {
            return geometry_error("invalid_bounds", "limit must be at least 1");
        }
        if request.limit > MAX_GEOMETRY_PAGE_ENTRIES {
            return geometry_error(
                "limit_exceeded",
                format!("limit must not exceed {MAX_GEOMETRY_PAGE_ENTRIES} entries per page"),
            );
        }
        let active = self.document.lock().expect("editor state");
        let Some(document) = active.as_ref() else {
            self.geometry_cache.lock().expect("geometry cache").take();
            return geometry_error("no_document", "Open a track first");
        };
        if let Err(error) = document.check_revision(&request.document_id, request.expected_revision)
        {
            return geometry_error("conflict", error.to_string());
        }
        let Some(document_id) = Document::context(Some(document)).document_id else {
            return geometry_error("no_document", "Open a track first");
        };
        let track_id = document.track_id().to_owned();
        let revision = document.revision();
        let snapshot = match self.geometry_snapshot(document, &document_id, revision) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                return geometry_error("geometry_unavailable", format!("{error:#}"));
            }
        };
        let total = section.total(snapshot.as_ref());
        let total_u64 = match u64::try_from(total) {
            Ok(total) => total,
            Err(_) => {
                return geometry_error("invalid_bounds", "The section total is not addressable");
            }
        };
        if request.offset > total_u64 {
            return geometry_error(
                "invalid_bounds",
                format!(
                    "offset {} is outside the {total_u64} entries in {}",
                    request.offset,
                    section.name()
                ),
            );
        }
        match geometry_page(GeometryPage {
            document_id: &document_id,
            track_id: &track_id,
            revision,
            section,
            offset: request.offset,
            limit: request.limit,
            snapshot: snapshot.as_ref(),
        }) {
            Ok(page) => CallToolResult::structured(page),
            Err(error) => geometry_error("page_too_large", format!("{error:#}")),
        }
    }

    #[tool(
        description = "Save changes IN PLACE into the currently open existing installed CustomTracks track in the game. This overwrites its on-disk files; it is NOT staging, exporting, creating or installing a track. Read get_editor_context.in_place_save first. confirm_overwrite=false previews exact target paths; true writes them transactionally. No target path may be supplied. Stock tracks and staging-only edits are rejected."
    )]
    fn save_installed_track(
        &self,
        Parameters(request): Parameters<SaveInstalledRequest>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result = (|| {
            let doc = active
                .as_mut()
                .context("Open an existing installed track first")?;
            doc.check_revision(&request.document_id, request.expected_revision)?;
            let saved = doc.save_installed(request.confirm_overwrite)?;
            if saved["committed"] == true {
                self.ui.request_repaint();
            }
            Ok(saved)
        })();
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => gameplay_error(error, "installed_save_failed"),
        }
    }

    #[tool(
        description = "Inspect, preview or apply native collision-only Road grid refinements. Use article_id and primitive_id from probe_collision. XZ and winding are derived from the source; supply world Y metres, row-major along × across. Preview and apply require the same current revision and use the same validation, including shared edges. Does not write files: explicitly call save_installed_track to overwrite this track in the game, or export_enhanced_package for a separate copy."
    )]
    fn edit_native_road_collision(
        &self,
        Parameters(request): Parameters<NativeRoadRequest>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result: Result<Value> = (|| {
            let document = active.as_mut().context("Open a track first")?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            let limits = json!({"batch":crate::native_road::MAX_BATCH,"total_targets":crate::native_road::MAX_TOTAL,"corners_per_primitive":crate::native_road::MAX_CORNERS,"max_vertical_metres":5.0});
            let body = match request.action {
                NativeRoadAction::Inspect {
                    article_id,
                    primitive_id,
                } => {
                    json!({"mode":"inspect","target":document.inspect_native_road((article_id,primitive_id))?})
                }
                action => {
                    let (grids, apply) = match action {
                        NativeRoadAction::Preview { grids } => (grids, false),
                        NativeRoadAction::Apply { grids } => (grids, true),
                        _ => unreachable!(),
                    };
                    let count = grids.len();
                    let changed = document.refine_native_road(grids, apply)?;
                    if apply && changed {
                        self.ui.request_repaint();
                    }
                    json!({"mode":if apply{"apply"}else{"preview"},"would_change":changed,"committed":apply&&changed,"target_count":count})
                }
            };
            let mut out = body;
            out["revision"] = json!(document.revision());
            out["document_id"] = json!(request.document_id);
            out["coordinates"] = json!("world metres: Y up; along rows, across columns");
            out["limits"] = limits;
            Ok(out)
        })();
        match result {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => gameplay_error(error, "invalid_native_road"),
        }
    }

    #[tool(
        description = "Inspect or edit one placed visual mesh through revision-scoped mesh, vertex and polygon IDs. Inspect mode takes section, offset and limit and leaves editor state unchanged; write mode takes mesh_id and a bounded ordered operations list and commits one undoable revision. Coordinates are asset-local metres."
    )]
    fn edit_mesh(&self, Parameters(request): Parameters<EditMeshRequest>) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result: Result<serde_json::Value> = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            let context = Document::context(Some(document));
            let document_id = context.document_id.clone().context("Open a track first")?;
            let track_id = context.track_id.unwrap_or_default().to_owned();
            let inspects =
                request.section.is_some() || request.offset.is_some() || request.limit.is_some();
            if inspects {
                if request.mesh_id.is_some() || request.operations.is_some() {
                    return Err(mesh_request_error(
                        "invalid_request",
                        "Inspect mode does not accept mesh_id or operations; use one mode per request",
                    ));
                }
                let (Some(section), Some(offset), Some(limit)) =
                    (request.section.as_deref(), request.offset, request.limit)
                else {
                    return Err(mesh_request_error(
                        "invalid_request",
                        "Inspect mode requires section, offset and limit",
                    ));
                };
                let section = InspectionSection::parse(section).ok_or_else(|| {
                    mesh_request_error(
                        "invalid_section",
                        "Use one of: meshes, vertices, polygons, corners",
                    )
                })?;
                let placement = document.inspect_mesh(request.object_id)?;
                let page = placement.page(section, offset, limit)?;
                return Ok(json!({
                    "document_id": document_id,
                    "track_id": track_id,
                    "revision": document.revision(),
                    "mode": "inspect",
                    "object_id": placement.object_id,
                    "asset_tag": placement.asset_tag,
                    "coordinate_space": "asset_local_metres",
                    "section": page.section,
                    "offset": page.offset,
                    "limit": page.limit,
                    "total": page.total,
                    "entries": page.entries,
                    "next_offset": page.next_offset,
                    "max_limit": page.max_limit,
                    "max_bytes": page.max_bytes,
                    "capabilities": mesh_capabilities(&placement),
                    "limits": mesh_limits(),
                    "totals": mesh_totals(&placement),
                }));
            }
            let (Some(mesh_id), Some(operations)) = (request.mesh_id, request.operations.as_ref())
            else {
                return Err(mesh_request_error(
                    "invalid_request",
                    "Write mode requires mesh_id and operations, or supply section, offset and limit to inspect",
                ));
            };
            let operations: Vec<MeshOperation> = operations
                .iter()
                .map(EditMeshOperationRequest::operation)
                .collect();
            let edit = document.edit_mesh(request.object_id, mesh_id, &operations)?;
            let mut payload =
                serde_json::to_value(&edit).context("Cannot serialize the mesh edit result")?;
            let fields = payload
                .as_object_mut()
                .expect("Mesh edit results are JSON objects");
            fields.insert("document_id".into(), json!(document_id));
            fields.insert("track_id".into(), json!(track_id));
            fields.insert("mode".into(), json!("write"));
            Ok(payload)
        })();
        match result {
            Ok(payload) => {
                if payload["changed"].as_bool() == Some(true) {
                    self.ui.request_repaint();
                }
                CallToolResult::structured(payload)
            }
            Err(error) => mesh_error(error, "invalid_mesh_edit"),
        }
    }

    #[tool(
        description = "Assign an existing track texture to every triangle of one placed visual or to one triangle inside it. Pass the current document ID and revision from list_objects, the placement ID, an exact texture name from list_object_textures or a pending import, and target {kind: placement} or {kind: polygon, mesh_id, polygon_id} from an edit_mesh inspect page at the same revision. Only the addressed placement changes: pixels, UVs, alpha mode, material flags and other instances are preserved. One effective batch is one undoable revision. Placements that decode to more than one mesh are rejected with unsupported_layout and reason multiple_meshes."
    )]
    fn assign_texture(
        &self,
        Parameters(request): Parameters<AssignTextureRequest>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result: Result<serde_json::Value> = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            let context = Document::context(Some(document));
            let document_id = context.document_id.clone().context("Open a track first")?;
            let track_id = context.track_id.unwrap_or_default().to_owned();
            let assignment = SurfaceEditDocument::assign_texture(
                document,
                request.object_id,
                request.target.target()?,
                &request.texture_name,
            )?;
            let mut payload = serde_json::to_value(&assignment)
                .context("Cannot serialize the texture assignment result")?;
            let fields = payload
                .as_object_mut()
                .expect("Texture assignment results are JSON objects");
            fields.insert("document_id".into(), json!(document_id));
            fields.insert("track_id".into(), json!(track_id));
            fields.insert("revision".into(), json!(document.revision()));
            fields.insert("limits".into(), surface_limits());
            Ok(payload)
        })();
        match result {
            Ok(payload) => {
                if payload["changed"].as_bool() == Some(true) {
                    self.ui.request_repaint();
                }
                CallToolResult::structured(payload)
            }
            Err(error) => surface_error(error, "invalid_surface_edit"),
        }
    }

    #[tool(
        description = "Set absolute UV0 coordinates for ordered corners of one placed visual mesh. Pass the current document ID and revision from list_objects, the placement ID, the mesh ID from an edit_mesh inspect page at the same revision and a bounded edits list of {polygon_id, corner 0-2, uv}. Values outside [0,1] are kept for repeating materials. A corner that shares its UV index is separated without changing any other corner; positions, normals and materials stay untouched. One effective batch is one undoable revision. Placements that decode to more than one mesh are rejected with unsupported_layout and reason multiple_meshes."
    )]
    fn edit_uv(&self, Parameters(request): Parameters<EditUvRequest>) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result: Result<serde_json::Value> = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            let context = Document::context(Some(document));
            let document_id = context.document_id.clone().context("Open a track first")?;
            let track_id = context.track_id.unwrap_or_default().to_owned();
            let edits: Vec<UvEdit> = request.edits.iter().map(|edit| edit.edit()).collect();
            let edit =
                SurfaceEditDocument::edit_uv(document, request.object_id, request.mesh_id, &edits)?;
            let mut payload = serde_json::to_value(&edit)
                .context("Cannot serialize the corner UV edit result")?;
            let fields = payload
                .as_object_mut()
                .expect("Corner UV edit results are JSON objects");
            fields.insert("document_id".into(), json!(document_id));
            fields.insert("track_id".into(), json!(track_id));
            fields.insert("revision".into(), json!(document.revision()));
            fields.insert("limits".into(), surface_limits());
            Ok(payload)
        })();
        match result {
            Ok(payload) => {
                if payload["changed"].as_bool() == Some(true) {
                    self.ui.request_repaint();
                }
                CallToolResult::structured(payload)
            }
            Err(error) => surface_error(error, "invalid_surface_edit"),
        }
    }

    #[tool(
        description = "Inspect or edit explicitly selected imported static visual terrain through revision-scoped object, mesh, vertex and boundary IDs. Inspect mode takes object_ids, section, offset and limit and leaves editor state unchanged; write mode takes object_ids and a bounded list of absolute world-Y heights, preserving XZ and topology and committing one undoable revision per effective batch. Coordinates are world metres. Native, physics and ambiguous layouts stay read-only."
    )]
    fn edit_terrain(&self, Parameters(request): Parameters<EditTerrainRequest>) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result: Result<serde_json::Value> = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            let inspects =
                request.section.is_some() || request.offset.is_some() || request.limit.is_some();
            let writes = request.heights.is_some();
            if inspects && writes {
                return Err(terrain_request_error(
                    "invalid_request",
                    "Inspect mode does not accept heights; use exactly one mode per request",
                ));
            }
            if !inspects && !writes {
                return Err(terrain_request_error(
                    "invalid_request",
                    "Supply section, offset and limit to inspect, or heights to write",
                ));
            }
            let context = Document::context(Some(document));
            let document_id = context.document_id.clone().context("Open a track first")?;
            let track_id = context.track_id.unwrap_or_default().to_owned();
            let revision = document.revision();
            if inspects {
                let (Some(section), Some(offset), Some(limit)) =
                    (request.section.as_deref(), request.offset, request.limit)
                else {
                    return Err(terrain_request_error(
                        "invalid_request",
                        "Inspect mode requires section, offset and limit",
                    ));
                };
                let section = TerrainInspectionSection::parse(section).ok_or_else(|| {
                    terrain_request_error(
                        "invalid_section",
                        "Use one of: tiles, meshes, vertices, boundaries, seams",
                    )
                })?;
                let inspection = document.inspect_terrain(&request.object_ids)?;
                return terrain_inspection_page(
                    &document_id,
                    &track_id,
                    revision,
                    &inspection,
                    section,
                    offset,
                    limit,
                );
            }
            let heights = request
                .heights
                .as_ref()
                .expect("write mode supplies heights");
            if heights.is_empty() {
                return Err(terrain_request_error(
                    "invalid_request",
                    "Assign at least one absolute world height",
                ));
            }
            if heights.len() > MAX_TERRAIN_HEIGHTS {
                return Err(TerrainError {
                    code: "limit_exceeded",
                    message: format!(
                        "heights count {} exceeds the {MAX_TERRAIN_HEIGHTS} limit for this terrain request",
                        heights.len()
                    ),
                    object_id: None,
                    mesh_id: None,
                    edge_id: None,
                    vertex_id: None,
                    reason: None,
                    limit: Some("heights"),
                    max: Some(MAX_TERRAIN_HEIGHTS as u64),
                    found: Some(heights.len() as u64),
                }
                .into());
            }
            let heights = heights
                .iter()
                .map(EditTerrainHeightRequest::assignment)
                .collect::<Result<Vec<_>>>()?;
            let edit = document.edit_terrain(&TerrainHeightRequest {
                object_ids: request.object_ids,
                heights,
            })?;
            let mut payload =
                serde_json::to_value(&edit).context("Cannot serialize the terrain edit result")?;
            let fields = payload
                .as_object_mut()
                .expect("Terrain edit results are JSON objects");
            fields.insert("document_id".into(), json!(document_id));
            fields.insert("track_id".into(), json!(track_id));
            fields.insert("mode".into(), json!("write"));
            fields.insert("coordinate_space".into(), json!("world_metres"));
            Ok(payload)
        })();
        match result {
            Ok(payload) => {
                if payload["changed"].as_bool() == Some(true) {
                    self.ui.request_repaint();
                }
                CallToolResult::structured(payload)
            }
            Err(error) => terrain_error(error, "invalid_terrain_edit"),
        }
    }

    #[tool(
        description = "Undo the latest edit in the same history as the toolbar. Pass the current document ID and revision. An empty Undo stack succeeds with changed=false; a stale target returns conflict."
    )]
    async fn undo(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(target): Parameters<HistoryTarget>,
    ) -> CallToolResult {
        self.request_history(HistoryAction::Undo, target, context)
            .await
    }

    #[tool(
        description = "Redo the latest undone edit in the same history as the toolbar. Pass the current document ID and revision. An empty Redo stack succeeds with changed=false; a stale target returns conflict."
    )]
    async fn redo(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(target): Parameters<HistoryTarget>,
    ) -> CallToolResult {
        self.request_history(HistoryAction::Redo, target, context)
            .await
    }

    #[tool(
        description = "Move the selected camera using the document ID, revision, and camera ID from get_editor_context."
    )]
    fn move_camera(&self, Parameters(request): Parameters<MoveRequest>) -> CallToolResult {
        let mut document = self.document.lock().expect("editor state");
        let result = document
            .as_mut()
            .ok_or_else(|| EditConflict.into())
            .and_then(|document| document.move_from_mcp(request));
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(json!(result))
            }
            Err(error) => CallToolResult::structured_error(json!({
                "code": if error.is::<EditConflict>() { "conflict" } else { "invalid_position" },
                "message": error.to_string()
            })),
        }
    }

    #[tool(
        description = "List existing SCN placements and CRP articles with IDs, transforms, and active document revision."
    )]
    fn list_objects(&self) -> CallToolResult {
        let document = self.document.lock().expect("editor state");
        let context = Document::context(document.as_ref());
        let objects: Vec<_> = document.iter().flat_map(Document::objects).collect();
        CallToolResult::structured(json!({
            "document_id": context.document_id,
            "track_id": context.track_id,
            "revision": context.revision,
            "objects": objects,
        }))
    }

    #[tool(
        description = "Read the active document and the selected SCN placement or CRP article in Objects mode. Returns the last committed transform."
    )]
    fn get_selected_object(&self) -> CallToolResult {
        let document = self.document.lock().expect("editor state");
        let context = Document::context(document.as_ref());
        CallToolResult::structured(json!({
            "document_id": context.document_id,
            "track_id": context.track_id,
            "revision": context.revision,
            "selected_object": document.as_ref().and_then(Document::selected_object),
        }))
    }

    #[tool(
        description = "List drawable library assets that can be placed in the active track's forward scene."
    )]
    fn list_track_assets(&self) -> CallToolResult {
        let document = self.document.lock().expect("editor state");
        let context = Document::context(document.as_ref());
        let assets: Vec<_> = document
            .iter()
            .flat_map(|document| document.assets())
            .collect();
        CallToolResult::structured(json!({
            "document_id": context.document_id,
            "track_id": context.track_id,
            "revision": context.revision,
            "can_create_objects": document
                .as_ref()
                .is_some_and(|document| document.can_create_objects()),
            "assets": assets,
        }))
    }

    #[tool(
        description = "List native stock knockable track props and existing authored placements. Read-only. Returned document_id and revision are needed by place_knockable_prop."
    )]
    fn list_knockable_props(&self) -> CallToolResult {
        let active = self.document.lock().expect("editor state");
        let context = Document::context(active.as_ref());
        let Some(document) = active.as_ref() else {
            return CallToolResult::structured(json!({
                "document_id": context.document_id, "revision": context.revision, "assets": [], "placements": []
            }));
        };
        let (assets, unavailable) = match document.knockable_preview() {
            Ok(_) => (
                json!([{"asset_tag": crate::knockable::CONE, "fourcc":"CONE",
                "name":crate::knockable::NAME, "behavior":"native_kSmackable"}]),
                None,
            ),
            Err(error) => (json!([]), Some(error.to_string())),
        };
        let placements: Vec<_> = document
            .objects()
            .filter(|object| object.native_knockable.is_some())
            .collect();
        CallToolResult::structured(json!({
            "document_id": context.document_id, "revision": context.revision,
            "assets": assets, "placements": placements, "unavailable": unavailable,
        }))
    }

    #[tool(
        description = "Place a verified native knockable prop as a dynamic track object. Read asset_tag, document_id and revision from list_knockable_props. XYZ game metres, XYZ Euler degrees. Standard edit_object tools can move/remove it. Stage or export to publish; no fixed road collision is written."
    )]
    fn place_knockable_prop(
        &self,
        Parameters(request): Parameters<CreateObjectRequest>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            document
                .place_knockable(
                    request.asset_tag,
                    request.position,
                    request.rotation_degrees,
                )
                .map(|result| json!(result))
        })();
        match result {
            Ok(value) => {
                self.ui.request_repaint();
                CallToolResult::structured(value)
            }
            Err(error) => texture_error(error, "invalid_knockable_placement"),
        }
    }

    #[tool(
        description = "Create a forward scene placement from a library asset tag using the document ID and revision from list_track_assets."
    )]
    fn create_object(
        &self,
        Parameters(request): Parameters<CreateObjectRequest>,
    ) -> CallToolResult {
        let mut document = self.document.lock().expect("editor state");
        let result = (|| {
            let document = document.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            document
                .create_object(
                    request.asset_tag,
                    request.position,
                    request.rotation_degrees,
                )
                .map(|result| json!(result))
        })();
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(result)
            }
            Err(error) => CallToolResult::structured_error(json!({
                "code": if error.is::<EditConflict>() { "conflict" } else { "invalid_object_creation" },
                "message": error.to_string(),
            })),
        }
    }

    #[tool(
        description = "Inspect a self-contained GLB and optional material texture bindings without changing the active track."
    )]
    fn inspect_object_import(
        &self,
        Parameters(request): Parameters<InspectObjectImportRequest>,
    ) -> CallToolResult {
        let result = (|| {
            let document_id = {
                let active = self.document.lock().expect("editor state");
                let document = active.as_ref().context("No track is open")?;
                Document::context(Some(document)).document_id.unwrap()
            };
            let prepared = prepare_glb(&request.glb_base64)?;
            let active = self.document.lock().expect("editor state");
            let document = active.as_ref().ok_or(EditConflict)?;
            document.check_document(&document_id)?;
            document.check_import(&prepared, &request.texture_bindings)?;
            Ok(inspection(document, &prepared, &request.texture_bindings))
        })();
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => texture_error(error, "invalid_import"),
        }
    }

    #[tool(
        description = "Import and place a self-contained GLB as one decorative library asset using the active document ID and expected revision."
    )]
    fn import_object(
        &self,
        Parameters(request): Parameters<ImportObjectRequest>,
    ) -> CallToolResult {
        let result = (|| {
            {
                let active = self.document.lock().expect("editor state");
                active
                    .as_ref()
                    .ok_or(EditConflict)?
                    .check_revision(&request.document_id, request.expected_revision)?;
            }
            let prepared = prepare_glb(&request.model.glb_base64)?;
            let mut active = self.document.lock().expect("editor state");
            let document = active.as_mut().ok_or(EditConflict)?;
            let (asset, placement_id) = document.import_object(
                &request.document_id,
                request.expected_revision,
                &prepared,
                &request.model.texture_bindings,
                request.position,
                request.rotation_degrees,
            )?;
            let asset_tag = asset.tag;
            self.ui.request_repaint();
            Ok(json!({
                "asset_tag": asset_tag,
                "placement_id": placement_id,
                "revision": document.revision(),
                "diagnostics": prepared.model.diagnostics,
            }))
        })();
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => texture_error(error, "invalid_import"),
        }
    }

    #[tool(
        description = "Inspect a self-contained local GLB with bounds, materials, and a split plan without editing the active track."
    )]
    async fn inspect_object_import_path(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<InspectObjectImportPathRequest>,
    ) -> CallToolResult {
        self.path_import(context, request, None).await
    }

    #[tool(
        description = "Import a self-contained local GLB as decorative assets with automatic splitting and one Undo step."
    )]
    async fn import_object_path(
        &self,
        context: RequestContext<rmcp::RoleServer>,
        Parameters(request): Parameters<ImportObjectPathRequest>,
    ) -> CallToolResult {
        self.path_import(
            context,
            request.model,
            Some(crate::objects::Transform {
                position: request.position,
                rotation_degrees: request.rotation_degrees,
            }),
        )
        .await
    }

    #[tool(
        description = "List replaceable track FSH textures on an object using its ID and document ID from list_objects."
    )]
    fn list_object_textures(
        &self,
        Parameters(request): Parameters<ObjectTexturesRequest>,
    ) -> CallToolResult {
        let active = self.document.lock().expect("editor state");
        let result = (|| {
            let document = active.as_ref().ok_or(EditConflict)?;
            document.check_document(&request.document_id)?;
            Ok(json!({
                "document_id": request.document_id,
                "revision": document.revision(),
                "object_id": request.object_id,
                "textures": document.object_textures(request.object_id)?,
            }))
        })();
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => texture_error(error, "invalid_object"),
        }
    }

    #[tool(
        description = "Replace a shared track FSH texture on every surface that uses it. Use the exact name and current revision from list_object_textures. The PNG must be at least the original size and have the same aspect ratio."
    )]
    fn replace_track_texture(
        &self,
        Parameters(request): Parameters<ReplaceTextureRequest>,
    ) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let result = (|| {
            let document = active.as_mut().ok_or(EditConflict)?;
            document.check_revision(&request.document_id, request.expected_revision)?;
            ensure!(
                request.png_base64.len() <= MAX_PNG_BYTES.div_ceil(3) * 4,
                "PNG exceeds 1 MiB"
            );
            let bytes = STANDARD
                .decode(&request.png_base64)
                .context("Invalid Base64 PNG")?;
            let edit = document.replace_texture(&request.texture_name, &bytes)?;
            if edit.changed {
                self.ui.request_repaint();
            }
            Ok(json!(edit))
        })();
        match result {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => texture_error(error, "invalid_texture_edit"),
        }
    }

    #[tool(
        description = "Set the game-space XYZ position of an existing object using its ID and the revision from list_objects."
    )]
    fn move_object(&self, Parameters(request): Parameters<MoveObjectRequest>) -> CallToolResult {
        self.apply_object_edit(request.target, ObjectEdit::Move(request.position))
    }

    #[tool(
        description = "Set XYZ world-axis rotation offsets in degrees from the imported orientation. Rotations are applied in X, Y, Z order."
    )]
    fn rotate_object(
        &self,
        Parameters(request): Parameters<RotateObjectRequest>,
    ) -> CallToolResult {
        self.apply_object_edit(request.target, ObjectEdit::Rotate(request.rotation_degrees))
    }

    #[tool(
        description = "Delete an existing object by ID using the revision from list_objects. The editor can undo the deletion."
    )]
    fn delete_object(&self, Parameters(target): Parameters<ObjectTarget>) -> CallToolResult {
        self.apply_object_edit(target, ObjectEdit::Delete)
    }

    #[tool(
        description = "Set the absolute local XYZ scale multiplier of a forward scene placement. Every live member of a split model changes in one Undo step; values must be finite and positive."
    )]
    fn scale_object(&self, Parameters(request): Parameters<ScaleObjectRequest>) -> CallToolResult {
        let mut document = self.document.lock().expect("editor state");
        let result = (|| {
            let document = document.as_mut().ok_or(EditConflict)?;
            document.check_revision(
                &request.target.document_id,
                request.target.expected_revision,
            )?;
            document
                .scale_object(request.target.object_id, request.scale)
                .map(|result| json!(result))
        })();
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(result)
            }
            Err(error) => object_transform_error(error, "unsupported_target"),
        }
    }

    #[tool(
        description = "Duplicate a forward scene placement and every live member of its split model with fresh IDs and shared assets. The optional world-space XYZ offset defaults to zero."
    )]
    fn duplicate_object(
        &self,
        Parameters(request): Parameters<DuplicateObjectRequest>,
    ) -> CallToolResult {
        let mut document = self.document.lock().expect("editor state");
        let result = (|| {
            let document = document.as_mut().ok_or(EditConflict)?;
            document.check_revision(
                &request.target.document_id,
                request.target.expected_revision,
            )?;
            document
                .duplicate_object(request.target.object_id, request.offset)
                .map(|result| json!(result))
        })();
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(result)
            }
            Err(error) => object_transform_error(error, "unsupported_target"),
        }
    }

    #[tool(
        description = "Move a forward scene placement and every live member of its split model vertically onto the highest drivable collision patch at or below its pivot. Absolute Y coordinates must stay within ±256 m and the resulting contact must be a stable rigid f32 placement."
    )]
    fn snap_object_to_ground(
        &self,
        Parameters(target): Parameters<ObjectTarget>,
    ) -> CallToolResult {
        let mut document = self.document.lock().expect("editor state");
        let result = (|| {
            let document = document.as_mut().ok_or(EditConflict)?;
            document.check_revision(&target.document_id, target.expected_revision)?;
            document
                .snap_object_to_active_ground(target.object_id)
                .map(|result| json!(result))
        })();
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(result)
            }
            Err(error) => object_transform_error(error, "cannot_snap"),
        }
    }

    #[tool(
        description = "Apply 1–256 ordered camera, object, edge, and surface edits as one revision-checked undoable change. Each operation has a tool and arguments without the common document ID and revision."
    )]
    fn batch_edit(&self, Parameters(request): Parameters<BatchEditRequest>) -> CallToolResult {
        let mut active = self.document.lock().expect("editor state");
        let Some(document) = active.as_mut() else {
            return texture_error(EditConflict.into(), "invalid_batch");
        };
        if let Err(error) = document.check_revision(&request.document_id, request.expected_revision)
        {
            return texture_error(error, "invalid_batch");
        }
        let operations = match parse_batch_operations(request.operations) {
            Ok(operations) => operations,
            Err(error) => return error,
        };

        let mut working = document.working_state();
        let mut steps = Vec::with_capacity(operations.len());
        let mut required_cameras = Vec::new();
        for (index, operation) in operations.iter().enumerate() {
            let tool = operation.tool();
            let result: Result<Value> = match operation {
                BatchOperation::MoveCamera(arguments) => {
                    required_cameras.push((index, arguments.camera_id));
                    working
                        .move_camera(arguments.camera_id, arguments.position)
                        .map(|step| json!({ "changed": step.changed, "position": step.position }))
                }
                BatchOperation::MoveObject(arguments) => working
                    .edit_object(arguments.object_id, ObjectEdit::Move(arguments.position))
                    .map(|step| json!({ "changed": step.changed, "object": step.object })),
                BatchOperation::RotateObject(arguments) => working
                    .edit_object(
                        arguments.object_id,
                        ObjectEdit::Rotate(arguments.rotation_degrees),
                    )
                    .map(|step| json!({ "changed": step.changed, "object": step.object })),
                BatchOperation::DeleteObject(arguments) => working
                    .edit_object(arguments.object_id, ObjectEdit::Delete)
                    .map(|step| json!({ "changed": step.changed, "object": step.object })),
                BatchOperation::ReplaceCollisionEdges(arguments) => working
                    .replace_edges(&arguments.replacements)
                    .map(|affected_ids| {
                        json!({
                            "changed": !affected_ids.is_empty(),
                            "affected_ids": affected_ids,
                        })
                    }),
                BatchOperation::CreateCollisionEdges(arguments) => {
                    working.add_edges(&arguments.edges).map(|affected_ids| {
                        json!({
                            "changed": true,
                            "affected_ids": affected_ids,
                        })
                    })
                }
                BatchOperation::DeleteCollisionEdges(arguments) => {
                    working.delete_edges(&arguments.ids).map(|affected_ids| {
                        json!({
                            "changed": true,
                            "affected_ids": affected_ids,
                        })
                    })
                }
                BatchOperation::AssignSurfaces(arguments) => working
                    .assign_surfaces(&arguments.sections, &arguments.primitives)
                    .map(|(changed, surfaces)| json!({ "changed": changed, "surfaces": surfaces })),
            };
            let mut step = match result {
                Ok(step) => step,
                Err(error) => return batch_step_error(index, tool, error),
            };
            let fields = step
                .as_object_mut()
                .expect("batch step results are JSON objects");
            fields.insert("index".into(), json!(index));
            fields.insert("tool".into(), json!(tool));
            steps.push(step);
        }

        // Working-state step revisions are the starting revision because only
        // Document::commit bumps it. Derive the published revision from the
        // real document, and cancel a batch whose net effect is zero.
        let changed = working.differs_from(document);
        if !changed {
            return CallToolResult::structured(json!({
                "document_id": Document::context(Some(document)).document_id,
                "revision": document.revision(),
                "changed": false,
                "steps": steps,
            }));
        }

        // These rechecks are defense-in-depth, not live race handling: the
        // handler holds the document mutex from the revision check through
        // commit, so the target and selected cameras cannot change between
        // preparation and publication. Keep them if the lock scope narrows.
        if let Err(error) = document.check_revision(&request.document_id, request.expected_revision)
        {
            return texture_error(error, "invalid_batch");
        }
        for &(index, camera_id) in &required_cameras {
            if document.selected != Some(camera_id) {
                return batch_step_error(index, "move_camera", EditConflict.into());
            }
        }

        working.finish().commit(document);
        let result = json!({
            "document_id": Document::context(Some(document)).document_id,
            "revision": document.revision(),
            "changed": true,
            "steps": steps,
        });
        self.ui.request_repaint();
        CallToolResult::structured(result)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for EditorTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("nfspu-track-editor", env!("CARGO_PKG_VERSION")),
        )
    }
}

pub struct Endpoint {
    pub url: String,
    pub port: u16,
    runtime: Option<Runtime>,
    pending_ui: PendingUi,
    pending_history: PendingHistory,
    pending_viewport: PendingViewport,
    pending_asset_preview: PendingAssetPreview,
    #[cfg(test)]
    path_gate: Arc<Mutex<()>>,
}

impl Endpoint {
    pub fn start(document: SharedDocument, ui: egui::Context, port: Option<u16>) -> Result<Self> {
        Self::start_configured(
            document,
            ui,
            port,
            crate::settings::Settings::load().track_staging,
        )
    }

    fn start_configured(
        document: SharedDocument,
        ui: egui::Context,
        port: Option<u16>,
        track_staging: Option<staged_tracks::Config>,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or(0))).with_context(
            || match port {
                Some(port) => format!("Cannot bind MCP to loopback port {port}"),
                None => "Cannot bind MCP to loopback".to_owned(),
            },
        )?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let host = address.to_string();
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let config = StreamableHttpServerConfig::default()
            .with_allowed_hosts([host.as_str()])
            .enforce_origin_validation()
            .with_json_response(true);
        let pending_ui: PendingUi = Default::default();
        let pending_history: PendingHistory = Default::default();
        let pending_viewport: PendingViewport = Default::default();
        let pending_asset_preview: PendingAssetPreview = Default::default();
        let geometry_cache: GeometrySnapshotCache = Default::default();
        let path_import: Arc<Mutex<()>> = Default::default();
        #[cfg(test)]
        let path_gate = path_import.clone();
        let requests = pending_ui.clone();
        let history = pending_history.clone();
        let viewport = pending_viewport.clone();
        let asset_preview = pending_asset_preview.clone();
        let service = StreamableHttpService::new(
            move || {
                Ok(EditorTools {
                    track_staging: track_staging.clone(),
                    document: document.clone(),
                    pending_ui: requests.clone(),
                    pending_history: history.clone(),
                    pending_viewport: viewport.clone(),
                    pending_asset_preview: asset_preview.clone(),
                    geometry_cache: geometry_cache.clone(),
                    path_import: path_import.clone(),
                    ui: ui.clone(),
                    tool_router: EditorTools::tool_router(),
                })
            },
            Arc::new(LocalSessionManager::default()),
            config,
        );
        let router = Router::new()
            .nest_service("/mcp", service)
            .layer(middleware::from_fn(limit_mcp_body));
        let listener = {
            let _runtime = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        runtime.spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                eprintln!("MCP endpoint stopped: {error}");
            }
        });
        Ok(Self {
            url: format!("http://{host}/mcp"),
            port: address.port(),
            runtime: Some(runtime),
            #[cfg(test)]
            path_gate,
            pending_ui,
            pending_history,
            pending_viewport,
            pending_asset_preview,
        })
    }

    pub(crate) fn take_ui_request(&self) -> Option<UiCommand> {
        self.pending_ui.lock().expect("editor state").take()
    }

    pub(crate) fn take_history_request(&self) -> Option<HistoryCommand> {
        self.pending_history.lock().expect("editor state").take()
    }

    #[cfg(test)]
    pub(crate) fn has_pending_history(&self) -> bool {
        self.pending_history.lock().expect("editor state").is_some()
    }

    pub(crate) fn has_unfinished_history(&self) -> bool {
        self.pending_history
            .lock()
            .expect("editor state")
            .as_ref()
            .is_some_and(|queued| !queued.is_cancelled())
    }

    #[cfg(test)]
    pub(crate) fn queue_ui_for_test(&self, command: UiCommand) {
        *self.pending_ui.lock().expect("editor state") = Some(command);
    }

    #[cfg(test)]
    pub(crate) fn queue_history_for_test(&self, command: HistoryCommand) {
        *self.pending_history.lock().expect("editor state") = Some(command);
    }

    pub(crate) fn take_viewport_request(&self) -> Option<ViewportRequest> {
        self.pending_viewport.lock().expect("editor state").take()
    }

    #[cfg(test)]
    pub(crate) fn queue_viewport_for_test(&self, request: ViewportRequest) {
        *self.pending_viewport.lock().expect("editor state") = Some(request);
    }

    #[cfg(test)]
    pub(crate) fn has_pending_viewport(&self) -> bool {
        self.pending_viewport
            .lock()
            .expect("editor state")
            .is_some()
    }

    pub(crate) fn take_asset_preview_request(&self) -> Option<AssetPreviewCommand> {
        self.pending_asset_preview
            .lock()
            .expect("editor state")
            .take()
    }

    #[cfg(test)]
    pub(crate) fn has_pending_asset_preview(&self) -> bool {
        self.pending_asset_preview
            .lock()
            .expect("editor state")
            .is_some()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    mod native_road_tests {
        include!("native_road_http_tests.rs");
    }
    use super::*;
    use std::{
        collections::HashSet,
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        time::Duration,
    };

    #[test]
    fn staged_tracks_restart_over_http() -> Result<()> {
        use sha2::{Digest, Sha256};
        use std::{fs, path::Path};

        fn hashes(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
            let mut files = BTreeMap::new();
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    files.extend(hashes(&path)?);
                } else {
                    files.insert(
                        path.canonicalize()?,
                        Sha256::digest(fs::read(path)?).to_vec(),
                    );
                }
            }
            Ok(files)
        }

        let game = tempfile::tempdir()?;
        let inbox = tempfile::tempdir()?;
        let root = tempfile::tempdir()?;
        let config = staged_tracks::Config {
            root: root.path().canonicalize()?,
            inbox: inbox.path().to_owned(),
        };
        let doc = staged_tracks::tests::export_document(game.path());
        let archive = doc
            .export_enhanced_package(
                inbox.path(),
                &crate::enhanced_export::Metadata::for_id("coastal"),
            )?
            .archive;
        let original = hashes(game.path())?;
        let incoming = hashes(inbox.path())?;
        let sha256: String = incoming[&archive]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let shared = Arc::new(Mutex::new(Some(doc)));
        let start = || {
            Endpoint::start_configured(
                shared.clone(),
                Default::default(),
                None,
                Some(config.clone()),
            )
        };
        let (receipt, before) = {
            let endpoint = start()?;
            let call = connect(&endpoint);
            let tool = |id, name, arguments| {
                call(
                    id,
                    "tools/call",
                    json!({"name":name, "arguments":arguments}),
                )["result"]["structuredContent"]
                    .clone()
            };
            let before = tool(2, "get_editor_context", json!({}));
            let mut args = json!({"filename":archive.file_name().unwrap().to_str(),"sha256":"0".repeat(64),"profile":"hd"});
            assert_eq!(
                tool(3, "install_track", args.clone())["code"],
                "digest_mismatch"
            );
            args["sha256"] = json!(sha256);
            let installed = tool(4, "install_track", args);
            assert_eq!(installed["code"], "installed", "{installed}");
            assert_eq!(installed["package_path"], "CustomTracks/coastal/");
            assert_eq!(installed["profile"], "hd");
            assert_eq!(installed["compatibility"]["schema"], 1);
            assert!(installed["prerequisites"].is_array() && installed["warnings"].is_array());
            assert_eq!(before, tool(5, "get_editor_context", json!({})));
            (installed["receipt"].clone(), before)
        };
        let endpoint = start()?;
        let packages = crate::track_loader::InstalledPackage::discover(&config.root);
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].manifest.id, "coastal");
        for (path, data) in crate::enhanced_export::tests::unzip(&fs::read(&archive)?) {
            assert_eq!(fs::read(config.root.join(path))?, data);
        }
        let call = connect(&endpoint);
        let result = call(
            2,
            "tools/call",
            json!({"name":"uninstall_track","arguments":{"track_id":"coastal","receipt":receipt}}),
        );
        assert_eq!(
            result["result"]["structuredContent"]["code"], "uninstalled",
            "{result}"
        );
        assert!(crate::track_loader::InstalledPackage::discover(&config.root).is_empty());
        let after = call(
            3,
            "tools/call",
            json!({"name":"get_editor_context","arguments":{}}),
        );
        assert_eq!(before, after["result"]["structuredContent"]);
        assert_eq!(original, hashes(game.path())?);
        assert_eq!(incoming, hashes(inbox.path())?);
        Ok(())
    }

    #[test]
    fn enhanced_export_track_type_through_mcp() {
        use std::{fs, path::Path};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let document = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let context = call(
            2,
            "tools/call",
            json!({"name": "get_editor_context", "arguments": {}}),
        );
        let context = &context["result"]["structuredContent"];
        let arguments = json!({
            "document_id": context["document_id"],
            "expected_revision": context["revision"],
            "staging_directory": staging.path(),
            "name": "Test Track",
        });
        let export = |id, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": "export_enhanced_package", "arguments": arguments}),
            )
        };

        let mut invalid = arguments.clone();
        invalid["track_type"] = json!("drag");
        let rejected = export(3, invalid);
        assert!(
            rejected["error"].is_object() || rejected["result"]["isError"] == true,
            "{rejected:#}"
        );
        assert!(rejected.to_string().contains("drag"), "{rejected:#}");
        assert_eq!(fs::read_dir(staging.path()).unwrap().count(), 0);

        for (index, track_type) in [Some("circuit"), Some("sprint"), None]
            .into_iter()
            .enumerate()
        {
            let mut request = arguments.clone();
            if let Some(track_type) = track_type {
                request["track_type"] = json!(track_type);
            }
            let response = export(4 + index as u32, request);
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["code"], "exported", "{response:#}");
            let archive = Path::new(result["archive"].as_str().unwrap());
            let entries = crate::enhanced_export::tests::unzip(&fs::read(archive).unwrap());
            let prefix = result["package_path"].as_str().unwrap();
            let contents = |name| {
                &entries
                    .iter()
                    .find(|(path, _)| path == &format!("{prefix}{name}"))
                    .unwrap()
                    .1
            };
            let manifest: serde_json::Value =
                serde_json::from_slice(contents("manifest.json")).unwrap();
            assert_eq!(manifest, result["manifest"]);
            assert_eq!(manifest["schema"], 1);
            assert_eq!(
                manifest.get("track_type").and_then(|value| value.as_str()),
                track_type
            );
            assert_eq!(manifest.get("track_type").is_some(), track_type.is_some());
            let readme = std::str::from_utf8(contents("README.txt")).unwrap();
            assert_eq!(
                readme.contains("load-custom-track-type"),
                track_type.is_some()
            );
        }
    }

    #[test]
    fn enhanced_export_acceleration_through_mcp() {
        use std::{fs, path::Path};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let document = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let context = call(
            2,
            "tools/call",
            json!({"name": "get_editor_context", "arguments": {}}),
        );
        let context = &context["result"]["structuredContent"];
        let arguments = json!({
            "document_id": context["document_id"],
            "expected_revision": context["revision"],
            "staging_directory": staging.path(),
            "name": "Test Track",
        });
        let export = |id, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": "export_enhanced_package", "arguments": arguments}),
            )
        };

        let mut invalid = arguments.clone();
        invalid["accelerate_rendering"] = json!("not-a-boolean");
        let rejected = export(3, invalid);
        assert!(
            rejected["error"].is_object() || rejected["result"]["isError"] == true,
            "{rejected:#}"
        );
        assert!(
            rejected.to_string().contains("not-a-boolean"),
            "{rejected:#}"
        );
        assert_eq!(fs::read_dir(staging.path()).unwrap().count(), 0);

        for (index, preference) in [Some(true), Some(false), None].into_iter().enumerate() {
            let mut request = arguments.clone();
            if let Some(preference) = preference {
                request["accelerate_rendering"] = json!(preference);
            }
            let response = export(4 + index as u32, request);
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["code"], "exported", "{response:#}");
            let archive = Path::new(result["archive"].as_str().unwrap());
            let entries = crate::enhanced_export::tests::unzip(&fs::read(archive).unwrap());
            let prefix = result["package_path"].as_str().unwrap();
            let contents = |name| {
                &entries
                    .iter()
                    .find(|(path, _)| path == &format!("{prefix}{name}"))
                    .unwrap()
                    .1
            };
            let manifest: serde_json::Value =
                serde_json::from_slice(contents("manifest.json")).unwrap();
            assert_eq!(manifest, result["manifest"]);
            assert_eq!(
                manifest
                    .get("accelerate_rendering")
                    .and_then(|value| value.as_bool()),
                preference
            );
            assert_eq!(
                manifest.get("accelerate_rendering").is_some(),
                preference.is_some()
            );
            let readme = std::str::from_utf8(contents("README.txt")).unwrap();
            assert_eq!(
                readme.contains("accelerate_rendering"),
                preference.is_some()
            );
        }
    }

    #[test]
    #[ignore = "requires installed stock game; set TRACK_EDITOR_TEST_GAME_ROOT"]
    fn native_cone_mcp_place_move_undo_stage_reopen() {
        let path = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_GAME_ROOT").unwrap());
        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let (_, document) = crate::sky::tests::circuit(source.path(), None);
        document.use_stock_prefab_for_test(&path);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let tool = |id, name, args| {
            let response = call(id, "tools/call", json!({"name":name,"arguments":args}));
            let result = &response["result"]["structuredContent"];
            assert!(result.is_object(), "{response:#}");
            result.clone()
        };
        let list = tool(2, "list_knockable_props", json!({}));
        let doc = &list["document_id"];
        assert_eq!(list["assets"][0]["fourcc"], "CONE");
        let target = |revision| json!({"document_id":doc,"expected_revision":revision});
        let mut place = target(0);
        place["asset_tag"] = list["assets"][0]["asset_tag"].clone();
        place["position"] = json!([10.0, 1.0, 20.0]);
        place["rotation_degrees"] = json!([0.0, 15.0, 0.0]);
        let placed = tool(3, "place_knockable_prop", place.clone());
        assert_eq!(placed["revision"], 1, "{placed:#}");
        assert_eq!(tool(4, "place_knockable_prop", place)["code"], "conflict");
        let mut moved = target(1);
        moved["object_id"] = placed["object"]["id"].clone();
        moved["position"] = json!([11.0, 2.0, 21.0]);
        assert_eq!(tool(5, "move_object", moved)["revision"], 2);
        let mut delete = target(2);
        delete["object_id"] = placed["object"]["id"].clone();
        assert_eq!(tool(6, "delete_object", delete)["revision"], 3);
        assert_eq!(
            tool(7, "list_knockable_props", json!({}))["placements"],
            json!([])
        );
        shared.lock().unwrap().as_mut().unwrap().undo();
        let mut request = target(4);
        request["staging_directory"] = json!(staging.path());
        let staged = tool(8, "stage_track", request);
        let path = std::path::Path::new(
            staged["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{staged:#}")),
        );
        let mut reopened = crate::document::tests::reopen_circuit(path, "test_oval");
        let prop = reopened
            .objects()
            .find(|object| object.native_knockable == Some(crate::knockable::CONE))
            .unwrap();
        assert_eq!(prop.transform.position, [11.0, 2.0, 21.0]);
        let id = prop.id;
        reopened.edit_object(id, ObjectEdit::Delete).unwrap();
        let bytes = reopened.geometry_read_snapshot().unwrap().0;
        let crp = nfs_formats::crp::Crp::parse(&bytes).unwrap();
        let part = crp.articles(&bytes).unwrap().pop().unwrap();
        let base = part.level(nfs_formats::crp::tags::BASE).unwrap();
        assert_eq!(&crp.entry_data(&bytes, base).unwrap()[68..72], &[0; 4]);
        assert!(
            !part
                .parts
                .iter()
                .any(|entry| entry.is_part(nfs_formats::crp::tags::TR))
        );
    }

    #[test]
    fn opening_camera_jsonrpc_create_patch_export_reset() {
        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let (_, document) = crate::sky::tests::circuit(source.path(), None);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let catalogue = call(2, "tools/list", json!({}));
        let entries = catalogue["result"]["tools"].as_array().unwrap();
        for name in ["inspect_intro_camera", "set_intro_camera"] {
            let item = entries.iter().find(|item| item["name"] == name).unwrap();
            assert!(item["inputSchema"]["properties"]["document_id"].is_object());
        }
        let tool = |id, name, args| {
            let response = call(id, "tools/call", json!({"name":name,"arguments":args}));
            let result = &response["result"]["structuredContent"];
            assert!(result.is_object(), "{response:#}");
            result.clone()
        };
        let doc = tool(3, "get_editor_context", json!({}))["document_id"].clone();
        let set = |id, rev, edit| {
            tool(
                id,
                "set_intro_camera",
                json!({
                    "document_id":doc, "expected_revision":rev, "slot":0, "edit":edit
                }),
            )
        };
        let inspect = |id, rev| {
            tool(
                id,
                "inspect_intro_camera",
                json!({
                    "document_id":doc, "expected_revision":rev, "slot":0
                }),
            )
        };
        assert_eq!(
            tool(4, "inspect_intro_camera", json!({"document_id":doc}))["clips"],
            json!([])
        );
        assert_eq!(set(5, 0, json!({"kind":"preset"}))["revision"], 1);
        assert_eq!(set(6, 0, json!({"kind":"reset"}))["code"], "conflict");
        let view = inspect(7, 1);
        assert_eq!(view["clips"][0]["key_count"], 121);
        assert_eq!(view["clips"][0]["duration_seconds"], 4.25);
        assert_eq!(view["keys"][0]["position"], json!([7.0, 3.0, 8.0]));
        let alter = |index| {
            json!({"kind":"patch_keys","keys":[{"index":index,
            "pose":{"position":[9.0,3.0,8.0],"rotation":view["keys"][0]["rotation"]}}]})
        };
        assert_eq!(set(8, 1, alter(121))["code"], "invalid_intro_camera");
        assert_eq!(set(9, 1, alter(0))["revision"], 2);
        let staged = tool(
            10,
            "stage_track",
            json!({
                "document_id":doc,"expected_revision":2,"staging_directory":staging.path()
            }),
        );
        let path = std::path::Path::new(
            staged["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{staged:#}")),
        );
        let reopened = crate::document::tests::reopen_circuit(path, "test_oval");
        assert_eq!(
            reopened.intro_cameras().unwrap()[0].frames[0].position,
            [9.0, 3.0, 8.0]
        );
        assert_eq!(set(11, 2, json!({"kind":"reset"}))["clips"], json!([]));
        shared.lock().unwrap().as_mut().unwrap().undo();
        assert_eq!(
            inspect(12, 4)["keys"][0]["position"],
            json!([9.0, 3.0, 8.0])
        );
        let two_poses = |duration| {
            json!({"kind":"two_poses", "name":"new shot", "duration_seconds":duration,
            "start":{"position":[1.0,2.0,3.0],"rotation":[0.0,0.0,0.0,1.0]},
            "end":{"position":[3.0,2.0,1.0],"rotation":[0.0,0.0,0.0,1.0]}})
        };
        assert_eq!(set(13, 4, two_poses(10.0))["code"], "invalid_intro_camera");
        assert_eq!(
            set(14, 4, two_poses(2.0))["clips"][0]["duration_seconds"],
            2.0
        );
    }

    #[test]
    fn create_sky_from_colours_or_atlas_is_undoable_and_reopens_from_the_exported_zip() {
        use std::{fs, path::Path};
        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let install = tempfile::tempdir().unwrap();
        let (generated, document) = crate::sky::tests::circuit(source.path(), None);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let tool = |id, name, args| {
            let response = call(id, "tools/call", json!({"name":name,"arguments":args}));
            assert!(response["result"].is_object(), "{response:#}");
            response["result"]["structuredContent"].clone()
        };
        let doc = tool(2, "get_editor_context", json!({}))["document_id"].clone();
        let target = |revision| json!({"document_id":doc,"expected_revision":revision});
        let mut bad = target(0);
        bad["zenith"] = json!([0, 256, 7]);
        let error = call(
            3,
            "tools/call",
            json!({"name":"create_sky","arguments":bad}),
        );
        assert!(error["error"].is_object() || error["result"]["isError"] == true);
        let default = tool(4, "create_sky", target(0));
        assert_eq!(default["state"], "override", "{default:#}");
        assert_eq!(default["resources"]["tiles"], json!([4, 2]));
        assert_eq!(
            default["resources"]["maps"],
            json!(["horz", "hzcl", "st1a"])
        );
        assert_eq!(
            default["resources"]["layers_by_detail"],
            json!({"low":0,"medium":1,"high":1,"amazing":0})
        );
        assert_eq!(tool(5, "create_sky", target(0))["code"], "conflict");
        assert_eq!(tool(6, "create_sky", target(1))["changed"], false);
        let path = staging.path().join("atlas.png");
        let mut custom = target(1);
        custom["horizon_png_path"] = json!(path);
        custom["zenith"] = json!([15, 23, 123]);
        custom["horizon"] = json!([132, 120, 115]);
        fs::write(&path, b"not png").unwrap();
        assert_eq!(tool(7, "create_sky", custom.clone())["code"], "invalid_sky");
        assert_eq!(
            tool(8, "inspect_sky", target(1))["resources"],
            default["resources"]
        );
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, 256, 256);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer
                .write_image_data(&[1, 2, 3, 200].repeat(256 * 256))
                .unwrap();
        }
        fs::write(&path, &png).unwrap();
        let result = tool(9, "create_sky", custom);
        assert_eq!(result["revision"], 2, "{result:#}");
        assert_ne!(
            result["resources"]["textures"],
            default["resources"]["textures"]
        );
        let mut args = target(2);
        args["name"] = json!("Custom Sky");
        args["staging_directory"] = json!(staging.path());
        let exported = tool(10, "export_enhanced_package", args);
        assert_eq!(exported["code"], "exported", "{exported:#}");
        let zip = fs::read(exported["archive"].as_str().unwrap()).unwrap();
        for (name, bytes) in crate::enhanced_export::tests::unzip(&zip) {
            assert!(
                Path::new(&name)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            );
            let file = install.path().join(&name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        let reopened = crate::document::tests::reopen_circuit(install.path(), "test_oval");
        assert_eq!(exported["validation"]["publishable"], true);
        let env = crate::import::package_track_path("test_oval", ".env");
        let env_dest = install.path().join("CustomTracks/test_oval").join(
            exported["manifest"]["resources"]["environment"]
                .as_str()
                .unwrap(),
        );
        assert_eq!(
            fs::read(generated.join(env)).unwrap(),
            fs::read(env_dest).unwrap()
        );
        let inspected = reopened.sky_snapshot().info();
        assert_eq!(inspected["state"], "inherited", "{inspected:#}");
        assert_eq!(inspected["resources"], result["resources"]);
        let pump = run_history_requests(endpoint.clone(), shared, 2);
        assert_eq!(tool(11, "undo", target(2))["revision"], 3);
        assert_eq!(
            tool(12, "inspect_sky", target(3))["resources"],
            default["resources"]
        );
        assert_eq!(tool(13, "redo", target(3))["revision"], 4);
        pump.join().unwrap();
        assert_eq!(
            tool(14, "inspect_sky", target(4))["resources"],
            result["resources"]
        );
        assert_eq!(fs::read(path).unwrap(), png);
    }

    #[test]
    fn sky_edits_round_trip_over_http_without_touching_sources() {
        use crate::sky::tests::{fixture, write};
        use std::{fs, path::Path};
        let source = tempfile::tempdir().unwrap();
        let donor = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let (input_root, document) = crate::sky::tests::circuit(source.path(), None);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let tool = |id, name, args| {
            let response = call(id, "tools/call", json!({"name":name,"arguments":args}));
            assert!(response["result"].is_object(), "{response:#}");
            response["result"]["structuredContent"].clone()
        };
        let doc = tool(2, "get_editor_context", json!({}))["document_id"].clone();
        let target = |revision| json!({"document_id":doc,"expected_revision":revision});
        let set = |id, rev, input| {
            let mut args = target(rev);
            args["source"] = input;
            tool(id, "set_sky", args)
        };
        let inspect = |id, rev| tool(id, "inspect_sky", target(rev));
        let export = |id, rev| {
            let mut args = target(rev);
            args["staging_directory"] = json!(staging.path());
            args["name"] = json!("Sky Check");
            let result = tool(id, "export_enhanced_package", args);
            assert_eq!(result["code"], "exported", "{result:#}");
            let zip = fs::read(result["archive"].as_str().unwrap()).unwrap();
            (result, crate::enhanced_export::tests::unzip(&zip))
        };
        assert_eq!(inspect(3, 0)["state"], "absent");
        let bytes = fixture();
        let [textures, geometry, config] = write(donor.path(), "example", &bytes);
        let input = json!({"kind":"files","textures":textures,"geometry":geometry,"config":config});
        assert_eq!(set(4, 1, input.clone())["code"], "conflict");
        assert_eq!(
            tool(5, "inspect_sky", json!({"document_id":"wrong"}))["code"],
            "conflict"
        );
        fs::write(&config, b"BEGIN").unwrap();
        assert_eq!(set(6, 0, input.clone())["code"], "invalid_sky");
        assert_eq!(tool(7, "get_editor_context", json!({}))["can_undo"], false);
        fs::write(&config, &bytes[2]).unwrap();
        let changed = set(8, 0, input.clone());
        assert_eq!(changed["state"], "override", "{changed:#}");
        assert_eq!(changed["revision"], 1);
        assert_eq!(changed["changed"], true);
        assert_eq!(changed["resources"]["geometry_version"], 9);
        assert_eq!(changed["resources"]["layers_by_detail"]["high"], 1);
        assert_eq!(set(9, 1, input)["changed"], false);
        assert!(!changed.to_string().contains("example"));
        // Later edits of an external donor must never change our export.
        fs::write(&config, b"changed after import").unwrap();
        let (zip, entries) = export(10, 1);
        let mut args = target(1);
        args["staging_directory"] = json!(staging.path());
        let staged = tool(11, "stage_track", args);
        assert!(staged.get("code").is_none(), "{staged:#}");
        let root = Path::new(
            staged["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{staged:#}")),
        );
        assert_eq!(staged["validation"]["publishable"], true);
        assert_eq!(staged["validation"]["error_count"], 0);
        let reopened = crate::document::tests::reopen_circuit(root, "test_oval");
        let view = reopened.sky_snapshot().info();
        assert_eq!(view["state"], "inherited", "{view:#}");
        assert_eq!(view["resources"], changed["resources"]);
        let env = crate::import::package_track_path("test_oval", ".env");
        let env_bytes = fs::read(input_root.join(&env)).unwrap();
        assert!(!env_bytes.is_empty());
        assert_eq!(fs::read(root.join(&env)).unwrap(), env_bytes);
        let env_path = format!(
            "{}{}",
            zip["package_path"].as_str().unwrap(),
            zip["manifest"]["resources"]["environment"]
                .as_str()
                .unwrap()
        );
        assert_eq!(
            entries
                .iter()
                .find(|(path, _)| path == &env_path)
                .unwrap()
                .1,
            env_bytes
        );

        for ((key, ext), expected) in [
            ("sky_textures", "fsh"),
            ("sky_geometry", "bin"),
            ("sky_config", "txt"),
        ]
        .into_iter()
        .zip(&bytes)
        {
            let name = zip["manifest"]["resources"][key].as_str().unwrap();
            let path = format!("{}{name}", zip["package_path"].as_str().unwrap());
            assert_eq!(
                &entries.iter().find(|(p, _)| p == &path).unwrap().1,
                expected
            );
            let native = crate::circuit::sky_path("test_oval", ext);
            assert_eq!(&fs::read(root.join(&native)).unwrap(), expected);
            assert!(!input_root.join(native).exists());
        }
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 2);
        assert_eq!(tool(12, "undo", target(1))["revision"], 2);
        assert_eq!(inspect(13, 2)["state"], "absent");
        assert_eq!(tool(14, "redo", target(2))["revision"], 3);
        pump.join().unwrap();
        assert_eq!(inspect(15, 3)["resources"], changed["resources"]);
        let cleared = set(16, 3, json!({"kind":"clear"}));
        assert_eq!(cleared["state"], "cleared");
        let (zip, entries) = export(17, 4);
        assert!(
            !zip["manifest"]["resources"]
                .as_object()
                .unwrap()
                .keys()
                .any(|k| k.starts_with("sky_"))
        );
        assert!(!entries.iter().any(|(name, _)| name.contains("_sky.")));
        assert_eq!(set(18, 4, json!({"kind":"reset"}))["state"], "absent");
        assert!(
            !shared
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .has_unsaved_changes()
        );

        // Stage track emitted a complete, discoverable native circuit. It can
        // supply a donor by catalogue ID without interpolating any user path.
        let track = json!({"kind":"track","track_id":"test_oval","installation":root});
        let copied = set(19, 5, track);
        assert_eq!(copied["resources"], changed["resources"], "{copied:#}");
        assert_eq!(
            set(
                20,
                6,
                json!({"kind":"track","track_id":"../test_oval","installation":root})
            )["code"],
            "invalid_sky"
        );
        assert_eq!(inspect(21, 6)["resources"], changed["resources"]);
        assert_eq!(fs::read(config).unwrap(), b"changed after import");
        let mut guard = shared.lock().unwrap();
        let doc = guard.as_mut().unwrap();
        assert!(doc.has_unsaved_changes());
        assert!(!doc.save_changes().failed.is_empty());
    }

    #[test]
    fn texture_addressing_is_explicit_and_geometry_bound_over_mcp() {
        use sha2::{Digest, Sha256};
        use std::fs;

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let document = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let context = call(
            2,
            "tools/call",
            json!({"name":"get_editor_context","arguments":{}}),
        );
        let context = &context["result"]["structuredContent"];
        let export = |id, option: Option<serde_json::Value>| {
            let mut args = json!({
                "document_id":context["document_id"], "expected_revision":context["revision"],
                "staging_directory":staging.path(), "name":"Test Track",
            });
            if let Some(value) = option {
                args["preserve_texture_addressing"] = value;
            }
            call(
                id,
                "tools/call",
                json!({"name":"export_enhanced_package","arguments":args}),
            )
        };
        let invalid = export(3, Some(json!("true")));
        assert!(invalid["error"].is_object() || invalid["result"]["isError"] == true);
        assert_eq!(fs::read_dir(staging.path()).unwrap().count(), 0);
        let mut legacy = None;
        for (i, flag) in [None, Some(false), Some(true)].into_iter().enumerate() {
            let response = export(4 + i as u32, flag.map(|value| json!(value)));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["code"], "exported", "{response:#}");
            let zip = fs::read(result["archive"].as_str().unwrap()).unwrap();
            if flag == Some(false) {
                assert_eq!(legacy.as_ref(), Some(&zip));
            }
            let entries = crate::enhanced_export::tests::unzip(&zip);
            let prefix = result["package_path"].as_str().unwrap();
            let geometry = result["manifest"]["resources"]["geometry"]
                .as_str()
                .unwrap();
            let crp = format!("{prefix}{geometry}");
            let marker = entries
                .iter()
                .find(|(path, _)| path == &format!("{crp}.samplers"));
            assert_eq!(marker.is_some(), flag == Some(true));
            assert!(
                result["manifest"]
                    .get("preserve_texture_addressing")
                    .is_none()
            );
            assert!(result["manifest"]["resources"].get("samplers").is_none());
            if let Some((_, bytes)) = marker {
                let data = &entries.iter().find(|(path, _)| *path == crp).unwrap().1;
                let digest = Sha256::digest(data);
                assert_eq!(bytes.len(), 85);
                assert_eq!(&bytes[..20], b"NFS5-CRP-SAMPLERS-1 ");
                for (pair, byte) in bytes[20..84].as_chunks::<2>().0.iter().zip(digest) {
                    assert_eq!(pair, format!("{byte:02x}").as_bytes());
                }
                assert_eq!(bytes[84], b'\n');
            }
            if flag.is_none() {
                legacy = Some(zip);
            }
        }
    }

    #[test]
    fn large_texture_export_through_mcp() {
        use std::{fs, path::Path};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
        let large = crate::textures::test_support::large_archive();
        document.load_textures(crate::textures::test_support::catalog_from(large.clone()));
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(60));
        let context = call(
            2,
            "tools/call",
            json!({"name": "get_editor_context", "arguments": {}}),
        );
        let context = &context["result"]["structuredContent"];
        let response = call(
            3,
            "tools/call",
            json!({
                "name": "export_enhanced_package",
                "arguments": {
                    "document_id": context["document_id"],
                    "expected_revision": context["revision"],
                    "staging_directory": staging.path(),
                    "name": "Test Track",
                    "accelerate_rendering": false
                }
            }),
        );
        let result = &response["result"]["structuredContent"];
        assert_eq!(result["code"], "exported", "{response:#}");
        let archive = Path::new(result["archive"].as_str().unwrap());
        let entries = crate::enhanced_export::tests::unzip(&fs::read(archive).unwrap());
        let prefix = result["package_path"].as_str().unwrap();
        let contents = |name| {
            &entries
                .iter()
                .find(|(path, _)| path == &format!("{prefix}{name}"))
                .unwrap()
                .1
        };
        assert_eq!(contents("coastal.fsh"), &large);
        let readme = std::str::from_utf8(contents("README.txt")).unwrap();
        assert!(readme.contains("larger than 64 MiB"), "{readme}");
        assert!(readme.contains("author's responsibility"), "{readme}");
    }

    #[test]
    fn collision_edge_batch_is_atomic_over_mcp() {
        use crate::collision_edges::CollisionEdges;
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (id, x) in [0.0f32, 1.0, 2.0].into_iter().enumerate() {
            edg.extend((0x40000010u32 + ((id as u32) << 8)).to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(CollisionEdges::parse(edg.clone()).unwrap());
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let list = tool(2, "list_collision_edges", json!({}));
        assert_eq!(list["revision"], 0);
        assert_eq!(list["edges"].as_array().unwrap().len(), 3);
        let request = |replacements| json!({"document_id": list["document_id"], "expected_revision": 0, "replacements": replacements});
        let invalid = tool(
            3,
            "replace_collision_edges",
            request(json!([
                {"id": 0, "material": 32}, {"id": 2, "endpoints": [[0, 0, 0], [0, 1, 0]]}
            ])),
        );
        assert_eq!(invalid["code"], "invalid_edge");
        assert_eq!(invalid["edge_id"], 2);
        assert_eq!(tool(4, "list_collision_edges", json!({})), list);
        let request = request(json!([{"id": 0, "material": 32}, {"id": 2, "material": 48}]));
        let result = tool(5, "replace_collision_edges", request.clone());
        assert_eq!(
            result,
            json!({"revision": 1, "changed": true, "affected_ids": [0, 2]})
        );
        assert_eq!(
            tool(6, "replace_collision_edges", request)["code"],
            "conflict"
        );
        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        let after = document.edges.as_ref().unwrap().serialize().unwrap();
        let mut expected = edg.clone();
        expected[4] = 32;
        expected[4 + 2 * 28] = 48;
        assert_eq!(after, expected);
        document.undo();
        assert_eq!(document.edges.as_ref().unwrap().serialize().unwrap(), edg);
        assert!(!document.can_undo());
        document.redo();
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            expected
        );
    }

    fn topology_document(root: &std::path::Path) -> Document {
        use crate::collision_edges::CollisionEdges;
        use std::fs;

        let mut document = geometry_document_named(root, "topology_probe");
        let track_dir = root.join("GameData/Track");
        fs::write(
            track_dir.join("topology_probe.crp"),
            crate::document::tests::minimal_crp(),
        )
        .unwrap();
        let texture = crate::textures::test_support::archive();
        fs::write(track_dir.join("topology_probe.fsh"), &texture).unwrap();
        fs::write(track_dir.join("topology_probe.env"), &texture).unwrap();
        fs::write(track_dir.join("topology_probe.map"), b"").unwrap();

        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (tag, x) in [(0x10u32, 0.0f32), (0x20, 1.0), (0x30, 2.0)] {
            edg.extend(tag.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, 0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        document
    }

    #[test]
    fn collision_topology_tools_are_discoverable() {
        let endpoint = Endpoint::start(Default::default(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tools = call(2, "tools/list", json!({}));
        for (name, collection) in [
            ("create_collision_edges", "edges"),
            ("delete_collision_edges", "ids"),
        ] {
            let tool = tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap_or_else(|| panic!("{name} is not discoverable"));
            let schema = &tool["inputSchema"];
            assert_eq!(schema["type"], "object", "{name}");
            for property in ["document_id", "expected_revision", collection] {
                assert!(
                    schema["properties"][property].is_object(),
                    "{name}.{property}"
                );
            }
            let required = schema["required"].as_array().unwrap();
            for field in ["document_id", "expected_revision", collection] {
                assert!(
                    required.iter().any(|value| value == field),
                    "{name}.{field}"
                );
            }
        }
    }

    #[test]
    fn collision_topology_create_and_delete_are_atomic_over_mcp() {
        let root = tempfile::tempdir().unwrap();
        let mut document = topology_document(root.path());
        document.selected_edge = Some(2);
        let original = document.edges.as_ref().unwrap().serialize().unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let list = tool(2, "list_collision_edges", json!({}));
        assert_eq!(list["revision"], 0);
        assert_eq!(list["edges"].as_array().unwrap().len(), 3);
        let document_id = list["document_id"].clone();
        let request = |revision: u64| json!({"document_id": document_id.clone(), "expected_revision": revision});

        let probe = tool(3, "probe_collision", json!({"position": [2.0, 0.0, 2.5]}));
        assert_eq!(probe["revision"], 0);
        assert_eq!(probe["probes"][0]["edge"]["edge_id"], 2);
        assert_eq!(probe["probes"][0]["edge"]["material"], 48);

        let mut create = request(0);
        create["edges"] = json!([
            {"endpoints": [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]], "material": 32},
            {"endpoints": [[11.0, 0.0, 0.0], [11.0, 0.0, 5.0]], "material": 48},
        ]);
        let created = tool(4, "create_collision_edges", create.clone());
        assert_eq!(
            created,
            json!({"revision": 1, "changed": true, "affected_ids": [3, 4], "count": 5})
        );
        {
            let active = shared.lock().unwrap();
            assert_eq!(active.as_ref().unwrap().history_lengths(), (1, 0));
        }
        let list_after_create = tool(5, "list_collision_edges", json!({}));
        assert_eq!(list_after_create["revision"], 1);
        assert_eq!(
            list_after_create["edges"][3]["endpoints"][0],
            json!([10.0, 0.0, 0.0])
        );
        assert_eq!(list_after_create["edges"][3]["material"], 32);
        assert_eq!(list_after_create["edges"][4]["material"], 48);

        let probe = tool(6, "probe_collision", json!({"position": [10.0, 0.0, 2.5]}));
        assert_eq!(probe["probes"][0]["edge"]["edge_id"], 3);
        assert_eq!(probe["probes"][0]["edge"]["material"], 32);

        let conflict = tool(7, "create_collision_edges", create);
        assert_eq!(conflict["code"], "conflict");

        let mut delete = request(1);
        delete["ids"] = json!([0, 4]);
        let deleted = tool(8, "delete_collision_edges", delete);
        assert_eq!(
            deleted,
            json!({"revision": 2, "changed": true, "affected_ids": [0, 4], "count": 3})
        );
        let after_delete = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.selected_edge, Some(1));
            assert_eq!(document.history_lengths(), (2, 0));
            document.edges.as_ref().unwrap().serialize().unwrap()
        };

        // Dense IDs belong to one revision: list again before the next edit.
        let list_after_delete = tool(9, "list_collision_edges", json!({}));
        assert_eq!(list_after_delete["revision"], 2);
        assert_eq!(list_after_delete["document_id"], document_id);
        let survivors = list_after_delete["edges"].as_array().unwrap();
        assert_eq!(survivors.len(), 3);
        for (id, (x, material)) in [(1.0, 32), (2.0, 48), (10.0, 32)].into_iter().enumerate() {
            assert_eq!(survivors[id]["id"], id);
            assert_eq!(
                survivors[id]["endpoints"],
                json!([[x, 0.0, 0.0], [x, 0.0, 5.0]])
            );
            assert_eq!(survivors[id]["material"], material);
        }

        // Probes resolve the same compacted IDs the fresh list exposes.
        let probe = tool(10, "probe_collision", json!({"position": [10.0, 0.0, 2.5]}));
        assert_eq!(probe["document_id"], list_after_delete["document_id"]);
        assert_eq!(probe["revision"], list_after_delete["revision"]);
        assert_eq!(probe["probes"][0]["edge"]["edge_id"], survivors[2]["id"]);
        assert_eq!(
            probe["probes"][0]["edge"]["material"],
            survivors[2]["material"]
        );
        let probe = tool(11, "probe_collision", json!({"position": [1.0, 0.0, 2.5]}));
        assert_eq!(probe["probes"][0]["edge"]["edge_id"], 0);
        assert_eq!(probe["probes"][0]["edge"]["material"], 32);

        let mut stale = request(2);
        stale["ids"] = json!([4]);
        let stale = tool(12, "delete_collision_edges", stale);
        assert_eq!(stale["code"], "invalid_edge");
        assert_eq!(stale["edge_id"], 4);
        let mut stale_revision = request(1);
        stale_revision["ids"] = json!([0]);
        assert_eq!(
            tool(13, "delete_collision_edges", stale_revision)["code"],
            "conflict"
        );
        assert_eq!(
            tool(14, "list_collision_edges", json!({})),
            list_after_delete
        );

        let wall_at_x2 = survivors
            .iter()
            .find(|edge| edge["endpoints"][0][0] == 2.0)
            .unwrap();
        let deleted = tool(
            15,
            "delete_collision_edges",
            json!({
                "document_id": list_after_delete["document_id"],
                "expected_revision": list_after_delete["revision"],
                "ids": [wall_at_x2["id"]],
            }),
        );
        assert_eq!(
            deleted,
            json!({"revision": 3, "changed": true, "affected_ids": [1], "count": 2})
        );

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.selected_edge, None);
        assert_eq!(document.history_lengths(), (3, 0));
        let final_bytes = document.edges.as_ref().unwrap().serialize().unwrap();
        document.undo();
        assert_eq!(document.revision(), 4);
        assert_eq!(document.selected_edge, Some(1));
        assert_eq!(document.history_lengths(), (2, 1));
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            after_delete
        );
        document.redo();
        assert_eq!(document.revision(), 5);
        assert_eq!(document.selected_edge, None);
        assert_eq!(document.history_lengths(), (3, 0));
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            final_bytes
        );

        document.undo();
        document.undo();
        document.undo();
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            original
        );
        assert_eq!(document.selected_edge, Some(2));
        assert!(!document.has_edge_changes());
    }

    #[test]
    fn collision_topology_rejects_invalid_inputs_without_side_effects_over_mcp() {
        let root = tempfile::tempdir().unwrap();
        let mut document = topology_document(root.path());
        document.selected_edge = Some(1);
        let original = document.edges.as_ref().unwrap().serialize().unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let list = tool(2, "list_collision_edges", json!({}));
        let document_id = list["document_id"].clone();
        let request = |revision: u64| json!({"document_id": document_id.clone(), "expected_revision": revision});

        let mut empty = request(0);
        empty["edges"] = json!([]);
        let error = tool(3, "create_collision_edges", empty);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 0);

        let mut empty = request(0);
        empty["ids"] = json!([]);
        let error = tool(14, "delete_collision_edges", empty);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 0);

        let mut mixed = request(0);
        mixed["edges"] = json!([
            {"endpoints": [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]], "material": 32},
            {"endpoints": [[11.0, 0.0, 0.0], [11.0, 0.0, 0.0]], "material": 48},
        ]);
        let error = tool(4, "create_collision_edges", mixed);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 4);
        assert!(error["message"].as_str().unwrap().contains("too close"));

        let mut extent = request(0);
        extent["edges"] =
            json!([{"endpoints": [[0.0, 0.0, 0.0], [101.0, 0.0, 0.0]], "material": 16}]);
        let error = tool(5, "create_collision_edges", extent);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 3);
        assert!(error["message"].as_str().unwrap().contains("extent"));

        let mut material = request(0);
        material["edges"] =
            json!([{"endpoints": [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]], "material": 112}]);
        let error = tool(6, "create_collision_edges", material);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 3);

        let mut stale = request(0);
        stale["ids"] = json!([0, 99]);
        let error = tool(7, "delete_collision_edges", stale);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 99);

        let mut duplicate = request(0);
        duplicate["ids"] = json!([0, 0]);
        let error = tool(8, "delete_collision_edges", duplicate);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 0);
        assert!(error["message"].as_str().unwrap().contains("Duplicate"));

        let mut last = request(0);
        last["ids"] = json!([0, 1, 2]);
        let error = tool(9, "delete_collision_edges", last);
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["edge_id"], 0);
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("last usable collision edge")
        );

        let mut stale_revision = request(9);
        stale_revision["edges"] =
            json!([{"endpoints": [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]], "material": 32}]);
        assert_eq!(
            tool(10, "create_collision_edges", stale_revision)["code"],
            "conflict"
        );

        assert_eq!(tool(11, "list_collision_edges", json!({})), list);
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.revision(), 0);
            assert_eq!(document.history_lengths(), (0, 0));
            assert_eq!(document.selected_edge, Some(1));
            assert_eq!(
                document.edges.as_ref().unwrap().serialize().unwrap(),
                original
            );
        }

        shared.lock().unwrap().as_mut().unwrap().edges = None;
        let mut missing = request(0);
        missing["edges"] =
            json!([{"endpoints": [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]], "material": 32}]);
        let error = tool(12, "create_collision_edges", missing);
        assert_eq!(error["code"], "invalid_gameplay_edit");
        assert!(error["message"].as_str().unwrap().contains("no EDG"));
        let mut missing = request(0);
        missing["ids"] = json!([0]);
        let error = tool(13, "delete_collision_edges", missing);
        assert_eq!(error["code"], "invalid_gameplay_edit");
        assert!(error["message"].as_str().unwrap().contains("no EDG"));
        let active = shared.lock().unwrap();
        assert_eq!(active.as_ref().unwrap().revision(), 0);
    }

    #[test]
    fn batch_collision_topology_commits_one_compound_edit_over_mcp() {
        let root = tempfile::tempdir().unwrap();
        let mut document = topology_document(root.path());
        document.selected_edge = Some(2);
        let original = document.edges.as_ref().unwrap().serialize().unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": [
                    {
                        "tool": "create_collision_edges",
                        "arguments": {"edges": [
                            {"endpoints": [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]], "material": 32}
                        ]}
                    },
                    {
                        "tool": "replace_collision_edges",
                        "arguments": {"replacements": [{"id": 0, "material": 64}]}
                    },
                    {
                        "tool": "delete_collision_edges",
                        "arguments": {"ids": [2]}
                    }
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["revision"], 1);
        assert_eq!(result["changed"], true);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0]["tool"], "create_collision_edges");
        assert_eq!(steps[0]["affected_ids"], json!([3]));
        assert_eq!(steps[1]["tool"], "replace_collision_edges");
        assert_eq!(steps[1]["affected_ids"], json!([0]));
        assert_eq!(steps[2]["tool"], "delete_collision_edges");
        assert_eq!(steps[2]["affected_ids"], json!([2]));

        let mut expected = 29087u32.to_le_bytes().to_vec();
        expected.extend(0x40u32.to_le_bytes());
        expected.extend(crate::crp_export::floats([0.0, 0.0, 0.0, 0.0, 0.0, 5.0]));
        expected.extend(0x20u32.to_le_bytes());
        expected.extend(crate::crp_export::floats([1.0, 0.0, 0.0, 1.0, 0.0, 5.0]));
        expected.extend(0x20u32.to_le_bytes());
        expected.extend(crate::crp_export::floats([10.0, 0.0, 0.0, 10.0, 0.0, 5.0]));

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(3));
        assert_eq!(document.selected_edge, None);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            expected
        );
        document.undo();
        assert_eq!(document.revision(), 2);
        assert_eq!(document.selected_edge, Some(2));
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            original
        );
        document.redo();
        assert_eq!(document.revision(), 3);
        assert_eq!(document.selected_edge, None);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            expected
        );
        drop(active);

        let list = tool(4, "list_collision_edges", json!({}));
        let failed = tool(
            5,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 3,
                "operations": [
                    {
                        "tool": "create_collision_edges",
                        "arguments": {"edges": [
                            {"endpoints": [[20.0, 0.0, 0.0], [20.0, 0.0, 5.0]], "material": 16}
                        ]}
                    },
                    {
                        "tool": "delete_collision_edges",
                        "arguments": {"ids": [99]}
                    }
                ]
            }),
        );
        assert_eq!(failed["isError"], true, "{failed:#}");
        let error = &failed["structuredContent"];
        assert_eq!(error["index"], 1);
        assert_eq!(error["tool"], "delete_collision_edges");
        assert_eq!(error["code"], "invalid_edge");
        assert_eq!(error["cause"]["edge_id"], 99);
        assert_eq!(tool(6, "list_collision_edges", json!({})), list);

        let operations: Vec<Value> = (0..2)
            .map(|_| {
                json!({
                    "tool": "delete_collision_edges",
                    "arguments": {"ids": (0..40_000).collect::<Vec<usize>>()},
                })
            })
            .collect();
        let over_budget = tool(
            7,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 3,
                "operations": operations,
            }),
        );
        let error = &over_budget["structuredContent"];
        assert_eq!(error["code"], "invalid_batch");
        assert_eq!(error["index"], 1);
        assert!(
            error["message"].as_str().unwrap().contains("65535"),
            "{over_budget:#}"
        );

        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.selected_edge, None);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            expected
        );
    }

    #[test]
    fn batch_publication_guard_keeps_a_selection_only_topology_change() {
        use crate::collision_edges::CollisionEdges;

        // Both operations cancel in the effective EDG bytes, but the delete
        // clears the selected edge. The batch envelope must publish that
        // selection-only effect as one compound history entry.
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (tag, x) in [(0x10u32, 0.0f32), (0x20, 1.0), (0x30, 2.0)] {
            edg.extend(tag.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        let original = edg.clone();
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        document.selected_edge = Some(2);
        let survivor = document.edges.as_ref().unwrap().get(2).unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(1, "get_editor_context", json!({}))["structuredContent"].clone();
        let response = tool(
            2,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": [
                    {
                        "tool": "delete_collision_edges",
                        "arguments": {"ids": [2]}
                    },
                    {
                        "tool": "create_collision_edges",
                        "arguments": {"edges": [
                            {
                                "endpoints": [survivor.p1, survivor.p2],
                                "material": survivor.tag as u8
                            }
                        ]}
                    }
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["revision"], 1);
        assert_eq!(result["changed"], true);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps[0]["tool"], "delete_collision_edges");
        assert_eq!(steps[0]["changed"], true);
        assert_eq!(steps[1]["tool"], "create_collision_edges");
        assert_eq!(steps[1]["affected_ids"], json!([2]));

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            original
        );
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(2));
        assert_eq!(document.selected_edge, None);
        // The appended record is owned, but the effective EDG bytes are
        // identical, so the document is neither dirty nor staging an edge edit.
        assert!(!document.has_edge_changes());
        assert!(!document.has_unsaved_changes());

        document.undo();
        assert_eq!(document.selected_edge, Some(2));
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            original
        );
        assert!(!document.has_edge_changes());
        assert!(!document.has_unsaved_changes());
        document.redo();
        assert_eq!(document.selected_edge, None);
        assert!(!document.has_edge_changes());
        assert!(!document.has_unsaved_changes());

        // Genuine field edits still mark the EDG and the document dirty.
        document
            .replace_edges(&[crate::collision_edges::EdgeReplacement {
                id: 0,
                endpoints: None,
                material: Some(0x40),
            }])
            .unwrap();
        assert!(document.has_edge_changes());
        assert!(document.has_unsaved_changes());
        document.undo();
        assert!(!document.has_edge_changes());
        assert!(!document.has_unsaved_changes());
    }

    #[test]
    fn staging_reports_large_textures_without_blocking_publication() {
        use crate::textures::test_support::{document, encode_png};

        let root = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = document(root.path());
        document.load_objects(
            Vec::new(),
            Some(b"CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nCamera\n".to_vec()),
            crate::document::tests::minimal_crp(),
        );
        document
            .replace_texture("base", &encode_png(1024, 1024, [40, 80, 120, 255]))
            .unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let context = tool(1, "get_editor_context", json!({}));
        let staged = tool(
            2,
            "stage_track",
            json!({
                "document_id": context["document_id"],
                "expected_revision": context["revision"],
                "staging_directory": staging.path(),
            }),
        );
        assert_eq!(staged["validation"]["publishable"], true, "{staged:#}");
        assert!(
            staged["validation"]["codes"]
                .as_array()
                .is_some_and(|codes| codes.iter().any(|code| code == "fsh_large_texture")),
            "{staged:#}"
        );
    }

    #[test]
    #[ignore = "requires installed Porsche Unleashed data; writes to external staging only"]
    fn gameplay_package_round_trip_through_mcp() {
        use crate::{circuit::tests::oval, import::Installation};
        use nfs_assets::{GamePaths, track::TrackAssets};
        use nfs_formats::scn::ElementKind;
        use std::{fs, path::Path};
        let root = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").unwrap());
        let temp = tempfile::tempdir().unwrap();
        let external_stage =
            std::env::var_os("TRACK_EDITOR_TEST_GAMEPLAY_STAGE").map(PathBuf::from);
        let stage = external_stage.as_deref().unwrap_or(temp.path());
        let shared = Arc::new(Mutex::new(None));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(60));
        let tool = |id, name, arguments| {
            let result = call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            );
            assert!(
                result["result"]["structuredContent"].is_object(),
                "{result:#}"
            );
            result["result"]["structuredContent"].clone()
        };
        let route = oval();
        let slices = route.slices().unwrap();
        let forward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center + slice.right * 0.5).to_array())
            .collect();
        let backward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center - slice.right * 0.5).to_array())
            .collect();
        let start = slices[35].center.to_array();
        let mut circuit = serde_json::to_value(&route).unwrap();
        circuit["surfaces"] = json!([{"first_section": 8, "end_section": 15, "surface_type": 3}]);
        circuit["left_barrier_gaps"] = json!([{"first_section": 5, "end_section": 7}]);
        circuit["barriers"] = json!({"left_offset": 0.5, "left_material": 32});
        circuit["direction"] = json!("backward");
        circuit["start_position"] = json!(start);
        circuit["forward_line"] = json!(forward);
        circuit["backward_line"] = json!(backward);
        let generated = tool(
            2,
            "create_circuit",
            json!({
                "source_installation": root, "template_track_id": "alps", "staging_directory": stage, "circuit": circuit,
            }),
        );
        let package = Path::new(
            generated["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{generated:#}")),
        );
        assert_eq!(generated["direction"], "backward");
        let track = Installation::discover(package)
            .unwrap()
            .load(&route.id)
            .unwrap();
        let mut doc =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        doc.load_objects(track.objects, track.object_scene, track.track_geometry);
        doc.load_assets(track.assets);
        doc.load_textures(track.texture_catalog);
        doc.edges = track.edges;
        *shared.lock().unwrap() = Some(doc);
        let map = tool(3, "get_surface_map", json!({}));
        assert_eq!(map["surfaces"][8]["surface_type"], 3);
        assert_eq!(map["surfaces"][7]["template_default"], true);
        let target =
            |revision| json!({"document_id": map["document_id"], "expected_revision": revision});
        let mut args = target(0);
        args["sections"] = json!([{"first_section": 8, "end_section": 10, "surface_type": 5}]);
        let edit = tool(4, "assign_surfaces", args.clone());
        assert_eq!(edit["revision"], 1, "{edit:#}");
        assert_eq!(edit["surfaces"][8]["surface_type"], 5);
        {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            document.undo();
            assert_eq!(document.revision(), 2);
            assert!(!document.can_undo());
        }
        assert_eq!(
            tool(5, "get_surface_map", json!({}))["surfaces"][8]["surface_type"],
            3
        );
        args["expected_revision"] = json!(2);
        assert_eq!(tool(6, "assign_surfaces", args)["revision"], 3);
        let mut args = target(3);
        let moved_start = slices[37].center.to_array();
        args["position"] = json!(moved_start);
        assert_eq!(tool(7, "set_circuit_start", args)["start"]["slice"], 37);
        let mut args = target(4);
        args["position"] = json!([0, 0, 0]);
        let invalid_start = tool(8, "set_circuit_start", args);
        assert_eq!(invalid_start["code"], "off_road_start");
        assert_eq!(invalid_start["position"], json!([0.0, 0.0, 0.0]));
        let mut args = target(4);
        args["direction"] = json!("forward");
        args["points"] = json!([[0, 0, 0]]);
        let bad_line = tool(9, "set_racing_line", args.clone());
        assert_eq!(bad_line["code"], "invalid_racing_line");
        assert_eq!(bad_line["point_index"], 1);
        let corrected_forward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center + slice.right * 0.25).to_array())
            .collect();
        args["points"] = json!(corrected_forward);
        let line = tool(10, "set_racing_line", args);
        assert_eq!(line["revision"], 5, "{line:#}");
        let probe = tool(11, "probe_collision", json!({"position": moved_start}));
        assert_eq!(probe["revision"], 5, "{probe:#}");
        assert_eq!(probe["probes"][0]["reason"], "on_road_suppression");
        assert_eq!(probe["probes"][0]["patch"]["surface_type"], 1);
        assert!(probe["probes"][0]["edge"]["edge_id"].is_number());
        let slice = slices[37];
        let center = slice.center + slice.right * 6.75 + glam::Vec3::Y * 0.5;
        let yaw = slice.forward.x.atan2(slice.forward.z).to_degrees();
        let sweep = tool(
            14,
            "probe_collision",
            json!({
                "position": center.to_array(), "velocity": (slice.right * 16.0).to_array(),
                "car_box": {"half_extents": [1.0, 0.5, 1.0], "yaw_degrees": yaw},
            }),
        );
        let hits = sweep["probes"].as_array().unwrap();
        assert_eq!(hits.len(), 8);
        assert!(
            hits.iter().any(|hit| hit["contact"] == true
                && hit["edge"]["material"] == 16
                && hit["edge"]["contact_point"].is_array()),
            "{sweep:#}"
        );
        assert!(
            hits.iter()
                .any(|hit| hit["reason"] == "on_road_suppression")
        );
        assert_eq!(tool(12, "get_editor_context", json!({}))["revision"], 5);
        let mut args = target(5);
        args["staging_directory"] = json!(stage);
        let output = tool(13, "stage_track", args);
        let staged = Path::new(
            output["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{output:#}")),
        );
        println!("Gameplay package {}", staged.display());
        let reopened = Installation::discover(staged)
            .unwrap()
            .load(&route.id)
            .unwrap();
        assert_eq!(reopened.edges.unwrap().len(), slices.len() * 2 - 2);
        let paths = GamePaths {
            root: staged.to_owned(),
        };
        let assets = TrackAssets::load(&paths, &route.id).unwrap();
        let sim = assets
            .crp
            .level
            .iter()
            .find(|entry| entry.is_level(b"SimD"))
            .unwrap();
        let bytes = assets.crp.entry_data(&assets.crp_data, sim).unwrap();
        let first = std::array::from_fn::<_, 3, _>(|axis| {
            f32::from_le_bytes(bytes[4 + axis * 4..8 + axis * 4].try_into().unwrap())
        });
        assert_eq!(first, moved_start);
        let materials = assets.materials().unwrap();
        let grid = assets
            .build_geometry()
            .unwrap()
            .collision_grid(20.0, &|index| materials[index as usize].flags);
        for (index, surface) in [(7, 1), (8, 5), (9, 5), (10, 3), (14, 3), (15, 1)] {
            let point = slices[index].center.midpoint(slices[index + 1].center);
            assert_eq!(grid.find_patch_height(point).unwrap().0 & 0xf, surface);
        }
        for scene in [
            assets.start_forward.as_ref().unwrap(),
            assets.start_backward.as_ref().unwrap(),
        ] {
            let triggers: Vec<_> = scene.of_kind(&ElementKind::Trigger).collect();
            assert_eq!(triggers.len(), 1);
            assert_eq!(triggers[0].position, moved_start);
        }
        for reverse in [false, true] {
            let line = assets.racing_line(&paths, reverse).unwrap();
            let expected = if reverse {
                &backward
            } else {
                &corrected_forward
            };
            assert_eq!(
                line.points,
                expected[37..]
                    .iter()
                    .chain(&expected[..37])
                    .map(|point| [point[0], point[2]])
                    .collect::<Vec<_>>()
            );
        }
        for reverse in [false, true] {
            let original = fs::read(package.join(circuit::line_path(&route.id, reverse))).unwrap();
            let expected = if reverse { &backward } else { &forward };
            let original = nfs_formats::ais::RacingLine::parse(&original).unwrap();
            assert_eq!(
                original.points,
                expected[35..]
                    .iter()
                    .chain(&expected[..35])
                    .map(|point| [point[0], point[2]])
                    .collect::<Vec<_>>()
            );
        }

        let track = Installation::discover(&root).unwrap().load("alps").unwrap();
        let geometry_path = track.files.geometry.clone();
        let mut doc =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        doc.load_objects(track.objects, track.object_scene, track.track_geometry);
        doc.load_textures(track.texture_catalog);
        doc.edges = track.edges;
        *shared.lock().unwrap() = Some(doc);
        let map = tool(15, "get_surface_map", json!({}));
        let primitive = map["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["surface_type"] == 1)
            .unwrap();
        let ids = json!({
            "document_id": map["document_id"], "expected_revision": 0,
            "primitives": [{"article_id": primitive["article_id"], "primitive_id": primitive["primitive_id"], "surface_type": 4}],
        });
        let mut invalid = ids.clone();
        invalid["primitives"][0]["surface_type"] = json!(-1);
        let error = tool(16, "assign_surfaces", invalid);
        assert_eq!(error["surface_type"], -1);
        assert_eq!(error["article_id"], primitive["article_id"]);
        let updated = tool(17, "assign_surfaces", ids);
        assert_eq!(updated["revision"], 1, "{updated:#}");
        let mut snapshot = target(1);
        snapshot["document_id"] = map["document_id"].clone();
        snapshot["staging_directory"] = json!(temp.path());
        let output = tool(18, "stage_track", snapshot);
        let staged = Path::new(
            output["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{output:#}")),
        );
        let bytes = fs::read(staged.join(geometry_path)).unwrap();
        let crp = nfs_formats::crp::Crp::parse(&bytes).unwrap();
        let articles = crp.articles(&bytes).unwrap();
        let materials = crp.materials(&bytes).unwrap();
        let article = &articles[primitive["article_id"].as_u64().unwrap() as usize];
        let geometry = crp.article_geometry(&bytes, article).unwrap();
        let index = primitive["primitive_id"].as_u64().unwrap() as usize;
        assert_eq!(
            materials[usize::from(geometry.primitives[index].material)].flags & 0xf,
            4
        );
    }

    #[test]
    fn local_endpoint_rejects_browser_and_untrusted_host_requests() {
        let endpoint = Endpoint::start(Default::default(), Default::default(), None).unwrap();
        let host = endpoint
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/mcp");
        assert!(host.starts_with("127.0.0.1:"));
        let origin = format!("Origin: http://{host}\r\n");

        for (request_host, headers) in [(host, origin.as_str()), ("untrusted.invalid", "")] {
            let mut stream = TcpStream::connect(host).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            write!(stream, "POST /mcp HTTP/1.1\r\nHost: {request_host}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            let mut status_line = String::new();
            BufReader::new(stream).read_line(&mut status_line).unwrap();
            assert_eq!(status_line.split_whitespace().nth(1), Some("403"));
        }
    }

    #[test]
    fn endpoint_uses_the_requested_port() {
        let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let endpoint = Endpoint::start(Default::default(), Default::default(), Some(port)).unwrap();
        assert_eq!(endpoint.port, port);
        assert_eq!(endpoint.url, format!("http://127.0.0.1:{port}/mcp"));
    }

    #[test]
    fn context_without_a_document_reports_missing_fields() {
        let tools = EditorTools {
            track_staging: None,
            document: Default::default(),
            pending_ui: Default::default(),
            pending_history: Default::default(),
            pending_viewport: Default::default(),
            pending_asset_preview: Default::default(),
            geometry_cache: Default::default(),
            path_import: Default::default(),
            ui: Default::default(),
            tool_router: EditorTools::tool_router(),
        };
        assert_eq!(
            tools.get_editor_context().structured_content.unwrap(),
            json!({
                "document_id": null,
                "track_id": null,
                "revision": null,
                "can_undo": false,
                "can_redo": false,
                "selected_camera": null
            }),
        );
    }

    fn geometry_document(root: &std::path::Path) -> Document {
        geometry_document_named(root, "coastal")
    }

    fn geometry_document_named(root: &std::path::Path, track_id: &str) -> Document {
        const CAMERAS: &str = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nCamera one\n";
        let mut files = crate::document::track_fixture();
        files.id = track_id.to_owned();
        let mut document = Document::new(
            root.to_owned(),
            files,
            CAMERAS.as_bytes().to_vec(),
            &nfs_formats::scn::Scene::parse(CAMERAS).unwrap(),
        )
        .unwrap();
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        let template = crate::crp_export::write_circuit(
            vec![
                vec![crate::crp_export::NewPart::level(
                    nfs_formats::crp::tags::NAME,
                    b"Template\0".to_vec(),
                )],
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                crate::stream_binding::fixtures::method(
                    "Opaque",
                    &crate::stream_binding::fixtures::OPAQUE_OPS,
                ),
                crate::crp_export::NewPart::part(nfs_formats::crp::tags::MT, 0, 1, material),
                crate::crp_export::NewPart::part(
                    nfs_formats::crp::tags::SN,
                    0,
                    1,
                    b"template.fsh\0".to_vec(),
                ),
            ],
        )
        .unwrap();
        let mut circuit = crate::circuit::tests::oval();
        circuit.id = track_id.to_owned();
        let slices = circuit.slices().unwrap();
        assert!(slices.len() > 20);
        let route_start = slices.len() / 3 + 1;
        circuit.gameplay.start_position = Some(slices[route_start].center.to_array());
        assert_eq!(circuit.gameplay.start_slice(&slices), route_start);
        let geometry = crate::circuit::road_crp(
            &template,
            &slices,
            &circuit.id,
            &vec![1; slices.len()],
            route_start,
        )
        .unwrap();
        let marker = root.join(crate::circuit::marker(&circuit.id));
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, serde_json::to_vec(&circuit).unwrap()).unwrap();

        let source = nfs_formats::refpack::maybe_decompress(&geometry).unwrap();
        let crp = nfs_formats::crp::Crp::parse(&source).unwrap();
        let articles = crp.articles(&source).unwrap();
        let mut world = Vec::new();
        let mut library = Vec::new();
        let mut skipped = 0usize;
        for (index, article) in articles.iter().enumerate() {
            let article_geometry = crp.article_geometry(&source, article).unwrap();
            let mut lod_numbers: Vec<u8> = article_geometry
                .primitives
                .iter()
                .map(|primitive| primitive.lod)
                .collect();
            lod_numbers.sort_unstable();
            lod_numbers.dedup();
            let lods: Vec<_> = lod_numbers
                .into_iter()
                .map(|lod| {
                    (
                        lod,
                        nfs_assets::mesh::article_parts(&article_geometry, lod, &mut skipped),
                    )
                })
                .collect();
            let decoded = nfs_assets::track::ArticleMeshes {
                name: article_geometry.name.clone(),
                lods,
                transform: article_geometry
                    .transform
                    .map(|matrix| glam::Mat4::from_cols_array(&matrix))
                    .unwrap_or(glam::Mat4::IDENTITY),
                tag: article_geometry
                    .base
                    .as_ref()
                    .map_or(0, |base| base.tag_u32()),
                animation: None,
                index,
                collides: true,
            };
            if article_geometry
                .base
                .as_ref()
                .is_some_and(|base| base.is_library())
            {
                library.push(decoded);
            } else {
                world.push(decoded);
            }
        }
        let decoded = nfs_assets::track::TrackGeometry {
            world,
            library,
            instances: Vec::new(),
            skipped_primitives: skipped,
        };
        let mut objects = Vec::new();
        crate::objects::read_crp(&crp, &source, &decoded, &mut objects).unwrap();
        assert!(!objects.is_empty());
        document.load_objects(objects, None, geometry);
        document
    }

    fn batch_document(root: &std::path::Path) -> Document {
        let mut document = geometry_document_named(root, "test_oval");
        document.select(0);
        let mut edg = 29087_u32.to_le_bytes().to_vec();
        for x in [0.0_f32, 1.0, 2.0] {
            edg.extend(0x4000_0010_u32.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(crate::collision_edges::CollisionEdges::parse(edg).unwrap());
        document
    }

    #[test]
    fn readme_batch_edit_example_commits_one_history_entry() {
        let root = tempfile::tempdir().unwrap();
        let document = batch_document(root.path());
        let camera_before = document.selected_camera().unwrap().position;
        let object_before = document.object(0).unwrap().transform;
        let edge_before = document.edges.as_ref().unwrap().serialize().unwrap();
        let surfaces_before = serde_json::to_value(document.surface_map().unwrap()).unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        // This request is the example from the README.
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": [
                    {
                        "tool": "move_camera",
                        "arguments": {"camera_id": 0, "position": [10.0, 2.0, -15.0]}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
                    },
                    {
                        "tool": "rotate_object",
                        "arguments": {"object_id": 0, "rotation_degrees": [0.0, 45.0, 0.0]}
                    },
                    {
                        "tool": "replace_collision_edges",
                        "arguments": {"replacements": [{"id": 0, "material": 32}]}
                    },
                    {
                        "tool": "assign_surfaces",
                        "arguments": {
                            "sections": [
                                {"first_section": 1, "end_section": 2, "surface_type": 5}
                            ]
                        }
                    }
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["document_id"], context["document_id"]);
        assert_eq!(result["revision"], 1);
        assert_eq!(result["changed"], true);
        let steps = result["steps"].as_array().unwrap();
        let tools = [
            "move_camera",
            "move_object",
            "rotate_object",
            "replace_collision_edges",
            "assign_surfaces",
        ];
        assert_eq!(steps.len(), tools.len());
        for (index, step) in steps.iter().enumerate() {
            assert_eq!(step["index"], json!(index));
            assert_eq!(step["tool"], tools[index]);
            assert_eq!(step["changed"], true);
            assert!(step.get("revision").is_none(), "{step:#}");
        }
        assert_eq!(steps[0]["position"], json!([10.0, 2.0, -15.0]));
        assert_eq!(steps[1]["object"]["position"], json!([20.0, 0.0, 20.0]));
        assert_eq!(
            steps[2]["object"]["rotation_degrees"],
            json!([0.0, 45.0, 0.0])
        );
        assert_eq!(steps[3]["affected_ids"], json!([0]));
        assert!(
            steps[4]["surfaces"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["section"] == 1 && entry["surface_type"] == 5),
            "{:#}",
            steps[4]
        );

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(5));
        document.undo();
        assert_eq!(document.history_lengths(), (0, 1));
        assert_eq!(document.selected_camera().unwrap().position, camera_before);
        assert_eq!(document.object(0).unwrap().transform, object_before);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            edge_before
        );
        assert_eq!(
            serde_json::to_value(document.surface_map().unwrap()).unwrap(),
            surfaces_before
        );
    }

    #[test]
    fn batch_edit_cancels_net_zero_without_history() {
        let root = tempfile::tempdir().unwrap();
        let mut document = batch_document(root.path());
        let camera_before = document.selected_camera().unwrap().position;
        let object_before = document.object(0).unwrap().transform;
        let edge_before = document.edges.as_ref().unwrap().serialize().unwrap();
        let original_surface = document
            .surface_map()
            .unwrap()
            .into_iter()
            .find(|entry| entry.section == Some(1))
            .unwrap()
            .surface_type;
        let changed_surface = if original_surface == 5 { 6 } else { 5 };
        let surfaces_before = serde_json::to_value(document.surface_map().unwrap()).unwrap();
        document.select(0);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": [
                    {
                        "tool": "move_camera",
                        "arguments": {"camera_id": 0, "position": [10.0, 2.0, -15.0]}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
                    },
                    {
                        "tool": "rotate_object",
                        "arguments": {"object_id": 0, "rotation_degrees": [0.0, 45.0, 0.0]}
                    },
                    {
                        "tool": "replace_collision_edges",
                        "arguments": {"replacements": [{"id": 0, "material": 32}]}
                    },
                    {
                        "tool": "assign_surfaces",
                        "arguments": {
                            "sections": [
                                {"first_section": 1, "end_section": 2, "surface_type": changed_surface}
                            ]
                        }
                    },
                    {
                        "tool": "move_camera",
                        "arguments": {"camera_id": 0, "position": camera_before}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": object_before.position}
                    },
                    {
                        "tool": "rotate_object",
                        "arguments": {
                            "object_id": 0,
                            "rotation_degrees": object_before.rotation_degrees
                        }
                    },
                    {
                        "tool": "replace_collision_edges",
                        "arguments": {"replacements": [{"id": 0, "material": 16}]}
                    },
                    {
                        "tool": "assign_surfaces",
                        "arguments": {
                            "sections": [
                                {"first_section": 1, "end_section": 2, "surface_type": original_surface}
                            ]
                        }
                    }
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["revision"], 0);
        assert_eq!(result["changed"], false);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 10);
        assert!(
            steps.iter().all(|step| step["changed"] == true),
            "{steps:#?}"
        );
        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.history_lengths(), (0, 0));
        assert_eq!(document.revision(), 0);
        assert_eq!(document.selected_camera().unwrap().position, camera_before);
        assert_eq!(document.object(0).unwrap().transform, object_before);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            edge_before
        );
        assert_eq!(
            serde_json::to_value(document.surface_map().unwrap()).unwrap(),
            surfaces_before
        );
    }

    #[test]
    fn batch_edit_validates_envelopes_and_never_publishes_a_failed_prefix() {
        let root = tempfile::tempdir().unwrap();
        let document = batch_document(root.path());
        let camera_before = document.selected_camera().unwrap().position;
        let object_before = document.object(0).unwrap().transform;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let batch = |id, operations| {
            tool(
                id,
                "batch_edit",
                json!({
                    "document_id": context["document_id"],
                    "expected_revision": 0,
                    "operations": operations,
                }),
            )
        };

        let empty = batch(3, json!([]));
        assert_eq!(empty["structuredContent"]["code"], "invalid_batch");
        assert!(
            empty["structuredContent"]["message"]
                .as_str()
                .unwrap()
                .contains("1 to 256"),
            "{empty:#}"
        );

        let too_many: Vec<Value> = (0..257)
            .map(|_| json!({"tool": "delete_object", "arguments": {"object_id": 0}}))
            .collect();
        let oversized = batch(4, Value::Array(too_many));
        assert_eq!(oversized["structuredContent"]["code"], "invalid_batch");
        assert!(
            oversized["structuredContent"]["message"]
                .as_str()
                .unwrap()
                .contains("257"),
            "{oversized:#}"
        );

        for (id, tool_name) in [(5, "save_changes"), (6, "batch_edit")] {
            let rejected = batch(id, json!([{"tool": tool_name, "arguments": {}}]));
            let error = &rejected["structuredContent"];
            assert_eq!(error["code"], "invalid_batch", "{rejected:#}");
            assert_eq!(error["index"], 0);
            assert_eq!(error["tool"], tool_name);
            assert!(
                error["message"].as_str().unwrap().contains("Allowed tools"),
                "{rejected:#}"
            );
        }

        let invalid_arguments = batch(
            7,
            json!([{"tool": "move_object", "arguments": {"object_id": 0}}]),
        );
        let error = &invalid_arguments["structuredContent"];
        assert_eq!(error["index"], 0);
        assert_eq!(error["tool"], "move_object");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("Invalid arguments"),
            "{invalid_arguments:#}"
        );

        let failed = batch(
            8,
            json!([
                {
                    "tool": "move_camera",
                    "arguments": {"camera_id": 0, "position": [10.0, 2.0, -15.0]}
                },
                {
                    "tool": "move_object",
                    "arguments": {"object_id": 999, "position": [1.0, 1.0, 1.0]}
                }
            ]),
        );
        assert_eq!(failed["isError"], true, "{failed:#}");
        let error = &failed["structuredContent"];
        assert_eq!(error["index"], 1);
        assert_eq!(error["tool"], "move_object");
        assert!(
            error["cause"]["message"]
                .as_str()
                .unwrap()
                .contains("Object does not exist"),
            "{failed:#}"
        );

        let replacements: Vec<Value> = (0..256).map(|_| json!({"id": 0})).collect();
        let aggregate: Vec<Value> = (0..256)
            .map(|_| {
                json!({
                    "tool": "replace_collision_edges",
                    "arguments": {"replacements": replacements.clone()},
                })
            })
            .collect();
        let over_budget = batch(9, Value::Array(aggregate));
        let error = &over_budget["structuredContent"];
        assert_eq!(error["index"], 255, "{over_budget:#}");
        assert_eq!(error["tool"], "replace_collision_edges");
        assert!(
            error["message"].as_str().unwrap().contains("65535"),
            "{over_budget:#}"
        );

        let stale = tool(
            10,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 1,
                "operations": [
                    {"tool": "delete_object", "arguments": {"object_id": 0}}
                ]
            }),
        );
        assert_eq!(stale["structuredContent"]["code"], "conflict");

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert_eq!(document.selected.unwrap(), 0);
        assert_eq!(document.selected_camera().unwrap().position, camera_before);
        assert_eq!(document.object(0).unwrap().transform, object_before);
    }

    const TWO_CAMERA_SCENE: &str = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nFirst\n\nCAMERA_ELEMENT 4\n7 8 9\n1 0 0 0 1 0 0 0 1\nSecond";

    fn scene_document(
        root: &std::path::Path,
        scene: &str,
        objects: Vec<crate::objects::Object>,
    ) -> Document {
        use nfs_formats::scn::Scene;
        let mut document = Document::new(
            root.to_owned(),
            crate::document::track_fixture(),
            scene.as_bytes().to_vec(),
            &Scene::parse(scene).unwrap(),
        )
        .unwrap();
        document.load_objects(objects, Some(Vec::new()), Vec::new());
        document.select(0);
        document
    }

    fn batch_group_document(root: &std::path::Path) -> Document {
        use crate::objects::{Object, Transform};
        const SCENE: &str = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nFirst";
        let placement = |id, name: &str| {
            Object::scene_placement(
                id,
                name.into(),
                name.into(),
                1,
                Transform::new([10.0, 0.0, 10.0]),
            )
        };
        let mut first = placement(0, "Linked A");
        let mut second = placement(1, "Linked B");
        first.model_group = Some(7);
        second.model_group = Some(7);
        scene_document(root, SCENE, vec![first, second])
    }

    fn batch_camera_document(root: &std::path::Path) -> Document {
        use crate::objects::{Object, Transform};
        let object = Object::scene_placement(
            0,
            "Placement".into(),
            "Placement".into(),
            1,
            Transform::new([10.0, 0.0, 10.0]),
        );
        scene_document(root, TWO_CAMERA_SCENE, vec![object])
    }

    fn call_in_background(
        host: &str,
        session: &str,
        id: u32,
        name: &str,
        arguments: Value,
    ) -> std::thread::JoinHandle<Value> {
        let host = host.to_owned();
        let session = session.to_owned();
        let name = name.to_owned();
        std::thread::spawn(move || {
            send_http(
                &host,
                &session,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {"name": name, "arguments": arguments},
                }),
                Duration::from_secs(5),
            )
            .unwrap()
            .1
        })
    }

    #[test]
    fn circuits_guide_update_circuit_example_matches_http_responses() {
        use crate::{
            circuit::{generate, tests::oval},
            document::tests::{circuit_template, reopen_circuit, with_unchanged_sources},
        };

        let template = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        circuit_template(template.path());
        let mut route = oval();
        route.id = "test_oval".to_owned();
        let package = generate(&route, template.path(), "coastal", packages.path(), &[]).unwrap();
        let document = reopen_circuit(&package, &route.id);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let context = call(2, "tools/call", json!({"name": "get_editor_context"}));
        let context = &context["result"]["structuredContent"];

        let example = include_str!("../docs/CIRCUITS.md")
            .split_once("#### Example: Widen the test oval")
            .expect("missing update_circuit example in the circuits guide")
            .1
            .split_once("### Export a Track Loader package")
            .expect("missing section after the update_circuit example")
            .0;
        let [mut request, mut changed, mut unchanged]: [Value; 3] = example
            .split("```json")
            .skip(1)
            .map(|block| serde_json::from_str(block.split_once("```").unwrap().0).unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        for value in [&mut request, &mut changed, &mut unchanged] {
            assert_eq!(value["document_id"], "<document_id>");
            value["document_id"] = context["document_id"].clone();
        }
        assert_eq!(request["centerline"], "<centerline from route.json>");
        request["centerline"] = json!(route.centerline);
        assert_eq!(context["revision"], request["expected_revision"]);

        with_unchanged_sources(&[template.path(), &package], || {
            for (id, expected) in [(3, changed), (4, unchanged)] {
                let response = call(
                    id,
                    "tools/call",
                    json!({"name": "update_circuit", "arguments": request}),
                );
                let result = &response["result"];
                assert_ne!(result["isError"], true, "{response:#}");
                assert_eq!(result["structuredContent"], expected);
                request["expected_revision"] = result["structuredContent"]["revision"].clone();
            }
        });
        let active = shared.lock().unwrap();
        assert_eq!(active.as_ref().unwrap().history_lengths(), (1, 0));
    }

    #[test]
    fn update_circuit_round_trips_one_history_entry_over_http() {
        use crate::{
            circuit::tests::oval,
            document::circuit_update::tests::{http_fixture, probe_bytes, resized},
            document::tests::with_unchanged_sources,
            objects::MeshKey,
        };
        use nfs_formats::crp::Crp;

        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let mut replacement = resized(&original);
        for point in &mut replacement.centerline {
            point[1] += 3.0;
        }
        let (mut document, placement) = http_fixture(root.path(), &original);
        let visual = document
            .objects()
            .find(|object| object.name.starts_with("Circuit surface "))
            .unwrap()
            .id;
        let visual_source = document.object(visual).unwrap().source;
        document.selected_object_id = Some(visual);
        document.selected_edge = Some(2);
        document
            .edit_object(placement, ObjectEdit::Move([20.0, 0.0, 30.0]))
            .unwrap();
        document.undo();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 2);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let read = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let context = read(2, "get_editor_context", json!({}));
        let target = |revision| json!({"document_id": context["document_id"], "expected_revision": revision});
        let request = |revision, route: &Circuit| {
            let mut args = target(revision);
            args["centerline"] = json!(route.centerline);
            args["width"] = json!(route.width);
            args
        };
        let bytes = || probe_bytes(shared.lock().unwrap().as_ref().unwrap());
        let placement_state = || {
            let active = shared.lock().unwrap();
            json!(active.as_ref().unwrap().object(placement).unwrap())
        };
        let probes = |id, revision| {
            let mut geometry = target(revision);
            geometry["section"] = json!("slices");
            geometry["offset"] = json!(0);
            geometry["limit"] = json!(2);
            let mut forward = target(revision);
            forward["direction"] = json!("forward");
            let mut backward = target(revision);
            backward["direction"] = json!("backward");
            [
                read(id, "get_track_geometry", geometry)["entries"].clone(),
                read(id + 1, "list_collision_edges", json!({}))["edges"].clone(),
                read(id + 2, "get_racing_line", forward)["points"].clone(),
                read(id + 3, "get_racing_line", backward)["points"].clone(),
                read(
                    id + 4,
                    "probe_collision",
                    json!({"position": original.centerline[0]}),
                )["probes"]
                    .clone(),
                read(
                    id + 5,
                    "probe_collision",
                    json!({"position": replacement.centerline[0]}),
                )["probes"]
                    .clone(),
            ]
        };
        let before = bytes();
        let before_probes = probes(10, 3);
        let authored = placement_state();
        let initial_history = (1, 1);
        assert_eq!(context["revision"], 3);

        let mut equivalent = original.clone();
        equivalent.centerline.push(original.centerline[0]);
        let no_op = read(20, "update_circuit", request(3, &equivalent));
        assert_eq!(no_op["revision"], 3);
        assert_eq!(no_op["document_id"], context["document_id"]);
        assert_eq!(no_op["changed"], false);
        assert_eq!(no_op["slice_count"], original.slices().unwrap().len());
        let mut wrong_document = request(3, &replacement);
        wrong_document["document_id"] = json!("other document");
        let mut mixed = request(3, &replacement);
        mixed["road_edges"] = json!([[[0, 0, 0], [1, 0, 0]]]);
        for (id, args, code) in [
            (21, wrong_document, "conflict"),
            (22, request(2, &replacement), "conflict"),
            (23, mixed, "invalid_circuit_route"),
        ] {
            let error = tool(id, "update_circuit", args);
            assert_eq!(error["isError"], true, "{error:#}");
            assert_eq!(error["structuredContent"]["code"], code, "{error:#}");
        }
        assert_eq!(bytes(), before);
        assert_eq!(placement_state(), authored);
        assert_eq!(
            shared.lock().unwrap().as_ref().unwrap().history_lengths(),
            initial_history
        );

        let changed = with_unchanged_sources(&[root.path()], || {
            read(24, "update_circuit", request(3, &replacement))
        });
        assert_eq!(changed["revision"], 4);
        assert_eq!(changed["changed"], true);
        assert_eq!(changed["track_id"], original.id);
        assert_eq!(changed["slice_count"], replacement.slices().unwrap().len());
        let after = bytes();
        let retry = with_unchanged_sources(&[root.path()], || {
            tool(25, "update_circuit", request(3, &replacement))
        });
        assert_eq!(retry["isError"], true, "{retry:#}");
        assert_eq!(retry["structuredContent"]["code"], "conflict", "{retry:#}");
        assert_eq!(read(26, "get_editor_context", json!({}))["revision"], 4);
        assert_eq!(bytes(), after);
        let after_probes = probes(30, 4);
        for (before, after) in before_probes.iter().zip(&after_probes) {
            assert!(
                before.as_array().is_some_and(|items| !items.is_empty()),
                "{before}"
            );
            assert_ne!(before, after);
        }
        assert_ne!(before.geometry, after.geometry);
        assert_ne!(before.edges, after.edges);
        assert_ne!(before.lines[0], after.lines[0]);
        assert_ne!(before.lines[1], after.lines[1]);
        assert_eq!(before.scene, after.scene);
        assert_eq!(placement_state(), authored);
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.history_lengths(), (2, 0));
            assert_eq!(document.selected_edge, None);
            assert_eq!(document.selected_object_id, Some(visual));
            assert_ne!(document.object(visual).unwrap().source, visual_source);
            let crp = Crp::parse(&after.geometry).unwrap();
            let articles = crp.articles(&after.geometry).unwrap();
            let mut visual_count = 0;
            for object in document.objects() {
                if let MeshKey::Crp(article) = object.source {
                    let decoded = crp
                        .article_geometry(&after.geometry, &articles[article])
                        .unwrap();
                    assert_eq!(object.name, decoded.name);
                    assert!(object.name.starts_with("Circuit surface "));
                    visual_count += 1;
                }
            }
            assert_eq!(
                visual_count,
                document
                    .circuit_render_state()
                    .1
                    .unwrap()
                    .display
                    .world
                    .len()
            );
        }
        assert_eq!(read(40, "undo", target(4))["revision"], 5);
        assert_eq!(bytes(), before);
        assert_eq!(probes(41, 5), before_probes);
        assert_eq!(placement_state(), authored);
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.history_lengths(), (1, 1));
            assert_eq!(document.selected_edge, Some(2));
            assert!(document.circuit_render_state().1.is_none());
        }
        assert_eq!(read(50, "redo", target(5))["revision"], 6);
        assert_eq!(bytes(), after);
        assert_eq!(probes(51, 6), after_probes);
        assert_eq!(placement_state(), authored);
        assert_eq!(
            shared.lock().unwrap().as_ref().unwrap().history_lengths(),
            (2, 0)
        );
        pump.join().unwrap();

        // A later placement still has a reserved slot when its Redo follows
        // the route Redo.
        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        let crate::objects::MeshKey::Scn(tag) = document.object(placement).unwrap().source else {
            panic!("Expected an authored SCN placement");
        };
        let later = document
            .create_object(tag, [12.0, 0.0, 0.0], [0.0; 3])
            .unwrap()
            .object
            .unwrap()
            .id;
        document.undo();
        document.undo();
        document.redo();
        document.redo();
        assert_eq!(
            document.object(later).unwrap().transform.position,
            [12.0, 0.0, 0.0]
        );
    }

    #[test]
    fn update_circuit_rejects_a_missing_marker_over_http() {
        use crate::{
            circuit::{marker, tests::oval},
            document::{
                circuit_update::tests::{http_fixture, resized},
                tests::with_unchanged_sources,
            },
        };

        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let replacement = resized(&original);
        let (document, placement) = http_fixture(root.path(), &original);
        let marker = marker(&original.id);
        std::fs::remove_file(root.path().join(&marker)).unwrap();
        let revision = document.revision();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let scene = json!(document.object(placement).unwrap());
        let edges = document.edges.as_ref().unwrap().serialize().unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let response = with_unchanged_sources(&[root.path()], || {
            call(
                2,
                "tools/call",
                json!({
                    "name": "update_circuit",
                    "arguments": {
                        "document_id": document_id, "expected_revision": revision,
                        "centerline": replacement.centerline, "width": replacement.width,
                    }
                }),
            )
        });
        let error = &response["result"]["structuredContent"];
        assert_eq!(response["result"]["isError"], true, "{response:#}");
        assert_eq!(error["code"], "invalid_circuit_marker");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains(marker.to_str().unwrap())
        );
        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(document.circuit_render_state().1.is_none());
        assert_eq!(document.edges.as_ref().unwrap().serialize().unwrap(), edges);
        assert_eq!(json!(document.object(placement).unwrap()), scene);
    }

    // Both tests use the single detached-preparation hook.
    static CIRCUIT_PREPARATION_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn update_circuit_reports_missing_edg_over_http() {
        use crate::{
            circuit::tests::oval,
            document::{
                circuit_update::tests::{http_fixture, resized},
                tests::with_unchanged_sources,
            },
        };

        let _preparation = CIRCUIT_PREPARATION_TEST.lock().unwrap();
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let (document, placement) = http_fixture(root.path(), &original);
        let replacement = resized(&original);
        let revision = document.revision();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let object = json!(document.object(placement).unwrap());
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let active = shared.clone();
        *CIRCUIT_PREPARED.lock().unwrap() = Some((
            document_id.clone(),
            Box::new(move || active.lock().unwrap().as_mut().unwrap().edges = None),
        ));

        // The first call loses EDG at commit time; the second has no EDG at preflight.
        with_unchanged_sources(&[root.path()], || {
            for id in [2, 3] {
                let response = call(
                    id,
                    "tools/call",
                    json!({
                        "name": "update_circuit",
                        "arguments": {
                            "document_id": document_id, "expected_revision": revision,
                            "centerline": replacement.centerline, "width": replacement.width,
                        }
                    }),
                );
                assert_eq!(response["result"]["isError"], true, "{response:#}");
                assert_eq!(
                    response["result"]["structuredContent"],
                    json!({
                        "code": "circuit_edge_override",
                        "message": "The generated EDG edge resource is missing"
                    })
                );
            }
        });
        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert!(document.edges.is_none());
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(document.circuit_render_state().1.is_none());
        assert_eq!(json!(document.object(placement).unwrap()), object);
    }

    #[test]
    fn update_circuit_rechecks_revision_after_detached_preparation_over_http() {
        use crate::{
            circuit::tests::oval,
            document::circuit_update::tests::{http_fixture, probe_bytes, resized},
        };

        let _preparation = CIRCUIT_PREPARATION_TEST.lock().unwrap();
        let root = tempfile::tempdir().unwrap();
        let original = oval();
        let replacement = resized(&original);
        let (document, placement) = http_fixture(root.path(), &original);
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let before = probe_bytes(&document);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let concurrent_call = connect(&endpoint);

        for (index, route) in [&replacement, &original].into_iter().enumerate() {
            let (detached, ready) = std::sync::mpsc::channel();
            let (resume, released) = std::sync::mpsc::channel();
            *CIRCUIT_PREPARED.lock().unwrap() = Some((
                document_id.clone(),
                Box::new(move || {
                    detached.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                }),
            ));
            let revision = index as u64 + 1;
            let caller = call_in_background(
                &host,
                &session,
                70 + index as u32,
                "update_circuit",
                json!({
                    "document_id": document_id, "expected_revision": revision,
                    "centerline": route.centerline, "width": route.width,
                }),
            );
            ready
                .recv_timeout(Duration::from_secs(5))
                .expect("Detached circuit result");
            let position = [25.0 + index as f32, 0.0, 30.0];
            let moved = concurrent_call(
                80 + index as u32,
                "tools/call",
                json!({
                    "name": "move_object",
                    "arguments": {
                        "document_id": document_id, "expected_revision": revision,
                        "object_id": placement, "position": position,
                    }
                }),
            );
            assert_ne!(moved["result"]["isError"], true, "{moved:#}");
            let edited = probe_bytes(shared.lock().unwrap().as_ref().unwrap());
            resume.send(()).unwrap();
            let response = caller.join().unwrap();
            assert_eq!(response["result"]["isError"], true, "{response:#}");
            assert_eq!(
                response["result"]["structuredContent"]["code"], "conflict",
                "{response:#}"
            );
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.revision(), revision + 1);
            assert_eq!(document.history_lengths(), (index + 2, 0));
            assert_eq!(probe_bytes(document), edited);
            assert_eq!(edited.geometry, before.geometry);
            assert_eq!(edited.edges, before.edges);
            assert_eq!(edited.lines, before.lines);
            assert_eq!(
                document.object(placement).unwrap().transform.position,
                position
            );
        }
    }

    #[test]
    fn update_circuit_explains_missing_imported_starter_visuals_over_http() {
        use crate::{
            circuit::tests::oval,
            document::circuit_update::tests::{http_fixture, probe_bytes},
        };

        let root = tempfile::tempdir().unwrap();
        let mut original = oval();
        original.use_imported_road = true;
        let (document, placement) = http_fixture(root.path(), &original);
        let before = probe_bytes(&document);
        let authored = json!(document.object(placement).unwrap());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let road_edges: Vec<_> = original
            .slices()
            .unwrap()
            .iter()
            .map(|slice| {
                [slice.left_edge, slice.right_edge]
                    .map(|point| (point + glam::Vec3::Y * 3.0).to_array())
            })
            .collect();
        let response = call(
            2,
            "tools/call",
            json!({
                "name": "update_circuit",
                "arguments": {
                    "document_id": document_id, "expected_revision": 1,
                    "road_edges": road_edges,
                }
            }),
        );
        let error = &response["result"]["structuredContent"];
        assert_eq!(response["result"]["isError"], true, "{response:#}");
        assert_eq!(error["code"], "circuit_visual_road", "{error:#}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("GLB visual road imported and placed")
        );
        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(probe_bytes(document), before);
        assert_eq!(json!(document.object(placement).unwrap()), authored);
    }

    #[test]
    fn batch_edit_applies_repeated_targets_in_order_over_http() {
        let root = tempfile::tempdir().unwrap();
        let document = batch_document(root.path());
        let object_before = document.object(0).unwrap().transform;
        let edge_before = document.edges.as_ref().unwrap().serialize().unwrap();
        let original_surface = document
            .surface_map()
            .unwrap()
            .into_iter()
            .find(|entry| entry.section == Some(1))
            .unwrap()
            .surface_type;
        let first_surface = if original_surface == 5 { 6 } else { 5 };
        let second_surface = if first_surface == 7 { 8 } else { 7 };
        let surfaces_before = serde_json::to_value(document.surface_map().unwrap()).unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": [
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [10.0, 0.0, 10.0]}
                    },
                    {
                        "tool": "rotate_object",
                        "arguments": {"object_id": 0, "rotation_degrees": [0.0, 45.0, 0.0]}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
                    },
                    {
                        "tool": "replace_collision_edges",
                        "arguments": {"replacements": [{"id": 0, "material": 32}]}
                    },
                    {
                        "tool": "replace_collision_edges",
                        "arguments": {"replacements": [{"id": 0, "material": 48}]}
                    },
                    {
                        "tool": "assign_surfaces",
                        "arguments": {
                            "sections": [
                                {"first_section": 1, "end_section": 2, "surface_type": first_surface}
                            ]
                        }
                    },
                    {
                        "tool": "assign_surfaces",
                        "arguments": {
                            "sections": [
                                {"first_section": 1, "end_section": 2, "surface_type": second_surface}
                            ]
                        }
                    },
                    {"tool": "delete_object", "arguments": {"object_id": 0}}
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["revision"], 1);
        assert_eq!(result["changed"], true);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 9);
        for (index, step) in steps.iter().enumerate() {
            assert_eq!(step["index"], json!(index));
        }
        assert_eq!(steps[0]["object"]["position"], json!([10.0, 0.0, 10.0]));
        assert_eq!(steps[1]["object"]["position"], json!([10.0, 0.0, 10.0]));
        assert_eq!(
            steps[1]["object"]["rotation_degrees"],
            json!([0.0, 45.0, 0.0])
        );
        assert_eq!(steps[2]["object"]["position"], json!([20.0, 0.0, 20.0]));
        assert_eq!(
            steps[2]["object"]["rotation_degrees"],
            json!([0.0, 45.0, 0.0])
        );
        assert_eq!(steps[3]["changed"], false);
        assert_eq!(steps[4]["affected_ids"], json!([0]));
        assert_eq!(steps[5]["affected_ids"], json!([0]));
        for (index, expected) in [(6, first_surface), (7, second_surface)] {
            assert!(
                steps[index]["surfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["section"] == 1 && entry["surface_type"] == json!(expected)),
                "{:#}",
                steps[index]
            );
        }
        assert_eq!(steps[8]["changed"], true);
        assert_eq!(steps[8]["object"], Value::Null);

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert!(document.object(0).is_none());
        let mut edge_after = edge_before.clone();
        edge_after[4] = 48;
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            edge_after
        );
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(8));
        document.undo();
        assert_eq!(document.object(0).unwrap().transform, object_before);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            edge_before
        );
        assert_eq!(
            serde_json::to_value(document.surface_map().unwrap()).unwrap(),
            surfaces_before
        );
    }

    #[test]
    fn batch_edit_moves_linked_groups_and_member_edits_over_http() {
        let root = tempfile::tempdir().unwrap();
        let document = batch_group_document(root.path());
        let first_before = document.object(0).unwrap().transform;
        let second_before = document.object(1).unwrap().transform;
        assert_eq!(first_before, second_before);
        assert_eq!(document.object(0).unwrap().model_group, Some(7));
        assert_eq!(document.object(1).unwrap().model_group, Some(7));
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": [
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
                    },
                    {
                        "tool": "rotate_object",
                        "arguments": {"object_id": 1, "rotation_degrees": [0.0, 90.0, 0.0]}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [30.0, 0.0, 30.0]}
                    }
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["revision"], 1);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0]["object"]["position"], json!([20.0, 0.0, 20.0]));
        assert_eq!(steps[1]["object"]["position"], json!([20.0, 0.0, 20.0]));
        assert_eq!(
            steps[1]["object"]["rotation_degrees"],
            json!([0.0, 90.0, 0.0])
        );
        assert_eq!(steps[2]["object"]["position"], json!([30.0, 0.0, 30.0]));

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        let first = document.object(0).unwrap().transform;
        assert_eq!(first.position, [30.0, 0.0, 30.0]);
        assert_eq!(first.rotation_degrees, [0.0, 90.0, 0.0]);
        assert_eq!(document.object(1).unwrap().transform, first);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(3));
        document.undo();
        assert_eq!(document.object(0).unwrap().transform, first_before);
        assert_eq!(document.object(1).unwrap().transform, second_before);
    }

    #[test]
    fn batch_edit_rejects_a_camera_selection_changed_in_flight_over_http() {
        let root = tempfile::tempdir().unwrap();
        let document = batch_camera_document(root.path());
        assert_eq!(document.cameras.len(), 2);
        let camera_before = document.cameras[0].position;
        let object_before = document.object(0).unwrap().transform;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(context["revision"], 0);
        assert_eq!(context["selected_camera"]["id"], 0);
        let request = json!({
            "document_id": context["document_id"],
            "expected_revision": 0,
            "operations": [
                {
                    "tool": "move_object",
                    "arguments": {"object_id": 0, "position": [5.0, 0.0, 5.0]}
                },
                {
                    "tool": "move_camera",
                    "arguments": {"camera_id": 0, "position": [10.0, 2.0, -15.0]}
                }
            ]
        });

        let rejected = {
            let mut active = shared.lock().unwrap();
            active.as_mut().unwrap().select(0);
            let caller = call_in_background(&host, &session, 20, "batch_edit", request.clone());
            std::thread::sleep(Duration::from_millis(100));
            active.as_mut().unwrap().select(1);
            drop(active);
            caller.join().unwrap()
        };
        assert_eq!(rejected["result"]["isError"], true, "{rejected:#}");
        let error = &rejected["result"]["structuredContent"];
        assert_eq!(error["code"], "conflict", "{rejected:#}");
        assert_eq!(error["index"], 1, "{rejected:#}");
        assert_eq!(error["tool"], "move_camera", "{rejected:#}");
        assert_eq!(error["cause"]["code"], "conflict", "{rejected:#}");
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.revision(), 0);
            assert_eq!(document.history_lengths(), (0, 0));
            assert_eq!(document.selected, Some(1));
            assert_eq!(document.object(0).unwrap().transform, object_before);
            assert_eq!(document.cameras[0].position, camera_before);
        }

        shared.lock().unwrap().as_mut().unwrap().select(0);
        let committed = tool(3, "batch_edit", request);
        assert_ne!(committed["isError"], true, "{committed:#}");
        assert_eq!(committed["structuredContent"]["revision"], 1);
        let steps = committed["structuredContent"]["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["object"]["position"], json!([5.0, 0.0, 5.0]));
        assert_eq!(steps[1]["position"], json!([10.0, 2.0, -15.0]));
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.selected, Some(0));
            assert_eq!(document.cameras[0].position, [10.0, 2.0, -15.0]);
            assert_eq!(document.cameras[1].position, [7.0, 8.0, 9.0]);
            assert_eq!(document.history_lengths(), (1, 0));
        }

        let rejected = {
            let mut active = shared.lock().unwrap();
            active.as_mut().unwrap().select(0);
            let caller = call_in_background(
                &host,
                &session,
                21,
                "batch_edit",
                json!({
                    "document_id": context["document_id"],
                    "expected_revision": 1,
                    "operations": [
                        {
                            "tool": "move_object",
                            "arguments": {"object_id": 0, "position": [30.0, 0.0, 30.0]}
                        },
                        {
                            "tool": "move_camera",
                            "arguments": {"camera_id": 0, "position": [1.0, 1.0, 1.0]}
                        }
                    ]
                }),
            );
            std::thread::sleep(Duration::from_millis(100));
            active.as_mut().unwrap().select(1);
            drop(active);
            caller.join().unwrap()
        };
        assert_eq!(rejected["result"]["isError"], true, "{rejected:#}");
        let error = &rejected["result"]["structuredContent"];
        assert_eq!(error["index"], 1, "{rejected:#}");
        assert_eq!(error["tool"], "move_camera", "{rejected:#}");
        {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            assert_eq!(document.revision(), 1);
            assert_eq!(document.history_lengths(), (1, 0));
            assert_eq!(document.selected, Some(1));
            assert_eq!(
                document.object(0).unwrap().transform.position,
                [5.0, 0.0, 5.0]
            );
            assert_eq!(document.cameras[0].position, [10.0, 2.0, -15.0]);
            document.undo();
            assert_eq!(document.object(0).unwrap().transform, object_before);
            assert_eq!(document.cameras[0].position, camera_before);
            assert_eq!(document.selected, Some(1));
        }
    }

    #[test]
    fn batch_edit_failure_preserves_a_pending_redo_stack_over_http() {
        let root = tempfile::tempdir().unwrap();
        let mut document = batch_document(root.path());
        let object_before = document.object(0).unwrap().transform;
        let moved = [20.0, 0.0, 20.0];
        document.edit_object(0, ObjectEdit::Move(moved)).unwrap();
        document.undo();
        let revision = document.revision();
        assert_eq!(revision, 2);
        assert_eq!(document.history_lengths(), (0, 1));
        let dirty_before = document.has_unsaved_changes();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(context["revision"], json!(revision));
        assert_eq!(context["can_redo"], true);
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": revision,
                "operations": [
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": [30.0, 0.0, 30.0]}
                    },
                    {"tool": "delete_object", "arguments": {"object_id": 999}}
                ]
            }),
        );
        assert_eq!(response["isError"], true, "{response:#}");
        let error = &response["structuredContent"];
        assert_eq!(error["index"], 1, "{response:#}");
        assert_eq!(error["tool"], "delete_object", "{response:#}");
        assert!(
            error["cause"]["message"]
                .as_str()
                .unwrap()
                .contains("Object does not exist"),
            "{response:#}"
        );

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (0, 1));
        assert_eq!(document.object(0).unwrap().transform, object_before);
        assert_eq!(document.selected, Some(0));
        assert_eq!(document.has_unsaved_changes(), dirty_before);
        document.redo();
        assert_eq!(document.revision(), revision + 1);
        assert_eq!(document.object(0).unwrap().transform.position, moved);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(!document.can_redo());
    }

    #[test]
    fn batch_edit_cancels_net_zero_and_preserves_a_pending_redo_over_http() {
        let root = tempfile::tempdir().unwrap();
        let mut document = batch_document(root.path());
        let object_before = document.object(0).unwrap().transform;
        document
            .edit_object(0, ObjectEdit::Move([20.0, 0.0, 0.0]))
            .unwrap();
        document.undo();
        let revision = document.revision();
        assert_eq!(document.history_lengths(), (0, 1));
        let mut temporary = object_before.position;
        temporary[0] += 1.0;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let response = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": revision,
                "operations": [
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": temporary}
                    },
                    {
                        "tool": "move_object",
                        "arguments": {"object_id": 0, "position": object_before.position}
                    }
                ]
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let result = &response["structuredContent"];
        assert_eq!(result["revision"], json!(revision));
        assert_eq!(result["changed"], false);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert!(
            steps.iter().all(|step| step["changed"] == true),
            "{steps:#?}"
        );

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (0, 1));
        assert_eq!(document.object(0).unwrap().transform, object_before);
        document.redo();
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [20.0, 0.0, 0.0]
        );
        assert_eq!(document.history_lengths(), (1, 0));
    }

    #[test]
    fn batch_edit_accepts_256_operations_and_rejects_257_over_http() {
        let root = tempfile::tempdir().unwrap();
        let document = batch_document(root.path());
        let object_before = document.object(0).unwrap().transform;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let operations = |count: usize| {
            Value::Array(
                (1..=count)
                    .map(|index| {
                        json!({
                            "tool": "move_object",
                            "arguments": {
                                "object_id": 0,
                                "position": [index as f32, 0.0, 0.0]
                            }
                        })
                    })
                    .collect(),
            )
        };

        let oversized = tool(
            3,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": operations(257),
            }),
        );
        let error = &oversized["structuredContent"];
        assert_eq!(error["code"], "invalid_batch", "{oversized:#}");
        assert!(
            error["message"].as_str().unwrap().contains("257"),
            "{oversized:#}"
        );
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.revision(), 0);
            assert_eq!(document.history_lengths(), (0, 0));
            assert_eq!(document.object(0).unwrap().transform, object_before);
        }

        let committed = tool(
            4,
            "batch_edit",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "operations": operations(256),
            }),
        );
        assert_ne!(committed["isError"], true, "{committed:#}");
        let result = &committed["structuredContent"];
        assert_eq!(result["revision"], 1);
        assert_eq!(result["changed"], true);
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 256);
        assert_eq!(steps[0]["index"], 0);
        assert_eq!(steps[0]["tool"], "move_object");
        assert_eq!(steps[0]["object"]["position"], json!([1.0, 0.0, 0.0]));
        assert_eq!(steps[255]["index"], 255);
        assert_eq!(steps[255]["object"]["position"], json!([256.0, 0.0, 0.0]));

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [256.0, 0.0, 0.0]
        );
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(256));
        document.undo();
        assert_eq!(document.object(0).unwrap().transform, object_before);
        assert_eq!(document.history_lengths(), (0, 1));
        document.redo();
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [256.0, 0.0, 0.0]
        );
    }

    #[test]
    fn batch_edit_rejects_unsafe_tools_without_side_effects_over_http() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let document = batch_document(root.path());
        let object_before = document.object(0).unwrap().transform;
        let camera_before = document.selected_camera().unwrap().position;
        let edge_before = document.edges.as_ref().unwrap().serialize().unwrap();
        let surfaces_before = serde_json::to_value(document.surface_map().unwrap()).unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let rejected = [
            ("not_a_tool", json!({})),
            (
                "batch_edit",
                json!({
                    "operations": [
                        {"tool": "delete_object", "arguments": {"object_id": 0}}
                    ]
                }),
            ),
            ("save_changes", json!({})),
            ("install_track", json!({})),
            ("uninstall_track", json!({})),
            (
                "export_enhanced_package",
                json!({"staging_directory": staging.path(), "name": "Rejected"}),
            ),
            ("import_object", json!({})),
            ("replace_track_texture", json!({})),
            ("undo", json!({})),
            ("redo", json!({})),
        ];
        for (offset, (tool_name, arguments)) in rejected.into_iter().enumerate() {
            let response = tool(
                3 + offset as u32,
                "batch_edit",
                json!({
                    "document_id": context["document_id"],
                    "expected_revision": 0,
                    "operations": [
                        {
                            "tool": "move_object",
                            "arguments": {"object_id": 0, "position": [20.0, 0.0, 20.0]}
                        },
                        {"tool": tool_name, "arguments": arguments}
                    ]
                }),
            );
            assert_eq!(response["isError"], true, "{response:#}");
            let error = &response["structuredContent"];
            assert_eq!(error["code"], "invalid_batch", "{response:#}");
            assert_eq!(error["index"], 1, "{response:#}");
            assert_eq!(error["tool"], tool_name, "{response:#}");
            assert!(
                error["message"].as_str().unwrap().contains("Allowed tools"),
                "{response:#}"
            );
        }
        assert_eq!(fs::read_dir(staging.path()).unwrap().count(), 0);
        assert!(!endpoint.has_pending_history());
        assert!(endpoint.take_ui_request().is_none());

        let mut active = shared.lock().unwrap();
        let document = active.as_mut().unwrap();
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert_eq!(document.object(0).unwrap().transform, object_before);
        assert_eq!(document.selected_camera().unwrap().position, camera_before);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            edge_before
        );
        assert_eq!(
            serde_json::to_value(document.surface_map().unwrap()).unwrap(),
            surfaces_before
        );
    }

    #[test]
    fn readme_geometry_example_replays_against_fixture() {
        let root = tempfile::tempdir().unwrap();
        let document = geometry_document_named(root.path(), "test_oval");
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        // This request is the example from the README, including the limit.
        let response = tool(
            3,
            "get_track_geometry",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "section": "slices",
                "offset": 0,
                "limit": 2,
            }),
        );
        assert_ne!(response["isError"], true, "{response:#}");
        let page = &response["structuredContent"];
        assert_eq!(page["document_id"], context["document_id"]);
        assert_eq!(page["track_id"], "test_oval");
        assert_eq!(page["revision"], 0);
        assert_eq!(page["section"], "slices");
        assert_eq!(page["offset"], 0);
        assert_eq!(page["limit"], 2);
        assert_eq!(page["total"], 106);
        assert_eq!(page["next_offset"], 2);
        assert_eq!(page["max_limit"], 256);
        assert_eq!(page["max_bytes"], 262144);
        assert_eq!(page["complete"], true);
        assert_eq!(
            page["diagnostics"],
            json!({
                "slices": {"source": "authored", "derived_edges": false, "reason": null},
                "geometry": {
                    "complete": true,
                    "skipped_primitives": 0,
                    "missing_instances": 0,
                    "omitted_corners": 0,
                    "omitted_uv_polygons": 0,
                },
                "complete": true,
            })
        );

        let assert_position = |value: &Value, expected: [f64; 3]| {
            let actual = value.as_array().unwrap();
            assert_eq!(actual.len(), 3, "{value:#}");
            for (axis, expected) in actual.iter().zip(expected) {
                let actual = axis.as_f64().unwrap();
                assert!(
                    (actual - expected).abs() <= 0.0005,
                    "{actual} is not the documented {expected} in {value:#}"
                );
            }
        };
        let assert_geometry_value = |value: &Value, expected: f64| {
            let actual = value.as_f64().unwrap();
            assert!(
                (actual - expected).abs() <= 0.0005,
                "{actual} is not the documented {expected}"
            );
        };
        let entries = page["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        let first = &entries[0];
        assert_eq!(first["source"], "authored");
        assert_eq!(first["source_index"], 0);
        assert_eq!(first["crp_index"], 70);
        assert_position(&first["center"], [120.0, 0.0, 0.0]);
        assert_position(&first["left_edge"], [113.0, 0.0, 0.0]);
        assert_position(&first["right_edge"], [127.0, 0.0, 0.0]);
        assert_geometry_value(&first["width"], 14.0);
        assert_geometry_value(&first["elevation"], 0.0);

        let second = &entries[1];
        assert_eq!(second["source"], "authored");
        assert_eq!(second["source_index"], 1);
        assert_eq!(second["crp_index"], 71);
        assert_position(&second["center"], [119.625, 0.0, 5.971]);
        assert_position(&second["left_edge"], [112.67, 0.0, 5.179]);
        assert_position(&second["right_edge"], [126.58, 0.0, 6.762]);
        assert_geometry_value(&second["width"], 14.0);
        assert_geometry_value(&second["elevation"], 0.0);

        for entry in entries {
            let source_index = entry["source_index"].as_u64().unwrap();
            let crp_index = entry["crp_index"].as_u64().unwrap();
            assert_eq!(crp_index, (source_index + 106 - 36) % 106);
        }
    }

    fn geometry_request(
        context: &Value,
        section: &str,
        offset: u64,
        limit: u64,
    ) -> serde_json::Value {
        json!({
            "document_id": context["document_id"],
            "expected_revision": context["revision"],
            "section": section,
            "offset": offset,
            "limit": limit,
        })
    }

    #[test]
    fn track_geometry_pages_every_section_in_order() {
        let root = tempfile::tempdir().unwrap();
        let document = geometry_document(root.path());
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let mut next_id = 3;
        let mut known_vertices = HashSet::new();
        let mut mesh_ids = HashSet::new();
        for section in ["slices", "vertices", "polygons", "instances"] {
            let mut offset = 0u64;
            let mut expected_total = None;
            let mut seen = HashSet::new();
            loop {
                let response = tool(
                    next_id,
                    "get_track_geometry",
                    geometry_request(&context, section, offset, 2),
                );
                next_id += 1;
                assert_ne!(response["isError"], true, "{response:#}");
                let page = &response["structuredContent"];
                assert_eq!(page["section"], section);
                assert_eq!(page["offset"], offset);
                assert_eq!(page["limit"], 2);
                assert_eq!(page["max_limit"], 256);
                assert_eq!(page["max_bytes"], 256 * 1024);
                assert_eq!(page["revision"], 0);
                let total = page["total"].as_u64().unwrap();
                if let Some(expected) = expected_total {
                    assert_eq!(total, expected);
                } else {
                    assert!(
                        total > 2,
                        "{section} has {total} entries and needs no second page"
                    );
                    expected_total = Some(total);
                }
                let entries = page["entries"].as_array().unwrap();
                assert!(!entries.is_empty());
                assert!(entries.len() <= 2);
                assert_eq!(page["complete"], true, "{page:#}");
                assert_eq!(page["diagnostics"]["slices"]["source"], "authored");
                assert!(serde_json::to_vec(page).unwrap().len() <= 256 * 1024);
                for entry in entries {
                    let key = match section {
                        "slices" => {
                            assert_eq!(entry["source"], "authored");
                            assert_eq!(entry["source_index"], seen.len());
                            let center = entry["center"].as_array().unwrap();
                            assert_eq!(center.len(), 3);
                            assert_eq!(entry["elevation"], center[1]);
                            assert!(entry["width"].as_f64().unwrap() > 0.0);
                            let source_index = entry["source_index"].as_u64().unwrap();
                            let crp_index = entry["crp_index"].as_u64().unwrap();
                            assert!(crp_index < total);
                            (source_index, crp_index)
                        }
                        "vertices" => {
                            let mesh_id = entry["mesh_id"].as_u64().unwrap();
                            let vertex_id = entry["vertex_id"].as_u64().unwrap();
                            assert_eq!(entry["position"].as_array().unwrap().len(), 3);
                            mesh_ids.insert(mesh_id);
                            known_vertices.insert((mesh_id, vertex_id));
                            (mesh_id, vertex_id)
                        }
                        "polygons" => {
                            let mesh_id = entry["mesh_id"].as_u64().unwrap();
                            let polygon_vertices = entry["vertex_ids"].as_array().unwrap();
                            assert!([3, 4].contains(&polygon_vertices.len()));
                            for vertex_id in polygon_vertices {
                                assert!(
                                    known_vertices
                                        .contains(&(mesh_id, vertex_id.as_u64().unwrap())),
                                    "polygon references a vertex from another page"
                                );
                            }
                            (mesh_id, entry["polygon_id"].as_u64().unwrap())
                        }
                        "instances" => {
                            assert_eq!(entry["transform"].as_array().unwrap().len(), 16);
                            assert!(mesh_ids.contains(&entry["mesh_id"].as_u64().unwrap()));
                            (entry["object_id"].as_u64().unwrap(), 0)
                        }
                        _ => unreachable!(),
                    };
                    assert!(seen.insert(key), "duplicate {section} identity {key:?}");
                }
                match page["next_offset"].as_u64() {
                    Some(next) => {
                        assert!(next > offset);
                        offset = next;
                    }
                    None => break,
                }
            }
            assert_eq!(seen.len() as u64, expected_total.unwrap());
        }
    }

    #[test]
    fn track_geometry_reports_native_derived_and_unavailable_slices() {
        let root = tempfile::tempdir().unwrap();
        let document = geometry_document(root.path());
        std::fs::remove_file(root.path().join(crate::circuit::marker("coastal"))).unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let native = tool(
            3,
            "get_track_geometry",
            geometry_request(&context, "slices", 0, 1),
        );
        assert_ne!(native["isError"], true, "{native:#}");
        let native = &native["structuredContent"];
        assert_eq!(native["diagnostics"]["slices"]["source"], "native");
        assert_eq!(native["diagnostics"]["slices"]["derived_edges"], true);
        assert_eq!(native["complete"], true);
        assert_eq!(native["entries"][0]["source"], "native");

        {
            let mut active = shared.lock().expect("editor state");
            let document = active.as_mut().unwrap();
            // A revision or document change must invalidate the page cache, so
            // advance the revision before swapping the effective geometry.
            let edit = document
                .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
                .unwrap();
            assert_eq!(edit.revision, 1);
            document.load_objects(Vec::new(), None, crate::document::tests::minimal_crp());
        }
        let context = tool(4, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(context["revision"], 1);
        let unavailable = tool(
            5,
            "get_track_geometry",
            geometry_request(&context, "slices", 0, 1),
        );
        assert_ne!(unavailable["isError"], true, "{unavailable:#}");
        let unavailable = &unavailable["structuredContent"];
        assert_eq!(unavailable["total"], 0);
        assert_eq!(unavailable["complete"], false);
        assert_eq!(
            unavailable["diagnostics"]["slices"]["source"],
            "unavailable"
        );
        assert!(
            unavailable["diagnostics"]["slices"]["reason"]
                .as_str()
                .unwrap()
                .contains("SimD")
        );
    }

    #[test]
    fn track_geometry_rejects_invalid_bounds_and_stale_pages() {
        let root = tempfile::tempdir().unwrap();
        let document = geometry_document(root.path());
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let first = tool(
            3,
            "get_track_geometry",
            geometry_request(&context, "vertices", 0, 2),
        );
        assert_ne!(first["isError"], true, "{first:#}");
        let first = &first["structuredContent"];
        let total = first["total"].as_u64().unwrap();
        assert_eq!(first["next_offset"], 2);

        for (id, request, code) in [
            (
                4,
                geometry_request(&context, "vertices", 0, 0),
                "invalid_bounds",
            ),
            (
                5,
                geometry_request(&context, "vertices", 0, 257),
                "limit_exceeded",
            ),
            (
                6,
                geometry_request(&context, "vertices", total + 1, 2),
                "invalid_bounds",
            ),
            (
                7,
                geometry_request(&context, "edges", 0, 2),
                "invalid_section",
            ),
        ] {
            let response = tool(id, "get_track_geometry", request);
            assert_eq!(response["isError"], true, "{response:#}");
            assert_eq!(response["structuredContent"]["code"], code, "{response:#}");
        }
        let out_of_range = tool(
            8,
            "get_track_geometry",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 99,
                "section": "vertices",
                "offset": 0,
                "limit": 2,
            }),
        );
        assert_eq!(out_of_range["structuredContent"]["code"], "conflict");

        let empty = tool(
            9,
            "get_track_geometry",
            geometry_request(&context, "vertices", total, 2),
        );
        assert_ne!(empty["isError"], true, "{empty:#}");
        assert_eq!(empty["structuredContent"]["entries"], serde_json::json!([]));
        assert_eq!(empty["structuredContent"]["next_offset"], Value::Null);

        let moved = tool(
            10,
            "move_object",
            json!({
                "document_id": context["document_id"],
                "expected_revision": context["revision"],
                "object_id": 0,
                "position": [4.0, 5.0, 6.0],
            }),
        );
        assert_ne!(moved["isError"], true, "{moved:#}");
        assert_eq!(moved["structuredContent"]["revision"], 1);

        let stale = tool(
            11,
            "get_track_geometry",
            geometry_request(&context, "vertices", 2, 2),
        );
        assert_eq!(stale["structuredContent"]["code"], "conflict", "{stale:#}");
        let resumed = tool(
            12,
            "get_track_geometry",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 1,
                "section": "vertices",
                "offset": 2,
                "limit": 2,
            }),
        );
        assert_ne!(resumed["isError"], true, "{resumed:#}");
        assert_eq!(resumed["structuredContent"]["revision"], 1);
        assert_eq!(resumed["structuredContent"]["offset"], 2);

        let tools = EditorTools {
            track_staging: None,
            document: Default::default(),
            pending_ui: Default::default(),
            pending_history: Default::default(),
            pending_viewport: Default::default(),
            pending_asset_preview: Default::default(),
            geometry_cache: Default::default(),
            path_import: Default::default(),
            ui: Default::default(),
            tool_router: EditorTools::tool_router(),
        };
        let no_document = tools.get_track_geometry(Parameters(TrackGeometryRequest {
            document_id: "missing".into(),
            expected_revision: 0,
            section: "slices".into(),
            offset: 0,
            limit: 1,
        }));
        assert_eq!(
            no_document.structured_content.unwrap()["code"],
            "no_document"
        );
    }

    #[test]
    fn track_geometry_reads_preserve_editor_state() {
        let root = tempfile::tempdir().unwrap();
        let mut document = geometry_document(root.path());
        document.select(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(0);
        document
            .edit_object(0, ObjectEdit::Move([7.0, 8.0, 9.0]))
            .unwrap();
        assert!(document.has_unsaved_changes());
        assert!(document.can_undo());
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        let capture = || {
            let active = shared.lock().expect("editor state");
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.has_unsaved_changes(),
                document.can_undo(),
                document.can_redo(),
                document.selected,
                document.selected_object_id,
                document.object(0).map(|object| object.transform),
            )
        };
        let before = capture();
        for (index, section) in ["slices", "vertices", "polygons", "instances"]
            .into_iter()
            .enumerate()
        {
            let response = tool(
                3 + index as u32,
                "get_track_geometry",
                geometry_request(&context, section, 0, 5),
            );
            assert_ne!(response["isError"], true, "{section}: {response:#}");
            assert_eq!(response["structuredContent"]["revision"], 1);
        }
        assert_eq!(capture(), before);
    }

    #[test]
    fn track_geometry_pages_reuse_one_revision_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let shared = Arc::new(Mutex::new(Some(geometry_document(root.path()))));
        let tools = EditorTools {
            track_staging: None,
            document: shared.clone(),
            pending_ui: Default::default(),
            pending_history: Default::default(),
            pending_viewport: Default::default(),
            pending_asset_preview: Default::default(),
            geometry_cache: Default::default(),
            path_import: Default::default(),
            ui: Default::default(),
            tool_router: EditorTools::tool_router(),
        };
        let context = tools.get_editor_context().structured_content.unwrap();
        let document_id = context["document_id"].as_str().unwrap().to_owned();
        let request = |revision, offset| {
            Parameters(TrackGeometryRequest {
                document_id: document_id.clone(),
                expected_revision: revision,
                section: "instances".into(),
                offset,
                limit: 1,
            })
        };
        let cached = || {
            tools
                .geometry_cache
                .lock()
                .expect("geometry cache")
                .clone()
                .expect("cached geometry")
        };

        let first = tools
            .get_track_geometry(request(0, 0))
            .structured_content
            .unwrap();
        assert!(first["total"].as_u64().unwrap() > 1, "{first:#}");
        let cached_first = cached();
        let second = tools
            .get_track_geometry(request(0, 1))
            .structured_content
            .unwrap();
        assert_ne!(
            first["entries"][0]["object_id"],
            second["entries"][0]["object_id"]
        );
        assert!(
            Arc::ptr_eq(&cached_first.snapshot, &cached().snapshot),
            "pages of one revision rebuilt the projection"
        );

        let revision = {
            let mut active = shared.lock().expect("editor state");
            let document = active.as_mut().unwrap();
            document
                .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
                .unwrap()
                .revision
        };
        assert_eq!(revision, 1);
        let edited = tools
            .get_track_geometry(request(revision, 0))
            .structured_content
            .unwrap();
        assert_eq!(edited["revision"], 1);
        assert_ne!(
            edited["entries"][0]["transform"],
            first["entries"][0]["transform"]
        );
        let cached_edited = cached();
        assert!(
            !Arc::ptr_eq(&cached_first.snapshot, &cached_edited.snapshot),
            "an edit reused the previous revision"
        );
        assert_eq!(cached_edited.revision, 1);

        let replacement = geometry_document(root.path());
        *shared.lock().expect("editor state") = Some(replacement);
        let next_context = tools.get_editor_context().structured_content.unwrap();
        assert_ne!(next_context["document_id"], context["document_id"]);
        let next = tools
            .get_track_geometry(Parameters(TrackGeometryRequest {
                document_id: next_context["document_id"].as_str().unwrap().to_owned(),
                expected_revision: 0,
                section: "instances".into(),
                offset: 0,
                limit: 1,
            }))
            .structured_content
            .unwrap();
        assert_eq!(next["revision"], 0);
        let cached_next = cached();
        assert!(
            !Arc::ptr_eq(&cached_edited.snapshot, &cached_next.snapshot),
            "a document change reused the previous document"
        );
        assert_eq!(
            cached_next.document_id,
            next_context["document_id"].as_str().unwrap()
        );
    }

    #[test]
    fn geometry_page_reports_an_entry_over_the_byte_budget() {
        let snapshot = TrackSnapshot {
            slices: Vec::new(),
            slice_availability: SliceAvailability::Unavailable,
            projection: track_geometry::GeometryProjection {
                meshes: Vec::new(),
                vertices: Vec::new(),
                polygons: vec![track_geometry::PolygonRecord {
                    mesh_id: 0,
                    polygon_id: 0,
                    vertex_ids: (0..100_000).collect(),
                    uvs: None,
                    material: 0,
                    primitive_index: 0,
                    visual: true,
                    collision: true,
                }],
                instances: Vec::new(),
                diagnostics: Default::default(),
            },
        };
        let error = geometry_page(GeometryPage {
            document_id: "document",
            track_id: "track",
            revision: 0,
            section: GeometrySection::Polygons,
            offset: 0,
            limit: 1,
            snapshot: &snapshot,
        })
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains(
                "A single entry in the polygons section at offset 0 exceeds the 262144-byte page limit"
            ),
            "{message}"
        );
        assert!(!message.contains("smaller section"), "{message}");
    }

    fn run_history_requests(
        endpoint: Arc<Endpoint>,
        document: SharedDocument,
        count: usize,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            for _ in 0..count {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let request = loop {
                    if let Some(request) = endpoint.take_history_request() {
                        break request;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "Timed out waiting for a queued history request"
                    );
                    std::thread::sleep(Duration::from_millis(2));
                };
                if request.is_cancelled() {
                    continue;
                }
                let result = request.execute(&document);
                request.respond(result);
            }
        })
    }

    fn take_queued_viewport(endpoint: &Endpoint) -> ViewportRequest {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(request) = endpoint.take_viewport_request() {
                return request;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued viewport request"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn decode_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        pixels.truncate(frame.buffer_size());
        (frame.width, frame.height, pixels)
    }

    #[test]
    fn viewport_screenshot_tool_is_discoverable() {
        let endpoint = Endpoint::start(Default::default(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tools = call(2, "tools/list", json!({}));
        let tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "get_viewport_screenshot")
            .unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["document_id"].is_object());
        assert!(schema["properties"]["expected_revision"].is_object());
        assert!(schema["properties"]["max_dimension"].is_object());
        assert!(schema["required"].is_null() || schema["required"] == json!([]));
    }

    #[test]
    fn viewport_screenshot_returns_a_delayed_artificial_frame_over_http() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let selection = document.selected_object_id;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "get_viewport_screenshot",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_pending_viewport(&endpoint);
        let busy = send_http(
            &host,
            &session,
            json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {
                    "name": "get_viewport_screenshot",
                    "arguments": {
                        "document_id": document_id,
                        "expected_revision": revision,
                    },
                },
            }),
            Duration::from_secs(5),
        )
        .unwrap()
        .1;
        assert_eq!(
            busy["result"]["structuredContent"]["code"], "editor_busy",
            "{busy:#}"
        );

        // Hold the frame back so the reply travels through the async queue.
        std::thread::sleep(Duration::from_millis(100));
        let request = take_queued_viewport(&endpoint);
        assert!(!request.is_cancelled());
        let bound = request.bind(&shared).expect("active document");
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        bound.deliver_frame(CapturedFrame {
            width: 2,
            height: 2,
            pixels: pixels.to_vec(),
            row_order: crate::viewport::mcp_image::RowOrder::TopDown,
        });

        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_ne!(result["isError"], true, "{reply:#}");
        let metadata = &result["structuredContent"];
        assert_eq!(
            metadata,
            &json!({
                "document_id": document_id,
                "track_id": "coastal",
                "revision": revision,
                "width": 2,
                "height": 2,
            }),
            "{reply:#}"
        );
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        assert_eq!(result["content"][0]["type"], "image");
        assert_eq!(result["content"][0]["mimeType"], "image/png");
        let png = STANDARD
            .decode(result["content"][0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(decode_png(&png), (2, 2, pixels.to_vec()));

        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), revision);
        assert_eq!(document.selected_object_id, selection);
    }

    #[test]
    fn viewport_screenshot_carries_track_metadata_for_a_vertical_bottom_up_frame() {
        use rmcp::model::ContentBlock;

        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let pixels = [
            255, 0, 0, 255, 255, 0, 0, 255, // bottom row: red
            0, 255, 0, 255, 0, 255, 0, 255, // green
            0, 0, 255, 255, 0, 0, 255, 255, // blue
            255, 255, 255, 255, 255, 255, 255, 255, // top row: white
        ];
        let result = complete_viewport(
            CapturedViewport {
                frame: CapturedFrame {
                    width: 2,
                    height: 4,
                    pixels: pixels.to_vec(),
                    row_order: crate::viewport::mcp_image::RowOrder::BottomUp,
                },
                document_id: document_id.clone(),
                track_id: Some("coastal".into()),
                revision,
                max_dimension: 1280,
            },
            &shared,
        );
        assert_eq!(result.is_error, Some(false));
        assert_eq!(
            result.structured_content,
            Some(json!({
                "document_id": document_id,
                "track_id": "coastal",
                "revision": revision,
                "width": 2,
                "height": 4,
            }))
        );
        assert_eq!(result.content.len(), 1);
        let ContentBlock::Image(content) = &result.content[0] else {
            panic!("expected one image block");
        };
        assert_eq!(content.mime_type, "image/png");
        let png = STANDARD.decode(&content.data).unwrap();
        assert_eq!(
            decode_png(&png),
            (
                2,
                4,
                [
                    255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 255,
                    0, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
                ]
                .to_vec()
            )
        );
    }

    #[test]
    fn viewport_screenshot_rejects_a_frame_delivered_after_the_document_changed() {
        use rmcp::model::ContentBlock;

        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let capture = CapturedViewport {
            frame: CapturedFrame {
                width: 1,
                height: 1,
                pixels: vec![0, 0, 0, 255],
                row_order: crate::viewport::mcp_image::RowOrder::TopDown,
            },
            document_id,
            track_id: None,
            revision,
            max_dimension: 1280,
        };
        let shared = Arc::new(Mutex::new(Some(document)));
        {
            let mut active = shared.lock().expect("editor state");
            active
                .as_mut()
                .unwrap()
                .edit_object(0, ObjectEdit::Move([9.0, 8.0, 7.0]))
                .unwrap();
        }
        let result = complete_viewport(capture, &shared);
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "conflict",
            "{result:#?}"
        );
        assert!(
            !result
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::Image(_)))
        );
    }

    #[test]
    fn viewport_capture_failures_map_to_documented_codes() {
        for (failure, code) in [
            (CaptureFailure::Stale, "conflict"),
            (CaptureFailure::Busy("busy".into()), "editor_busy"),
            (
                CaptureFailure::Unavailable("unavailable".into()),
                "capture_unavailable",
            ),
        ] {
            let result = capture_failure_result(failure);
            assert_eq!(
                result.structured_content.unwrap()["code"],
                code,
                "unexpected code for {code}"
            );
        }
    }

    #[test]
    fn viewport_screenshot_recovers_after_a_structured_failure_over_http() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let call = |id| {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": id, "method": "tools/call",
                        "params": {
                            "name": "get_viewport_screenshot",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };

        let first = call(3);
        wait_for_pending_viewport(&endpoint);
        take_queued_viewport(&endpoint).fail_unavailable("The viewport renderer is unavailable");
        let (_, reply) = first.join().unwrap().unwrap();
        assert_eq!(
            reply["result"]["structuredContent"]["code"], "capture_unavailable",
            "{reply:#}"
        );
        assert!(
            !reply["result"]["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image"))
        );

        let second = call(4);
        wait_for_pending_viewport(&endpoint);
        let request = take_queued_viewport(&endpoint);
        request
            .bind(&shared)
            .expect("current document")
            .deliver_frame(CapturedFrame {
                width: 1,
                height: 1,
                pixels: vec![10, 20, 30, 255],
                row_order: crate::viewport::mcp_image::RowOrder::TopDown,
            });
        let (_, reply) = second.join().unwrap().unwrap();
        assert_ne!(reply["result"]["isError"], true, "{reply:#}");
        let metadata = &reply["result"]["structuredContent"];
        assert_eq!(metadata["document_id"], document_id);
        assert_eq!(metadata["revision"], revision);
        assert_eq!(metadata["width"], 1);
        assert_eq!(metadata["height"], 1);
        assert_eq!(reply["result"]["content"][0]["type"], "image");
        assert_eq!(reply["result"]["content"][0]["mimeType"], "image/png");
    }

    #[test]
    fn viewport_screenshot_rejects_a_stale_target_before_the_frame() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let (request, mut receive) = viewport_request_for_test(
            Some(document_id),
            Some(revision + 1),
            1280,
            Arc::new(|| false),
        );
        assert!(request.bind(&shared).is_none());
        assert_eq!(
            receive.try_recv().unwrap().unwrap_err(),
            CaptureFailure::Stale
        );
    }

    #[test]
    fn cancellation_notification_discards_a_queued_viewport_request() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "get_viewport_screenshot",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                            },
                        },
                    }),
                    Duration::from_secs(2),
                )
            })
        };
        wait_for_pending_viewport(&endpoint);
        send_http(
            &host,
            &session,
            json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": { "requestId": 3, "reason": "test cancellation" },
            }),
            Duration::from_secs(5),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while endpoint.has_pending_viewport() {
            assert!(
                std::time::Instant::now() < deadline,
                "Cancelled viewport request was not discarded"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = caller.join().unwrap();
        let active = shared.lock().unwrap();
        assert_eq!(active.as_ref().unwrap().revision(), revision);
    }

    #[test]
    fn asset_preview_tool_is_discoverable() {
        let endpoint = Endpoint::start(Default::default(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tools = call(2, "tools/list", json!({}));
        let tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "get_asset_preview")
            .unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        for property in [
            "document_id",
            "expected_revision",
            "kind",
            "asset_tag",
            "texture_name",
            "max_dimension",
        ] {
            assert!(schema["properties"][property].is_object(), "{property}");
        }
        let required = schema["required"].as_array().unwrap();
        for field in ["document_id", "expected_revision", "kind"] {
            assert!(required.iter().any(|value| value == field), "{field}");
        }
    }

    #[test]
    fn asset_preview_texture_returns_one_alpha_png_over_http() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .replace_texture(
                "base",
                &crate::textures::test_support::encode_png(4, 4, [255, 0, 50, 120]),
            )
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let request = |max_dimension| {
            json!({
                "name": "get_asset_preview",
                "arguments": {
                    "document_id": document_id,
                    "expected_revision": revision,
                    "kind": "texture",
                    "texture_name": "base",
                    "max_dimension": max_dimension,
                },
            })
        };
        let response = call(3, "tools/call", request(16));
        let result = &response["result"];
        assert_ne!(result["isError"], true, "{response:#}");
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        assert_eq!(result["content"][0]["type"], "image");
        assert_eq!(result["content"][0]["mimeType"], "image/png");
        assert_eq!(
            result["structuredContent"],
            json!({
                "document_id": document_id,
                "track_id": "coastal",
                "revision": revision,
                "width": 4,
                "height": 4,
                "kind": "texture",
                "texture_name": "base",
                "original_width": 2,
                "original_height": 2,
                "replaced": true,
            }),
            "{response:#}"
        );
        let png = STANDARD
            .decode(result["content"][0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(decode_png(&png), (4, 4, [255, 0, 50, 120].repeat(16)));

        let bounded = call(4, "tools/call", request(2));
        let bounded = &bounded["result"];
        assert_eq!(bounded["structuredContent"]["width"], 2);
        assert_eq!(bounded["structuredContent"]["height"], 2);
        let png = STANDARD
            .decode(bounded["content"][0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(decode_png(&png).2, [255, 0, 50, 120].repeat(4));
        assert_eq!(
            shared.lock().unwrap().as_ref().unwrap().revision(),
            revision
        );
    }

    #[test]
    fn asset_preview_model_returns_a_delayed_isolated_frame_over_http() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let selection = document.selected_object_id;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "get_asset_preview",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                                "kind": "model",
                                "asset_tag": 1213419078,
                                "max_dimension": 2,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_pending_asset_preview(&endpoint);
        let request = take_queued_asset_preview(&endpoint);
        assert!(!request.is_cancelled());
        let bound = request.bind(&shared).expect("active document");
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        bound.deliver_frame(CapturedFrame {
            width: 2,
            height: 2,
            pixels: pixels.to_vec(),
            row_order: crate::viewport::mcp_image::RowOrder::TopDown,
        });

        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_ne!(result["isError"], true, "{reply:#}");
        assert_eq!(
            result["structuredContent"],
            json!({
                "document_id": document_id,
                "track_id": "coastal",
                "revision": revision,
                "width": 2,
                "height": 2,
                "kind": "model",
                "asset_tag": 1213419078,
                "name": "fixture",
                "fourcc": "FNSH",
            }),
            "{reply:#}"
        );
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        assert_eq!(result["content"][0]["type"], "image");
        assert_eq!(result["content"][0]["mimeType"], "image/png");
        let png = STANDARD
            .decode(result["content"][0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(decode_png(&png), (2, 2, pixels.to_vec()));

        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), revision);
        assert_eq!(document.selected_object_id, selection);
    }

    #[test]
    fn asset_preview_rejects_a_stale_revision_before_rendering() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let response = call(
            3,
            "tools/call",
            json!({
                "name": "get_asset_preview",
                "arguments": {
                    "document_id": document_id,
                    "expected_revision": revision + 1,
                    "kind": "model",
                    "asset_tag": 1213419078,
                },
            }),
        );
        let result = &response["result"];
        assert_eq!(
            result["structuredContent"]["code"], "conflict",
            "{response:#}"
        );
        assert!(
            !result["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image"))
        );
        assert!(!endpoint.has_pending_asset_preview());
    }

    #[test]
    fn asset_preview_rejects_a_frame_delivered_after_the_document_changed() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "get_asset_preview",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                                "kind": "model",
                                "asset_tag": 1213419078,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_pending_asset_preview(&endpoint);
        let bound = take_queued_asset_preview(&endpoint)
            .bind(&shared)
            .expect("active document");
        {
            let mut active = shared.lock().unwrap();
            active
                .as_mut()
                .unwrap()
                .edit_object(0, ObjectEdit::Move([9.0, 8.0, 7.0]))
                .unwrap();
        }
        bound.deliver_frame(CapturedFrame {
            width: 1,
            height: 1,
            pixels: vec![0, 0, 0, 255],
            row_order: crate::viewport::mcp_image::RowOrder::BottomUp,
        });
        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_eq!(result["structuredContent"]["code"], "conflict", "{reply:#}");
        assert!(
            !result["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image"))
        );
    }

    #[test]
    fn asset_preview_reports_an_undrawable_mesh() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "get_asset_preview",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                                "kind": "model",
                                "asset_tag": 1213419078,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_pending_asset_preview(&endpoint);
        take_queued_asset_preview(&endpoint)
            .bind(&shared)
            .expect("active document")
            .deliver_failure(IsolatedPreviewFailure::Undrawable);
        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_eq!(
            result["structuredContent"]["code"], "mesh_undrawable",
            "{reply:#}"
        );
        assert_eq!(result["structuredContent"]["asset_tag"], 1213419078);
        assert!(
            !result["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image"))
        );
    }

    fn wait_for_pending_asset_preview(endpoint: &Endpoint) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !endpoint.has_pending_asset_preview() {
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued asset preview"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn asset_preview_texture_round_trips_replacement_and_undo_over_http() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document.selected = Some(0);
        document.selected_object_id = Some(0);
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let preview = |id, revision| {
            tool(
                id,
                "get_asset_preview",
                json!({
                    "document_id": document_id,
                    "expected_revision": revision,
                    "kind": "texture",
                    "texture_name": "base",
                }),
            )
        };
        let image = |result: &Value| {
            assert_single_image_block(result);
            let png = STANDARD
                .decode(result["content"][0]["data"].as_str().unwrap())
                .unwrap();
            decode_png(&png)
        };

        let baseline = editor_state(&shared);
        let original = preview(3, 0);
        assert_ne!(original["isError"], true, "{original:#}");
        assert_eq!(original["structuredContent"]["kind"], "texture");
        assert_eq!(original["structuredContent"]["texture_name"], "base");
        assert_eq!(original["structuredContent"]["replaced"], false);
        assert_eq!(original["structuredContent"]["original_width"], 2);
        assert_eq!(original["structuredContent"]["original_height"], 2);
        assert_eq!(image(&original), (2, 2, [0, 0, 0, 255].repeat(4)));
        assert_eq!(editor_state(&shared), baseline);

        let replacement = tool(
            4,
            "replace_track_texture",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "texture_name": "base",
                "png_base64": STANDARD.encode(
                    crate::textures::test_support::encode_png(4, 4, [255, 0, 50, 120]),
                ),
            }),
        );
        assert_ne!(replacement["isError"], true, "{replacement:#}");
        assert_eq!(replacement["structuredContent"]["revision"], 1);
        assert_eq!(replacement["structuredContent"]["changed"], true);

        let baseline = editor_state(&shared);
        let replaced = preview(5, 1);
        assert_ne!(replaced["isError"], true, "{replaced:#}");
        assert_eq!(replaced["structuredContent"]["replaced"], true);
        assert_eq!(replaced["structuredContent"]["original_width"], 2);
        assert_eq!(replaced["structuredContent"]["original_height"], 2);
        assert_eq!(image(&replaced), (4, 4, [255, 0, 50, 120].repeat(16)));
        assert_eq!(editor_state(&shared), baseline);

        let pump = run_history_requests(endpoint.clone(), shared.clone(), 1);
        let undone = tool(
            6,
            "undo",
            json!({"document_id": document_id, "expected_revision": 1}),
        );
        assert_ne!(undone["isError"], true, "{undone:#}");
        assert_eq!(undone["structuredContent"]["revision"], 2);
        assert_eq!(undone["structuredContent"]["changed"], true);
        pump.join().unwrap();

        let baseline = editor_state(&shared);
        let restored = preview(7, 2);
        assert_ne!(restored["isError"], true, "{restored:#}");
        assert_eq!(restored["structuredContent"]["replaced"], false);
        assert_eq!(image(&restored), (2, 2, [0, 0, 0, 255].repeat(4)));
        assert_eq!(editor_state(&shared), baseline);
        assert_eq!(editor_state(&shared).0, Some(0));
    }

    #[test]
    fn asset_preview_model_http_keeps_editor_state_and_rejects_invalid_targets() {
        const TAG: u32 = 1_213_419_078;

        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document.selected = Some(0);
        document.selected_object_id = Some(0);
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let revision = document.revision();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let call = |id, name, arguments| {
            send_http(
                &host,
                &session,
                json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": name, "arguments": arguments},
                }),
                Duration::from_secs(5),
            )
            .unwrap()
            .1["result"]
                .clone()
        };

        let baseline = editor_state(&shared);
        let target = |extra: Value| {
            let mut arguments = json!({
                "document_id": document_id,
                "expected_revision": revision,
            });
            arguments
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            arguments
        };
        let cases = [
            (
                target(json!({"kind": "mesh", "asset_tag": TAG})),
                "invalid_target_kind",
            ),
            (
                target(json!({"kind": "model", "texture_name": "base"})),
                "mismatched_target_kind",
            ),
            (
                target(json!({"kind": "texture", "asset_tag": TAG})),
                "mismatched_target_kind",
            ),
            (target(json!({"kind": "model"})), "missing_target"),
            (
                target(json!({"kind": "texture", "texture_name": "  "})),
                "missing_target",
            ),
            (
                target(json!({"kind": "model", "asset_tag": 42})),
                "unknown_asset",
            ),
            (
                target(json!({"kind": "texture", "texture_name": "missing"})),
                "unknown_texture",
            ),
        ];
        for (index, (arguments, code)) in cases.into_iter().enumerate() {
            let result = call(3 + index as u32, "get_asset_preview", arguments);
            assert_eq!(result["structuredContent"]["code"], code, "{result:#}");
            assert_no_image(&result);
        }
        assert!(!endpoint.has_pending_asset_preview());
        assert_eq!(editor_state(&shared), baseline);

        let caller = {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 20, "method": "tools/call",
                        "params": {
                            "name": "get_asset_preview",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": revision,
                                "kind": "model",
                                "asset_tag": TAG,
                                "max_dimension": 2,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };
        wait_for_pending_asset_preview(&endpoint);
        let bound = take_queued_asset_preview(&endpoint)
            .bind(&shared)
            .expect("active document");
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        bound.deliver_frame(CapturedFrame {
            width: 2,
            height: 2,
            pixels: pixels.to_vec(),
            row_order: crate::viewport::mcp_image::RowOrder::TopDown,
        });
        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_ne!(result["isError"], true, "{reply:#}");
        assert_single_image_block(result);
        assert_eq!(result["structuredContent"]["kind"], "model");
        assert_eq!(result["structuredContent"]["asset_tag"], TAG);
        let png = STANDARD
            .decode(result["content"][0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(decode_png(&png), (2, 2, pixels.to_vec()));
        assert_eq!(editor_state(&shared), baseline);
        assert!(!endpoint.has_pending_asset_preview());
    }

    #[test]
    fn asset_preview_rejects_an_old_document_after_a_track_switch_over_http() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let old_document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let preview = |id, document_id: &str, revision| {
            call(
                id,
                "tools/call",
                json!({
                    "name": "get_asset_preview",
                    "arguments": {
                        "document_id": document_id,
                        "expected_revision": revision,
                        "kind": "texture",
                        "texture_name": "base",
                    },
                }),
            )["result"]
                .clone()
        };

        let before = preview(3, &old_document_id, 0);
        assert_ne!(before["isError"], true, "{before:#}");
        assert_single_image_block(&before);

        let replacement = crate::textures::test_support::document(std::path::Path::new(""));
        let replacement_id = Document::context(Some(&replacement)).document_id.unwrap();
        assert_ne!(replacement_id, old_document_id);
        *shared.lock().expect("editor state") = Some(replacement);

        let stale = preview(4, &old_document_id, 0);
        assert_eq!(stale["structuredContent"]["code"], "conflict", "{stale:#}");
        assert_no_image(&stale);

        let fresh = preview(5, &replacement_id, 0);
        assert_ne!(fresh["isError"], true, "{fresh:#}");
        assert_single_image_block(&fresh);
        assert_eq!(fresh["structuredContent"]["document_id"], replacement_id);
        assert_eq!(fresh["structuredContent"]["revision"], 0);

        let repeated = preview(6, &replacement_id, 0);
        assert_ne!(repeated["isError"], true, "{repeated:#}");
        assert_single_image_block(&repeated);

        shared
            .lock()
            .expect("editor state")
            .as_mut()
            .unwrap()
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let fresh_revision = preview(7, &replacement_id, 1);
        assert_ne!(fresh_revision["isError"], true, "{fresh_revision:#}");
        assert_single_image_block(&fresh_revision);
        assert_eq!(fresh_revision["structuredContent"]["revision"], 1);
    }

    #[test]
    fn asset_preview_timeout_releases_the_queue_over_http() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let (host, session) = open_session(&endpoint, Duration::from_secs(10));
        let request = |id: u32| {
            let host = host.clone();
            let session = session.clone();
            let document_id = document_id.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": id, "method": "tools/call",
                        "params": {
                            "name": "get_asset_preview",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": 0,
                                "kind": "model",
                                "asset_tag": 1213419078,
                                "max_dimension": 2,
                            },
                        },
                    }),
                    Duration::from_secs(10),
                )
            })
        };

        let caller = request(3);
        wait_for_pending_asset_preview(&endpoint);
        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_eq!(result["structuredContent"]["code"], "timeout", "{reply:#}");
        assert_no_image(result);
        assert!(!endpoint.has_pending_asset_preview());

        let caller = request(4);
        wait_for_pending_asset_preview(&endpoint);
        take_queued_asset_preview(&endpoint)
            .bind(&shared)
            .expect("active document")
            .deliver_frame(CapturedFrame {
                width: 2,
                height: 2,
                pixels: vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255],
                row_order: crate::viewport::mcp_image::RowOrder::TopDown,
            });
        let (_, reply) = caller.join().unwrap().unwrap();
        let result = &reply["result"];
        assert_ne!(result["isError"], true, "{reply:#}");
        assert_single_image_block(result);
    }

    fn take_queued_asset_preview(endpoint: &Endpoint) -> AssetPreviewCommand {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(request) = endpoint.take_asset_preview_request() {
                return request;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued asset preview request"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn assert_single_image_block(result: &Value) {
        let blocks = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("expected one image content block: {result:#}"));
        assert_eq!(blocks.len(), 1, "{result:#}");
        assert_eq!(blocks[0]["type"], "image", "{result:#}");
        assert_eq!(blocks[0]["mimeType"], "image/png", "{result:#}");
    }

    fn assert_no_image(result: &Value) {
        assert!(
            !result["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image")),
            "{result:#}"
        );
    }

    fn editor_state(
        document: &SharedDocument,
    ) -> (Option<usize>, Option<usize>, u64, bool, bool, bool) {
        let active = document.lock().expect("editor state");
        let document = active.as_ref().expect("active document");
        (
            document.selected,
            document.selected_object_id,
            document.revision(),
            document.can_undo(),
            document.can_redo(),
            document.has_unsaved_changes(),
        )
    }

    fn wait_for_pending_viewport(endpoint: &Endpoint) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !endpoint.has_pending_viewport() {
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued viewport request"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn cancelled_viewport_capture_frees_the_queue_without_reading_pixels() {
        let pending: PendingViewport = Default::default();
        let (request, receive) = viewport_request_for_test(None, None, 1280, Arc::new(|| false));
        let (cancel_send, cancel_receive) = tokio::sync::oneshot::channel::<()>();
        let dispatched = {
            let pending = pending.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(dispatch_viewport(
                    pending,
                    Default::default(),
                    Default::default(),
                    request,
                    receive,
                    async {
                        let _ = cancel_receive.await;
                    },
                ))
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let queued = pending.lock().expect("editor state");
            if let Some(queued) = queued.as_ref() {
                assert!(!queued.result.is_closed());
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued viewport request"
            );
            drop(queued);
            std::thread::sleep(Duration::from_millis(2));
        }
        cancel_send.send(()).unwrap();
        let result = dispatched.join().unwrap();
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "cancelled",
            "{result:#?}"
        );
        assert!(pending.lock().expect("editor state").is_none());
    }

    #[test]
    fn environment_edits_over_http_are_atomic_and_revision_checked() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("GameData/Track/Sky");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Coastal.bin"), crate::environment::fixture()).unwrap();
        fs::write(dir.join("coastal.fsh"), b"textures").unwrap();
        fs::write(dir.join("coastal.txt"), b"config").unwrap();
        let shared = Arc::new(Mutex::new(Some(geometry_document(root.path()))));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 2);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(id,"tools/call",json!({"name":name,"arguments":arguments}))["result"]["structuredContent"].clone()
        };
        let initial = tool(2, "get_editor_context", json!({}));
        let env = &initial["environment"];
        assert_eq!(env["supported"], true, "{env}");
        assert_eq!(env["colours"][0]["record"], 2);
        assert_eq!(env["weather"][1]["slice"], 100);
        assert_eq!(env["weather"][0]["scene_fog"]["rgb"], json!([192, 64, 80]));
        let target =
            |revision| json!({"document_id": initial["document_id"],"expected_revision":revision});
        let edit = |id, revision, patch| {
            let mut args = target(revision);
            args["patch"] = patch;
            tool(id, "set_environment", args)
        };
        let patch = json!({"sun_offset":[10,20],
            "colours":[{"record":2,"view":"main","top":[0,128,254]}],
            "weather":[{"key":0,"scene_fog":{"strength":0.4},"rain":0.7}]});
        let result = edit(3, 0, patch.clone());
        assert_eq!(result["revision"], 1, "{result}");
        let updated = &result["environment"];
        assert_eq!(updated["sun_offset"], json!([10.0, 20.0]));
        assert_eq!(updated["colours"][0]["top"], json!([0.0, 128.0, 254.0]));
        assert_eq!(
            updated["weather"][0]["sky_fog"],
            env["weather"][0]["sky_fog"]
        );
        assert_eq!(updated["weather"][0]["snow"], env["weather"][0]["snow"]);
        assert_eq!(updated["weather"][1], env["weather"][1]);
        assert_eq!(edit(4, 0, patch.clone())["code"], "conflict");
        assert_eq!(edit(5, 1, patch)["changed"], false);
        for (i, invalid) in [
            json!({}),
            json!({"sun_offset":[1501,0]}),
            json!({"colours":[{"record":1,"view":"main","top":[1,2,3]}]}),
            json!({"colours":[{"record":2,"view":"mirror","top":[255,2,3]}]}),
            json!({"sun_offset":[0,0],"weather":[{"key":2,"snow":0.1}]}),
            json!({"weather":[{"key":0,"rain":-1}]}),
            json!({"weather":[{"key":0,"sky_fog":{}}]}),
            json!({"weather":[{"key":0,"snow":0},{"key":"all","snow":1}]}),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                edit(6 + i as u32, 1, invalid)["code"],
                "invalid_environment_edit"
            );
        }
        assert!(
            serde_json::from_value::<crate::environment::Patch>(
                json!({"weather":[{"key":0,"wind":1}]})
            )
            .is_err()
        );
        {
            let mut active = shared.lock().unwrap();
            let doc = active.as_mut().unwrap();
            assert!(doc.has_unsaved_changes());
            assert_eq!(doc.history_lengths(), (1, 0));
            assert!(!doc.save_changes().failed.is_empty());
            assert_eq!(doc.environment_context(), *updated);
        }
        assert_eq!(tool(16, "undo", target(1))["revision"], 2);
        assert_eq!(edit(17, 2, json!({"sun_offset":[0,0]}))["changed"], false);
        assert_eq!(
            tool(18, "get_editor_context", json!({}))["environment"],
            *env
        );
        assert!(
            !shared
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .has_unsaved_changes()
        );
        assert_eq!(tool(19, "redo", target(2))["revision"], 3);
        assert_eq!(
            tool(20, "get_editor_context", json!({}))["environment"],
            *updated
        );
        assert_eq!(
            fs::read(dir.join("Coastal.bin")).unwrap(),
            crate::environment::fixture()
        );
        pump.join().unwrap();
    }

    #[test]
    fn history_tools_dispatch_over_http_and_reject_stale_targets() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 3);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };

        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(context["revision"], 1);
        assert_eq!(context["can_undo"], true);
        assert_eq!(context["can_redo"], false);
        let target = json!({
            "document_id": context["document_id"],
            "expected_revision": context["revision"],
        });

        let undone = tool(3, "undo", target.clone());
        assert_ne!(undone["isError"], true, "{undone:#}");
        assert_eq!(
            undone["structuredContent"],
            json!({
                "document_id": context["document_id"],
                "revision": 2,
                "changed": true,
                "can_undo": false,
                "can_redo": true,
            })
        );

        let stale = tool(4, "undo", target);
        assert_eq!(stale["structuredContent"]["code"], "conflict", "{stale:#}");
        let after_stale = tool(5, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(after_stale["revision"], 2);
        assert_eq!(after_stale["can_undo"], false);
        assert_eq!(after_stale["can_redo"], true);

        let redone = tool(
            6,
            "redo",
            json!({
                "document_id": after_stale["document_id"],
                "expected_revision": after_stale["revision"],
            }),
        );
        assert_ne!(redone["isError"], true, "{redone:#}");
        assert_eq!(
            redone["structuredContent"],
            json!({
                "document_id": context["document_id"],
                "revision": 3,
                "changed": true,
                "can_undo": true,
                "can_redo": false,
            })
        );
        pump.join().unwrap();
    }

    #[test]
    fn history_tools_share_interleaved_manual_and_remote_edits_over_http() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let original = document.object(0).unwrap().transform;
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 9);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let history = |id, name, target| {
            let response = tool(id, name, target);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };

        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(context["revision"], 0);
        assert_eq!(context["can_undo"], false);
        assert_eq!(context["can_redo"], false);
        let target = |revision| {
            json!({
                "document_id": context["document_id"],
                "expected_revision": revision,
            })
        };
        let boundary = json!({
            "document_id": context["document_id"],
            "revision": 0,
            "changed": false,
            "can_undo": false,
            "can_redo": false,
        });
        assert_eq!(history(3, "undo", target(0)), boundary);
        assert_eq!(history(4, "redo", target(0)), boundary);

        {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            document
                .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
                .unwrap();
            assert!(document.has_unsaved_changes());
        }
        let manual = tool(5, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(manual["revision"], 1);
        assert_eq!(manual["can_undo"], true);
        assert_eq!(manual["can_redo"], false);
        let moved = tool(
            6,
            "move_object",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 1,
                "object_id": 0,
                "position": [7.0, 8.0, 9.0],
            }),
        )["structuredContent"]
            .clone();
        assert_eq!(moved["revision"], 2, "{moved:#}");
        assert_eq!(moved["object"]["position"], json!([7.0, 8.0, 9.0]));

        let undone = history(7, "undo", target(2));
        assert_eq!(
            undone,
            json!({
                "document_id": context["document_id"],
                "revision": 3,
                "changed": true,
                "can_undo": true,
                "can_redo": true,
            })
        );
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(
                document.object(0).unwrap().transform.position,
                [4.0, 5.0, 6.0]
            );
            assert!(document.has_unsaved_changes());
        }
        let redone = history(8, "redo", target(3));
        assert_eq!(redone["revision"], 4);
        assert_eq!(redone["changed"], true);
        assert_eq!(redone["can_undo"], true);
        assert_eq!(redone["can_redo"], false);
        assert_eq!(history(9, "undo", target(4))["revision"], 5);

        {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            document
                .edit_object(0, ObjectEdit::Move([9.0, 8.0, 7.0]))
                .unwrap();
        }
        let branch = tool(10, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(branch["revision"], 6);
        assert_eq!(branch["can_undo"], true);
        assert_eq!(branch["can_redo"], false);
        assert_eq!(
            history(11, "redo", target(6)),
            json!({
                "document_id": context["document_id"],
                "revision": 6,
                "changed": false,
                "can_undo": true,
                "can_redo": false,
            })
        );
        {
            let active = shared.lock().unwrap();
            assert_eq!(
                active
                    .as_ref()
                    .unwrap()
                    .object(0)
                    .unwrap()
                    .transform
                    .position,
                [9.0, 8.0, 7.0]
            );
        }

        assert_eq!(history(12, "undo", target(6))["revision"], 7);
        let emptied = history(13, "undo", target(7));
        assert_eq!(
            emptied,
            json!({
                "document_id": context["document_id"],
                "revision": 8,
                "changed": true,
                "can_undo": false,
                "can_redo": true,
            })
        );
        let empty = history(14, "undo", target(8));
        assert_eq!(
            empty,
            json!({
                "document_id": context["document_id"],
                "revision": 8,
                "changed": false,
                "can_undo": false,
                "can_redo": true,
            })
        );
        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.object(0).unwrap().transform, original);
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.revision(), 8);
        assert!(!document.can_undo());
        assert!(document.can_redo());
        drop(active);
        pump.join().unwrap();
    }

    #[test]
    fn split_import_is_restored_by_remote_redo_over_http() {
        use crate::{
            document::{tests::minimal_crp, track_fixture},
            object_import::tests::large_fixture,
        };
        use nfs_formats::scn::Scene;
        use std::fs;

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let path = staging.path().join("split.glb");
        fs::write(&path, large_fixture(6, 16_000)).unwrap();
        let scene = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nFirst";
        let mut document = Document::new(
            source.path().to_owned(),
            track_fixture(),
            scene.as_bytes().to_vec(),
            &Scene::parse(scene).unwrap(),
        )
        .unwrap();
        document.load_objects(Vec::new(), Some(Vec::new()), minimal_crp());
        document.load_textures(crate::textures::test_support::catalog());

        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 1);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}))["structuredContent"].clone();
        assert_eq!(context["revision"], 0);
        assert_eq!(context["can_undo"], false);
        let imported = tool(
            3,
            "import_object_path",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 0,
                "glb_path": path,
                "position": [12, 4, 9],
                "rotation_degrees": [0, 90, 0],
                "split": {"max_groups": 2},
            }),
        )["structuredContent"]
            .clone();
        assert_eq!(imported["revision"], 1, "{imported:#}");
        assert_eq!(
            imported["split_plan"]["groups"].as_array().unwrap().len(),
            2
        );
        let tags: Vec<u32> = serde_json::from_value(imported["asset_tags"].clone()).unwrap();
        let ids: Vec<usize> = serde_json::from_value(imported["placement_ids"].clone()).unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(ids.len(), 2);
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.imports().len(), 2);
            assert_eq!(document.objects().count(), 2);
            assert_eq!(document.objects().count(), ids.len());
            assert!(
                ids.iter()
                    .all(|&id| !document.object_textures(id).unwrap().is_empty())
            );
            assert!(document.has_unsaved_changes());
        }

        {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            document.undo();
            assert_eq!(document.revision(), 2);
            assert!(document.imports().is_empty());
            assert_eq!(document.objects().count(), 0);
            assert!(!document.has_unsaved_changes());
        }
        let redone = tool(
            4,
            "redo",
            json!({
                "document_id": context["document_id"],
                "expected_revision": 2,
            }),
        );
        assert_ne!(redone["isError"], true, "{redone:#}");
        assert_eq!(
            redone["structuredContent"],
            json!({
                "document_id": context["document_id"],
                "revision": 3,
                "changed": true,
                "can_undo": true,
                "can_redo": false,
            })
        );
        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(document.imports().len(), 2);
        assert_eq!(document.objects().count(), 2);
        assert!(
            ids.iter()
                .all(|&id| !document.object_textures(id).unwrap().is_empty())
        );
        assert_eq!(document.revision(), 3);
        assert!(document.has_unsaved_changes());
        drop(active);
        pump.join().unwrap();
    }

    #[test]
    fn queued_history_request_rejects_document_replacement_over_http() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "undo",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": 1,
                            },
                        },
                    }),
                    Duration::from_secs(5),
                )
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !endpoint.has_pending_history() {
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued history request"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let mut replacement = crate::textures::test_support::document(std::path::Path::new(""));
        replacement
            .edit_object(0, ObjectEdit::Move([9.0, 8.0, 7.0]))
            .unwrap();
        let replacement_id = Document::context(Some(&replacement)).document_id.unwrap();
        *shared.lock().unwrap() = Some(replacement);
        let queued = endpoint.take_history_request().unwrap();
        let result = queued.execute(&shared);
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.is::<EditConflict>())
        );
        queued.respond(result);

        let (_, reply) = caller.join().unwrap().unwrap();
        assert_eq!(
            reply["result"]["structuredContent"]["code"], "conflict",
            "{reply:#}"
        );
        let active = shared.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(
            Document::context(Some(document)).document_id,
            Some(replacement_id)
        );
        assert_eq!(document.revision(), 1);
        assert!(document.can_undo());
        assert!(!document.can_redo());
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [9.0, 8.0, 7.0]
        );
        assert!(document.has_unsaved_changes());
    }

    #[test]
    fn history_execution_rechecks_cancellation_after_acquiring_the_document_lock() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let cancelled = Arc::new(AtomicBool::new(false));
        let (command, _receive) = history_command_for_test(HistoryAction::Undo, document_id, 1, {
            let cancelled = cancelled.clone();
            Arc::new(move || cancelled.load(Ordering::SeqCst))
        });
        let locked = shared.lock().expect("editor state");
        let (started_send, started) = std::sync::mpsc::channel();
        let executing = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                started_send.send(()).unwrap();
                command.execute(&shared)
            })
        };
        started.recv().unwrap();
        cancelled.store(true, Ordering::SeqCst);
        drop(locked);

        let error = executing.join().unwrap().unwrap_err();
        assert!(error.is::<HistoryCancelled>(), "{error:#}");
        let active = shared.lock().expect("editor state");
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), 1);
        assert!(document.can_undo());
        assert!(!document.can_redo());
    }

    #[test]
    fn history_execution_rechecks_a_closed_receiver_after_acquiring_the_document_lock() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let (command, receive) =
            history_command_for_test(HistoryAction::Undo, document_id, 1, Arc::new(|| false));
        let locked = shared.lock().expect("editor state");
        let (started_send, started) = std::sync::mpsc::channel();
        let executing = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                started_send.send(()).unwrap();
                command.execute(&shared)
            })
        };
        started.recv().unwrap();
        drop(receive);
        drop(locked);

        let error = executing.join().unwrap().unwrap_err();
        assert!(error.is::<HistoryCancelled>(), "{error:#}");
        let active = shared.lock().expect("editor state");
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), 1);
        assert!(document.can_undo());
        assert!(!document.can_redo());
    }

    #[test]
    fn cancelled_history_request_frees_the_queue_without_dropping_the_handler() {
        let pending: PendingHistory = Default::default();
        let (command, receive) = history_command_for_test(
            HistoryAction::Undo,
            "document".to_owned(),
            0,
            Arc::new(|| false),
        );
        let (cancel_send, cancel_receive) = tokio::sync::oneshot::channel::<()>();
        let dispatched = {
            let pending = pending.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(dispatch_history(
                    pending,
                    Default::default(),
                    command,
                    receive,
                    async {
                        let _ = cancel_receive.await;
                    },
                ))
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let queued = pending.lock().expect("editor state");
            if let Some(queued) = queued.as_ref() {
                assert!(!queued.result.is_closed());
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued history request"
            );
            drop(queued);
            std::thread::sleep(Duration::from_millis(2));
        }
        cancel_send.send(()).unwrap();
        let result = dispatched.join().unwrap();
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "cancelled",
            "{result:#?}"
        );
        assert!(pending.lock().expect("editor state").is_none());
    }

    #[test]
    fn cancelled_ui_request_frees_the_queue_without_dropping_the_handler() {
        let pending: PendingUi = Default::default();
        let (command, receive) = ui_command_for_test(UiCommandKind::ListTracks, Arc::new(|| false));
        let (cancel_send, cancel_receive) = tokio::sync::oneshot::channel::<()>();
        let dispatched = {
            let pending = pending.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(dispatch_ui(
                    pending,
                    Default::default(),
                    command,
                    receive,
                    async {
                        let _ = cancel_receive.await;
                    },
                    "cannot_list_tracks",
                ))
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let queued = pending.lock().expect("editor state");
            if queued.is_some() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued UI request"
            );
            drop(queued);
            std::thread::sleep(Duration::from_millis(2));
        }
        cancel_send.send(()).unwrap();
        let result = dispatched.join().unwrap();
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "cancelled",
            "{result:#?}"
        );
        assert!(pending.lock().expect("editor state").is_none());
    }

    #[test]
    fn ui_dispatch_rejects_a_second_command_while_one_is_queued() {
        let pending: PendingUi = Default::default();
        let (queued, _queued_receive) =
            ui_command_for_test(UiCommandKind::ListTracks, Arc::new(|| false));
        *pending.lock().expect("editor state") = Some(queued);
        let (command, receive) = ui_command_for_test(UiCommandKind::ListTracks, Arc::new(|| false));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(dispatch_ui(
            pending.clone(),
            Default::default(),
            command,
            receive,
            async {},
            "cannot_list_tracks",
        ));
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "editor_busy",
            "{result:#?}"
        );
        assert!(pending.lock().expect("editor state").is_some());
    }

    #[test]
    fn cancellation_notification_discards_a_queued_history_request() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let (host, session) = open_session(&endpoint, Duration::from_secs(5));
        let caller = {
            let host = host.clone();
            let session = session.clone();
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                        "params": {
                            "name": "undo",
                            "arguments": {
                                "document_id": document_id,
                                "expected_revision": 1,
                            },
                        },
                    }),
                    Duration::from_secs(2),
                )
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !endpoint.has_pending_history() {
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for a queued history request"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        send_http(
            &host,
            &session,
            json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": { "requestId": 3, "reason": "test cancellation" },
            }),
            Duration::from_secs(5),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while endpoint.has_pending_history() {
            assert!(
                std::time::Instant::now() < deadline,
                "Cancelled history request was not discarded"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let _ = caller.join().unwrap();
        let active = shared.lock().expect("editor state");
        let document = active.as_ref().unwrap();
        assert_eq!(document.revision(), 1);
        assert!(document.can_undo());
        assert!(!document.can_redo());
    }

    fn connect(
        endpoint: &Endpoint,
    ) -> impl Fn(u32, &str, serde_json::Value) -> serde_json::Value + '_ {
        connect_with_timeout(endpoint, Duration::from_secs(5))
    }

    fn send_http(
        host: &str,
        session: &str,
        request: serde_json::Value,
        timeout: Duration,
    ) -> std::io::Result<(String, serde_json::Value)> {
        let mut stream = TcpStream::connect(host)?;
        stream.set_read_timeout(Some(timeout))?;
        let body = request.to_string();
        let length = body.len();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n{session}Connection: close\r\n\r\n{body}"
        )?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        let (headers, body) = reply
            .split_once("\r\n\r\n")
            .ok_or_else(|| std::io::Error::other("Malformed HTTP response"))?;
        if !(headers.starts_with("HTTP/1.1 200 ") || headers.starts_with("HTTP/1.1 202 ")) {
            return Err(std::io::Error::other(reply));
        }
        let mut bytes = Vec::new();
        let mut chunks = body;
        if headers
            .lines()
            .any(|line| line.eq_ignore_ascii_case("transfer-encoding: chunked"))
        {
            loop {
                let (size, chunk) = chunks.split_once("\r\n").unwrap();
                let size = usize::from_str_radix(size, 16).unwrap();
                if size == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk.as_bytes()[..size]);
                chunks = &chunk[size + 2..];
            }
        } else {
            bytes.extend_from_slice(body.as_bytes());
        }
        let data = if bytes.is_empty() {
            serde_json::Value::Null
        } else if headers
            .lines()
            .any(|line| line.starts_with("content-type: text/event-stream"))
        {
            let events = std::str::from_utf8(&bytes).unwrap();
            events
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .find_map(|event| serde_json::from_str(event).ok())
                .unwrap_or(serde_json::Value::Null)
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        Ok((headers.to_owned(), data))
    }

    fn open_session(endpoint: &Endpoint, timeout: Duration) -> (String, String) {
        let host = endpoint
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/mcp")
            .to_owned();
        let (headers, initialized) = send_http(
            &host,
            "",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-11-25", "capabilities": {},
                            "clientInfo": { "name": "test", "version": "1" } }
            }),
            timeout,
        )
        .unwrap();
        let session_id = headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case("mcp-session-id"))
            .unwrap()
            .1
            .trim();
        let version = initialized["result"]["protocolVersion"].as_str().unwrap();
        let session =
            format!("Mcp-Session-Id: {session_id}\r\nMcp-Protocol-Version: {version}\r\n");
        send_http(
            &host,
            &session,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            timeout,
        )
        .unwrap();
        (host, session)
    }

    fn connect_with_timeout(
        endpoint: &Endpoint,
        timeout: Duration,
    ) -> impl Fn(u32, &str, serde_json::Value) -> serde_json::Value + '_ {
        let (host, session) = open_session(endpoint, timeout);
        move |id, method, params| {
            send_http(
                &host,
                &session,
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
                timeout,
            )
            .unwrap()
            .1
        }
    }

    #[test]
    fn readme_object_transform_examples_replay_over_http() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::transform_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 4);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let context = |id| structured(id, "get_editor_context", json!({}));

        let tools = call(2, "tools/list", json!({}));
        for (name, extra) in [
            ("scale_object", Some("scale")),
            ("duplicate_object", Some("offset")),
            ("snap_object_to_ground", None),
        ] {
            let tool = tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap_or_else(|| panic!("{name} is not discoverable: {tools:#}"));
            let schema = &tool["inputSchema"];
            let required = schema["required"].as_array().unwrap();
            for field in ["document_id", "expected_revision", "object_id"] {
                assert!(
                    required.iter().any(|required| required == field),
                    "{name} does not require {field}: {schema:#}"
                );
                assert!(
                    schema["properties"][field].is_object(),
                    "{name}: {schema:#}"
                );
            }
            if let Some(extra) = extra {
                assert!(
                    schema["properties"][extra].is_object(),
                    "{name} has no {extra}: {schema:#}"
                );
            }
        }
        let snap_schema = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "snap_object_to_ground")
            .unwrap();
        let snap_required = snap_schema["inputSchema"]["required"].as_array().unwrap();
        assert_eq!(snap_required.len(), 3);

        let target = |revision| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_id": 0,
            })
        };
        let mut scale = target(0);
        scale["scale"] = json!([2.0, 1.0, 0.5]);
        let scaled = structured(3, "scale_object", scale.clone());
        assert_eq!(scaled["revision"], 1, "{scaled:#}");
        assert_eq!(scaled["changed"], true);
        assert_eq!(scaled["object_ids"], json!([0, 1]));
        assert_eq!(scaled["placements"].as_array().unwrap().len(), 2);
        for placement in scaled["placements"].as_array().unwrap() {
            assert_eq!(placement["scale"], json!([2.0, 1.0, 0.5]));
            let expected_x = if placement["object_id"].as_u64() == Some(0) {
                0.0
            } else {
                4.0
            };
            assert_eq!(placement["position"], json!([expected_x, 10.0, 0.0]));
        }

        let stale_revision = tool(4, "scale_object", scale.clone());
        assert_eq!(
            stale_revision["structuredContent"]["code"], "conflict",
            "{stale_revision:#}"
        );
        let mut stale_document = target(1);
        stale_document["document_id"] = json!("00000000-0000-0000-0000-000000000000");
        stale_document["scale"] = json!([2.0, 1.0, 0.5]);
        let stale = tool(5, "scale_object", stale_document);
        assert_eq!(stale["structuredContent"]["code"], "conflict", "{stale:#}");

        let mut unchanged_scale = target(1);
        unchanged_scale["scale"] = json!([2.0, 1.0, 0.5]);
        let unchanged = structured(6, "scale_object", unchanged_scale);
        assert_eq!(unchanged["revision"], 1);
        assert_eq!(unchanged["changed"], false);

        let mut duplicate = target(1);
        duplicate["offset"] = json!([12.0, 0.0, -3.0]);
        let duplicated = structured(7, "duplicate_object", duplicate);
        assert_eq!(duplicated["revision"], 2, "{duplicated:#}");
        assert_eq!(duplicated["changed"], true);
        assert_eq!(duplicated["object_ids"], json!([2, 3]));
        assert_eq!(duplicated["model_group"], 2);
        for (index, placement) in duplicated["placements"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let target_x = [0.0, 4.0][index];
            assert_eq!(placement["position"], json!([target_x + 12.0, 10.0, -3.0]));
            assert_eq!(placement["scale"], json!([2.0, 1.0, 0.5]));
        }
        let clone_placements = duplicated["placements"].clone();

        let duplicate_target = |revision| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
            })
        };
        let undo_duplicate = structured(8, "undo", duplicate_target(2));
        assert_eq!(undo_duplicate["revision"], 3);
        assert_eq!(undo_duplicate["changed"], true);
        let hidden = structured(9, "list_objects", json!({}));
        assert_eq!(hidden["objects"].as_array().unwrap().len(), 2);
        assert!(
            hidden["objects"]
                .as_array()
                .unwrap()
                .iter()
                .all(|object| object["id"] != 2 && object["id"] != 3)
        );
        let redo_duplicate = structured(10, "redo", duplicate_target(3));
        assert_eq!(redo_duplicate["revision"], 4);
        let restored = structured(11, "list_objects", json!({}));
        let restored_clones: Vec<_> = restored["objects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|object| object["id"] == 2 || object["id"] == 3)
            .cloned()
            .collect();
        assert_eq!(restored_clones.len(), 2);
        for (index, object) in restored_clones.iter().enumerate() {
            assert_eq!(object["position"], clone_placements[index]["position"]);
            assert_eq!(
                object["rotation_degrees"],
                clone_placements[index]["rotation_degrees"]
            );
        }

        let snapped = structured(12, "snap_object_to_ground", target(4));
        assert_eq!(snapped["revision"], 5, "{snapped:#}");
        assert_eq!(snapped["changed"], true);
        assert_eq!(snapped["object_ids"], json!([0, 1]));
        assert_eq!(snapped["contact_height"], 2.5);
        assert_eq!(snapped["article_id"], 0);
        for (index, placement) in snapped["placements"].as_array().unwrap().iter().enumerate() {
            let expected_x = [0.0, 4.0][index];
            assert_eq!(placement["position"], json!([expected_x, 22.5, 0.0]));
            assert_eq!(placement["scale"], json!([2.0, 1.0, 0.5]));
        }
        let snapped_placements = snapped["placements"].clone();

        let noop = structured(13, "snap_object_to_ground", target(5));
        assert_eq!(noop["revision"], 5);
        assert_eq!(noop["changed"], false);
        assert_eq!(noop["placements"], snapped_placements);

        let undo_snap = structured(14, "undo", duplicate_target(5));
        assert_eq!(undo_snap["revision"], 6);
        let unsnapped = structured(15, "list_objects", json!({}));
        for object in unsnapped["objects"].as_array().unwrap() {
            if object["id"].as_u64() == Some(0) || object["id"].as_u64() == Some(1) {
                let expected_x = if object["id"].as_u64() == Some(0) {
                    0.0
                } else {
                    4.0
                };
                assert_eq!(object["position"], json!([expected_x, 10.0, 0.0]));
            }
        }
        let redo_snap = structured(16, "redo", duplicate_target(6));
        assert_eq!(redo_snap["revision"], 7);
        let resnapped = structured(17, "list_objects", json!({}));
        for object in resnapped["objects"].as_array().unwrap() {
            if object["id"].as_u64() == Some(0) || object["id"].as_u64() == Some(1) {
                let expected_x = if object["id"].as_u64() == Some(0) {
                    0.0
                } else {
                    4.0
                };
                assert_eq!(object["position"], json!([expected_x, 22.5, 0.0]));
            }
        }

        // Invalid operations and stale targets leave revision, history,
        // placements and selection untouched.
        let before_invalid = structured(18, "list_objects", json!({}));
        let before_context = context(19);
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.history_depths(),
                document.selected_object_id,
                document
                    .objects()
                    .map(|object| {
                        (
                            object.id,
                            object.transform,
                            object.placement().scale,
                            object.model_group,
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let before_snapshot = snapshot();
        let mut invalid_scale = target(7);
        invalid_scale["scale"] = json!([0.0, 1.0, 1.0]);
        let invalid_scale = tool(20, "scale_object", invalid_scale);
        assert_eq!(
            invalid_scale["structuredContent"]["code"], "invalid_scale",
            "{invalid_scale:#}"
        );
        let mut invalid_duplicate = target(7);
        invalid_duplicate["object_id"] = json!(99);
        let invalid_duplicate = tool(21, "duplicate_object", invalid_duplicate);
        assert_eq!(
            invalid_duplicate["structuredContent"]["code"], "invalid_object",
            "{invalid_duplicate:#}"
        );
        let mut missing = target(7);
        missing["object_id"] = json!(99);
        let missing = tool(22, "snap_object_to_ground", missing);
        assert_eq!(
            missing["structuredContent"]["code"], "invalid_object",
            "{missing:#}"
        );
        assert_eq!(structured(23, "list_objects", json!({})), before_invalid);
        let after_context = context(24);
        assert_eq!(after_context["revision"], 7);
        assert_eq!(after_context["can_undo"], before_context["can_undo"]);
        assert_eq!(after_context["can_redo"], before_context["can_redo"]);
        assert_eq!(snapshot(), before_snapshot);
        let selected = structured(25, "get_selected_object", json!({}));
        assert_eq!(selected["selected_object"]["id"], 1);

        pump.join().unwrap();
    }

    #[test]
    fn readme_mesh_edit_examples_replay_over_http() {
        let source = tempfile::tempdir().unwrap();
        let mut fixture = crate::document::tests::shared_mesh_fixture(source.path());
        fixture.selected_object_id = Some(1);
        let document_id = Document::context(Some(&fixture)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(fixture)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 2);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let inspect = |revision: u64, object_id: usize, section: &str, offset: u64, limit: u64| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_id": object_id,
                "section": section,
                "offset": offset,
                "limit": limit,
            })
        };
        let write = |revision: u64, operations: serde_json::Value| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_id": 0,
                "mesh_id": 0,
                "operations": operations,
            })
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
            )
        };

        // Discovery: the typed tool exposes the common contract and both modes.
        let tools = call(2, "tools/list", json!({}));
        let mesh_tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "edit_mesh")
            .unwrap_or_else(|| panic!("edit_mesh is not discoverable: {tools:#}"));
        let schema = &mesh_tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{schema:#}");
        let required = schema["required"].as_array().unwrap();
        for field in ["document_id", "expected_revision", "object_id"] {
            assert!(
                required.iter().any(|required| required == field),
                "edit_mesh does not require {field}: {schema:#}"
            );
            assert!(
                schema["properties"][field].is_object(),
                "edit_mesh has no {field}: {schema:#}"
            );
        }
        for field in ["section", "offset", "limit", "mesh_id", "operations"] {
            assert!(
                schema["properties"][field].is_object(),
                "edit_mesh has no {field}: {schema:#}"
            );
        }
        let operations_schema = &schema["properties"]["operations"]["items"];
        let operation_schema = match operations_schema["$ref"].as_str() {
            Some(reference) => {
                let name = reference.rsplit('/').next().unwrap();
                &schema["$defs"][name]
            }
            None => operations_schema,
        };
        let variants = operation_schema["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("operations are not typed: {schema:#}"));
        assert_eq!(variants.len(), 4, "{schema:#}");
        for kind in [
            "move_vertex",
            "add_triangle",
            "replace_triangle",
            "remove_triangle",
        ] {
            assert!(
                variants
                    .iter()
                    .any(|variant| variant["properties"]["kind"]["const"] == kind),
                "missing operation {kind}: {schema:#}"
            );
        }

        let context = structured(3, "get_editor_context", json!({}));
        assert_eq!(context["revision"], 0);
        let original = snapshot();

        // Inspect mode pages the placement without changing editor state.
        let inspected = structured(4, "edit_mesh", inspect(0, 0, "polygons", 0, 1));
        assert_eq!(inspected["document_id"], json!(document_id));
        assert_eq!(inspected["track_id"], "coastal");
        assert_eq!(inspected["revision"], 0);
        assert_eq!(inspected["mode"], "inspect");
        assert_eq!(inspected["object_id"], 0);
        assert_eq!(inspected["asset_tag"], 1213416781);
        assert_eq!(inspected["coordinate_space"], "asset_local_metres");
        assert_eq!(inspected["section"], "polygons");
        assert_eq!(inspected["offset"], 0);
        assert_eq!(inspected["limit"], 1);
        assert_eq!(inspected["total"], 2);
        assert_eq!(inspected["next_offset"], 1);
        assert_eq!(inspected["max_limit"], MAX_MESH_PAGE_ENTRIES);
        assert_eq!(inspected["max_bytes"], MAX_MESH_PAGE_BYTES);
        assert_eq!(
            inspected["entries"],
            json!([{
                "mesh_id": 0,
                "polygon_id": 0,
                "vertex_ids": [0, 1, 2],
                "uvs": [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]],
                "material": 0,
                "texture": "mesh",
                "primitive_id": 0,
            }])
        );
        assert_eq!(
            inspected["capabilities"],
            json!({
                "write": true,
                "operations": [
                    "move_vertex",
                    "add_triangle",
                    "replace_triangle",
                    "remove_triangle",
                ],
            })
        );
        assert_eq!(
            inspected["limits"],
            json!({
                "max_operations": MAX_MESH_OPERATIONS,
                "max_vertices": MAX_MESH_VERTICES,
                "max_polygons": MAX_MESH_POLYGONS,
                "max_primitives": MAX_MESH_PRIMITIVES,
                "max_coordinate": MAX_MESH_COORDINATE,
                "max_page_entries": MAX_MESH_PAGE_ENTRIES,
                "max_page_bytes": MAX_MESH_PAGE_BYTES,
            })
        );
        assert_eq!(
            inspected["totals"],
            json!({"meshes": 1, "vertices": 4, "polygons": 2, "corners": 6})
        );

        let first_vertices = structured(5, "edit_mesh", inspect(0, 0, "vertices", 0, 2));
        assert_eq!(
            first_vertices["entries"],
            json!([
                {"mesh_id": 0, "vertex_id": 0, "position": [0.0, 0.0, 0.0]},
                {"mesh_id": 0, "vertex_id": 1, "position": [2.0, 0.0, 0.0]},
            ])
        );
        assert_eq!(first_vertices["next_offset"], 2);
        let second_vertices = structured(6, "edit_mesh", inspect(0, 0, "vertices", 2, 2));
        assert_eq!(
            second_vertices["entries"],
            json!([
                {"mesh_id": 0, "vertex_id": 2, "position": [0.0, 0.0, 2.0]},
                {"mesh_id": 0, "vertex_id": 3, "position": [2.0, 0.0, 2.0]},
            ])
        );
        assert_eq!(second_vertices["next_offset"], serde_json::Value::Null);
        let original_polygons = structured(7, "edit_mesh", inspect(0, 0, "polygons", 0, 2));
        assert_eq!(original_polygons["entries"].as_array().unwrap().len(), 2);

        // Stale document and revision contexts are rejected first.
        let mut stale_document = inspect(0, 0, "vertices", 0, 1);
        stale_document["document_id"] = json!("00000000-0000-0000-0000-000000000000");
        let stale_document = tool(8, "edit_mesh", stale_document);
        assert_eq!(
            stale_document["structuredContent"]["code"], "conflict",
            "{stale_document:#}"
        );
        let stale_revision = tool(9, "edit_mesh", inspect(99, 0, "vertices", 0, 1));
        assert_eq!(
            stale_revision["structuredContent"]["code"], "conflict",
            "{stale_revision:#}"
        );

        // A zero-distance move and an empty batch are successful no-ops.
        let noop = structured(
            10,
            "edit_mesh",
            write(
                0,
                json!([{"kind": "move_vertex", "vertex_id": 0, "position": [0.0, 0.0, 0.0]}]),
            ),
        );
        assert_eq!(noop["revision"], 0);
        assert_eq!(noop["changed"], false);
        assert!(noop.get("asset").is_none(), "{noop:#}");
        assert_eq!(snapshot(), original);
        let empty = structured(11, "edit_mesh", write(0, json!([])));
        assert_eq!(empty["changed"], false);
        assert_eq!(snapshot(), original);

        // README write example: one absolute move and one triangle replacement.
        let written = structured(
            12,
            "edit_mesh",
            write(
                0,
                json!([
                    {"kind": "move_vertex", "vertex_id": 0, "position": [0.0, 2.0, 0.0]},
                    {
                        "kind": "replace_triangle",
                        "polygon_id": 1,
                        "vertex_ids": [1, 3, 0],
                        "material": 0,
                        "uvs": [[0.25, 0.5], [0.5, 0.75], [0.75, 1.0]],
                    },
                ]),
            ),
        );
        assert_eq!(written["document_id"], json!(document_id));
        assert_eq!(written["track_id"], "coastal");
        assert_eq!(written["mode"], "write");
        assert_eq!(written["revision"], 1);
        assert_eq!(written["object_id"], 0);
        assert_eq!(written["mesh_id"], 0);
        assert_eq!(written["changed"], true);
        assert_eq!(written["moved_vertices"], 1);
        assert_eq!(written["added_polygons"], 0);
        assert_eq!(written["replaced_polygons"], 1);
        assert_eq!(written["removed_polygons"], 0);
        assert_eq!(
            written["asset"],
            json!({
                "tag": 808464457,
                "name": "Shared mesh",
                "vertices": 4,
                "polygons": 2,
                "primitives": 1,
            })
        );
        let edited = snapshot();
        assert_eq!(edited.0, 1);
        assert_eq!(edited.1, (1, 0));
        assert_eq!(edited.2, Some(1));
        assert!(edited.3);
        assert_ne!(edited.4, original.4);
        assert_ne!(edited.5, original.5);

        let edited_vertices = structured(13, "edit_mesh", inspect(1, 0, "vertices", 0, 1));
        assert_eq!(
            edited_vertices["entries"],
            json!([{"mesh_id": 0, "vertex_id": 0, "position": [0.0, 2.0, 0.0]}])
        );
        let edited_polygon = structured(14, "edit_mesh", inspect(1, 0, "polygons", 1, 1));
        assert_eq!(
            edited_polygon["entries"],
            json!([{
                "mesh_id": 0,
                "polygon_id": 1,
                "vertex_ids": [1, 3, 0],
                "uvs": [[0.25, 0.5], [0.5, 0.75], [0.75, 1.0]],
                "material": 0,
                "texture": "mesh",
                "primitive_id": 0,
            }])
        );

        // Only the addressed placement changed; the sibling still shares the
        // original article and pages identically.
        let sibling = structured(15, "edit_mesh", inspect(1, 1, "polygons", 0, 2));
        assert_eq!(sibling["entries"], original_polygons["entries"]);
        let stale_page = tool(16, "edit_mesh", inspect(0, 0, "vertices", 0, 1));
        assert_eq!(
            stale_page["structuredContent"]["code"], "conflict",
            "{stale_page:#}"
        );
        let stale_write = tool(
            17,
            "edit_mesh",
            write(
                0,
                json!([{"kind": "move_vertex", "vertex_id": 1, "position": [3.0, 0.0, 0.0]}]),
            ),
        );
        assert_eq!(
            stale_write["structuredContent"]["code"], "conflict",
            "{stale_write:#}"
        );

        // One undo entry restores the original scene and geometry bytes.
        let undone = structured(
            18,
            "undo",
            json!({"document_id": document_id, "expected_revision": 1}),
        );
        assert_eq!(undone["revision"], 2);
        assert_eq!(undone["changed"], true);
        let reverted = snapshot();
        assert_eq!(reverted.0, 2);
        assert_eq!(reverted.1, (0, 1));
        assert_eq!(reverted.2, Some(1));
        assert!(!reverted.3);
        assert_eq!(reverted.4, original.4);
        assert_eq!(reverted.5, original.5);
        let reverted_pages = structured(19, "edit_mesh", inspect(2, 0, "polygons", 0, 2));
        assert_eq!(reverted_pages["entries"], original_polygons["entries"]);

        // Redo reinstates the same asset version and exact edited bytes.
        let redone = structured(
            20,
            "redo",
            json!({"document_id": document_id, "expected_revision": 2}),
        );
        assert_eq!(redone["revision"], 3);
        let reinstated = snapshot();
        assert_eq!(reinstated.0, 3);
        assert_eq!(reinstated.1, (1, 0));
        assert_eq!(reinstated.2, Some(1));
        assert!(reinstated.3);
        assert_eq!(reinstated.4, edited.4);
        assert_eq!(reinstated.5, edited.5);
        let redone_polygon = structured(21, "edit_mesh", inspect(3, 0, "polygons", 1, 1));
        assert_eq!(redone_polygon["entries"], edited_polygon["entries"]);
        let redone_vertices = structured(22, "edit_mesh", inspect(3, 0, "vertices", 0, 4));
        assert_eq!(redone_vertices["entries"].as_array().unwrap().len(), 4);

        // Every rejection leaves revision, history, selection, dirty state,
        // assets and bytes untouched.
        let before_invalid = snapshot();
        let before_context = structured(23, "get_editor_context", json!({}));

        let unknown = tool(24, "edit_mesh", inspect(3, 99, "meshes", 0, 1));
        assert_eq!(
            unknown["structuredContent"]["code"], "invalid_object",
            "{unknown:#}"
        );
        assert_eq!(unknown["structuredContent"]["object_id"], 99);
        let bad_mesh = tool(
            25,
            "edit_mesh",
            json!({
                "document_id": document_id,
                "expected_revision": 3,
                "object_id": 0,
                "mesh_id": 99,
                "operations": [{"kind": "move_vertex", "vertex_id": 0, "position": [1.0, 0.0, 0.0]}],
            }),
        );
        assert_eq!(
            bad_mesh["structuredContent"]["code"], "invalid_reference",
            "{bad_mesh:#}"
        );
        assert_eq!(bad_mesh["structuredContent"]["reason"], "mesh_id");
        let bad_vertex = tool(
            26,
            "edit_mesh",
            write(
                3,
                json!([{"kind": "move_vertex", "vertex_id": 99, "position": [1.0, 0.0, 0.0]}]),
            ),
        );
        assert_eq!(
            bad_vertex["structuredContent"]["code"], "invalid_reference",
            "{bad_vertex:#}"
        );
        assert_eq!(bad_vertex["structuredContent"]["reason"], "vertex_id");
        assert_eq!(bad_vertex["structuredContent"]["vertex_id"], 99);
        let bad_polygon = tool(
            27,
            "edit_mesh",
            write(3, json!([{"kind": "remove_triangle", "polygon_id": 99}])),
        );
        assert_eq!(
            bad_polygon["structuredContent"]["code"], "invalid_reference",
            "{bad_polygon:#}"
        );
        assert_eq!(bad_polygon["structuredContent"]["reason"], "polygon_id");
        let bad_material = tool(
            28,
            "edit_mesh",
            write(
                3,
                json!([{
                    "kind": "add_triangle",
                    "vertex_ids": [0, 1, 2],
                    "material": 99,
                    "uvs": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                }]),
            ),
        );
        assert_eq!(
            bad_material["structuredContent"]["code"], "invalid_reference",
            "{bad_material:#}"
        );
        assert_eq!(bad_material["structuredContent"]["reason"], "material");
        let duplicate = tool(
            29,
            "edit_mesh",
            write(
                3,
                json!([
                    {"kind": "move_vertex", "vertex_id": 1, "position": [3.0, 0.0, 0.0]},
                    {"kind": "move_vertex", "vertex_id": 1, "position": [4.0, 0.0, 0.0]},
                ]),
            ),
        );
        assert_eq!(
            duplicate["structuredContent"]["code"], "duplicate_target",
            "{duplicate:#}"
        );
        assert_eq!(duplicate["structuredContent"]["vertex_id"], 1);
        let degenerate = tool(
            30,
            "edit_mesh",
            write(
                3,
                json!([{
                    "kind": "add_triangle",
                    "vertex_ids": [0, 0, 1],
                    "material": 0,
                    "uvs": [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                }]),
            ),
        );
        assert_eq!(
            degenerate["structuredContent"]["code"], "degenerate_triangle",
            "{degenerate:#}"
        );
        assert_eq!(
            degenerate["structuredContent"]["reason"],
            "duplicate_vertex"
        );
        assert_eq!(degenerate["structuredContent"]["operation"], "add_triangle");
        let empty_mesh = tool(
            31,
            "edit_mesh",
            write(
                3,
                json!([
                    {"kind": "remove_triangle", "polygon_id": 0},
                    {"kind": "remove_triangle", "polygon_id": 1},
                ]),
            ),
        );
        assert_eq!(
            empty_mesh["structuredContent"]["code"], "empty_mesh",
            "{empty_mesh:#}"
        );
        assert_eq!(empty_mesh["structuredContent"]["reason"], "last_triangle");
        let bounded = tool(
            32,
            "edit_mesh",
            write(
                3,
                json!([{"kind": "move_vertex", "vertex_id": 0, "position": [100000.5, 0.0, 0.0]}]),
            ),
        );
        assert_eq!(
            bounded["structuredContent"]["code"], "invalid_attribute",
            "{bounded:#}"
        );
        assert_eq!(bounded["structuredContent"]["reason"], "position");
        let too_many: Vec<_> = (0..=MAX_MESH_OPERATIONS)
            .map(|_| json!({"kind": "move_vertex", "vertex_id": 0, "position": [1.0, 0.0, 0.0]}))
            .collect();
        let budget = tool(33, "edit_mesh", write(3, json!(too_many)));
        assert_eq!(
            budget["structuredContent"]["code"], "limit_exceeded",
            "{budget:#}"
        );
        assert_eq!(budget["structuredContent"]["limit"], "operations");
        assert_eq!(
            budget["structuredContent"]["max"],
            MAX_MESH_OPERATIONS as u64
        );

        let bad_section = tool(34, "edit_mesh", inspect(3, 0, "edges", 0, 1));
        assert_eq!(
            bad_section["structuredContent"]["code"], "invalid_section",
            "{bad_section:#}"
        );
        let missing_mode = tool(
            35,
            "edit_mesh",
            json!({
                "document_id": document_id,
                "expected_revision": 3,
                "object_id": 0,
            }),
        );
        assert_eq!(
            missing_mode["structuredContent"]["code"], "invalid_request",
            "{missing_mode:#}"
        );
        let bad_offset = tool(36, "edit_mesh", inspect(3, 0, "vertices", 99, 1));
        assert_eq!(
            bad_offset["structuredContent"]["code"], "invalid_bounds",
            "{bad_offset:#}"
        );
        let zero_limit = tool(37, "edit_mesh", inspect(3, 0, "vertices", 0, 0));
        assert_eq!(
            zero_limit["structuredContent"]["code"], "invalid_bounds",
            "{zero_limit:#}"
        );
        let page_limit = tool(38, "edit_mesh", inspect(3, 0, "vertices", 0, 257));
        assert_eq!(
            page_limit["structuredContent"]["code"], "limit_exceeded",
            "{page_limit:#}"
        );
        assert_eq!(page_limit["structuredContent"]["limit"], "page_entries");

        assert_eq!(snapshot(), before_invalid);
        let after_context = structured(39, "get_editor_context", json!({}));
        assert_eq!(after_context["revision"], before_context["revision"]);
        assert_eq!(after_context["can_undo"], before_context["can_undo"]);
        assert_eq!(after_context["can_redo"], before_context["can_redo"]);

        pump.join().unwrap();
    }

    #[test]
    fn readme_surface_tool_examples_replay_over_http() {
        let source = tempfile::tempdir().unwrap();
        let mut fixture = crate::document::tests::surface_fixture(source.path());
        fixture.selected_object_id = Some(1);
        let document_id = Document::context(Some(&fixture)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(fixture)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 6);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let textures = |object_id: usize| {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            document
                .object_textures(object_id)
                .unwrap()
                .into_iter()
                .map(|texture| texture.name.to_owned())
                .collect::<Vec<_>>()
        };
        let polygons = |object_id: usize| {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            document.inspect_mesh(object_id).unwrap().meshes[0]
                .polygons
                .clone()
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            let names = |object_id: usize| {
                document
                    .object_textures(object_id)
                    .unwrap()
                    .into_iter()
                    .map(|texture| texture.name.to_owned())
                    .collect::<Vec<_>>()
            };
            (
                document.revision(),
                document.history_lengths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
                document.texture_preview("othr").unwrap().rgba.to_vec(),
                names(0),
                names(1),
            )
        };
        let definition = |schema: &Value, value: &Value| -> Value {
            match value["$ref"].as_str() {
                Some(reference) => {
                    let name = reference.rsplit('/').next().unwrap();
                    schema["$defs"][name].clone()
                }
                None => value.clone(),
            }
        };
        let limits = json!({
            "max_uv_edits": MAX_UV_EDITS,
            "max_primitives": MAX_SURFACE_PRIMITIVES,
            "max_material_slots": 65536,
            "max_primitive_vertices": 255,
            "max_primitive_uvs": 255,
            "max_primitive_corners": 4096,
            "corners_per_polygon": 3,
        });

        // Discovery: both tools expose the common contract, the typed target
        // and the bounded corner edit list.
        let tools = call(2, "tools/list", json!({}));
        let tools = tools["result"]["tools"].as_array().unwrap();
        for (name, fields) in [
            (
                "assign_texture",
                &[
                    "document_id",
                    "expected_revision",
                    "object_id",
                    "texture_name",
                    "target",
                ][..],
            ),
            (
                "edit_uv",
                &[
                    "document_id",
                    "expected_revision",
                    "object_id",
                    "mesh_id",
                    "edits",
                ][..],
            ),
        ] {
            let tool = tools
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap_or_else(|| panic!("{name} is not discoverable: {tools:?}"));
            let schema = &tool["inputSchema"];
            assert_eq!(schema["type"], "object", "{schema:#}");
            let required = schema["required"].as_array().unwrap();
            for field in fields {
                assert!(
                    required.iter().any(|required| required == field),
                    "{name} does not require {field}: {schema:#}"
                );
                assert!(
                    schema["properties"][field].is_object(),
                    "{name} has no {field}: {schema:#}"
                );
            }
            assert!(
                tool["description"]
                    .as_str()
                    .unwrap()
                    .contains("multiple_meshes"),
                "{name} does not document the single-mesh limit"
            );
        }
        let assign = tools
            .iter()
            .find(|tool| tool["name"] == "assign_texture")
            .unwrap();
        let target = definition(
            &assign["inputSchema"],
            &assign["inputSchema"]["properties"]["target"],
        );
        let variants = target["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("target is not a typed enum: {target:#}"));
        assert_eq!(variants.len(), 2, "{target:#}");
        let placement = variants
            .iter()
            .find(|variant| variant["properties"]["kind"]["const"] == "placement")
            .unwrap_or_else(|| panic!("missing placement target: {target:#}"));
        assert_eq!(placement["required"], json!(["kind"]));
        let polygon = variants
            .iter()
            .find(|variant| variant["properties"]["kind"]["const"] == "polygon")
            .unwrap_or_else(|| panic!("missing polygon target: {target:#}"));
        for field in ["kind", "mesh_id", "polygon_id"] {
            assert!(
                polygon["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|required| required == field),
                "polygon target does not require {field}: {target:#}"
            );
        }
        let edit = tools.iter().find(|tool| tool["name"] == "edit_uv").unwrap();
        let entry = definition(
            &edit["inputSchema"],
            &edit["inputSchema"]["properties"]["edits"]["items"],
        );
        for field in ["polygon_id", "corner", "uv"] {
            assert!(
                entry["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|required| required == field),
                "edit_uv does not require {field}: {entry:#}"
            );
        }
        assert_eq!(entry["properties"]["uv"]["minItems"], 2);
        assert_eq!(entry["properties"]["uv"]["maxItems"], 2);

        let original = snapshot();
        assert_eq!(original.0, 0);
        assert_eq!(original.1, (0, 0));
        assert_eq!(original.2, Some(1));
        assert!(!original.3);
        assert_eq!(textures(0), ["base", "othr"]);
        assert_eq!(textures(1), ["base", "othr"]);
        let target_polygons = polygons(0);
        let sibling_polygons = polygons(1);

        // README example 1: one undoable whole-placement assignment.
        let assignment = structured(
            3,
            "assign_texture",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_id": 0,
                "texture_name": "othr",
                "target": {"kind": "placement"},
            }),
        );
        assert_eq!(assignment["document_id"], json!(document_id));
        assert_eq!(assignment["track_id"], "coastal");
        assert_eq!(assignment["revision"], 1);
        assert_eq!(assignment["object_id"], 0);
        assert_eq!(assignment["mesh_id"], 0);
        assert_eq!(assignment["target"], json!({"kind": "placement"}));
        assert_eq!(
            assignment["texture"],
            json!({"name": "othr", "index": 1, "has_alpha": false})
        );
        assert_eq!(assignment["changed"], true);
        assert_eq!(assignment["changed_faces"], 2);
        assert_eq!(
            assignment["runs"],
            json!([{
                "source_primitive": 0,
                "material": 1,
                "first_triangle": 0,
                "triangles": 2,
                "polygons": [0, 1],
            }])
        );
        assert_eq!(
            assignment["material_copies"],
            json!([{"slot": 1, "source_slot": 0, "texture": "othr"}])
        );
        assert_eq!(
            assignment["asset"],
            json!({
                "tag": 808464457,
                "name": "Surface fixture",
                "vertices": 4,
                "polygons": 2,
                "primitives": 1,
            })
        );
        assert_eq!(assignment["limits"], limits);
        assert_eq!(textures(0), ["othr"]);
        assert_eq!(textures(1), ["base", "othr"]);
        for (assigned, original) in polygons(0).iter().zip(&target_polygons) {
            assert_eq!(assigned.uvs, original.uvs);
        }
        assert_eq!(polygons(1), sibling_polygons);
        let after_assignment = snapshot();
        assert_eq!(after_assignment.0, 1);
        assert_eq!(after_assignment.1, (1, 0));
        assert!(after_assignment.3);

        // README example 2: one triangle keeps its own copy while the rest of
        // the placement reuses the source record.
        let polygon = structured(
            4,
            "assign_texture",
            json!({
                "document_id": document_id,
                "expected_revision": assignment["revision"],
                "object_id": 0,
                "texture_name": "base",
                "target": {"kind": "polygon", "mesh_id": 0, "polygon_id": 0},
            }),
        );
        assert_eq!(polygon["track_id"], "coastal");
        assert_eq!(polygon["revision"], 2);
        assert_eq!(
            polygon["target"],
            json!({"kind": "polygon", "mesh_id": 0, "polygon_id": 0})
        );
        assert_eq!(
            polygon["texture"],
            json!({"name": "base", "index": 0, "has_alpha": false})
        );
        assert_eq!(polygon["changed"], true);
        assert_eq!(polygon["changed_faces"], 1);
        assert_eq!(
            polygon["runs"],
            json!([
                {
                    "source_primitive": 0,
                    "material": 0,
                    "first_triangle": 0,
                    "triangles": 1,
                    "polygons": [0],
                },
                {
                    "source_primitive": 0,
                    "material": 1,
                    "first_triangle": 1,
                    "triangles": 1,
                    "polygons": [1],
                },
            ])
        );
        assert_eq!(polygon["material_copies"], json!([]));
        assert_eq!(
            polygon["asset"],
            json!({
                "tag": 808464457,
                "name": "Surface fixture",
                "vertices": 6,
                "polygons": 2,
                "primitives": 2,
            })
        );
        assert_eq!(polygon["limits"], limits);
        assert_eq!(textures(0), ["base", "othr"]);
        for (rebound, original) in polygons(0).iter().zip(&target_polygons) {
            assert_eq!(rebound.uvs, original.uvs);
        }
        assert_eq!(polygons(1), sibling_polygons);
        let after_polygon = snapshot();
        assert_eq!(after_polygon.0, 2);
        assert_eq!(after_polygon.1, (2, 0));

        // README example 3: separate one shared UV corner with an out-of-range
        // repeat coordinate.
        let uv = structured(
            5,
            "edit_uv",
            json!({
                "document_id": document_id,
                "expected_revision": polygon["revision"],
                "object_id": 0,
                "mesh_id": 0,
                "edits": [{"polygon_id": 1, "corner": 1, "uv": [1.5, 0.25]}],
            }),
        );
        assert_eq!(uv["track_id"], "coastal");
        assert_eq!(uv["revision"], 3);
        assert_eq!(uv["object_id"], 0);
        assert_eq!(uv["mesh_id"], 0);
        assert_eq!(uv["changed"], true);
        assert_eq!(uv["changed_corners"], 1);
        assert_eq!(
            uv["asset"],
            json!({
                "tag": 808464457,
                "name": "Surface fixture",
                "vertices": 6,
                "polygons": 2,
                "primitives": 2,
            })
        );
        assert_eq!(uv["limits"], limits);
        assert!(uv.get("changed_faces").is_none());
        let corners = structured(
            6,
            "edit_mesh",
            json!({
                "document_id": document_id,
                "expected_revision": uv["revision"],
                "object_id": 0,
                "section": "corners",
                "offset": 3,
                "limit": 3,
            }),
        );
        let corners = corners["entries"].as_array().unwrap();
        assert_eq!(corners.len(), 3);
        assert_eq!(corners[0]["uv"], json!([0.0, 1.0]));
        assert_eq!(corners[1]["corner"], 1);
        assert_eq!(corners[1]["uv"], json!([1.5, 0.25]));
        assert_eq!(corners[2]["uv"], json!([1.0, 1.0]));
        let edited_polygons = polygons(0);
        assert_eq!(edited_polygons[0].uvs, target_polygons[0].uvs);
        let edited_uvs = edited_polygons[1].uvs.unwrap();
        assert_eq!(edited_uvs[1], [1.5, 0.25]);
        assert_eq!(edited_uvs[0], target_polygons[1].uvs.unwrap()[0]);
        assert_eq!(edited_uvs[2], target_polygons[1].uvs.unwrap()[2]);
        assert_eq!(polygons(1), sibling_polygons);
        let after_uv = snapshot();
        assert_eq!(after_uv.0, 3);
        assert_eq!(after_uv.1, (3, 0));

        // README example 4: repeating an unchanged batch is a no-op.
        let noop = structured(
            7,
            "edit_uv",
            json!({
                "document_id": document_id,
                "expected_revision": uv["revision"],
                "object_id": 0,
                "mesh_id": 0,
                "edits": [{"polygon_id": 1, "corner": 1, "uv": [1.5, 0.25]}],
            }),
        );
        assert_eq!(noop["revision"], 3);
        assert_eq!(noop["changed"], false);
        assert_eq!(noop["changed_corners"], 0);
        assert!(noop.get("asset").is_none());
        assert_eq!(noop["limits"], limits);
        assert_eq!(snapshot(), after_uv);

        // Stale contexts win over every target check and change nothing.
        let stale_document = tool(
            8,
            "assign_texture",
            json!({
                "document_id": "00000000-0000-0000-0000-000000000000",
                "expected_revision": 3,
                "object_id": 0,
                "texture_name": "othr",
                "target": {"kind": "placement"},
            }),
        );
        assert_eq!(
            stale_document["structuredContent"]["code"], "conflict",
            "{stale_document:#}"
        );
        let stale_revision = tool(
            9,
            "edit_uv",
            json!({
                "document_id": document_id,
                "expected_revision": 2,
                "object_id": 0,
                "mesh_id": 0,
                "edits": [{"polygon_id": 0, "corner": 0, "uv": [0.0, 0.0]}],
            }),
        );
        assert_eq!(
            stale_revision["structuredContent"]["code"], "conflict",
            "{stale_revision:#}"
        );
        assert_eq!(snapshot(), after_uv);

        // Undo restores each earlier scene and geometry byte for byte; redo
        // reinstates every edited private version.
        let undo = |id, revision| {
            let result = structured(
                id,
                "undo",
                json!({"document_id": document_id, "expected_revision": revision}),
            );
            assert_eq!(result["changed"], true, "{result:#}");
            result["revision"].as_u64().unwrap()
        };
        let redo = |id, revision| {
            let result = structured(
                id,
                "redo",
                json!({"document_id": document_id, "expected_revision": revision}),
            );
            assert_eq!(result["changed"], true, "{result:#}");
            result["revision"].as_u64().unwrap()
        };
        assert_eq!(undo(10, 3), 4);
        let after_first_undo = snapshot();
        assert_eq!(after_first_undo.1, (2, 1));
        assert_eq!(after_first_undo.2, Some(1));
        assert_eq!(after_first_undo.4, after_polygon.4);
        assert_eq!(after_first_undo.5, after_polygon.5);
        assert_eq!(after_first_undo.6, after_polygon.6);
        assert_eq!(after_first_undo.7, after_polygon.7);
        assert_eq!(after_first_undo.8, after_polygon.8);

        assert_eq!(undo(11, 4), 5);
        let after_second_undo = snapshot();
        assert_eq!(after_second_undo.1, (1, 2));
        assert_eq!(after_second_undo.4, after_assignment.4);
        assert_eq!(after_second_undo.5, after_assignment.5);
        assert_eq!(after_second_undo.6, after_assignment.6);
        assert_eq!(after_second_undo.7, after_assignment.7);
        assert_eq!(after_second_undo.8, after_assignment.8);

        assert_eq!(undo(12, 5), 6);
        let after_third_undo = snapshot();
        assert_eq!(after_third_undo.1, (0, 3));
        assert_eq!(after_third_undo.2, Some(1));
        assert!(!after_third_undo.3);
        assert_eq!(after_third_undo.4, original.4);
        assert_eq!(after_third_undo.5, original.5);
        assert_eq!(after_third_undo.6, original.6);
        assert_eq!(after_third_undo.7, original.7);
        assert_eq!(after_third_undo.8, original.8);

        assert_eq!(redo(13, 6), 7);
        let after_first_redo = snapshot();
        assert_eq!(after_first_redo.1, (1, 2));
        assert_eq!(after_first_redo.4, after_assignment.4);
        assert_eq!(after_first_redo.5, after_assignment.5);

        assert_eq!(redo(14, 7), 8);
        let after_second_redo = snapshot();
        assert_eq!(after_second_redo.1, (2, 1));
        assert_eq!(after_second_redo.4, after_polygon.4);
        assert_eq!(after_second_redo.5, after_polygon.5);

        assert_eq!(redo(15, 8), 9);
        let after_third_redo = snapshot();
        assert_eq!(after_third_redo.1, (3, 0));
        assert_eq!(after_third_redo.2, Some(1));
        assert!(after_third_redo.3);
        assert_eq!(after_third_redo.4, after_uv.4);
        assert_eq!(after_third_redo.5, after_uv.5);
        assert_eq!(after_third_redo.6, after_uv.6);
        assert_eq!(after_third_redo.7, after_uv.7);
        assert_eq!(after_third_redo.8, after_uv.8);

        pump.join().unwrap();
    }

    #[test]
    fn surface_tool_rejections_leave_editor_state_unchanged_over_http() {
        let source = tempfile::tempdir().unwrap();
        let mut fixture = crate::document::tests::surface_fixture(source.path());
        fixture.selected_object_id = Some(1);
        let document_id = Document::context(Some(&fixture)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(fixture)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            let names = |object_id: usize| {
                document
                    .object_textures(object_id)
                    .unwrap()
                    .into_iter()
                    .map(|texture| texture.name.to_owned())
                    .collect::<Vec<_>>()
            };
            (
                document.revision(),
                document.history_lengths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
                document.texture_preview("othr").unwrap().rgba.to_vec(),
                names(0),
                names(1),
            )
        };
        let assignment = |object_id: usize, texture: &str, target: Value| {
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_id": object_id,
                "texture_name": texture,
                "target": target,
            })
        };
        let uv_edits = |revision: u64, mesh_id: usize, edits: Value| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_id": 0,
                "mesh_id": mesh_id,
                "edits": edits,
            })
        };
        let assert_error = |response: &Value, code: &str| {
            assert_eq!(response["structuredContent"]["code"], code, "{response:#}");
            response["structuredContent"].clone()
        };
        let original = snapshot();

        let missing_object = tool(
            2,
            "assign_texture",
            assignment(99, "othr", json!({"kind": "placement"})),
        );
        let error = assert_error(&missing_object, "invalid_object");
        assert_eq!(error["object_id"], 99);
        assert_eq!(snapshot(), original);

        let unknown = tool(
            3,
            "assign_texture",
            assignment(0, "zzzz", json!({"kind": "placement"})),
        );
        let error = assert_error(&unknown, "unknown_texture");
        assert_eq!(error["texture"], "zzzz");
        assert_eq!(snapshot(), original);

        let invalid_name = tool(
            4,
            "assign_texture",
            assignment(0, "toolong", json!({"kind": "placement"})),
        );
        let error = assert_error(&invalid_name, "invalid_texture");
        assert_eq!(error["texture"], "toolong");
        assert_eq!(snapshot(), original);

        let wrong_mesh = tool(
            5,
            "assign_texture",
            assignment(
                0,
                "othr",
                json!({"kind": "polygon", "mesh_id": 9, "polygon_id": 0}),
            ),
        );
        let error = assert_error(&wrong_mesh, "invalid_reference");
        assert_eq!(error["reason"], "mesh_id");
        assert_eq!(error["mesh_id"], 9);
        assert_eq!(snapshot(), original);

        let wrong_polygon = tool(
            6,
            "assign_texture",
            assignment(
                0,
                "othr",
                json!({"kind": "polygon", "mesh_id": 0, "polygon_id": 9}),
            ),
        );
        let error = assert_error(&wrong_polygon, "invalid_reference");
        assert_eq!(error["reason"], "polygon_id");
        assert_eq!(error["polygon_id"], 9);
        assert_eq!(snapshot(), original);

        // The advertised target oneOf is enforced before the document work.
        // A placement target must not carry polygon addressing, and a polygon
        // target must not carry placement-only extras or omit its address.
        let placement_with_polygon = tool(
            17,
            "assign_texture",
            assignment(
                0,
                "othr",
                json!({"kind": "placement", "mesh_id": 9, "polygon_id": 5}),
            ),
        );
        let error = assert_error(&placement_with_polygon, "invalid_request");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("mesh_id"), "{error:#}");
        assert!(message.contains("polygon_id"), "{error:#}");
        assert_eq!(snapshot(), original);

        let polygon_with_extra = tool(
            18,
            "assign_texture",
            assignment(
                0,
                "othr",
                json!({
                    "kind": "polygon",
                    "mesh_id": 0,
                    "polygon_id": 0,
                    "object_id": 0,
                }),
            ),
        );
        let error = assert_error(&polygon_with_extra, "invalid_request");
        assert!(
            error["message"].as_str().unwrap().contains("object_id"),
            "{error:#}"
        );
        assert_eq!(snapshot(), original);

        let polygon_without_mesh = tool(
            19,
            "assign_texture",
            assignment(0, "othr", json!({"kind": "polygon", "polygon_id": 0})),
        );
        let error = assert_error(&polygon_without_mesh, "invalid_request");
        assert!(error["message"].as_str().unwrap().contains("mesh_id"));
        assert_eq!(snapshot(), original);

        let polygon_without_polygon = tool(
            20,
            "assign_texture",
            assignment(0, "othr", json!({"kind": "polygon", "mesh_id": 0})),
        );
        let error = assert_error(&polygon_without_polygon, "invalid_request");
        assert!(error["message"].as_str().unwrap().contains("polygon_id"));
        assert_eq!(snapshot(), original);

        let wrong_uv_mesh = tool(
            7,
            "edit_uv",
            uv_edits(
                0,
                9,
                json!([{"polygon_id": 0, "corner": 0, "uv": [0.0, 0.0]}]),
            ),
        );
        let error = assert_error(&wrong_uv_mesh, "invalid_reference");
        assert_eq!(error["reason"], "mesh_id");
        assert_eq!(snapshot(), original);

        let wrong_uv_polygon = tool(
            8,
            "edit_uv",
            uv_edits(
                0,
                0,
                json!([{"polygon_id": 9, "corner": 0, "uv": [0.0, 0.0]}]),
            ),
        );
        let error = assert_error(&wrong_uv_polygon, "invalid_reference");
        assert_eq!(error["reason"], "polygon_id");
        assert_eq!(error["polygon_id"], 9);
        assert_eq!(snapshot(), original);

        let wrong_corner = tool(
            9,
            "edit_uv",
            uv_edits(
                0,
                0,
                json!([{"polygon_id": 0, "corner": 3, "uv": [0.0, 0.0]}]),
            ),
        );
        let error = assert_error(&wrong_corner, "invalid_reference");
        assert_eq!(error["reason"], "corner_id");
        assert_eq!(error["corner"], 3);
        assert_eq!(snapshot(), original);

        let duplicate = tool(
            10,
            "edit_uv",
            uv_edits(
                0,
                0,
                json!([
                    {"polygon_id": 0, "corner": 0, "uv": [0.0, 0.0]},
                    {"polygon_id": 0, "corner": 0, "uv": [1.0, 1.0]},
                ]),
            ),
        );
        let error = assert_error(&duplicate, "duplicate_corner");
        assert_eq!(error["polygon_id"], 0);
        assert_eq!(error["corner"], 0);
        assert_eq!(snapshot(), original);

        let invalid_uv = tool(
            11,
            "edit_uv",
            uv_edits(
                0,
                0,
                json!([{"polygon_id": 0, "corner": 0, "uv": [1e39, 0.0]}]),
            ),
        );
        let error = assert_error(&invalid_uv, "invalid_uv");
        assert_eq!(error["reason"], "value");
        assert_eq!(error["corner"], 0);
        assert_eq!(snapshot(), original);

        let too_many: Vec<_> = (0..=MAX_UV_EDITS)
            .map(|_| json!({"polygon_id": 0, "corner": 0, "uv": [0.0, 0.0]}))
            .collect();
        let budget = tool(12, "edit_uv", uv_edits(0, 0, json!(too_many)));
        let error = assert_error(&budget, "limit_exceeded");
        assert_eq!(error["limit"], "edits");
        assert_eq!(error["max"], MAX_UV_EDITS as u64);
        assert_eq!(error["found"], MAX_UV_EDITS as u64 + 1);
        assert_eq!(snapshot(), original);

        // An opaque target rejects a texture whose effective pixels have alpha,
        // whether the transparency comes from the archive or a replacement.
        let png = crate::textures::test_support::encode_png(2, 2, [255, 0, 0, 64]);
        let replacement = structured(
            13,
            "replace_track_texture",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "texture_name": "othr",
                "png_base64": STANDARD.encode(png),
            }),
        );
        assert_eq!(replacement["changed"], true);
        assert_eq!(replacement["revision"], 1);
        let replaced = snapshot();
        assert_eq!(replaced.0, 1);
        assert_eq!(replaced.1, (1, 0));
        let alpha = tool(
            14,
            "assign_texture",
            json!({
                "document_id": document_id,
                "expected_revision": 1,
                "object_id": 0,
                "texture_name": "othr",
                "target": {"kind": "placement"},
            }),
        );
        let error = assert_error(&alpha, "incompatible_texture");
        assert_eq!(error["reason"], "alpha");
        assert_eq!(error["texture"], "othr");
        assert_eq!(error["material"], 0);
        assert_eq!(snapshot(), replaced);

        let stale_document = tool(
            15,
            "assign_texture",
            json!({
                "document_id": "00000000-0000-0000-0000-000000000000",
                "expected_revision": 1,
                "object_id": 99,
                "texture_name": "zzzz",
                // A conflicting context wins over this target-shape failure.
                "target": {"kind": "placement", "mesh_id": 9, "polygon_id": 5},
            }),
        );
        assert_error(&stale_document, "conflict");
        assert_eq!(snapshot(), replaced);

        let stale_revision = tool(
            16,
            "edit_uv",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_id": 0,
                "mesh_id": 9,
                "edits": [{"polygon_id": 0, "corner": 3, "uv": [0.0, 0.0]}],
            }),
        );
        assert_error(&stale_revision, "conflict");
        assert_eq!(snapshot(), replaced);
    }

    #[test]
    fn mesh_edit_rejects_unsupported_layouts_over_http() {
        let source = tempfile::tempdir().unwrap();
        let fixture = crate::document::tests::mesh_layout_fixture(source.path());
        let document_id = Document::context(Some(&fixture)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(fixture)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let inspect = |object_id: usize, section: &str| {
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_id": object_id,
                "section": section,
                "offset": 0,
                "limit": 10,
            })
        };
        let write = |object_id: usize, position: [f32; 3]| {
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_id": object_id,
                "mesh_id": 0,
                "operations": [{"kind": "move_vertex", "vertex_id": 0, "position": position}],
            })
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
            )
        };

        let plain = structured(2, "edit_mesh", inspect(0, "meshes"));
        assert_eq!(plain["capabilities"]["write"], false);
        assert_eq!(plain["capabilities"]["reason"], "no_uvs");
        assert_eq!(plain["capabilities"]["primitive_id"], 0);
        let plain_polygons = structured(3, "edit_mesh", inspect(0, "polygons"));
        assert_eq!(plain_polygons["entries"][0]["uvs"], serde_json::Value::Null);
        assert_eq!(plain_polygons["entries"][0]["texture"], "mesh");

        let mixed = structured(4, "edit_mesh", inspect(1, "meshes"));
        assert_eq!(mixed["capabilities"]["write"], false);
        assert_eq!(mixed["capabilities"]["reason"], "mixed_uvs");
        assert_eq!(mixed["totals"]["polygons"], 2);

        let world = tool(5, "edit_mesh", inspect(2, "meshes"));
        assert_eq!(
            world["structuredContent"]["code"], "unsupported_target",
            "{world:#}"
        );
        assert_eq!(world["structuredContent"]["reason"], "physics_article");
        assert_eq!(world["structuredContent"]["object_id"], 2);
        let absent = tool(6, "edit_mesh", inspect(3, "meshes"));
        assert_eq!(
            absent["structuredContent"]["code"], "missing_mesh",
            "{absent:#}"
        );
        assert_eq!(absent["structuredContent"]["object_id"], 3);

        let before_invalid = snapshot();
        let plain_write = tool(7, "edit_mesh", write(0, [0.0, 1.0, 0.0]));
        assert_eq!(
            plain_write["structuredContent"]["code"], "unsupported_layout",
            "{plain_write:#}"
        );
        assert_eq!(plain_write["structuredContent"]["reason"], "no_uvs");
        let mixed_write = tool(8, "edit_mesh", write(1, [10.0, 1.0, 0.0]));
        assert_eq!(
            mixed_write["structuredContent"]["code"], "unsupported_layout",
            "{mixed_write:#}"
        );
        assert_eq!(mixed_write["structuredContent"]["reason"], "mixed_uvs");
        assert_eq!(snapshot(), before_invalid);
    }

    #[test]
    fn snap_rejects_a_far_xz_target_without_touching_the_document() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::transform_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let target = |revision| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_id": 0,
            })
        };
        let mut movement = target(0);
        movement["position"] = json!([1.0e9, 10.0, 0.0]);
        let moved = tool(3, "move_object", movement);
        assert_eq!(moved["structuredContent"]["revision"], 1, "{moved:#}");

        let before = tool(4, "list_objects", json!({}));
        let before_context = tool(5, "get_editor_context", json!({}));
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_depths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document
                    .objects()
                    .map(|object| (object.id, object.placement()))
                    .collect::<Vec<_>>(),
            )
        };
        let before_snapshot = snapshot();

        let response = tool(6, "snap_object_to_ground", target(1));
        assert_eq!(
            response["structuredContent"]["code"], "unsupported_numerical_configuration",
            "{response:#}"
        );
        assert_eq!(tool(7, "list_objects", json!({})), before);
        let after_context = tool(8, "get_editor_context", json!({}));
        assert_eq!(after_context["revision"], before_context["revision"]);
        assert_eq!(after_context["can_undo"], before_context["can_undo"]);
        assert_eq!(after_context["can_redo"], before_context["can_redo"]);
        assert_eq!(snapshot(), before_snapshot);
    }

    #[test]
    fn duplicate_resolves_revision_before_rejecting_a_nonfinite_offset() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::transform_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let before = tool(2, "list_objects", json!({}));
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_depths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document
                    .objects()
                    .map(|object| (object.id, object.placement()))
                    .collect::<Vec<_>>(),
            )
        };
        let before_snapshot = snapshot();

        let stale = json!({
            "document_id": document_id,
            "expected_revision": 99,
            "object_id": 0,
            "offset": [3.5e38, 0.0, 0.0],
        });
        let response = tool(3, "duplicate_object", stale);
        assert_eq!(
            response["structuredContent"]["code"], "conflict",
            "{response:#}"
        );

        let current = json!({
            "document_id": document_id,
            "expected_revision": 0,
            "object_id": 0,
            "offset": [3.5e38, 0.0, 0.0],
        });
        let response = tool(4, "duplicate_object", current);
        assert_eq!(
            response["structuredContent"]["code"], "invalid_object_edit",
            "{response:#}"
        );
        assert_eq!(tool(5, "list_objects", json!({})), before);
        assert_eq!(snapshot(), before_snapshot);

        let moved = tool(
            6,
            "move_object",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_id": 0,
                "position": [3.0e38, 10.0, 0.0],
            }),
        );
        assert_eq!(moved["structuredContent"]["revision"], 1, "{moved:#}");
        let before_overflow = snapshot();
        let response = tool(
            7,
            "duplicate_object",
            json!({
                "document_id": document_id,
                "expected_revision": 1,
                "object_id": 0,
                "offset": [3.0e38, 0.0, 0.0],
            }),
        );
        assert_eq!(
            response["structuredContent"]["code"], "invalid_object_edit",
            "{response:#}"
        );
        assert_eq!(snapshot(), before_overflow);
    }

    #[test]
    fn failed_group_scale_over_http_rolls_back_every_observable_state() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::mixed_scale_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let before = tool(2, "list_objects", json!({}));
        let before_context = tool(3, "get_editor_context", json!({}));
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_depths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document
                    .objects()
                    .map(|object| (object.id, object.placement()))
                    .collect::<Vec<_>>(),
            )
        };
        let before_snapshot = snapshot();
        let request = json!({
            "document_id": document_id,
            "expected_revision": before["structuredContent"]["revision"].clone(),
            "object_id": 0,
            "scale": [2.0, 1.0, 0.5],
        });
        let response = tool(4, "scale_object", request);
        assert_eq!(
            response["structuredContent"]["code"], "invalid_scale",
            "{response:#}"
        );
        assert_eq!(tool(5, "list_objects", json!({})), before);
        let after_context = tool(6, "get_editor_context", json!({}));
        assert_eq!(after_context["revision"], before_context["revision"]);
        assert_eq!(after_context["can_undo"], before_context["can_undo"]);
        assert_eq!(after_context["can_redo"], before_context["can_redo"]);
        assert_eq!(snapshot(), before_snapshot);
    }

    #[test]
    fn selected_object_reports_the_current_placement_and_committed_edit() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        let crate::objects::MeshKey::Scn(tag) = document.object(0).unwrap().source else {
            panic!("expected an SCN placement");
        };
        let second = document
            .create_object(tag, [4.0, 5.0, 6.0], [10.0, 20.0, 30.0])
            .unwrap()
            .object
            .unwrap()
            .id;
        document.selected_object_id = Some(0);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tools = call(2, "tools/list", json!({}));
        let selection_tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "get_selected_object")
            .unwrap();
        let schema = &selection_tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"].is_null() || schema["properties"] == json!({}));
        assert!(schema["required"].is_null() || schema["required"] == json!([]));

        let tool = |id, name, arguments| {
            let reply = call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            );
            let result = &reply["result"];
            assert_ne!(result["isError"], true, "{reply:#}");
            result["structuredContent"].clone()
        };
        let listing = tool(3, "list_objects", json!({}));
        assert_eq!(
            listing["objects"][0]["source"],
            listing["objects"][1]["source"]
        );
        let selection = |index: usize| {
            json!({
                "document_id": listing["document_id"],
                "track_id": listing["track_id"],
                "revision": listing["revision"],
                "selected_object": listing["objects"][index],
            })
        };
        assert_eq!(tool(4, "get_selected_object", json!({})), selection(0));
        shared.lock().unwrap().as_mut().unwrap().selected_object_id = Some(second);
        assert_eq!(tool(5, "get_selected_object", json!({})), selection(1));

        let moved = tool(
            6,
            "move_object",
            json!({
                "document_id": listing["document_id"],
                "expected_revision": listing["revision"],
                "object_id": second,
                "position": [7.0, 8.0, 9.0],
            }),
        );
        let mut expected = selection(1);
        expected["revision"] = json!(2);
        expected["selected_object"]["position"] = json!([7.0, 8.0, 9.0]);
        assert_eq!(expected["selected_object"], moved["object"]);
        assert_eq!(tool(7, "get_selected_object", json!({})), expected);
    }

    #[test]
    fn selected_object_handles_missing_hidden_and_replaced_selections() {
        use crate::objects::{Object, Transform};

        let shared = Arc::new(Mutex::new(None));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let read = |id| {
            let reply = call(
                id,
                "tools/call",
                json!({"name": "get_selected_object", "arguments": {}}),
            );
            assert_ne!(reply["result"]["isError"], true, "{reply:#}");
            reply["result"]["structuredContent"].clone()
        };
        assert_eq!(
            read(2),
            json!({"document_id": null, "track_id": null, "revision": null, "selected_object": null})
        );

        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let context = Document::context(Some(&document));
        let mut empty = json!({
            "document_id": context.document_id,
            "track_id": "coastal",
            "revision": 0,
            "selected_object": null,
        });
        *shared.lock().unwrap() = Some(document);
        assert_eq!(read(3), empty);
        {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            assert!(!document.has_unsaved_changes());
            assert!(!document.can_undo() && !document.can_redo());
            document.selected_object_id = Some(0);
            document
                .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
                .unwrap();
            document.edit_object(0, ObjectEdit::Delete).unwrap();
        }
        empty["revision"] = json!(2);
        assert_eq!(read(4), empty);
        let selected = {
            let mut active = shared.lock().unwrap();
            let document = active.as_mut().unwrap();
            document.undo();
            document.set_objects_mode(false);
            json!(document.object(0).unwrap())
        };
        empty["revision"] = json!(3);
        assert_eq!(read(5), empty);
        shared
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .set_objects_mode(true);
        let mut visible = empty.clone();
        visible["selected_object"] = selected;
        assert_eq!(read(6), visible);
        {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            assert_eq!(document.selected_object_id, Some(0));
            assert_eq!(document.revision(), 3);
            assert!(document.has_unsaved_changes());
            assert!(document.can_undo() && document.can_redo());
        }

        let mut files = crate::document::track_fixture();
        files.id = "alps".into();
        let mut document = Document::new(
            Default::default(),
            files,
            Vec::new(),
            &nfs_formats::scn::Scene::default(),
        )
        .unwrap();
        document.load_objects(
            vec![Object::scene_placement(
                0,
                "New track placement".into(),
                "New track placement".into(),
                1,
                Transform::new([0.0; 3]),
            )],
            None,
            Vec::new(),
        );
        let new_id = Document::context(Some(&document)).document_id;
        assert_ne!(json!(new_id), empty["document_id"]);
        *shared.lock().unwrap() = Some(document);
        assert_eq!(
            read(7),
            json!({"document_id": new_id, "track_id": "alps", "revision": 0, "selected_object": null})
        );
    }

    #[test]
    fn object_tools_work_through_streamable_http() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tools = call(2, "tools/list", json!({}));
        for name in [
            "list_objects",
            "list_track_assets",
            "create_object",
            "move_object",
            "rotate_object",
            "delete_object",
            "move_camera",
            "list_object_textures",
            "replace_track_texture",
            "inspect_object_import_path",
            "import_object_path",
            "create_circuit",
            "list_tracks",
            "open_track",
            "open_circuit",
            "stage_track",
        ] {
            assert!(
                tools["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == name)
            );
        }
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let before = tool(3, "list_objects", json!({}));
        let listing = &before["structuredContent"];
        assert_eq!(listing["track_id"], "coastal");
        assert_eq!(
            tool(10, "get_editor_context", json!({}))["structuredContent"]["track_id"],
            "coastal"
        );
        assert_eq!(listing["objects"][0]["id"], 0);
        let target = |revision| json!({"document_id": listing["document_id"], "expected_revision": revision, "object_id": 0});
        let mut movement = target(0);
        movement["position"] = json!([4, 5, 6]);
        assert_eq!(
            tool(4, "move_object", movement.clone())["structuredContent"]["object"]["position"],
            json!([4.0, 5.0, 6.0])
        );
        assert_eq!(
            tool(5, "move_object", movement)["structuredContent"]["code"],
            "conflict"
        );
        let mut rotation = target(1);
        rotation["rotation_degrees"] = json!([0, 90, 0]);
        assert_eq!(
            tool(6, "rotate_object", rotation)["structuredContent"]["object"]["rotation_degrees"],
            json!([0.0, 90.0, 0.0])
        );
        let removed = tool(7, "delete_object", target(2));
        assert_eq!(
            removed["structuredContent"],
            json!({"revision": 3, "changed": true, "object": null})
        );
        assert_eq!(
            tool(8, "delete_object", target(3))["structuredContent"]["code"],
            "invalid_object_edit"
        );
        assert_eq!(
            tool(9, "list_objects", json!({}))["structuredContent"]["objects"],
            json!([])
        );
        let mut state = shared.lock().unwrap();
        let document = state.as_mut().unwrap();
        document.undo();
        assert_eq!(
            document.object(0).unwrap().transform.position,
            [4.0, 5.0, 6.0]
        );
        assert_eq!(
            document.object(0).unwrap().transform.rotation_degrees,
            [0.0, 90.0, 0.0]
        );
        drop(state);
        let listing = tool(
            11,
            "list_object_textures",
            json!({
                "document_id": listing["document_id"],
                "object_id": 0,
            }),
        );
        let listing = &listing["structuredContent"];
        assert_eq!(listing["revision"], 4);
        assert_eq!(
            listing["textures"][0],
            json!({
                "name": "base", "width": 2, "height": 2, "replaced": false,
                "original_width": 2, "original_height": 2,
            })
        );
        let png = crate::textures::test_support::encode_png(4, 4, [20, 40, 80, 120]);
        let mut replacement = json!({
            "document_id": listing["document_id"],
            "expected_revision": 4,
            "texture_name": "base",
            "png_base64": STANDARD.encode(png),
        });
        let changed = tool(12, "replace_track_texture", replacement.clone());
        assert_eq!(changed["structuredContent"]["revision"], 5);
        assert_eq!(changed["structuredContent"]["texture"]["replaced"], true);
        assert_eq!(changed["structuredContent"]["texture"]["width"], 4);
        assert_eq!(changed["structuredContent"]["texture"]["height"], 4);
        assert_eq!(changed["structuredContent"]["texture"]["original_width"], 2);
        assert_eq!(
            changed["structuredContent"]["texture"]["original_height"],
            2
        );
        assert_eq!(
            tool(13, "replace_track_texture", replacement.clone())["structuredContent"]["code"],
            "conflict"
        );
        replacement["expected_revision"] = json!(5);
        let repeated = tool(14, "replace_track_texture", replacement.clone());
        assert_eq!(repeated["structuredContent"]["changed"], false);
        assert_eq!(repeated["structuredContent"]["revision"], 5);
        replacement["png_base64"] = json!("%%%%");
        assert_eq!(
            tool(15, "replace_track_texture", replacement)["structuredContent"]["code"],
            "invalid_texture_edit"
        );
        let listing = tool(
            16,
            "list_object_textures",
            json!({ "document_id": listing["document_id"], "object_id": 0 }),
        );
        assert_eq!(
            listing["structuredContent"]["textures"][0],
            changed["structuredContent"]["texture"]
        );
        let mut state = shared.lock().unwrap();
        let document = state.as_mut().unwrap();
        assert_eq!(document.revision(), 5);
        document.undo();
        assert!(document.replacements().is_empty());
        assert!(!document.object_textures(0).unwrap()[0].replaced);
    }

    fn cancel_path_before_decode(endpoint: &Endpoint, active: &SharedDocument, arguments: Value) {
        let (host, session) = open_session(endpoint, Duration::from_secs(5));
        // Hold the document read until the worker has its exclusive path permit.
        // This avoids relying on how long the machine takes to decode the GLB.
        let guard = active.lock().unwrap();
        let caller = {
            let (host, session) = (host.clone(), session.clone());
            std::thread::spawn(move || {
                send_http(
                    &host,
                    &session,
                    json!({
                        "jsonrpc":"2.0", "id":42, "method":"tools/call",
                        "params":{"name":"import_object_path","arguments":arguments}
                    }),
                    Duration::from_secs(3),
                )
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while endpoint.path_gate.try_lock().is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "GLB worker not started"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        send_http(
            &host,
            &session,
            json!({
                "jsonrpc":"2.0","method":"notifications/cancelled",
                "params":{"requestId":42,"reason":"cancel path test"}
            }),
            Duration::from_secs(5),
        )
        .unwrap();
        drop(guard);
        let _ = caller.join().unwrap();
        let _finished = endpoint.path_gate.lock().unwrap();
        let active = active.lock().unwrap();
        let doc = active.as_ref().unwrap();
        assert_eq!(doc.revision(), 0);
        assert!(doc.imports().is_empty() && !doc.can_undo() && !doc.can_redo());
    }

    #[test]
    fn path_tools_inspect_import_and_stage_a_split_model() {
        use crate::{
            document::{tests::minimal_crp, track_fixture},
            object_import::tests::{fixture, large_fixture},
            objects::MeshKey,
        };
        use nfs_formats::{crp::Crp, fsh::Fsh, scn::Scene};
        use std::{fs, path::Path};

        let source = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir().unwrap();
        let path = stage.path().join("model.glb");
        let files = track_fixture();
        let scene = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nFirst";
        let mut document = Document::new(
            source.path().to_owned(),
            files.clone(),
            scene.as_bytes().to_vec(),
            &Scene::parse(scene).unwrap(),
        )
        .unwrap();
        let crp = minimal_crp();
        let catalog = crate::textures::test_support::catalog();
        for (relative, bytes) in [
            (&files.geometry, crp.as_slice()),
            (&files.fsh, catalog.source()),
            (files.camera_scene.as_ref().unwrap(), scene.as_bytes()),
            (files.object_scene.as_ref().unwrap(), b""),
        ] {
            let resource = source.path().join(relative);
            fs::create_dir_all(resource.parent().unwrap()).unwrap();
            fs::write(resource, bytes).unwrap();
        }
        document.load_objects(Vec::new(), Some(Vec::new()), crp);
        document.load_textures(catalog);
        let active = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(active.clone(), Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(60));
        let tool = |id, name, arguments| {
            call(id, "tools/call", json!({"name":name,"arguments":arguments}))["result"]["structuredContent"].clone()
        };
        let context = tool(2, "get_editor_context", json!({}));
        let request =
            json!({"document_id":context["document_id"],"expected_revision":0,"glb_path":path});
        let missing = tool(3, "inspect_object_import_path", request.clone());
        assert_eq!(missing["code"], "invalid_import", "{missing:#}");
        assert_eq!(missing["glb_path"], request["glb_path"]);
        assert_eq!(
            missing["max_glb_bytes"],
            crate::object_import::MAX_PATH_GLB_BYTES
        );
        fs::write(
            &path,
            fixture(|doc, _| doc["materials"][0]["alphaMode"] = json!("BLEND")),
        )
        .unwrap();
        let rejected = tool(4, "inspect_object_import_path", request.clone());
        assert!(
            rejected["message"]
                .as_str()
                .unwrap()
                .contains("straight-alpha BLEND material")
        );
        fs::write(&path, crate::object_import::tests::mip_fixture(7, true)).unwrap();
        let mut bad = request.clone();
        bad["position"] = json!([0, 0, 0]);
        let error = tool(40, "import_object_path", bad);
        assert_eq!(error["code"], "invalid_import", "{error}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("embedded image 6"),
            "{error}"
        );
        {
            let mut active = active.lock().unwrap();
            let doc = active.as_mut().unwrap();
            // Cancel after the dry-run CRP roundtrip, at the final publish fence.
            let checks = std::cell::Cell::new(0);
            let result = doc.import_object_groups(
                (context["document_id"].as_str().unwrap(), 0),
                &Arc::new(Prepared::new(&fixture(|_, _| {})).unwrap()),
                &Bindings::new(),
                Default::default(),
                crate::objects::Transform::new([0.0; 3]),
                &|| {
                    checks.set(checks.get() + 1);
                    ensure!(checks.get() != 3, ImportCancelled);
                    Ok(())
                },
            );
            assert!(result.unwrap_err().is::<ImportCancelled>());
            assert_eq!(doc.revision(), 0);
            assert!(!doc.can_undo() && !doc.can_redo());
            assert_eq!(doc.objects().count(), 0);
            assert!(doc.imports().is_empty() && doc.assets().is_empty());
        }
        fs::write(&path, large_fixture(6, 16_000)).unwrap();
        let inspected = tool(5, "inspect_object_import_path", request.clone());
        let prepared = Prepared::from_path(&path).unwrap();
        for (key, expected) in json!(prepared.model.summary()).as_object().unwrap() {
            assert_eq!(&inspected[key], expected, "{key}");
        }
        assert_eq!(inspected["revision"], 0);
        assert_eq!(inspected["materials"].as_array().unwrap().len(), 2);
        assert_eq!(
            inspected["split_plan"]["groups"].as_array().unwrap().len(),
            2
        );
        let mut request = request;
        request["position"] = json!([12, 4, 9]);
        request["rotation_degrees"] = json!([0, 90, 0]);
        request["split"] = json!({"max_groups":1});
        assert_eq!(
            tool(6, "import_object_path", request.clone())["code"],
            "invalid_import"
        );
        assert_eq!(tool(7, "list_objects", json!({}))["objects"], json!([]));
        assert!(!active.lock().unwrap().as_ref().unwrap().can_undo());
        request["split"] = json!({"max_groups":2});
        cancel_path_before_decode(&endpoint, &active, request.clone());
        let imported = tool(8, "import_object_path", request.clone());
        assert_eq!(imported["revision"], 1, "{imported:#}");
        assert_eq!(imported["split_plan"], inspected["split_plan"]);
        assert_eq!(tool(9, "import_object_path", request)["code"], "conflict");
        let tags: Vec<u32> = serde_json::from_value(imported["asset_tags"].clone()).unwrap();
        let ids: Vec<usize> = serde_json::from_value(imported["placement_ids"].clone()).unwrap();
        assert_eq!(ids.len(), 2);
        let listing = tool(10, "list_objects", json!({}));
        active.lock().unwrap().as_mut().unwrap().selected_object_id = Some(ids[1]);
        let selected = tool(30, "get_selected_object", json!({}));
        assert_eq!(
            &selected["selected_object"],
            listing["objects"]
                .as_array()
                .unwrap()
                .iter()
                .find(|object| object["id"] == ids[1])
                .unwrap()
        );
        assert_eq!(selected["selected_object"]["model_group"], ids[0]);
        for (&tag, &id) in tags.iter().zip(&ids) {
            assert!(
                listing["objects"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|object| object["id"] == id
                        && object["source"]["scn"] == tag
                        && object["model_group"] == ids[0])
            );
            let textures = tool(
                11,
                "list_object_textures",
                json!({"document_id":context["document_id"],"object_id":id}),
            );
            assert_eq!(textures["textures"][0]["name"], "i000");
        }
        fs::remove_file(&path).unwrap();
        let asset_details = {
            let mut state = active.lock().unwrap();
            let doc = state.as_mut().unwrap();
            doc.undo();
            assert_eq!(doc.objects().count(), 0);
            assert!(doc.imports().is_empty());
            doc.redo();
            assert!(
                ids.iter()
                    .zip(&tags)
                    .all(|(&id, &tag)| doc.object(id).unwrap().source == MeshKey::Scn(tag))
            );
            let first = doc.object(ids[0]).unwrap().transform;
            doc.edit_object(ids[1], ObjectEdit::Move([60.0, 4.0, 9.0]))
                .unwrap();
            doc.edit_object(ids[1], ObjectEdit::Rotate([30.0, 0.0, 0.0]))
                .unwrap();
            assert!(
                doc.objects()
                    .all(|object| object.transform.position == [60.0, 4.0, 9.0]
                        && object.transform.rotation_degrees == [30.0, 0.0, 0.0])
            );
            doc.undo();
            assert!(
                doc.objects()
                    .all(|object| object.transform.rotation_degrees == first.rotation_degrees)
            );
            doc.undo();
            assert!(doc.objects().all(|object| object.transform == first));
            doc.imports().to_vec()
        };
        let latest = tool(13, "get_editor_context", json!({}));
        let staged = tool(
            14,
            "stage_track",
            json!({"document_id":latest["document_id"],"expected_revision":latest["revision"],"staging_directory":stage.path()}),
        );
        let snapshot = Path::new(
            staged["package"]
                .as_str()
                .unwrap_or_else(|| panic!("{staged:#}")),
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(
            &fs::read(snapshot.join(files.object_scene.unwrap())).unwrap(),
            &mut objects,
        )
        .unwrap();
        assert_eq!(objects.len(), ids.len());
        assert!(
            objects
                .iter()
                .zip(&tags)
                .all(|(object, &tag)| object.model_group.is_none()
                    && object.source == MeshKey::Scn(tag)
                    && object.transform.position == [12.0, 4.0, 9.0])
        );
        let data = fs::read(snapshot.join(files.geometry)).unwrap();
        let crp = Crp::parse(&data).unwrap();
        let materials = crp.materials(&data).unwrap();
        for (article, expected) in crp
            .articles(&data)
            .unwrap()
            .iter()
            .skip(1)
            .zip(asset_details)
        {
            let geometry = crp.article_geometry(&data, article).unwrap();
            assert_eq!(geometry.primitives.len(), expected.parts().len());
            for (primitive, part) in geometry.primitives.iter().zip(expected.parts()) {
                assert_eq!(primitive.vertex_indices, part.indices);
                assert!(
                    primitive
                        .uvs
                        .iter()
                        .zip(&part.vertices)
                        .all(|(a, b)| *a == b.uv)
                );
                assert!(
                    primitive
                        .positions
                        .iter()
                        .zip(&part.vertices)
                        .all(|(a, b)| *a == b.position.to_array())
                );
                let material = &materials[usize::from(primitive.material)];
                assert_eq!(material.texture, *b"i000");
                assert_eq!(material.address, [0, 1]);
                assert_eq!(
                    primitive.colors[0],
                    expected.materials[&part.material].color
                );
            }
        }
        let data = fs::read(snapshot.join(files.fsh)).unwrap();
        let fsh = Fsh::parse(&data).unwrap();
        let mut entries = fsh
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.name == "i000");
        let (index, _) = entries.next().unwrap();
        assert!(entries.next().is_none());
        assert_eq!(
            &fsh.decode_levels(&data, index, 1).unwrap()[0].rgba[..4],
            [24, 64, 128, 255]
        );
    }

    // create_circuit preserves the incomplete package so its visuals can be
    // imported. No error other than this single diagnostic is acceptable.
    fn assert_pending_visual_road(result: &Value) {
        let body = &result["structuredContent"];
        assert_eq!(result["isError"], true, "{result:#}");
        assert_eq!(body["code"], "validation_failed", "{body:#}");
        assert_eq!(body["publishable"], false);
        assert_eq!(body["error_count"], 1);
        assert_eq!(body["diagnostics"][0]["code"], "visual_road_missing");
        assert!(PathBuf::from(body["package"].as_str().unwrap()).is_dir());
    }

    #[test]
    #[ignore = "requires installed Porsche Unleashed data; writes to temporary staging only"]
    fn circuit_package_created_through_mcp() {
        use crate::{
            import::{Installation, SurfaceMaterial},
            object_import::tests::{fixture, large_fixture, with_texture},
        };
        use std::fs;
        let root = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").unwrap());
        let stage = tempfile::tempdir().unwrap();
        let active = Arc::new(Mutex::new(None));
        let endpoint = Endpoint::start(active.clone(), Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(60));
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let centerline: Vec<_> = (0..120)
            .map(|i| {
                let angle = std::f32::consts::TAU * i as f32 / 120.0;
                [120.0 * angle.cos(), 0.0, 80.0 * angle.sin()]
            })
            .collect();
        let mut arguments = json!({
            "source_installation": root, "template_track_id": "alps", "staging_directory": stage.path(),
            "circuit": {"id": "test_circuit", "width": 14.0, "centerline": centerline, "use_imported_road": true}
        });
        let route: Circuit = serde_json::from_value(arguments["circuit"].clone()).unwrap();
        let result = tool(2, "create_circuit", arguments.clone());
        assert_pending_visual_road(&result);
        let package =
            std::path::Path::new(result["structuredContent"]["package"].as_str().unwrap());
        arguments["circuit"]["id"] = json!("alps");
        assert_eq!(tool(3, "create_circuit", arguments)["isError"], true);
        assert_eq!(std::fs::read_dir(stage.path()).unwrap().count(), 1);
        let (_, id) = circuit::open_package(package).unwrap();
        let track = Installation::discover(package).unwrap().load(&id).unwrap();
        let road = &track.geometry.world[0].meshes()[0];
        let position = |index: usize| glam::Vec3::from(road.mesh.vertices[index].position);
        let [a, b, c] = std::array::from_fn(|i| position(road.mesh.indices[i] as usize));
        assert_ne!(road.flags & 2, 0, "Road must be queued for drawing");
        assert!(
            (b - a).cross(c - a).y > 0.0,
            "Road top must face the camera"
        );
        let assets = nfs_assets::track::TrackAssets::load(
            &nfs_assets::GamePaths {
                root: track.root.clone(),
            },
            &id,
        )
        .unwrap();
        let materials = assets.materials().unwrap();
        let collision = track
            .geometry
            .collision_grid(30.0, &|material| materials[usize::from(material)].flags);
        let surface = collision.find_patch_height(glam::Vec3::new(119.5, 1.0, 3.0));
        assert!(
            surface.is_some_and(|(flags, height)| flags & 0xF == 1 && height.abs() < 0.001),
            "{surface:?}"
        );
        let forward = assets
            .racing_line(
                &nfs_assets::GamePaths {
                    root: track.root.clone(),
                },
                false,
            )
            .unwrap();
        assert!(forward.points.len() > 90);
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);
        document.edges = track.edges;
        document.select(0);
        *active.lock().unwrap() = Some(document);

        let context = tool(4, "get_editor_context", json!({}))["structuredContent"].clone();
        let revised = tool(
            5,
            "move_camera",
            json!({
                "document_id": context["document_id"], "expected_revision": context["revision"],
                "camera_id": 0, "position": [110, 11, 10]
            }),
        );
        assert_ne!(revised["isError"], true, "{revised:#}");
        let stage_arguments = json!({
            "document_id": context["document_id"], "expected_revision": revised["structuredContent"]["revision"],
            "staging_directory": stage.path()
        });
        let missing = tool(6, "stage_track", stage_arguments.clone());
        assert_eq!(missing["isError"], true);
        assert_eq!(std::fs::read_dir(stage.path()).unwrap().count(), 1);
        let large_path = stage.path().join("large.glb");
        fs::write(&large_path, large_fixture(6, 16_000)).unwrap();
        let large = tool(
            15,
            "import_object_path",
            json!({
                "document_id": context["document_id"], "expected_revision": revised["structuredContent"]["revision"],
                "position": [120.0, 0.0, 3.0], "glb_path": large_path
            }),
        );
        assert_ne!(large["isError"], true, "{large:#}");
        assert_eq!(
            large["structuredContent"]["placement_ids"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // A prop next to the start is not a visual road. Cover the entire
        // generated ribbon with a real textured GLB before staging it.
        let glb = stage.path().join("visual.glb");
        let slices = route.slices().unwrap();
        let bytes = fixture(|doc, bin| {
            bin.clear();
            for section in 0..slices.len() {
                for triangle in crate::circuit_gameplay::road_triangles(&slices, section) {
                    for point in triangle {
                        bin.extend(point.to_array().into_iter().flat_map(f32::to_le_bytes));
                    }
                }
            }
            let count = slices.len() * 6;
            doc["nodes"] = json!([{"mesh":0}]);
            doc["scenes"][0]["nodes"] = json!([0]);
            doc["accessors"][0]["count"] = json!(count);
            doc["accessors"][0]["min"] = json!([-127, 0, -87]);
            doc["accessors"][0]["max"] = json!([127, 0, 87]);
            doc["bufferViews"][0]["byteLength"] = json!(bin.len());
            with_texture(doc, bin, count, [48, 112, 88, 0]);
            doc["materials"][0]["alphaMode"] = json!("MASK");
        });
        fs::write(&glb, bytes).unwrap();
        let imported = tool(
            7,
            "import_object_path",
            json!({
                "document_id": context["document_id"], "expected_revision": large["structuredContent"]["revision"],
                "position": [0.0, 0.0, 0.0], "glb_path": glb
            }),
        );
        assert_ne!(imported["isError"], true, "{imported:#}");
        // The template may already use i000 or i001. Follow each placement's
        // actual binding through staging instead of assuming allocator offsets.
        let texture_name = |request_id, placement: &Value| {
            let result = tool(
                request_id,
                "list_object_textures",
                json!({"document_id": context["document_id"], "object_id": placement}),
            );
            assert_ne!(result["isError"], true, "{result:#}");
            let textures = result["structuredContent"]["textures"].as_array().unwrap();
            assert_eq!(textures.len(), 1);
            textures[0]["name"].as_str().unwrap().to_owned()
        };
        let props = &large["structuredContent"]["placement_ids"];
        let prop_texture = texture_name(17, &props[0]);
        assert_eq!(texture_name(18, &props[1]), prop_texture);
        let road_texture = texture_name(19, &imported["structuredContent"]["placement_ids"][0]);
        assert_ne!(road_texture, prop_texture);
        let staged = tool(
            8,
            "stage_track",
            json!({
                "document_id": context["document_id"], "expected_revision": imported["structuredContent"]["revision"],
                "staging_directory": stage.path()
            }),
        );
        assert_ne!(staged["isError"], true, "{staged:#}");
        let staged = std::path::Path::new(staged["structuredContent"]["package"].as_str().unwrap());
        let staged_asset = nfs_assets::track::TrackAssets::load(
            &nfs_assets::GamePaths {
                root: staged.to_owned(),
            },
            &id,
        )
        .unwrap();
        let raw_geometry = staged_asset.build_geometry().unwrap();
        let before_materials = assets.materials().unwrap();
        let before_methods = assets.crp.render_methods(&assets.crp_data).unwrap();
        let template = before_materials
            .iter()
            .find(|material| {
                material.class == 4
                    && matches!(
                        material.render_method.as_str(),
                        "Normal" | "FullAmbient" | "NormMatState"
                    )
                    && material.texture.iter().all(u8::is_ascii_graphic)
                    && nfs_assets::track::render_states(&before_methods, material)
                        .is_some_and(|states| states[1] == 2 && states[2] == 0 && states[4] == 0)
            })
            .unwrap();
        let methods = staged_asset
            .crp
            .render_methods(&staged_asset.crp_data)
            .unwrap();
        let staged_materials = staged_asset.materials().unwrap();
        let (index, cutout) = staged_materials
            .iter()
            .enumerate()
            .find(|(_, material)| material.texture == road_texture.as_bytes())
            .unwrap();
        assert_eq!(cutout.flags, template.flags & !0xf);
        assert_eq!(cutout.address, [0, 1]);
        assert_eq!(
            nfs_assets::track::render_states(&methods, cutout),
            nfs_assets::track::render_states(&before_methods, template)
        );
        assert!(
            raw_geometry
                .world
                .iter()
                .flat_map(|article| article.meshes())
                .any(|mesh| usize::from(mesh.material) == index)
        );
        assert_eq!(
            raw_geometry
                .world
                .iter()
                .flat_map(|article| article.meshes())
                .filter(|mesh| staged_materials[usize::from(mesh.material)].texture
                    == prop_texture.as_bytes())
                .map(|mesh| mesh.mesh.indices.len() / 3)
                .sum::<usize>(),
            96_000,
        );
        let texture = staged_asset
            .textures
            .iter()
            .find(|image| image.name == road_texture)
            .unwrap();
        assert!(texture.has_alpha);
        assert_eq!(texture.mips[0][3], 0);
        assert_eq!(texture.mips[0][7], 255);
        assert!(
            raw_geometry
                .world
                .iter()
                .filter(|article| circuit::is_generated_road(&article.name, article.tag))
                .all(|article| {
                    article
                        .meshes()
                        .iter()
                        .all(|mesh| mesh.flags & circuit::ROAD_DRAW_FLAGS == 0)
                })
        );
        assert!(raw_geometry.instances.is_empty());
        let materials = staged_asset.materials().unwrap();
        assert!(
            raw_geometry
                .world
                .iter()
                .filter(|article| !circuit::is_generated_road(&article.name, article.tag))
                .flat_map(|article| article.meshes())
                .all(|mesh| materials[usize::from(mesh.material)].flags & 0xf == 0)
        );
        let staged_collision =
            raw_geometry.collision_grid(30.0, &|material| materials[usize::from(material)].flags);
        assert_eq!(
            surface,
            staged_collision.find_patch_height(glam::Vec3::new(119.5, 1.0, 3.0))
        );
        for point in centerline {
            let point = glam::Vec3::from_array(point) + glam::Vec3::Y;
            assert_eq!(
                collision.find_patch_height(point),
                staged_collision.find_patch_height(point)
            );
        }
        let reopened = Installation::discover(staged).unwrap().load(&id).unwrap();
        assert!(!reopened.geometry.world.is_empty());
        assert!(
            matches!(reopened.materials[index], SurfaceMaterial::Textured(surface) if surface.alpha_mode != crate::object_import::AlphaMode::Opaque && surface.address == [0, 1])
        );
        assert!(
            reopened
                .objects
                .iter()
                .any(|object| matches!(object.source, crate::objects::MeshKey::Crp(_)))
        );
        for path in [
            circuit::marker(&id),
            circuit::line_path(&id, false),
            circuit::line_path(&id, true),
            PathBuf::from("GameData/Track/test_circuit.edg"),
            PathBuf::from("GameData/Track/test_circuit_fstart.scn"),
            PathBuf::from("GameData/Track/test_circuit_bstart.scn"),
            std::path::PathBuf::from(crate::circuit_registration::CATALOGUE),
            circuit::sky_path(&id, "fsh"),
        ] {
            assert_eq!(
                std::fs::read(package.join(&path)).unwrap(),
                std::fs::read(staged.join(&path)).unwrap()
            );
        }
        assert_ne!(
            std::fs::read(package.join("GameData/Track/test_circuit_cameras.scn")).unwrap(),
            std::fs::read(staged.join("GameData/Track/test_circuit_cameras.scn")).unwrap()
        );

        let exported = tool(
            16,
            "export_enhanced_package",
            json!({
                "document_id":context["document_id"],
                "expected_revision":imported["structuredContent"]["revision"],
                "staging_directory":stage.path(), "name":"Test Circuit",
                "track_type":"circuit", "preserve_texture_addressing":true
            }),
        );
        let body = &exported["structuredContent"];
        assert_eq!(body["code"], "exported", "{exported:#}");
        assert_eq!(body["validation"]["publishable"], true);
        let archive = fs::read(body["archive"].as_str().unwrap()).unwrap();
        let install = tempfile::tempdir().unwrap();
        for (name, bytes) in crate::enhanced_export::tests::unzip(&archive) {
            let path = std::path::Path::new(&name);
            assert!(
                path.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            );
            let file = install.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, bytes).unwrap();
        }
        let installed = Installation::discover(install.path())
            .unwrap()
            .load(&id)
            .unwrap();
        // Avoid dumping megabytes of geometry if the installed export drifts.
        assert!(installed.track_geometry == reopened.track_geometry);
        assert_eq!(installed.camera_bytes, reopened.camera_bytes);
    }

    #[test]
    fn readme_terrain_edit_examples_replay_over_http() {
        let source = tempfile::tempdir().unwrap();
        let mut fixture = crate::document::tests::terrain_fixture(source.path());
        fixture.selected_object_id = Some(1);
        let document_id = Document::context(Some(&fixture)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(fixture)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let pump = run_history_requests(endpoint.clone(), shared.clone(), 2);
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let error = |id, arguments| {
            let response = tool(id, "edit_terrain", arguments);
            assert_eq!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let inspect = |revision: u64, section: &str, offset: u64, limit: u64| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_ids": [0, 1, 2],
                "section": section,
                "offset": offset,
                "limit": limit,
            })
        };
        let write = |revision: u64, heights: serde_json::Value| {
            json!({
                "document_id": document_id,
                "expected_revision": revision,
                "object_ids": [0, 1, 2],
                "heights": heights,
            })
        };
        let height = |object_id: usize, mesh_id: usize, vertex_id: usize, world_y: f64| {
            json!({
                "object_id": object_id,
                "mesh_id": mesh_id,
                "vertex_id": vertex_id,
                "world_y": world_y,
            })
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.selected_object_id,
                document.has_unsaved_changes(),
                document.import_generation(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
                document
                    .objects()
                    .map(|object| (object.id, object.source))
                    .collect::<Vec<_>>(),
            )
        };
        let stable = snapshot();

        // Discovery advertises the shared contract, both modes and typed
        // height entries without requiring serde to carry semantics.
        let tools = call(2, "tools/list", json!({}));
        let terrain_tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "edit_terrain")
            .unwrap_or_else(|| panic!("edit_terrain is not discoverable: {tools:#}"));
        let schema = &terrain_tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{schema:#}");
        let required = schema["required"].as_array().unwrap();
        for field in ["document_id", "expected_revision", "object_ids"] {
            assert!(
                required.iter().any(|required| required == field),
                "edit_terrain does not require {field}: {schema:#}"
            );
            assert!(
                schema["properties"][field].is_object(),
                "edit_terrain has no {field}: {schema:#}"
            );
        }
        for field in ["section", "offset", "limit", "heights"] {
            assert!(
                schema["properties"][field].is_object(),
                "edit_terrain has no {field}: {schema:#}"
            );
        }
        let heights_schema = &schema["properties"]["heights"]["items"];
        let height_schema = match heights_schema["$ref"].as_str() {
            Some(reference) => {
                let name = reference.rsplit('/').next().unwrap();
                &schema["$defs"][name]
            }
            None => heights_schema,
        };
        for field in ["object_id", "mesh_id", "vertex_id", "world_y"] {
            assert!(
                height_schema["properties"][field].is_object(),
                "height entry has no {field}: {schema:#}"
            );
        }
        assert_eq!(height_schema["properties"]["world_y"]["type"], "number");

        // Inspect the README example exactly: revision-scoped world vertices
        // with seam membership, without changing editor state.
        let inspected = structured(3, "edit_terrain", inspect(0, "vertices", 8, 1));
        let expected_inspect = json!({
            "document_id": document_id,
            "track_id": "coastal",
            "revision": 0,
            "mode": "inspect",
            "object_ids": [0, 1, 2],
            "coordinate_space": "world_metres",
            "tolerance_m": 0.0010000000474974513,
            "relative_tolerance": 9.999999974752427e-7,
            "section": "vertices",
            "offset": 8,
            "limit": 1,
            "total": 27,
            "entries": [{
                "object_id": 0,
                "asset_tag": 825241673,
                "mesh_id": 0,
                "vertex_id": 8,
                "local": [4.0, 0.0, 4.0],
                "world": [4.0, 0.0, 4.0],
                "boundary": true,
                "editable": true,
                "seam_ids": [1, 3]
            }],
            "next_offset": 9,
            "max_limit": 256,
            "max_bytes": 262144,
            "selection": {
                "editable_tiles": 3,
                "read_only_tiles": 0,
                "open_boundaries": 16,
                "protected_boundaries": 0,
                "ambiguous_boundaries": 0
            },
            "totals": {"tiles": 3, "meshes": 3, "vertices": 27, "boundaries": 24, "seams": 4},
            "limits": {
                "max_tiles": 256,
                "max_heights": 1024,
                "max_moves_per_mesh": 4096,
                "max_vertices_per_asset": 262144,
                "max_polygons_per_asset": 262144,
                "max_primitives_per_asset": 4096,
                "max_coordinate": 100000.0,
                "max_page_entries": 256,
                "max_page_bytes": 262144
            },
            "capabilities": {"write": true, "operations": ["set_world_height"]},
        });
        assert_eq!(inspected, expected_inspect, "{inspected:#}");
        assert_eq!(snapshot(), stable);

        // Requesting the current height is a true no-op: same revision, no
        // history entry and no dirty or asset change.
        let noop = structured(4, "edit_terrain", write(0, json!([height(0, 0, 8, 0.0)])));
        assert_eq!(noop["revision"], 0);
        assert_eq!(noop["changed"], false);
        assert_eq!(noop["moved_vertices"], 0);
        assert_eq!(noop["object_ids"], json!([]));
        assert_eq!(noop["assets"], json!([]));
        assert_eq!(noop["applied"][0]["world_y"], 0.0);
        assert_eq!(noop["applied"][0]["vertices"].as_array().unwrap().len(), 3);
        assert_eq!(snapshot(), stable);

        // Shape violations and invalid targets leave revision, history,
        // selection, dirty state, assets and bytes untouched.
        let rollback = snapshot();
        let reject = |id, arguments| {
            let response = error(id, arguments);
            assert_eq!(snapshot(), rollback);
            response
        };
        let mut mixed = inspect(0, "vertices", 0, 1);
        mixed["heights"] = json!([height(0, 0, 8, 1.0)]);
        assert_eq!(reject(5, mixed)["code"], "invalid_request");
        assert_eq!(
            reject(
                6,
                json!({
                    "document_id": document_id, "expected_revision": 0,
                    "object_ids": [0, 1, 2]
                })
            )["code"],
            "invalid_request"
        );
        assert_eq!(
            reject(
                7,
                json!({
                    "document_id": document_id, "expected_revision": 0,
                    "object_ids": [0, 1, 2], "section": "vertices", "limit": 1
                })
            )["code"],
            "invalid_request"
        );
        assert_eq!(
            reject(8, inspect(0, "faces", 0, 1))["code"],
            "invalid_section"
        );
        assert_eq!(
            reject(9, inspect(0, "vertices", 0, 0))["code"],
            "invalid_bounds"
        );
        assert_eq!(
            reject(10, inspect(0, "vertices", 0, 257))["code"],
            "limit_exceeded"
        );
        assert_eq!(
            reject(11, inspect(99, "vertices", 0, 1))["code"],
            "conflict"
        );
        let mut stale_document = inspect(0, "vertices", 0, 1);
        stale_document["document_id"] = json!(uuid::Uuid::new_v4().to_string());
        assert_eq!(reject(12, stale_document)["code"], "conflict");
        assert_eq!(
            reject(13, inspect(0, "vertices", 99, 1))["code"],
            "invalid_bounds"
        );

        let string_height = reject(
            14,
            json!({
                "document_id": document_id, "expected_revision": 0, "object_ids": [0, 1, 2],
                "heights": [{"object_id": 0, "mesh_id": 0, "vertex_id": 8, "world_y": "NaN"}]
            }),
        );
        assert_eq!(string_height["code"], "invalid_height");
        assert_eq!(string_height["reason"], "non_finite");
        assert_eq!(string_height["vertex_id"], 8);
        let null_height = reject(
            15,
            json!({
                "document_id": document_id, "expected_revision": 0, "object_ids": [0, 1, 2],
                "heights": [{"object_id": 0, "mesh_id": 0, "vertex_id": 8, "world_y": null}]
            }),
        );
        assert_eq!(null_height["code"], "invalid_height");
        assert_eq!(null_height["reason"], "non_finite");
        let out_of_envelope = reject(16, write(0, json!([height(0, 0, 8, 100_001.0)])));
        assert_eq!(out_of_envelope["code"], "invalid_height");
        assert_eq!(out_of_envelope["reason"], "out_of_bounds");
        assert_eq!(out_of_envelope["vertex_id"], 8);
        let incomplete = reject(17, write(0, json!([height(0, 0, 0, 1.0)])));
        assert_eq!(incomplete["code"], "incomplete_neighbor");
        assert_eq!(incomplete["object_id"], 0);
        assert_eq!(incomplete["vertex_id"], 0);
        let conflict = reject(
            18,
            write(0, json!([height(0, 0, 8, 1.0), height(1, 0, 6, 2.0)])),
        );
        assert_eq!(conflict["code"], "conflicting_height");
        assert_eq!(conflict["object_id"], 1);
        assert_eq!(conflict["vertex_id"], 6);
        let unknown_vertex = reject(19, write(0, json!([height(0, 0, 999, 1.0)])));
        assert_eq!(unknown_vertex["code"], "invalid_reference");
        assert_eq!(unknown_vertex["reason"], "vertex_id");
        assert_eq!(unknown_vertex["vertex_id"], 999);
        let mut unselected = write(0, json!([height(2, 0, 0, 1.0)]));
        unselected["object_ids"] = json!([0]);
        let unselected = reject(20, unselected);
        assert_eq!(unselected["code"], "unselected_target");
        assert_eq!(unselected["object_id"], 2);
        assert_eq!(unselected["vertex_id"], 0);
        let mut duplicate_selection = inspect(0, "tiles", 0, 1);
        duplicate_selection["object_ids"] = json!([0, 0]);
        let duplicate_selection = reject(21, duplicate_selection);
        assert_eq!(duplicate_selection["code"], "duplicate_target");
        assert_eq!(duplicate_selection["object_id"], 0);
        let empty_heights = reject(22, write(0, json!([])));
        assert_eq!(empty_heights["code"], "invalid_request");
        let cap = (0..=terrain_edit::MAX_TERRAIN_HEIGHTS)
            .map(|_| height(0, 0, 8, 1.0))
            .collect::<Vec<_>>();
        let cap = reject(23, write(0, json!(cap)));
        assert_eq!(cap["code"], "limit_exceeded");
        assert_eq!(cap["limit"], "heights");
        assert_eq!(cap["max"], terrain_edit::MAX_TERRAIN_HEIGHTS as u64);
        assert_eq!(cap["found"], terrain_edit::MAX_TERRAIN_HEIGHTS as u64 + 1);

        // The README write example moves every copy of the seam set and
        // publishes one private asset per affected tile.
        let written = structured(24, "edit_terrain", write(0, json!([height(0, 0, 8, 1.25)])));
        let expected_write = json!({
            "document_id": document_id,
            "track_id": "coastal",
            "revision": 1,
            "mode": "write",
            "coordinate_space": "world_metres",
            "changed": true,
            "moved_vertices": 3,
            "object_ids": [0, 1, 2],
            "applied": [{
                "world_y": 1.25,
                "vertices": [
                    {"object_id": 0, "mesh_id": 0, "vertex_id": 8},
                    {"object_id": 1, "mesh_id": 0, "vertex_id": 6},
                    {"object_id": 2, "mesh_id": 0, "vertex_id": 8}
                ]
            }],
            "assets": [
                {"tag": 808464457, "name": "Terrain tile", "vertices": 9, "polygons": 8, "primitives": 1},
                {"tag": 842018889, "name": "Terrain tile", "vertices": 9, "polygons": 8, "primitives": 1},
                {"tag": 858796105, "name": "Terrain tile", "vertices": 9, "polygons": 8, "primitives": 1}
            ]
        });
        assert_eq!(written, expected_write, "{written:#}");
        let edited = snapshot();
        assert_eq!(edited.0, 1);
        assert_eq!(edited.1, (1, 0));
        assert!(edited.2 == Some(1));
        assert!(edited.3);
        assert!(edited.4 > stable.4);
        assert_ne!(edited.5, stable.5);
        assert_ne!(edited.6, stable.6);
        assert_eq!(
            shared
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .last_undo_compound_len(),
            Some(3)
        );
        assert_eq!(error(25, inspect(0, "vertices", 0, 1))["code"], "conflict");
        assert_eq!(snapshot(), edited);

        // One undo restores all three tiles byte-exactly; one redo restores
        // the edited scene and geometry.
        let undone = structured(
            26,
            "undo",
            json!({"document_id": document_id, "expected_revision": 1}),
        );
        assert_eq!(undone["revision"], 2);
        let restored = snapshot();
        assert_eq!(restored.0, 2);
        assert_eq!(restored.1, (0, 1));
        assert_eq!(restored.2, stable.2);
        assert_eq!(restored.3, stable.3);
        assert_eq!(restored.5, stable.5);
        assert_eq!(restored.6, stable.6);
        assert_eq!(restored.7, stable.7);
        let redone = structured(
            27,
            "redo",
            json!({"document_id": document_id, "expected_revision": 2}),
        );
        assert_eq!(redone["revision"], 3);
        let reapplied = snapshot();
        assert_eq!(reapplied.1, (1, 0));
        assert!(reapplied.3);
        assert_eq!(reapplied.5, edited.5);
        assert_eq!(reapplied.6, edited.6);
        assert_eq!(reapplied.7, edited.7);

        pump.join().unwrap();
    }

    #[test]
    fn terrain_edit_rejects_ambiguous_and_protected_neighbors_over_http() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::terrain_ambiguous_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let error = |id, arguments| {
            let response = tool(id, "edit_terrain", arguments);
            assert_eq!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let inspected = structured(
            2,
            "edit_terrain",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1, 2],
                "section": "boundaries",
                "offset": 0,
                "limit": 256,
            }),
        );
        assert_eq!(inspected["capabilities"]["write"], false);
        assert_eq!(inspected["capabilities"]["reason"], "ambiguous_adjacency");
        let ambiguous = inspected["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["status"] == "ambiguous")
            .unwrap_or_else(|| panic!("no ambiguous boundary: {inspected:#}"));
        assert_eq!(ambiguous["reason"], "ambiguous_adjacency");
        let before = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
            )
        };
        let rejected = error(
            3,
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1, 2],
                "heights": [{
                    "object_id": ambiguous["object_id"],
                    "mesh_id": ambiguous["mesh_id"],
                    "vertex_id": ambiguous["vertex_ids"][0],
                    "world_y": 1.0
                }],
            }),
        );
        assert_eq!(rejected["code"], "ambiguous_adjacency");
        assert_eq!(rejected["reason"], "ambiguous_adjacency");
        assert_eq!(rejected["edge_id"], ambiguous["edge_id"]);
        let after = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
            )
        };
        assert_eq!(after, before);

        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::terrain_protected_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let error = |id, arguments| {
            let response = tool(id, "edit_terrain", arguments);
            assert_eq!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
            )
        };
        let tiles = structured(
            2,
            "edit_terrain",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1],
                "section": "tiles",
                "offset": 0,
                "limit": 2,
            }),
        );
        assert_eq!(tiles["entries"][0]["editable"], true);
        assert_eq!(tiles["entries"][1]["editable"], false);
        assert_eq!(tiles["entries"][1]["code"], "unsupported_target");
        assert_eq!(tiles["entries"][1]["reason"], "native_layout");
        assert_eq!(tiles["selection"]["protected_boundaries"], 4);
        let vertices = structured(
            3,
            "edit_terrain",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1],
                "section": "vertices",
                "offset": 0,
                "limit": 256,
            }),
        );
        let protected = vertices["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["protection"] == "protected_neighbor")
            .unwrap_or_else(|| panic!("no protected vertex: {vertices:#}"));
        let before = snapshot();
        let rejected = error(
            4,
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1],
                "heights": [{
                    "object_id": protected["object_id"],
                    "mesh_id": protected["mesh_id"],
                    "vertex_id": protected["vertex_id"],
                    "world_y": 1.0
                }],
            }),
        );
        assert_eq!(rejected["code"], "protected_target");
        assert_eq!(rejected["reason"], "protected_neighbor");
        assert_eq!(rejected["vertex_id"], protected["vertex_id"]);
        let rejected = error(
            5,
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1],
                "heights": [{"object_id": 1, "mesh_id": 0, "vertex_id": 0, "world_y": 1.0}],
            }),
        );
        assert_eq!(rejected["code"], "unsupported_target");
        assert_eq!(rejected["reason"], "native_layout");
        assert_eq!(rejected["object_id"], 1);
        assert_eq!(snapshot(), before);
    }

    #[test]
    fn terrain_edit_rejects_unsupported_transforms_over_http() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::terrain_unsupported_transform_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let structured = |id, name, arguments| {
            let response = tool(id, name, arguments);
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let error = |id, arguments| {
            let response = tool(id, "edit_terrain", arguments);
            assert_eq!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
            )
        };
        let inspected = structured(
            2,
            "edit_terrain",
            json!({
                "document_id": document_id,
                "expected_revision": 0,
                "object_ids": [0, 1, 2, 3],
                "section": "tiles",
                "offset": 0,
                "limit": 4,
            }),
        );
        assert_eq!(inspected["total"], 4);
        for (index, reason) in ["singular", "tilted", "reflected", "non_finite"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(inspected["entries"][index]["code"], "unsupported_transform");
            assert_eq!(inspected["entries"][index]["reason"], reason);
        }
        assert_eq!(inspected["capabilities"]["write"], false);
        assert_eq!(inspected["capabilities"]["reason"], "read_only");
        let before = snapshot();
        for (object_id, reason) in [
            (0, "singular"),
            (1, "tilted"),
            (2, "reflected"),
            (3, "non_finite"),
        ] {
            let rejected = error(
                3,
                json!({
                    "document_id": document_id,
                    "expected_revision": 0,
                    "object_ids": [0, 1, 2, 3],
                    "heights": [{"object_id": object_id, "mesh_id": 0, "vertex_id": 0, "world_y": 1.0}],
                }),
            );
            assert_eq!(rejected["code"], "unsupported_transform");
            assert_eq!(rejected["reason"], reason);
            assert_eq!(rejected["object_id"], object_id);
        }
        assert_eq!(snapshot(), before);
    }

    #[test]
    fn terrain_inspection_meshes_and_seams_replay_readme_shapes_over_http() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::terrain_fixture(source.path());
        let document_id = Document::context(Some(&document)).document_id.unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let inspect = |id, section, offset, limit| {
            let response = call(
                id,
                "tools/call",
                json!({
                    "name": "edit_terrain",
                    "arguments": {
                        "document_id": document_id,
                        "expected_revision": 0,
                        "object_ids": [0, 1, 2],
                        "section": section,
                        "offset": offset,
                        "limit": limit,
                    },
                }),
            )["result"]
                .clone();
            assert_ne!(response["isError"], true, "{response:#}");
            response["structuredContent"].clone()
        };
        let snapshot = || {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.revision(),
                document.history_lengths(),
                document.has_unsaved_changes(),
                document.geometry_read_snapshot().unwrap().0,
                document.scene_bytes_for_test().unwrap(),
            )
        };
        let before = snapshot();

        // README `meshes` row: one decoded mesh with its article identity and
        // vertex and boundary counts for every selected tile.
        let meshes = inspect(2, "meshes", 0, 3);
        assert_eq!(meshes["section"], "meshes");
        assert_eq!(meshes["offset"], 0);
        assert_eq!(meshes["limit"], 3);
        assert_eq!(meshes["total"], 3);
        assert!(meshes["next_offset"].is_null(), "{meshes:#}");
        assert_eq!(
            meshes["entries"],
            json!([
                {
                    "object_id": 0,
                    "asset_tag": 825241673,
                    "mesh_id": 0,
                    "article_index": 1,
                    "vertex_count": 9,
                    "boundary_count": 8
                },
                {
                    "object_id": 1,
                    "asset_tag": 825241673,
                    "mesh_id": 0,
                    "article_index": 1,
                    "vertex_count": 9,
                    "boundary_count": 8
                },
                {
                    "object_id": 2,
                    "asset_tag": 825241673,
                    "mesh_id": 0,
                    "article_index": 1,
                    "vertex_count": 9,
                    "boundary_count": 8
                }
            ]),
            "{meshes:#}"
        );

        // README `seams` row: each validated seam names its edge pair, world
        // endpoints and length.
        let seams = inspect(3, "seams", 0, 4);
        assert_eq!(seams["section"], "seams");
        assert_eq!(seams["offset"], 0);
        assert_eq!(seams["limit"], 4);
        assert_eq!(seams["total"], 4);
        assert!(seams["next_offset"].is_null(), "{seams:#}");
        assert_eq!(
            seams["entries"],
            json!([
                {
                    "seam_id": 0,
                    "edges": [
                        {"object_id": 0, "mesh_id": 0, "edge_id": 3},
                        {"object_id": 1, "mesh_id": 0, "edge_id": 1}
                    ],
                    "world": [[4.0, 0.0, 0.0], [4.0, 0.0, 2.0]],
                    "length": 2.0
                },
                {
                    "seam_id": 1,
                    "edges": [
                        {"object_id": 0, "mesh_id": 0, "edge_id": 5},
                        {"object_id": 1, "mesh_id": 0, "edge_id": 4}
                    ],
                    "world": [[4.0, 0.0, 2.0], [4.0, 0.0, 4.0]],
                    "length": 2.0
                },
                {
                    "seam_id": 2,
                    "edges": [
                        {"object_id": 0, "mesh_id": 0, "edge_id": 6},
                        {"object_id": 2, "mesh_id": 0, "edge_id": 3}
                    ],
                    "world": [[0.0, 0.0, 4.0], [2.0, 0.0, 4.0]],
                    "length": 2.0
                },
                {
                    "seam_id": 3,
                    "edges": [
                        {"object_id": 0, "mesh_id": 0, "edge_id": 7},
                        {"object_id": 2, "mesh_id": 0, "edge_id": 5}
                    ],
                    "world": [[2.0, 0.0, 4.0], [4.0, 0.0, 4.0]],
                    "length": 2.0
                }
            ]),
            "{seams:#}"
        );
        assert_eq!(snapshot(), before);
    }

    #[test]
    #[ignore = "requires an external route, textured GLB, game data and a staging directory"]
    fn external_textured_circuit_through_mcp() {
        use crate::import::Installation;
        let local_path = |key| PathBuf::from(std::env::var_os(key).unwrap());
        let root = local_path("TRACK_EDITOR_TEST_INSTALLATION");
        let stage = local_path("TRACK_EDITOR_TEST_STAGE");
        let route = Circuit::read(&local_path("TRACK_EDITOR_TEST_ROUTE")).unwrap();
        let textured = route.use_imported_road;
        let id = route.id.clone();
        let active = Arc::new(Mutex::new(None));
        let endpoint = Endpoint::start(active.clone(), Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(60));
        let tool = |id, name, arguments| {
            let response = call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            );
            if name == "create_circuit" && textured {
                assert_pending_visual_road(&response["result"]);
            } else {
                assert_ne!(response["result"]["isError"], true, "{response:#}");
            }
            let result = response["result"]["structuredContent"].clone();
            assert!(result.is_object(), "{response:#}");
            result
        };
        let created = tool(
            2,
            "create_circuit",
            json!({
                "source_installation": root, "template_track_id": "alps",
                "staging_directory": stage, "circuit": route
            }),
        );
        let created_path = std::path::Path::new(created["package"].as_str().unwrap());
        let track = Installation::discover(created_path)
            .unwrap()
            .load(&id)
            .unwrap();
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);
        document.edges = track.edges;
        *active.lock().unwrap() = Some(document);
        let context = tool(3, "get_editor_context", json!({}));
        let mut revision = context["revision"].clone();
        if textured {
            let model = std::fs::read(local_path("TRACK_EDITOR_TEST_GLB")).unwrap();
            let imported = tool(
                4,
                "import_object",
                json!({
                    "document_id": context["document_id"], "expected_revision": revision,
                    "position": [0.0, 0.0, 0.0], "glb_base64": STANDARD.encode(model)
                }),
            );
            revision = imported["revision"].clone();
        }
        let targets: Vec<_> = [
            "TRACK_EDITOR_TEST_OPEN_TARGET",
            "TRACK_EDITOR_TEST_ENHANCED_TARGET",
        ]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|root| json!({"installation": PathBuf::from(root)}))
        .collect();
        let staged = tool(
            5,
            "stage_track",
            json!({
                "document_id": context["document_id"], "expected_revision": revision,
                "staging_directory": stage, "registration_targets": targets
            }),
        );
        println!("MCP package {}", staged["package"].as_str().unwrap());
        let staged_path = std::path::Path::new(staged["package"].as_str().unwrap());
        assert_eq!(
            staged["registration"].as_array().unwrap().len(),
            1 + targets.len()
        );
        let direct = active
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .stage_track(&stage)
            .unwrap();
        for path in [
            format!("GameData/Track/{id}.crp"),
            format!("GameData/Track/{id}.fsh"),
            format!("GameData/Track/{id}.edg"),
        ] {
            assert_eq!(
                std::fs::read(staged_path.join(&path)).unwrap(),
                std::fs::read(direct.join(path)).unwrap()
            );
        }
        let reopened = Installation::discover(staged_path)
            .unwrap()
            .load(&id)
            .unwrap();
        assert!(!reopened.geometry.world.is_empty());
        assert!(reopened.geometry.instances.is_empty());
        if textured {
            assert!(
                reopened.textures.len() > track.textures.len(),
                "The GLB textures must be staged"
            );
        }
    }

    #[test]
    fn object_creation_tools_work_through_streamable_http() {
        let document = crate::textures::test_support::document(std::path::Path::new(""));
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let listing = tool(2, "list_track_assets", json!({}));
        assert_eq!(listing["track_id"], "coastal");
        assert_eq!(listing["can_create_objects"], true);
        assert_eq!(
            listing["assets"],
            json!([{"tag": 1213419078_u32, "name": "fixture", "fourcc": "FNSH"}])
        );
        let mut request = json!({
            "document_id": listing["document_id"],
            "expected_revision": 0,
            "asset_tag": 1213419078_u32,
            "position": [10, 20, 30],
        });
        let created = tool(3, "create_object", request.clone());
        assert_eq!(created["revision"], 1);
        let object = &created["object"];
        assert_eq!(object["id"], 1);
        assert_eq!(object["source"], json!({"scn": 1213419078_u32}));
        assert_eq!(object["position"], json!([10.0, 20.0, 30.0]));
        assert_eq!(object["rotation_degrees"], json!([0.0, 0.0, 0.0]));
        assert_eq!(
            tool(4, "create_object", request.clone())["code"],
            "conflict"
        );
        request["expected_revision"] = json!(1);
        request["asset_tag"] = json!(1);
        assert_eq!(
            tool(5, "create_object", request)["code"],
            "invalid_object_creation"
        );
        let listing = tool(6, "list_objects", json!({}));
        assert_eq!(listing["objects"].as_array().unwrap().len(), 2);
        let mut state = shared.lock().unwrap();
        let document = state.as_mut().unwrap();
        document.undo();
        assert!(document.object(1).is_none());
        document.redo();
        assert_eq!(
            document.object(1).unwrap().transform.position,
            [10.0, 20.0, 30.0]
        );
    }

    #[test]
    #[ignore = "requires isolated circuit staging data, an installation template and one or more local GLBs"]
    fn spatial_track_import_and_export_over_http() {
        use crate::circuit;
        use std::{fs, path::PathBuf};
        let var = |key| PathBuf::from(std::env::var_os(key).unwrap());
        let parent = var("TRACK_EDITOR_IMPORT_STAGE");
        let source = if let Some(path) = std::env::var_os("TRACK_EDITOR_TEST_NEW_ROUTE") {
            let route = Circuit::read(&PathBuf::from(path)).unwrap();
            let active = Arc::new(Mutex::new(None));
            let endpoint = Endpoint::start(active, Default::default(), None).unwrap();
            let call = connect_with_timeout(&endpoint, Duration::from_secs(120));
            let response = call(
                2,
                "tools/call",
                json!({"name":"create_circuit","arguments":{
                    "source_installation":var("TRACK_EDITOR_TEST_INSTALLATION"),"template_track_id":"alps",
                    "staging_directory":parent,"circuit":route
                }}),
            );
            let created = &response["result"]["structuredContent"];
            if route.use_imported_road {
                assert_pending_visual_road(&response["result"]);
            } else {
                assert_ne!(response["result"]["isError"], true, "{response}");
            }
            let path = PathBuf::from(created["package"].as_str().unwrap());
            println!("Created circuit {} at {}", route.id, path.display());
            path
        } else {
            var("TRACK_EDITOR_CIRCUIT_FIXTURE")
        };
        let (installation, id) = circuit::open_package(&source).unwrap();
        let track = installation.load(&id).unwrap();
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.edges = track.edges;
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);
        let active = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(active.clone(), Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(600));
        let tool = |id, name, arguments| {
            let result = call(id, "tools/call", json!({"name":name,"arguments":arguments}));
            let response = &result["result"];
            assert!(
                response["isError"] != true && response["structuredContent"].is_object(),
                "{name}: {result}"
            );
            response["structuredContent"].clone()
        };
        let current = tool(2, "get_editor_context", json!({}));
        let mut revision = current["revision"].as_u64().unwrap();
        let mut has_blend = false;
        for (i, path) in
            std::env::split_paths(&std::env::var_os("TRACK_EDITOR_TEST_GLBS").unwrap()).enumerate()
        {
            let inspection = tool(
                50000 + i as u32,
                "inspect_object_import_path",
                json!({"document_id":current["document_id"],"expected_revision":revision,"glb_path":path}),
            );
            assert_eq!(inspection["revision"], revision);
            let materials = inspection["materials"].as_array().unwrap();
            let blended = materials
                .iter()
                .filter(|m| m["alpha_mode"] == "BLEND")
                .count();
            println!(
                "Inspected {} materials, {blended} BLEND, revision {revision}",
                materials.len()
            );
            let warns = |value: &serde_json::Value| {
                value["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["code"] == "track_alpha_blend")
            };
            assert_eq!(warns(&inspection), blended != 0);
            has_blend |= blended != 0;
            let imported = tool(
                3 + i as u32,
                "import_object_path",
                json!({
                    "document_id":current["document_id"],"expected_revision":revision,
                    "position":[0,0,0],"glb_path":path
                }),
            );
            revision += 1;
            assert_eq!(imported["revision"], revision, "{imported}");
            assert_eq!(warns(&imported), blended != 0);
            let groups = imported["asset_tags"].as_array().unwrap().len();
            println!(
                "Imported {revision}, groups {groups}, mip bytes {}, windows {}",
                imported["decoded_mip_bytes"], imported["image_windows"]
            );
            if std::env::var_os("TRACK_EDITOR_TEST_UNDO").is_some() && i == 0 {
                let mut active = active.lock().unwrap();
                let doc = active.as_mut().unwrap();
                let ids: Vec<usize> =
                    serde_json::from_value(imported["placement_ids"].clone()).unwrap();
                let tags: Vec<u32> =
                    serde_json::from_value(imported["asset_tags"].clone()).unwrap();
                assert_eq!(ids.len(), groups);
                let textures = |doc: &Document| {
                    doc.imports()
                        .iter()
                        .flat_map(|x| x.textures.keys().copied())
                        .collect::<Vec<_>>()
                };
                let names = textures(doc);
                doc.undo();
                assert!(!doc.can_undo() && doc.imports().is_empty() && textures(doc).is_empty());
                assert!(ids.iter().all(|&id| doc.object(id).is_none()));
                doc.redo();
                assert_eq!(textures(doc), names);
                assert!(
                    ids.iter()
                        .zip(tags)
                        .all(|(&id, tag)| doc.object(id).unwrap().source
                            == crate::objects::MeshKey::Scn(tag))
                );
                revision = doc.revision();
                println!(
                    "Restored {} textures and {groups} groups with a single undo/redo",
                    names.len()
                );
            }
        }
        let mut args = json!({
            "document_id":current["document_id"],"expected_revision":revision,
            "staging_directory":parent,"name":id,"version":"spatial-test","track_type":"circuit",
        });
        if let Ok(opts) = std::env::var("TRACK_EDITOR_TEST_COLLISION") {
            args["collision"] = serde_json::from_str(&opts).unwrap();
        }
        let result = tool(1000, "export_enhanced_package", args.clone());
        if args.get("collision").is_some() {
            println!("Collision: {}", result["collision"]);
            assert!(result["collision"]["wall_segments"].as_u64().unwrap() > 0);
            assert_eq!(
                tool(1001, "get_editor_context", json!({}))["revision"],
                revision
            );
        }
        assert_eq!(result["code"], "exported", "{result}");
        assert_eq!(result["validation"]["publishable"], true);
        assert_eq!(
            result["validation"]["codes"]
                .as_array()
                .unwrap()
                .contains(&json!("track_alpha_blend")),
            has_blend
        );
        println!("Validation: {}", result["validation"]);
        let archive = PathBuf::from(result["archive"].as_str().unwrap());
        assert!(fs::metadata(&archive).unwrap().len() > 0);
        println!("Staged {}", archive.display());
    }

    #[test]
    #[ignore = "requires a single unpacked isolated Enhanced package and expected probe queries"]
    fn probe_exported_collision_over_http() {
        use crate::{
            document::Document,
            import::{Installation, LoadPolicy},
        };
        use nfs_formats::crp::Crp;
        let root = PathBuf::from(std::env::var_os("TRACK_EDITOR_TEST_VERIFIED").unwrap());
        let installation = Installation::discover(&root).unwrap();
        assert_eq!(installation.tracks.len(), 1);
        let track = installation
            .load_with(&installation.tracks[0].id, LoadPolicy::new(false))
            .unwrap();
        let crp = Crp::parse(&track.track_geometry).unwrap();
        let materials = crp.materials(&track.track_geometry).unwrap();
        let grid = track
            .geometry
            .collision_grid(20., &|index| materials[index as usize].flags);
        crate::runoff::tests::audit(
            &grid,
            track.edges.as_ref().unwrap().iter().map(|(_, edge)| edge),
        );
        println!("Read {} collision triangles", grid.triangle_count());
        let mut doc =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        doc.load_objects(track.objects, track.object_scene, track.track_geometry);
        doc.edges = track.edges;
        doc.load_assets(track.assets);
        doc.load_textures(track.texture_catalog);
        let active = Arc::new(Mutex::new(Some(doc)));
        let endpoint = Endpoint::start(active, Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(300));
        let queries: Vec<serde_json::Value> =
            serde_json::from_str(&std::env::var("TRACK_EDITOR_TEST_QUERIES").unwrap()).unwrap();
        assert!(!queries.is_empty());
        for (i, spec) in queries.into_iter().enumerate() {
            let response = call(
                2 + i as u32,
                "tools/call",
                json!({"name":"probe_collision","arguments":spec["arguments"]}),
            );
            let body = &response["result"]["structuredContent"];
            assert_eq!(body["revision"], 0, "{response}");
            let probes = body["probes"].as_array().unwrap();
            println!(
                "Probe {i}: {:?}",
                probes.iter().map(|p| &p["reason"]).collect::<Vec<_>>()
            );
            let hit = probes
                .iter()
                .find(|p| p["reason"] == spec["reason"])
                .unwrap_or_else(|| panic!("{body}"));
            println!("Selected {i}: {hit}");
            if let Some(kind) = spec.get("surface") {
                assert_eq!(&hit["patch"]["surface_type"], kind);
            }
        }
    }

    #[test]
    #[ignore = "requires isolated Alps game data and an on-disk GLB fixture"]
    fn installed_alps_import_through_mcp() {
        use crate::{import::Installation, object_import::fsh_names, objects::MeshKey};
        use std::{fs, path::Path};

        let installation = std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").unwrap();
        let fixture = std::env::var_os("TRACK_EDITOR_TEST_GLB").unwrap();
        let staging = std::env::var_os("TRACK_EDITOR_IMPORT_STAGE").unwrap();
        let glb_base64 = STANDARD.encode(fs::read(&fixture).unwrap());
        let installation = Installation::discover(Path::new(&installation)).unwrap();
        let track = installation.load("alps").unwrap();
        let files = track.files.clone();
        let original = [
            files.geometry.clone(),
            files.fsh.clone(),
            files.object_scene.clone().unwrap(),
        ]
        .map(|path| {
            (
                path.clone(),
                fs::read(installation.root.join(path)).unwrap(),
            )
        });
        let isolated = tempfile::tempdir().unwrap();
        for (relative, bytes) in &original {
            let path = isolated.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let isolated_root = isolated.path().canonicalize().unwrap();
        let mut document = Document::new(
            isolated_root.clone(),
            track.files,
            track.camera_bytes,
            &track.scene,
        )
        .unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let baseline = tool(2, "get_editor_context", json!({}));
        assert_eq!(
            tool(3, "inspect_object_import", json!({"glb_base64":"bad!"}))["code"],
            "invalid_import"
        );
        let inspected = tool(4, "inspect_object_import", json!({"glb_base64":glb_base64}));
        assert_eq!(inspected["revision"], baseline["revision"]);
        assert_eq!(inspected["pivot"], json!([0.0, 0.0, 0.0]));
        assert_eq!(
            tool(
                5,
                "inspect_object_import",
                json!({"glb_base64":glb_base64, "texture_bindings":{"1":"NONE"}})
            )["code"],
            "invalid_import"
        );
        {
            let current = shared.lock().unwrap();
            assert!(!current.as_ref().unwrap().can_undo());
        }
        let request = json!({
            "document_id": inspected["document_id"], "expected_revision": inspected["revision"],
            "position": [-146.6, 0.3, 224.9], "glb_base64": glb_base64,
        });
        let imported = tool(6, "import_object", request.clone());
        assert_eq!(imported["revision"], 1, "{imported:#}");
        assert_eq!(tool(7, "import_object", request)["code"], "conflict");
        let tag = imported["asset_tag"].as_u64().unwrap() as u32;
        let id = imported["placement_id"].as_u64().unwrap() as usize;
        let listed = tool(8, "list_track_assets", json!({}));
        assert!(
            listed["assets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|asset| asset["tag"] == tag)
        );
        let textures = tool(
            9,
            "list_object_textures",
            json!({"document_id": baseline["document_id"], "object_id": id}),
        );
        let texture_names: Vec<_> = textures["textures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert!(!texture_names.is_empty());
        let mut guard = shared.lock().unwrap();
        let document = guard.as_mut().unwrap();
        assert_eq!(document.object(id).unwrap().source, MeshKey::Scn(tag));
        let snapshot = document.stage_track(Path::new(&staging)).unwrap();
        println!("MCP snapshot {}", snapshot.display());
        let second_id = document
            .create_object(tag, [-146.0, 0.3, 227.7], [0.0; 3])
            .unwrap()
            .object
            .unwrap()
            .id;
        let report = document.save_changes();
        let scene_path = isolated_root.join(&original[2].0);
        let geometry_path = isolated_root.join(&original[0].0);
        let fsh_path = isolated_root.join(&original[1].0);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(
            report.saved,
            [scene_path.clone(), geometry_path.clone(), fsh_path.clone()]
        );
        assert!(!document.has_unsaved_changes());
        let textures_only = document.export_textures(Path::new(&staging)).unwrap();
        assert_eq!(fs::read(textures_only).unwrap(), original[1].1);
        assert!(document.stage_track(isolated.path()).is_err());
        let blocked = tempfile::NamedTempFile::new_in(&staging).unwrap();
        let entry_count = fs::read_dir(&staging).unwrap().count();
        assert!(document.stage_track(blocked.path()).is_err());
        assert_eq!(fs::read_dir(&staging).unwrap().count(), entry_count);
        let stock_tag = document
            .assets()
            .iter()
            .find(|asset| asset.tag != tag)
            .unwrap()
            .tag;
        document
            .create_object(stock_tag, [1.0, 2.0, 3.0], [0.0; 3])
            .unwrap();
        let report = document.save_changes();
        assert_eq!(
            report.saved,
            std::slice::from_ref(&scene_path),
            "{:?}",
            report.failed
        );
        assert!(report.failed.is_empty());
        let mut placements = Vec::new();
        crate::objects::read_scn(&fs::read(scene_path).unwrap(), &mut placements).unwrap();
        assert!(
            placements
                .iter()
                .any(|object| object.source == MeshKey::Scn(tag))
        );
        assert_eq!(placements.last().unwrap().source, MeshKey::Scn(stock_tag));
        assert_eq!(
            placements.last().unwrap().transform.position,
            [1.0, 2.0, 3.0]
        );
        document.undo();
        document.undo();
        assert!(document.object(second_id).is_none());
        document.undo();
        assert!(document.object(id).is_none());
        let undone = document.stage_track(Path::new(&staging)).unwrap();
        for (relative, bytes) in &original {
            assert_eq!(fs::read(undone.join(relative)).unwrap(), *bytes);
            assert_eq!(fs::read(installation.root.join(relative)).unwrap(), *bytes);
        }
        document.redo();
        assert_eq!(document.object(id).unwrap().source, MeshKey::Scn(tag));
        let redone = document.stage_track(Path::new(&staging)).unwrap();
        for (relative, _) in &original {
            assert_eq!(
                fs::read(redone.join(relative)).unwrap(),
                fs::read(snapshot.join(relative)).unwrap()
            );
        }
        let fsh = fs::read(snapshot.join(&files.fsh)).unwrap();
        let names = fsh_names(&fsh).unwrap();
        assert!(
            texture_names
                .iter()
                .all(|name| names.contains(<&[u8; 4]>::try_from(name.as_bytes()).unwrap()))
        );
        document.redo();
        assert_eq!(
            document.object(second_id).unwrap().source,
            MeshKey::Scn(tag)
        );
        assert_eq!(document.revision(), 8);
    }

    #[test]
    #[ignore = "requires an isolated installed copy of Alps"]
    fn installed_alps_shared_texture_through_mcp() {
        use std::{fs, path::Path};

        use crate::import::Installation;

        let installation = std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").unwrap();
        let source = Installation::discover(Path::new(&installation)).unwrap();
        let files = source
            .tracks
            .iter()
            .find(|track| track.id == "alps")
            .unwrap();
        let relative_dir = files.fsh.parent().unwrap();
        let original_path = source.root.join(&files.fsh);
        let isolated = tempfile::tempdir().unwrap();
        let isolated_dir = isolated.path().join(relative_dir);
        fs::create_dir_all(&isolated_dir).unwrap();
        for entry in fs::read_dir(source.root.join(relative_dir)).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with("alps")
            {
                fs::copy(entry.path(), isolated_dir.join(entry.file_name())).unwrap();
            }
        }
        let copy = Installation::discover(isolated.path()).unwrap();
        let track = copy.load("alps").unwrap();
        let path = track.root.join(&track.files.fsh);
        let original = fs::read(&path).unwrap();
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_textures(track.texture_catalog);
        let common: Vec<_> = document
            .objects()
            .filter(|object| {
                document
                    .object_textures(object.id)
                    .unwrap()
                    .iter()
                    .any(|entry| entry.name == "rda1")
            })
            .take(2)
            .map(|object| object.id)
            .collect();
        assert_eq!(common.len(), 2);

        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]["structuredContent"]
                .clone()
        };
        let context = tool(2, "get_editor_context", json!({}));
        let document_id = &context["document_id"];
        let listing = tool(
            3,
            "list_object_textures",
            json!({
                "document_id": document_id, "object_id": common[0],
            }),
        );
        let texture = listing["textures"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "rda1")
            .unwrap();
        assert_eq!(
            (texture["width"].as_u64(), texture["height"].as_u64()),
            (Some(128), Some(128))
        );
        let pixels = [10, 240, 180, 155];
        let png = crate::textures::test_support::encode_png(256, 256, pixels);
        let result = tool(
            4,
            "replace_track_texture",
            json!({
                "document_id": document_id, "expected_revision": listing["revision"],
                "texture_name": "rda1", "png_base64": STANDARD.encode(png),
            }),
        );
        assert_eq!(result["texture"]["replaced"], true);
        let other = tool(
            5,
            "list_object_textures",
            json!({
                "document_id": document_id, "object_id": common[1],
            }),
        );
        assert!(
            other["textures"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry == &result["texture"])
        );
        let staging = tempfile::tempdir().unwrap();
        let staged = shared
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .export_textures(staging.path())
            .unwrap();
        let bytes = fs::read(staged).unwrap();
        let fsh = nfs_formats::fsh::Fsh::parse(&bytes).unwrap();
        let index = fsh
            .entries
            .iter()
            .position(|entry| entry.name == "rda1")
            .unwrap();
        for level in 0..fsh.entries[index].blocks[0].mip_levels() {
            let image = fsh.decode_mip(&bytes, index, level).unwrap();
            let dimension = (256_u32 >> level).max(1);
            assert_eq!((image.width, image.height), (dimension, dimension));
            assert!(
                image
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == pixels)
            );
        }
        assert_eq!(fs::read(&path).unwrap(), original);

        let mut state = shared.lock().unwrap();
        let document = state.as_mut().unwrap();
        assert!(document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [path.as_path()]);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(!document.has_unsaved_changes());
        let reopened = copy.load("alps").unwrap();
        assert_eq!(
            (
                reopened.textures[index].width,
                reopened.textures[index].height
            ),
            (256, 256)
        );
        assert!(
            reopened.textures[index].mips[0]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == pixels)
        );

        document.undo();
        assert!(document.has_unsaved_changes());
        assert_eq!(document.save_changes().saved, [path.as_path()]);
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(fs::read(original_path).unwrap(), original);
    }

    #[test]
    fn registration_validation_tool_reports_diagnostics_without_writing() {
        use nfs_formats::career::TRACK_RECORD_SIZE;
        use std::{fs, path::Path};

        let root = tempfile::tempdir().unwrap();
        let installation = root.path().join("install");
        let save = root.path().join("save");
        fs::create_dir_all(installation.join("FEData/Data")).unwrap();
        fs::create_dir_all(&save).unwrap();
        let mut catalogue = vec![0; TRACK_RECORD_SIZE];
        catalogue[0..4].copy_from_slice(&1u32.to_le_bytes());
        catalogue[8..13].copy_from_slice(b"stock");
        fs::write(
            installation.join(crate::circuit_registration::CATALOGUE),
            &catalogue,
        )
        .unwrap();
        let mut saved = catalogue.clone();
        saved[0..4].copy_from_slice(&42u32.to_le_bytes());
        let saved_path = save.join("nfs5.trk");
        fs::write(&saved_path, &saved).unwrap();

        let active: SharedDocument = Arc::new(Mutex::new(None));
        let endpoint = Endpoint::start(active, Default::default(), None).unwrap();
        let call = connect_with_timeout(&endpoint, Duration::from_secs(60));
        let tool = |id, name, arguments| {
            call(id, "tools/call", json!({"name":name,"arguments":arguments}))["result"]
                ["structuredContent"]
                .clone()
        };
        let output = tool(
            2,
            "validate_registration_targets",
            json!({
                "track_id": "new_track",
                "registration_targets": [{
                    "installation": installation,
                    "save_directory": save,
                }],
            }),
        );
        assert_eq!(output["code"], "validation_failed", "{output:#}");
        assert_eq!(output["compatible"], false);
        assert!(
            output["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["code"] == "saved_records_mismatch"),
            "{output:#}"
        );
        assert_eq!(fs::read(&saved_path).unwrap(), saved);
        assert!(Path::new(&saved_path).is_file());
    }

    #[test]
    fn racing_line_read_without_a_document_reports_no_document() {
        let shared = Arc::new(Mutex::new(None));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let result = call(
            2,
            "tools/call",
            json!({
                "name": "get_racing_line",
                "arguments": {
                    "document_id": "00000000-0000-0000-0000-000000000000",
                    "expected_revision": 0,
                    "direction": "forward",
                },
            }),
        )["result"]
            .clone();
        assert_eq!(result["isError"], true, "{result:#}");
        assert_eq!(result["structuredContent"]["code"], "no_document");
    }
    #[test]
    fn racing_line_read_preserves_state_and_undoes_a_backward_edit() {
        use crate::circuit::tests::oval;

        let source = tempfile::tempdir().unwrap();
        let mut document = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
        document.select(0);
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Arc::new(Endpoint::start(shared.clone(), Default::default(), None).unwrap());
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let content = |id, name, arguments| {
            let result = tool(id, name, arguments);
            assert_ne!(result["isError"], true, "{result:#}");
            result["structuredContent"].clone()
        };
        let error = |id, name, arguments| {
            let result = tool(id, name, arguments);
            assert_eq!(result["isError"], true, "{result:#}");
            result["structuredContent"].clone()
        };

        let context = content(2, "get_editor_context", json!({}));
        assert_eq!(context["revision"], 0);
        assert_eq!(context["selected_camera"]["id"], 0);
        let target = |revision| {
            json!({
                "document_id": context["document_id"],
                "expected_revision": revision,
            })
        };
        let slices = oval().slices().unwrap();
        let count = slices.len();
        let start = slices[37].center.to_array();
        let mut start_request = target(0);
        start_request["position"] = json!(start);
        start_request["direction"] = json!("backward");
        let start_result = content(3, "set_circuit_start", start_request);
        assert_eq!(start_result["revision"], 1);
        assert_eq!(start_result["start"]["slice"], 37);
        let current = content(4, "get_editor_context", json!({}));
        assert_eq!(current["revision"], 1);
        assert_eq!(current["can_undo"], true);
        assert_eq!(current["can_redo"], false);

        let mut read_request = target(1);
        read_request["direction"] = json!("backward");
        let baseline = content(5, "get_racing_line", read_request.clone());
        let centers: Vec<_> = slices.iter().map(|slice| slice.center.to_array()).collect();
        assert_eq!(baseline["document_id"], context["document_id"]);
        assert_eq!(baseline["track_id"], "coastal");
        assert_eq!(baseline["revision"], 1);
        assert_eq!(baseline["direction"], "backward");
        assert_eq!(baseline["point_count"], count);
        let points: Vec<[f32; 3]> = serde_json::from_value(baseline["points"].clone()).unwrap();
        assert_eq!(points, centers);
        assert_eq!(baseline["source"], "generated");
        assert_eq!(baseline["dimensions"], "xyz");
        assert_eq!(baseline["heights"], "available");
        assert_eq!(baseline["index_convention"], "route_slice");
        assert_eq!(baseline["start_slice"], 37);
        let crp_indices: Vec<_> = (0..count)
            .map(|index| (index + count - 37) % count)
            .collect();
        assert_eq!(baseline["crp_indices"], json!(crp_indices));

        let before = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.selected,
                document.has_unsaved_changes(),
                document.revision(),
                document.can_undo(),
                document.can_redo(),
            )
        };
        assert_eq!(before, (Some(0), true, 1, true, false));
        assert_eq!(
            content(6, "get_racing_line", read_request.clone()),
            baseline
        );
        assert_eq!(content(7, "get_editor_context", json!({})), current);
        let after = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.selected,
                document.has_unsaved_changes(),
                document.revision(),
                document.can_undo(),
                document.can_redo(),
            )
        };
        assert_eq!(after, before);

        let mut stale_request = target(0);
        stale_request["direction"] = json!("backward");
        assert_eq!(
            error(8, "get_racing_line", stale_request)["code"],
            "conflict"
        );
        let mut invalid_request = target(1);
        invalid_request["direction"] = json!("sideways");
        assert_eq!(
            error(9, "get_racing_line", invalid_request)["code"],
            "invalid_direction"
        );

        let backward: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center - slice.right * 0.5).to_array())
            .collect();
        let mut set_request = target(1);
        set_request["direction"] = json!("backward");
        set_request["points"] = json!(backward);
        let set = content(10, "set_racing_line", set_request);
        assert_eq!(set["revision"], 2);
        assert_eq!(set["changed"], true);
        assert_eq!(set["line"]["direction"], "backward");
        assert_eq!(set["line"]["point_count"], count);
        assert_eq!(set["line"]["explicit"], true);

        let mut authored_request = target(2);
        authored_request["direction"] = json!("backward");
        let authored = content(11, "get_racing_line", authored_request);
        assert_eq!(authored["revision"], 2);
        assert_eq!(authored["source"], "authored");
        assert_eq!(authored["point_count"], count);
        let points: Vec<[f32; 3]> = serde_json::from_value(authored["points"].clone()).unwrap();
        assert_eq!(points, backward);
        assert_eq!(points[0], backward[0]);
        assert_ne!(points[0], backward[count - 1]);
        assert_eq!(authored["crp_indices"], json!(crp_indices));
        assert_eq!(
            error(12, "get_racing_line", read_request)["code"],
            "conflict"
        );

        let pump = run_history_requests(endpoint.clone(), shared.clone(), 1);
        let undo = content(13, "undo", target(2));
        assert_eq!(undo["revision"], 3);
        pump.join().unwrap();

        let mut restored_request = target(3);
        restored_request["direction"] = json!("backward");
        let restored = content(14, "get_racing_line", restored_request);
        let mut expected = baseline.clone();
        expected["revision"] = json!(3);
        assert_eq!(restored, expected);
    }
    #[test]
    fn racing_line_read_returns_native_points_and_diagnoses_invalid_files() {
        use crate::circuit::tests::oval;
        use std::fs;

        let source = tempfile::tempdir().unwrap();
        let document = crate::document::tests::enhanced_export_fixture(source.path(), &[]);
        fs::remove_file(source.path().join(crate::circuit::marker("coastal"))).unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let tool = |id, name, arguments| {
            call(
                id,
                "tools/call",
                json!({"name": name, "arguments": arguments}),
            )["result"]
                .clone()
        };
        let content = |id, name, arguments| {
            let result = tool(id, name, arguments);
            assert_ne!(result["isError"], true, "{result:#}");
            result["structuredContent"].clone()
        };
        let error = |id, name, arguments| {
            let result = tool(id, name, arguments);
            assert_eq!(result["isError"], true, "{result:#}");
            result["structuredContent"].clone()
        };

        let context = content(2, "get_editor_context", json!({}));
        assert_eq!(context["revision"], 0);
        let target = |revision| {
            json!({
                "document_id": context["document_id"],
                "expected_revision": revision,
            })
        };
        let count = oval().slices().unwrap().len();
        let line_bytes = |points: &[[f32; 2]]| {
            let mut bytes = 1u32.to_le_bytes().to_vec();
            for [x, z] in points {
                bytes.extend(x.to_le_bytes());
                bytes.extend(z.to_le_bytes());
            }
            bytes
        };
        let forward_points: Vec<_> = (0..count)
            .map(|index| [index as f32, index as f32 + 0.25])
            .collect();
        let backward_points: Vec<_> = (0..count)
            .map(|index| [1000.0 - index as f32, index as f32 + 0.5])
            .collect();
        let forward_path = source
            .path()
            .join(crate::circuit::line_path("coastal", false));
        let backward_path = source
            .path()
            .join(crate::circuit::line_path("coastal", true));
        fs::create_dir_all(forward_path.parent().unwrap()).unwrap();
        fs::write(&forward_path, line_bytes(&forward_points)).unwrap();
        fs::write(&backward_path, line_bytes(&backward_points)).unwrap();

        let mut forward_request = target(0);
        forward_request["direction"] = json!("forward");
        let forward = content(3, "get_racing_line", forward_request.clone());
        assert_eq!(forward["track_id"], "coastal");
        assert_eq!(forward["revision"], 0);
        assert_eq!(forward["direction"], "forward");
        assert_eq!(forward["point_count"], count);
        let points: Vec<[f32; 2]> = serde_json::from_value(forward["points"].clone()).unwrap();
        assert_eq!(points, forward_points);
        assert_eq!(forward["source"], "native");
        assert_eq!(forward["dimensions"], "xz");
        assert_eq!(forward["heights"], "unavailable");
        assert_eq!(forward["index_convention"], "crp_point");
        assert!(
            forward["resource"]
                .as_str()
                .is_some_and(|path| path.contains("coastal0.lsp")),
            "{forward:#}"
        );

        let mut backward_request = target(0);
        backward_request["direction"] = json!("backward");
        let backward = content(4, "get_racing_line", backward_request);
        assert_eq!(backward["point_count"], count);
        let points: Vec<[f32; 2]> = serde_json::from_value(backward["points"].clone()).unwrap();
        assert_eq!(points, backward_points);
        assert_ne!(points, forward_points);
        assert_eq!(points[0], backward_points[0]);
        assert_ne!(points[0], backward_points[count - 1]);

        let before = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.selected,
                document.has_unsaved_changes(),
                document.revision(),
                document.can_undo(),
                document.can_redo(),
            )
        };
        assert_eq!(before, (None, false, 0, false, false));
        assert_eq!(content(5, "get_editor_context", json!({})), context);
        let mut invalid_request = target(0);
        invalid_request["direction"] = json!("sideways");
        assert_eq!(
            error(6, "get_racing_line", invalid_request)["code"],
            "invalid_direction"
        );

        let mut header = 2u32.to_le_bytes().to_vec();
        header.extend_from_slice(&line_bytes(&forward_points)[4..]);
        fs::write(&forward_path, header).unwrap();
        let bad_header = error(7, "get_racing_line", forward_request.clone());
        assert_eq!(bad_header["code"], "line_header");
        assert!(
            bad_header["message"]
                .as_str()
                .is_some_and(|message| message.contains("header 2; expected 1")),
            "{bad_header:#}"
        );

        let mut malformed = 1u32.to_le_bytes().to_vec();
        malformed.extend([1, 2, 3, 4, 5, 6]);
        fs::write(&forward_path, malformed).unwrap();
        assert_eq!(
            error(8, "get_racing_line", forward_request.clone())["code"],
            "line_malformed"
        );

        fs::write(&forward_path, line_bytes(&forward_points[..2])).unwrap();
        let count_error = error(9, "get_racing_line", forward_request.clone());
        assert_eq!(count_error["code"], "line_point_count");
        assert_eq!(count_error["point_index"], 2);
        assert!(
            count_error["message"]
                .as_str()
                .is_some_and(|message| message.contains(&format!("expected {count}"))),
            "{count_error:#}"
        );

        let mut non_finite = forward_points.clone();
        non_finite[5] = [f32::NAN, 12.0];
        fs::write(&forward_path, line_bytes(&non_finite)).unwrap();
        let non_finite = error(10, "get_racing_line", forward_request.clone());
        assert_eq!(non_finite["code"], "line_non_finite");
        assert_eq!(non_finite["point_index"], 5);

        fs::remove_file(&forward_path).unwrap();
        let missing = error(11, "get_racing_line", forward_request);
        assert_eq!(missing["code"], "line_missing");
        assert!(
            missing["message"]
                .as_str()
                .is_some_and(|message| message.contains("coastal0.lsp")),
            "{missing:#}"
        );

        let after = {
            let active = shared.lock().unwrap();
            let document = active.as_ref().unwrap();
            (
                document.selected,
                document.has_unsaved_changes(),
                document.revision(),
                document.can_undo(),
                document.can_redo(),
            )
        };
        assert_eq!(after, before);
    }
    #[test]
    fn readme_racing_line_example_replays_against_generated_fixture() {
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let mut route = crate::circuit::tests::oval();
        route.id = "test_oval".to_owned();
        let slices = route.slices().unwrap();
        route.gameplay.start_position = Some(slices[37].center.to_array());
        let marker = root.path().join(crate::circuit::marker("test_oval"));
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, serde_json::to_vec(&route).unwrap()).unwrap();

        const CAMERAS: &str = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nCamera one\n";
        let mut files = crate::document::track_fixture();
        files.id = "test_oval".to_owned();
        let document = Document::new(
            root.path().to_owned(),
            files,
            CAMERAS.as_bytes().to_vec(),
            &nfs_formats::scn::Scene::parse(CAMERAS).unwrap(),
        )
        .unwrap();
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared, Default::default(), None).unwrap();
        let call = connect(&endpoint);
        let context = call(
            2,
            "tools/call",
            json!({"name": "get_editor_context", "arguments": {}}),
        )["result"]["structuredContent"]
            .clone();
        // This request is the example from the README, including the revision.
        let response = call(
            3,
            "tools/call",
            json!({
                "name": "get_racing_line",
                "arguments": {
                    "document_id": context["document_id"],
                    "expected_revision": 0,
                    "direction": "forward",
                },
            }),
        )["result"]
            .clone();
        assert_ne!(response["isError"], true, "{response:#}");
        let line = &response["structuredContent"];
        assert_eq!(line["document_id"], context["document_id"]);
        assert_eq!(line["track_id"], "test_oval");
        assert_eq!(line["revision"], 0);
        assert_eq!(line["direction"], "forward");
        assert_eq!(line["point_count"], 106);
        assert_eq!(line["source"], "generated");
        assert_eq!(line["dimensions"], "xyz");
        assert_eq!(line["heights"], "available");
        assert_eq!(line["index_convention"], "route_slice");
        assert_eq!(line["start_slice"], 37);

        let points = line["points"].as_array().unwrap();
        let crp_indices = line["crp_indices"].as_array().unwrap();
        assert_eq!(points.len(), 106);
        assert_eq!(crp_indices.len(), points.len());
        let assert_position = |value: &serde_json::Value, expected: [f64; 3]| {
            let actual = value.as_array().unwrap();
            assert_eq!(actual.len(), 3, "{value:#}");
            for (axis, expected) in actual.iter().zip(expected) {
                let actual = axis.as_f64().unwrap();
                assert!(
                    (actual - expected).abs() <= 0.0005,
                    "{actual} is not the documented {expected} in {value:#}"
                );
            }
        };
        assert_position(&points[0], [120.0, 0.0, 0.0]);
        assert_position(&points[1], [119.625, 0.0, 5.971]);
        assert_eq!(crp_indices[0], 69);
        assert_eq!(crp_indices[1], 70);
        for (index, crp_index) in crp_indices.iter().enumerate() {
            assert_eq!(
                crp_index.as_u64().unwrap(),
                ((index + 106 - 37) % 106) as u64,
                "route slice {index}"
            );
        }
    }
}
