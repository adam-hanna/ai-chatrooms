//! The recording bus of spike S1 (issue #560; design
//! `docs/design-agent-identity.md`, section 11.2, "record mode").
//!
//! An MCP server on loopback with the server name of the real bus (`room`)
//! and the agent tools `send`, `members` and `read_log` (the real names,
//! descriptions and schemas; fixed results, as `live_common::stand_in_bus`).
//! It has its own accept loop, as the real bus: for each accepted connection
//! it first looks up the owner of the client end (`owner::look_up`), as R1
//! will do before the first request, and only then serves the connection. It
//! refuses nothing: it only records.
//!
//! The real `BusServer` has no place for the lookup before issue #563, so the
//! spike uses this server. The CLI sees the same URL form
//! (`/mcp/<64 hex characters>`), the same transport settings of `rmcp`
//! (stateless, JSON responses) and a server that keeps each connection open.
//! Unlike the real bus, it closes no idle connection (`IDLE_LIMIT`), and its
//! lookup takes milliseconds: the count of open connections can be higher
//! than on the real bus (`docs/drivers.md`, "The bus identity (#431)").
//!
//! It records, with no token and no pid:
//!
//! - each connection: the case, the owner record, the open and close times;
//! - each request: the connection, the label of its token, the JSON-RPC
//!   methods and the tool names.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::bus_mcp::tools::{self, MEMBERS, READ_LOG, SEND};
use ai_chatrooms::drivers::BusUrl;
use ai_chatrooms::process::platform::ProcessIdentity;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use http::{Method, StatusCode, Uri};
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;
use tower_service::Service as _;

use super::owner::{self, OwnerRecord};

/// The largest request body that the recorder reads.
const BODY_LIMIT: usize = 4 * 1024 * 1024;

/// One accepted connection.
#[derive(Debug, Clone)]
pub struct ConnRecord {
    pub id: usize,
    pub case: String,
    pub opened: Instant,
    pub closed: Option<Instant>,
    pub owner: OwnerRecord,
}

/// One HTTP request.
#[derive(Debug, Clone)]
pub struct RequestRecord {
    pub conn: usize,
    pub case: String,
    /// The label of the token of the path, `None` for an unknown token.
    pub label: Option<String>,
    pub http_method: String,
    /// The JSON-RPC methods of the body (a batch has more than one).
    pub rpc: Vec<String>,
    /// The tool name of each `tools/call` of the body.
    pub tools: Vec<String>,
}

/// The case that runs, and the leader that it started (when known).
#[derive(Debug, Clone, Default)]
struct Case {
    name: String,
    leader: Option<ProcessIdentity>,
}

#[derive(Default)]
struct Shared {
    case: Mutex<Case>,
    conns: Mutex<Vec<ConnRecord>>,
    requests: Mutex<Vec<RequestRecord>>,
    /// The leader of each case, by its name.
    leaders: Mutex<Vec<(String, ProcessIdentity)>>,
    next_conn: AtomicUsize,
}

/// The tag of the connection of a request.
#[derive(Debug, Clone, Copy)]
struct ConnId(usize);

#[derive(Clone)]
struct AppState {
    shared: Arc<Shared>,
    tokens: Arc<Vec<(String, String)>>,
    mcp: StreamableHttpService<Handler, NeverSessionManager>,
}

#[derive(Clone)]
struct Handler;

