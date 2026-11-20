use crate::document::{Document, EditConflict, MoveRequest, ObjectEdit, Position};
use anyhow::{Context, Result};
use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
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
use uuid::Uuid;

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
    pub token: String,
    runtime: Option<Runtime>,
}

impl Endpoint {
    pub fn start(document: SharedDocument, ui: egui::Context) -> Result<Self> {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("Cannot bind MCP to loopback")?;
        listener.set_nonblocking(true)?;
        let host = listener.local_addr()?.to_string();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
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
        let router =
            Router::new()
                .nest_service("/mcp", service)
                .layer(middleware::from_fn_with_state(
                    format!("Bearer {token}"),
                    authorize,
                ));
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
            token,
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

async fn authorize(State(expected): State<String>, request: Request, next: Next) -> Response {
    let authorized = request
        .headers()
        .get(header::AUTHORIZATION)
        .is_some_and(|header| header.as_bytes() == expected.as_bytes());
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response();
    }
    next.run(request).await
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
    fn local_endpoint_rejects_unauthorized_and_browser_requests() {
        let endpoint = Endpoint::start(Default::default(), Default::default()).unwrap();
        let host = endpoint
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/mcp");
        assert!(host.starts_with("127.0.0.1:"));
        let bearer = format!("Authorization: Bearer {}\r\n", endpoint.token);
        let origin = format!("{bearer}Origin: http://{host}\r\n");

        for (request_host, headers, status) in [
            (host, "", "401"),
            (host, origin.as_str(), "403"),
            ("untrusted.invalid", bearer.as_str(), "403"),
        ] {
            let mut stream = TcpStream::connect(host).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            write!(stream, "POST /mcp HTTP/1.1\r\nHost: {request_host}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            let mut status_line = String::new();
            BufReader::new(stream).read_line(&mut status_line).unwrap();
            assert_eq!(status_line.split_whitespace().nth(1), Some(status));
        }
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

    #[test]
    fn object_tools_work_through_streamable_http() {
        use nfs_formats::scn::Scene;
        const SCENE: &str =
            "GEOM_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\n0 1213419078 0 0 -1 1 1 100\nProp";
        let mut document = Document::new(
            std::path::PathBuf::new(),
            crate::document::track_fixture(),
            Vec::new(),
            &Scene::default(),
        )
        .unwrap();
        let mut objects = Vec::new();
        crate::objects::read_scn(SCENE.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(SCENE.as_bytes().to_vec()), Vec::new());
        let shared = Arc::new(Mutex::new(Some(document)));
        let endpoint = Endpoint::start(shared.clone(), Default::default()).unwrap();
        let host = endpoint
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/mcp");
        let send = |session: &str, request: serde_json::Value| {
            let mut stream = TcpStream::connect(host).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let credentials = &endpoint.token;
            let body = request.to_string();
            let length = body.len();
            write!(stream, "POST /mcp HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {credentials}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n{session}Connection: close\r\n\r\n{body}").unwrap();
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
        let call = |id: u32, method: &str, params: serde_json::Value| {
            send(
                &session,
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            )
            .1
        };
        let tools = call(2, "tools/list", json!({}));
        for name in [
            "list_objects",
            "move_object",
            "rotate_object",
            "delete_object",
            "move_camera",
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
    }
}
