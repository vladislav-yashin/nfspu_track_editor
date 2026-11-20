use crate::document::{Document, EditConflict, MoveRequest};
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
        io::{BufRead, BufReader, Write},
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
}
