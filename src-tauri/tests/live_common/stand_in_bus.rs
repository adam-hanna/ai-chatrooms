//! A stand-in bus for the M5 live checks (issue #382; `docs/design-m5.md`,
//! section 19.4): an MCP server on loopback with the bus tools of a
//! moderator of M5. The bus of `develop` does not have the tools `allow`,
//! `redirect` and `refuse` yet (issue 3.2 of M5), so the checks L1 and L2
//! give the agent this server as its bus.
//!
//! Rules:
//!
//! - The server name is the name of the real bus (`room`), so that the
//!   drivers find it with their own start checks and their own tool
//!   allowance (`--allowedTools mcp__room`, `default_tools_approval_mode`).
//! - The tools `send`, `members`, `read_log`, `close_room` and
//!   `request_compact` have the names, descriptions and input schemas of the
//!   real bus. `allow`, `redirect` and `refuse` have the schemas and the
//!   descriptions of design-m5 7.2. No tool changes a room: each call gets a
//!   fixed result, and the server records the tool name and the arguments.
//! - The URL has the form of a real bus URL: `/mcp/<64 hex characters>`. The
//!   scrub of `record.rs` thus removes the token from each output file, and
//!   the leak check finds it.
//! - Only `POST` on the path with the token reaches `rmcp`. Each other
//!   request gets `404` or `405` with no body.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::bus_mcp::tools::{self, CLOSE_ROOM, MEMBERS, READ_LOG, REQUEST_COMPACT, SEND};
use ai_chatrooms::drivers::BusUrl;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use http::{Method, StatusCode, Uri};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Value, json};
use tower_service::Service as _;

/// The moderator tools of M5 (design-m5 7.2).
pub const ALLOW: &str = "allow";
pub const REDIRECT: &str = "redirect";
pub const REFUSE: &str = "refuse";

/// The `notice_seq` of each result of `redirect` and `refuse`.
const NOTICE_SEQ: u64 = 900;

/// The `seq` of each result of `send`.
const SEND_SEQ: u64 = 901;

/// One call of a tool of the stand-in bus.
#[derive(Debug, Clone)]
pub struct BusCall {
    pub tool: String,
    pub args: Value,
    pub at: Instant,
}

/// The tools of the stand-in bus, in the order of `tools/list`: the tools of
/// the real bus that a moderator of M5 keeps, then the three tools of the
/// gate decision.
pub fn tool_list() -> Vec<Tool> {
    let kept = [SEND, MEMBERS, READ_LOG, CLOSE_ROOM, REQUEST_COMPACT];
    let mut out: Vec<Tool> = tools::tool_specs()
        .into_iter()
        .filter(|spec| kept.contains(&spec.name))
        .map(|spec| tool(spec.name, spec.description, spec.input_schema))
        .collect();
    let seq = json!({ "type": "integer", "minimum": 1,
        "description": "The seq of a message that waits for your decision." });
    let reason = json!({ "type": "string", "minLength": 1, "maxLength": 280,
        "description": "One or two short sentences. The sender gets it." });
    out.push(tool(
        ALLOW,
        "Moderator only. Deliver a message that waits for your decision to the members that \
         its sender named. The first decision of a message wins.",
        json!({ "type": "object", "required": ["seq"], "additionalProperties": false,
            "properties": { "seq": seq } }),
    ));
    out.push(tool(
        REDIRECT,
        "Moderator only. Deliver a message that waits for your decision to other members than \
         its sender named. The sender gets a message with your reason before the new \
         recipients get the message. You cannot change the text of the message.",
        json!({ "type": "object", "required": ["seq", "to", "reason"],
            "additionalProperties": false,
            "properties": {
                "seq": { "type": "integer", "minimum": 1 },
                "to": { "type": "array", "items": { "type": "string" }, "minItems": 1,
                    "description": "The members that get the message, and not the members \
                        that the sender named. Member names, or \"all\". The sender and you \
                        are left out." },
                "reason": { "type": "string", "minLength": 1, "maxLength": 280,
                    "description": "One or two short sentences. The sender and the new \
                        recipients get it." } } }),
    ));
    out.push(tool(
        REFUSE,
        "Moderator only. Do not deliver a message that waits for your decision. The sender \
         gets a message with your reason. Nobody else gets a turn.",
        json!({ "type": "object", "required": ["seq", "reason"], "additionalProperties": false,
            "properties": { "seq": { "type": "integer", "minimum": 1 }, "reason": reason } }),
    ));
    out
}

