//! A small MCP server for the M0 spikes. Throwaway. This is not product code.
//!
//! It stands in for the bus MCP server (PRD 9). It does not implement the bus
//! tools. It has three tools: `echo`, `whoami` and `slow`.
//!
//! - HTTP mode: Streamable HTTP on `127.0.0.1`, URL shape `/mcp/<token>`.
//!   An unknown token gets a 404 (PRD 12).
//! - stdio mode: a proxy that forwards to the HTTP server, as
//!   `agentrooms bus-proxy <url>` does in PRD 9. See [`proxy`].

pub mod proxy;

use std::{
    collections::HashMap,
    io::Write,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use axum::{
    Router,
    body::Body,
    extract::{Path, Request, State},
    response::{IntoResponse, Response},
    routing::any,
};
use http::StatusCode;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{tool::Extension, wrapper::Parameters},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_service::Service as _;

/// The label of the token on the connection. The HTTP layer sets it from the
/// URL. No tool accepts a label from the caller (PRD 12, "Identity").
#[derive(Debug, Clone)]
pub struct TokenLabel(pub String);

/// Append-only record of tool calls, one JSON object per line. A spike reads
/// this file to prove that the agent called a tool.
#[derive(Clone, Default)]
pub struct CallLog {
    file: Option<Arc<Mutex<std::fs::File>>>,
    memory: Arc<Mutex<Vec<Value>>>,
}

impl CallLog {
    pub fn to_file(path: &std::path::Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("open call log {}", path.display()))?;
        Ok(Self {
            file: Some(Arc::new(Mutex::new(file))),
            memory: Arc::default(),
        })
    }

    fn record(&self, label: &str, tool: &str, arguments: Value) {
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let entry = json!({
            "ts_ms": ts_ms.to_string(),
            "label": label,
            "tool": tool,
            "arguments": arguments,
        });
        if let Some(file) = &self.file {
            let mut file = file.lock().unwrap();
            let _ = writeln!(file, "{entry}");
            let _ = file.flush();
        }
        self.memory.lock().unwrap().push(entry);
    }

    /// The calls recorded in this process.
    pub fn entries(&self) -> Vec<Value> {
        self.memory.lock().unwrap().clone()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EchoArgs {
    /// The text to return.
    pub text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SlowArgs {
    /// How many seconds to wait before the tool returns.
    pub seconds: u64,
}

#[derive(Clone)]
pub struct TestTools {
    log: CallLog,
}

fn label_of(parts: &http::request::Parts) -> Result<String, ErrorData> {
    parts
        .extensions
        .get::<TokenLabel>()
        .map(|label| label.0.clone())
        .ok_or_else(|| ErrorData::internal_error("no token label on the connection", None))
}

#[tool_router]
impl TestTools {
    #[tool(description = "Return the given text unchanged.")]
    async fn echo(
        &self,
        Parameters(args): Parameters<EchoArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<String, ErrorData> {
        self.log
            .record(&label_of(&parts)?, "echo", json!({ "text": args.text }));
        Ok(args.text)
    }

    #[tool(description = "Return the label of the token on this connection.")]
    async fn whoami(
        &self,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<String, ErrorData> {
        let label = label_of(&parts)?;
        self.log.record(&label, "whoami", json!({}));
        Ok(label)
    }

    #[tool(
        description = "Wait for the given number of seconds, then return. Use it to keep a turn running."
    )]
    async fn slow(
        &self,
        Parameters(args): Parameters<SlowArgs>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<String, ErrorData> {
        self.log.record(
            &label_of(&parts)?,
            "slow",
            json!({ "seconds": args.seconds }),
        );
        tokio::time::sleep(Duration::from_secs(args.seconds)).await;
        Ok(format!("waited {} seconds", args.seconds))
    }
}

#[tool_handler(name = "room-test", version = "0.0.0")]
impl ServerHandler for TestTools {}

type McpService = StreamableHttpService<TestTools, LocalSessionManager>;

#[derive(Clone)]
struct AppState {
    /// token -> label
    tokens: Arc<HashMap<String, String>>,
    mcp: McpService,
}

async fn handle(
    State(mut state): State<AppState>,
    Path(token): Path<String>,
    mut request: Request,
) -> Response {
    // An unknown token gets a 404, and no other information (PRD 12).
    let Some(label) = state.tokens.get(&token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    request.extensions_mut().insert(TokenLabel(label.clone()));
    match state.mcp.call(request).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

/// A running HTTP server.
pub struct Running {
    pub addr: SocketAddr,
    pub log: CallLog,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    /// The URL for one token, in the shape of PRD 9.
    pub fn url(&self, token: &str) -> String {
        format!("http://{}/mcp/{token}", self.addr)
    }

    pub async fn wait(mut self) {
        let _ = (&mut self.task).await;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Start the HTTP server on loopback. `port` 0 selects a random port.
/// `tokens` maps each token to its label.
pub async fn serve(
    tokens: HashMap<String, String>,
    port: u16,
    log_path: Option<PathBuf>,
) -> Result<Running> {
    let log = match log_path {
        Some(path) => CallLog::to_file(&path)?,
        None => CallLog::default(),
    };

    let tools_log = log.clone();
    let mcp: McpService = StreamableHttpService::new(
        move || {
            Ok(TestTools {
                log: tools_log.clone(),
            })
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    let app = Router::new()
        .route("/mcp/{token}", any(handle))
        .with_state(AppState {
            tokens: Arc::new(tokens),
            mcp,
        });

    // Loopback only (PRD 12, "Local only").
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .context("bind 127.0.0.1")?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(Running { addr, log, task })
}