/// The agent tools of the real bus that the spike serves.
pub fn tool_list() -> Vec<Tool> {
    let kept = [SEND, MEMBERS, READ_LOG];
    tools::tool_specs()
        .into_iter()
        .filter(|spec| kept.contains(&spec.name))
        .map(|spec| {
            let schema = match spec.input_schema {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            Tool::new(spec.name, spec.description, schema)
        })
        .collect()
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
        let result = match crate::live_common::stand_in_bus::result_of(&request.name, &args) {
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

/// The JSON-RPC methods and the tool names of a request body.
pub fn rpc_of(body: &[u8]) -> (Vec<String>, Vec<String>) {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return (Vec::new(), Vec::new());
    };
    let items = match value {
        Value::Array(items) => items,
        other => vec![other],
    };
    let mut methods = Vec::new();
    let mut tools = Vec::new();
    for item in &items {
        if let Some(method) = item.get("method").and_then(Value::as_str) {
            methods.push(method.to_owned());
            if method == "tools/call"
                && let Some(name) = item.pointer("/params/name").and_then(Value::as_str)
            {
                tools.push(name.to_owned());
            }
        }
    }
    (methods, tools)
}

async fn handle(State(state): State<AppState>, request: Request) -> Response {
    let conn = request
        .extensions()
        .get::<ConnId>()
        .map_or(usize::MAX, |id| id.0);
    let label = request
        .uri()
        .path()
        .strip_prefix("/mcp/")
        .and_then(|token| {
            state
                .tokens
                .iter()
                .find(|(_, known)| known == token)
                .map(|(label, _)| label.clone())
        });
    let http_method = request.method().to_string();
    let case = state.shared.case.lock().unwrap().name.clone();
    let mut record = RequestRecord {
        conn,
        case,
        label: label.clone(),
        http_method,
        rpc: Vec::new(),
        tools: Vec::new(),
    };
    if label.is_none() {
        state.shared.requests.lock().unwrap().push(record);
        return StatusCode::NOT_FOUND.into_response();
    }
    if request.method() != Method::POST {
        state.shared.requests.lock().unwrap().push(record);
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        state.shared.requests.lock().unwrap().push(record);
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    (record.rpc, record.tools) = rpc_of(&bytes);
    state.shared.requests.lock().unwrap().push(record);
    let mut inner = Request::new(Body::from(bytes));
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

/// The recording bus. Drop ends the accept loop.
pub struct RecordingBus {
    addr: SocketAddr,
    tokens: Arc<Vec<(String, String)>>,
    shared: Arc<Shared>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RecordingBus {
    /// Starts the server on a free loopback port, with one token for each
    /// label.
    pub async fn start(labels: &[&str]) -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let tokens: Arc<Vec<(String, String)>> = Arc::new(
            labels
                .iter()
                .map(|label| ((*label).to_owned(), new_token()))
                .collect(),
        );
        let port = addr.port();
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            .with_allowed_hosts([format!("127.0.0.1:{port}"), format!("localhost:{port}")])
            .enforce_origin_validation();
        let mcp = StreamableHttpService::new(
            || Ok(Handler),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let shared = Arc::new(Shared::default());
        let app = Router::new().fallback(handle).with_state(AppState {
            shared: Arc::clone(&shared),
            tokens: Arc::clone(&tokens),
            mcp,
        });
        let loop_shared = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = listener.accept().await else {
                    continue;
                };
                let shared = Arc::clone(&loop_shared);
                let app = app.clone();
                tokio::spawn(serve(stream, peer, addr, shared, app));
            }
        });
        Arc::new(Self {
            addr,
            tokens,
            shared,
            task: Mutex::new(Some(task)),
        })
    }

    /// The bus URL of a label. Never print it.
    pub fn url(&self, label: &str) -> BusUrl {
        let token = &self
            .tokens
            .iter()
            .find(|(known, _)| known == label)
            .unwrap()
            .1;
        BusUrl::new(format!("http://127.0.0.1:{}/mcp/{token}", self.addr.port()))
    }

    /// The port of the bus.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Each token, for the token search of case 4 and the leak checks.
    pub fn tokens(&self) -> Vec<String> {
        self.tokens.iter().map(|(_, token)| token.clone()).collect()
    }

    /// Starts a case: each new connection and request has its name.
    pub fn begin_case(&self, name: &str) {
        *self.shared.case.lock().unwrap() = Case {
            name: name.to_owned(),
            leader: None,
        };
    }

    /// Sets the leader of the case. The lookup asks among its tree first.
    pub fn set_leader(&self, leader: ProcessIdentity) {
        let mut case = self.shared.case.lock().unwrap();
        case.leader = Some(leader);
        let mut leaders = self.shared.leaders.lock().unwrap();
        leaders.retain(|(name, _)| *name != case.name);
        leaders.push((case.name.clone(), leader));
    }

    /// The leader of a case, when the case set one.
    pub fn leader_of(&self, case: &str) -> Option<ProcessIdentity> {
        self.shared
            .leaders
            .lock()
            .unwrap()
            .iter()
            .find(|(name, _)| name == case)
            .map(|(_, leader)| *leader)
    }

    /// The connections of the cases whose name starts with `prefix`.
    pub fn connections(&self, prefix: &str) -> Vec<ConnRecord> {
        self.shared
            .conns
            .lock()
            .unwrap()
            .iter()
            .filter(|conn| conn.case.starts_with(prefix))
            .cloned()
            .collect()
    }

    /// The requests of the cases whose name starts with `prefix`.
    pub fn requests(&self, prefix: &str) -> Vec<RequestRecord> {
        self.shared
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.case.starts_with(prefix))
            .cloned()
            .collect()
    }

    /// Ends the accept loop.
    pub fn stop(&self) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
    }
}