fn tool(name: &'static str, description: &'static str, schema: Value) -> Tool {
    let schema = match schema {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    Tool::new(name, description, schema)
}

/// The fixed result of a call. `Err` is a tool error with this text.
pub fn result_of(tool: &str, args: &Value) -> Result<Value, String> {
    let seq = args.get("seq").and_then(Value::as_u64);
    match tool {
        ALLOW => Ok(json!({ "seq": seq, "delivered_to": ["rev"], "to_human": false })),
        REDIRECT => Ok(json!({
            "seq": seq,
            "delivered_to": args.get("to").cloned().unwrap_or(json!([])),
            "to_human": false,
            "notice_seq": NOTICE_SEQ,
        })),
        REFUSE => Ok(json!({ "seq": seq, "notice_seq": NOTICE_SEQ })),
        SEND => Ok(json!({ "seq": SEND_SEQ, "delivered_to": [], "to_human": true })),
        MEMBERS => Ok(json!({ "members": [
            { "name": "lead", "role": "moderator", "is_moderator": true, "kind": "agent" },
            { "name": "impl", "role": "implementer", "is_moderator": false, "kind": "agent" },
            { "name": "rev", "role": "reviewer", "is_moderator": false, "kind": "agent" },
            { "name": "human", "role": "", "is_moderator": false, "kind": "human" },
        ] })),
        READ_LOG => Ok(json!({ "messages": [] })),
        REQUEST_COMPACT => Ok(json!({ "ok": true })),
        CLOSE_ROOM => Err("close_room is not part of this live check".to_owned()),
        other => Err(format!("unknown tool {other}")),
    }
}

struct Core {
    token: String,
    calls: Mutex<Vec<BusCall>>,
}

/// The stand-in bus. Drop or [`StandInBus::stop`] ends the server.
pub struct StandInBus {
    core: Arc<Core>,
    addr: SocketAddr,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Clone)]
struct AppState {
    core: Arc<Core>,
    mcp: StreamableHttpService<Handler, NeverSessionManager>,
}

#[derive(Clone)]
struct Handler {
    core: Arc<Core>,
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tool_list()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tool_list().into_iter().find(|tool| tool.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.map_or(Value::Null, Value::Object);
        let name = request.name.to_string();
        let outcome = result_of(&name, &args);
        self.core.calls.lock().unwrap().push(BusCall {
            tool: name,
            args,
            at: Instant::now(),
        });
        let result = match outcome {
            // One text block with the JSON, as the real bus (issue #415).
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

fn refuse(status: StatusCode) -> Response {
    status.into_response()
}

async fn handle(State(state): State<AppState>, request: Request) -> Response {
    let path_ok = request
        .uri()
        .path()
        .strip_prefix("/mcp/")
        .is_some_and(|token| token == state.core.token);
    if !path_ok {
        return refuse(StatusCode::NOT_FOUND);
    }
    if request.method() != Method::POST {
        return refuse(StatusCode::METHOD_NOT_ALLOWED);
    }
    let (parts, body) = request.into_parts();
    let mut inner = Request::new(body);
    *inner.method_mut() = parts.method;
    *inner.uri_mut() = Uri::from_static("/mcp");
    *inner.version_mut() = parts.version;
    *inner.headers_mut() = parts.headers;
    let mut mcp = state.mcp.clone();
    match mcp.call(inner).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

/// 32 random bytes as 64 hex characters: the form of a member token.
fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).unwrap();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl StandInBus {
    /// Starts the server on a free loopback port.
    pub async fn start() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let core = Arc::new(Core {
            token: new_token(),
            calls: Mutex::new(Vec::new()),
        });
        let port = addr.port();
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            .with_allowed_hosts([format!("127.0.0.1:{port}"), format!("localhost:{port}")])
            .enforce_origin_validation();
        let handler_core = Arc::clone(&core);
        let mcp = StreamableHttpService::new(
            move || {
                Ok(Handler {
                    core: Arc::clone(&handler_core),
                })
            },
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let app = Router::new().fallback(handle).with_state(AppState {
            core: Arc::clone(&core),
            mcp,
        });
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Arc::new(Self {
            core,
            addr,
            task: Mutex::new(Some(task)),
        })
    }

    /// The URL of the bus, with the token. Never print it.
    pub fn url(&self) -> BusUrl {
        BusUrl::new(format!(
            "http://127.0.0.1:{}/mcp/{}",
            self.addr.port(),
            self.core.token
        ))
    }

    /// The token, for the leak checks of the test.
    pub fn token(&self) -> String {
        self.core.token.clone()
    }

    /// Each call so far, in order.
    pub fn calls(&self) -> Vec<BusCall> {
        self.core.calls.lock().unwrap().clone()
    }

    /// The count of calls so far.
    pub fn call_count(&self) -> usize {
        self.core.calls.lock().unwrap().len()
    }

    /// Ends the server.
    pub fn stop(&self) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
    }
}

impl Drop for StandInBus {
    fn drop(&mut self) {
        self.stop();
    }
}
