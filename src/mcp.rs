use crate::{
    document::{Document, EditConflict, MoveRequest, ObjectEdit, Position},
    textures::MAX_PNG_BYTES,
};
use anyhow::{Context, Result, ensure};
use axum::Router;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use eframe::egui;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::json;
use std::{
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, Mutex},
};
use tokio::runtime::{Builder, Runtime};

pub type SharedDocument = Arc<Mutex<Option<Document>>>;

#[derive(Clone)]
struct EditorTools {
    document: SharedDocument,
    ui: egui::Context,
    tool_router: ToolRouter<Self>,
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

fn texture_error(error: anyhow::Error, code: &str) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "code": if error.is::<EditConflict>() { "conflict" } else { code },
        "message": format!("{error:#}"),
    }))
}

impl EditorTools {
    fn apply_object_edit(&self, target: ObjectTarget, edit: ObjectEdit) -> CallToolResult {
        let mut document = self.document.lock().expect("editor state");
        let result = (|| {
            let document = document.as_mut().ok_or(EditConflict)?;
            document.check_revision(&target.document_id, target.expected_revision)?;
            document
                .edit_object(target.object_id, edit)
                .map(|result| json!(result))
        })();
        match result {
            Ok(result) => {
                self.ui.request_repaint();
                CallToolResult::structured(result)
            }
            Err(error) => CallToolResult::structured_error(json!({
                "code": if error.is::<EditConflict>() { "conflict" } else { "invalid_object_edit" },
                "message": error.to_string(),
            })),
        }
    }
}

#[tool_router]
impl EditorTools {
    #[tool(
        description = "Read the active track document, revision, and selected camera in game coordinates."
    )]
    fn get_editor_context(&self) -> CallToolResult {
        let document = self.document.lock().expect("editor state");
        CallToolResult::structured(json!(Document::context(document.as_ref())))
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
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for EditorTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("porsche-track-editor", env!("CARGO_PKG_VERSION")),
        )
    }
}

pub struct Endpoint {
    pub url: String,
    pub port: u16,
    runtime: Option<Runtime>,
}

impl Endpoint {
    pub fn start(document: SharedDocument, ui: egui::Context, port: Option<u16>) -> Result<Self> {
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
        let service = StreamableHttpService::new(
            move || {
                Ok(EditorTools {
                    document: document.clone(),
                    ui: ui.clone(),
                    tool_router: EditorTools::tool_router(),
                })
            },
            Arc::new(LocalSessionManager::default()),
            config,
        );
        let router = Router::new().nest_service("/mcp", service);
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
        })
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
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        time::Duration,
    };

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
            document: Default::default(),
            ui: Default::default(),
            tool_router: EditorTools::tool_router(),
        };
        assert_eq!(
            tools.get_editor_context().structured_content.unwrap(),
            json!({ "document_id": null, "track_id": null, "revision": null, "selected_camera": null }),
        );
    }

    fn connect(
        endpoint: &Endpoint,
    ) -> impl Fn(u32, &str, serde_json::Value) -> serde_json::Value + '_ {
        let host = endpoint
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/mcp");
        let send = move |session: &str, request: serde_json::Value| {
            let mut stream = TcpStream::connect(host).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let body = request.to_string();
            let length = body.len();
            write!(stream, "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n{session}Connection: close\r\n\r\n{body}").unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).unwrap();
            let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
            assert!(
                headers.starts_with("HTTP/1.1 200 ") || headers.starts_with("HTTP/1.1 202 "),
                "{reply}"
            );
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
                    .unwrap()
            } else {
                serde_json::from_slice(&bytes).unwrap()
            };
            (headers.to_owned(), data)
        };
        let (headers, initialized) = send(
            "",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-11-25", "capabilities": {},
                            "clientInfo": { "name": "test", "version": "1" } }
            }),
        );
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
        send(
            &session,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        );
        move |id, method, params| {
            send(
                &session,
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            )
            .1
        }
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
            assert!(image.rgba.chunks_exact(4).all(|pixel| pixel == pixels));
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
                .chunks_exact(4)
                .all(|pixel| pixel == pixels)
        );

        document.undo();
        assert!(document.has_unsaved_changes());
        assert_eq!(document.save_changes().saved, [path.as_path()]);
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(fs::read(original_path).unwrap(), original);
    }
}