impl Drop for RecordingBus {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Looks up the owner of the client end, records the connection, then
/// serves it until it closes.
async fn serve(
    stream: tokio::net::TcpStream,
    peer: SocketAddr,
    local: SocketAddr,
    shared: Arc<Shared>,
    app: Router,
) {
    let id = shared.next_conn.fetch_add(1, Ordering::SeqCst);
    let opened = Instant::now();
    let (case, leader) = {
        let case = shared.case.lock().unwrap();
        (case.name.clone(), case.leader)
    };
    let owner = match (peer, local) {
        (SocketAddr::V4(client), SocketAddr::V4(server)) => {
            let lookup = tokio::task::spawn_blocking(move || {
                let candidates = leader.map(|leader| owner::tree_pids(&leader));
                owner::look_up(client, server, candidates.as_deref().unwrap_or(&[]))
            });
            match tokio::time::timeout(owner::LOOKUP_WAIT, lookup).await {
                Ok(Ok(record)) => record,
                _ => OwnerRecord {
                    error: Some("the lookup did not end in time".to_owned()),
                    ..OwnerRecord::default()
                },
            }
        }
        _ => OwnerRecord {
            error: Some("not an IPv4 connection".to_owned()),
            ..OwnerRecord::default()
        },
    };
    shared.conns.lock().unwrap().push(ConnRecord {
        id,
        case,
        opened,
        closed: None,
        owner,
    });
    let service =
        hyper::service::service_fn(move |mut request: http::Request<hyper::body::Incoming>| {
            let mut app = app.clone();
            request.extensions_mut().insert(ConnId(id));
            async move { app.call(request).await }
        });
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
    if let Some(conn) = shared
        .conns
        .lock()
        .unwrap()
        .iter_mut()
        .find(|conn| conn.id == id)
    {
        conn.closed = Some(Instant::now());
    }
}

/// The largest number of the connections that were open at the same time
/// (case 7). A connection with no close time is open until the end.
pub fn max_open(conns: &[ConnRecord]) -> usize {
    let mut points: Vec<(Instant, i32)> = Vec::new();
    for conn in conns {
        points.push((conn.opened, 1));
        if let Some(closed) = conn.closed {
            points.push((closed, -1));
        }
    }
    // A close before an open at the same instant.
    points.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let (mut open, mut max) = (0i32, 0i32);
    for (_, step) in points {
        open += step;
        max = max.max(open);
    }
    usize::try_from(max).unwrap_or(0)
}

/// A client address of a test, for the pure tests.
pub fn v4(port: u16) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
}
