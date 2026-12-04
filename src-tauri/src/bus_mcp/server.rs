//! `BusServer`: the Streamable HTTP server of `rmcp` in `axum`, on loopback
//! (`docs/design.md`, section 5.1; PRD 9 and 12).
//!
//! Each request goes through [`handle`] before `rmcp` sees it:
//!
//! 1. The path must be `/mcp/<token>` with a valid token. Else the answer is
//!    `404` with an empty body, and no other information.
//! 2. The `Host` must be `127.0.0.1:<port>` or `localhost:<port>`, and the
//!    request must have no `Origin` header. Else the answer is `403` with an
//!    empty body. A web page in a browser always sends `Origin`, and a page
//!    that uses DNS rebinding sends its own host name. Thus no web page can
//!    call the bus, also when it knows a token.
//! 3. A new request goes to `rmcp`: the path `/mcp` (no token), the method,
//!    the version, the headers and the body, and the [`MemberRef`] of the
//!    token as an extension. `rmcp` and the tools thus never see the token.
//!
//! `rmcp` runs with no sessions (stateless) and answers each request with one
//! JSON response. No session can expire while an agent is idle, and no
//! session stays in memory after a token is revoked. The tool handler reads
//! the [`MemberRef`] from the extensions of the HTTP request, which `rmcp`
//! gives to it (`Extension<http::request::Parts>`).
//!
//! No response has a CORS header. The token and the URL never go in a log
//! line.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode, Uri};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tower_service::Service as _;

use super::tokens::{PATH_PREFIX, TokenTable};
use super::tools::{self, ToolSpec};
use super::{BusEndpoints, BusError, MemberRef, SERVER_NAME, ToolOutcome};
use crate::drivers::BusUrl;
use crate::hub::HubHandle;
use crate::model::MemberId;
use crate::store::Store;

/// The largest body of a request. A `send` body has at most 32 KB, and JSON
/// can write each byte as six characters (`\u001b`).
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;

/// The time that [`BusServer::stop`] waits for the open requests before it
/// ends the serve task.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

/// The path that `rmcp` sees. It holds no token.
const MCP_PATH: &str = "/mcp";

/// What the HTTP layer and the tool handler share.
struct BusCore {
    tokens: TokenTable,
    hub: HubHandle,
    store: Store,
}

impl BusCore {
    async fn call(&self, member: &MemberRef, tool: &str, args: Value) -> ToolOutcome {
        tools::call(&self.hub, &self.store, member, tool, args).await
    }
}

/// The bus MCP server. It holds the token table, the hub handle and the store.
///
/// A drop of the last `Arc` ends the serve task, as [`BusServer::stop`] does.
pub struct BusServer {
    core: Arc<BusCore>,
    addr: SocketAddr,
    run: Mutex<Option<Running>>,
}

/// The serve task and the means to stop it.
struct Running {
    /// A send or a drop starts the graceful shutdown of `axum`.
    shutdown: oneshot::Sender<()>,
    /// Cancels the work of `rmcp`: each open request ends.
    cancel: Box<dyn Fn() + Send + Sync>,
    task: JoinHandle<()>,
}

impl Running {
    /// Starts the stop: no new connection, each open request ends. Returns
    /// the serve task.
    fn signal(self) -> JoinHandle<()> {
        (self.cancel)();
        // The task can already be at its end. Then nobody receives it.
        let _ = self.shutdown.send(());
        self.task
    }
}

impl fmt::Debug for BusServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BusServer")
            .field("port", &self.addr.port())
            .field("tokens", &self.core.tokens)
            .field("running", &self.lock_run().is_some())
            .finish()
    }
}

impl BusServer {
    /// Binds `127.0.0.1` on a free port and starts to serve.
    ///
    /// # Errors
    ///
    /// Returns [`BusError::Bind`] when the port cannot be bound.
    pub async fn start(hub: HubHandle, store: Store) -> Result<Arc<Self>, BusError> {
        Self::start_on(hub, store, 0).await
    }

    /// [`BusServer::start`] on a given port. Port 0 is a free port.
    async fn start_on(hub: HubHandle, store: Store, port: u16) -> Result<Arc<Self>, BusError> {
        // Loopback only (PRD 12, "Local only"). Never `0.0.0.0`.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let core = Arc::new(BusCore {
            tokens: TokenTable::new(addr),
            hub,
            store,
        });

        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            .with_allowed_hosts(allowed_hosts(port))
            .enforce_origin_validation()
            .with_max_request_body_bytes(MAX_REQUEST_BYTES);
        let cancel_token = config.cancellation_token.clone();
        let handler_core = Arc::clone(&core);
        let mcp = StreamableHttpService::new(
            move || {
                Ok(BusHandler {
                    core: Arc::clone(&handler_core),
                })
            },
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let app = Router::new().fallback(handle).with_state(AppState {
            core: Arc::clone(&core),
            mcp,
            port,
        });

        let (shutdown, signal) = oneshot::channel::<()>();
        let serve = axum::serve(listener, app).with_graceful_shutdown(async move {
            // A send or a drop of the sender both start the shutdown.
            let _ = signal.await;
        });
        let task = tokio::spawn(async move {
            if let Err(error) = serve.await {
                tracing::error!(%error, "the bus server failed");
            }
        });
        tracing::info!(port, "the bus server listens on loopback");
        Ok(Arc::new(Self {
            core,
            addr,
            run: Mutex::new(Some(Running {
                shutdown,
                cancel: Box::new(move || cancel_token.cancel()),
                task,
            })),
        }))
    }

    fn lock_run(&self) -> MutexGuard<'_, Option<Running>> {
        self.run.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The port of the server.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The address that the server listens on. The IP is always `127.0.0.1`.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Ends the serve task. After it, a URL of this server gets no
    /// connection, and each token is revoked. Open requests end with an
    /// error. Safe to call two times.
    pub async fn stop(&self) {
        let running = self.lock_run().take();
        self.core.tokens.clear();
        let Some(running) = running else {
            return;
        };
        let mut task = running.signal();
        if tokio::time::timeout(STOP_GRACE, &mut task).await.is_err() {
            tracing::warn!("the bus server did not stop in time; it is aborted");
            task.abort();
            let _ = task.await;
        }
        tracing::info!("the bus server stopped");
    }

    /// The tool logic with no HTTP. Tests and `FakeDriver` use it.
    pub async fn call(&self, member: &MemberRef, tool: &str, args: Value) -> ToolOutcome {
        self.core.call(member, tool, args).await
    }

    /// The member of a URL that this server issued and did not revoke. A
    /// fake bus of the tests finds the caller of [`BusServer::call`] with it.
    pub fn resolve(&self, url: &BusUrl) -> Option<MemberRef> {
        self.core.tokens.resolve_url(url)
    }

    /// `true` until [`BusServer::stop`] ran.
    pub fn is_running(&self) -> bool {
        self.lock_run().is_some()
    }
}

impl Drop for BusServer {
    fn drop(&mut self) {
        self.core.tokens.clear();
        if let Some(running) = self.lock_run().take() {
            // No wait in `drop`. The abort ends the serve task and closes the
            // listener. The shutdown signal and the cancel end each open
            // connection.
            running.signal().abort();
        }
    }
}

impl BusEndpoints for BusServer {
    fn issue(&self, member: &MemberRef) -> BusUrl {
        match self.core.tokens.issue(member) {
            Ok(url) => url,
            Err(error) => {
                // Not possible on a working OS. The member gets a URL with no
                // token, so its CLI cannot connect, and its start check fails.
                tracing::error!(%error, member = %member.member, "no random bytes for a bus token");
                BusUrl::new(format!("http://{}{PATH_PREFIX}", self.addr))
            }
        }
    }

    fn revoke(&self, member: &MemberId) {
        self.core.tokens.revoke(member);
    }
}

/// The values of `Host` that the server accepts.
fn allowed_hosts(port: u16) -> [String; 2] {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
}

#[derive(Clone)]
struct AppState {
    core: Arc<BusCore>,
    mcp: StreamableHttpService<BusHandler, NeverSessionManager>,
    port: u16,
}

/// The HTTP layer in front of `rmcp`. See the module documentation.
async fn handle(State(state): State<AppState>, request: Request) -> Response {
    let member = request
        .uri()
        .path()
        .strip_prefix(PATH_PREFIX)
        .and_then(|token| state.core.tokens.resolve(token));
    let Some(member) = member else {
        tracing::debug!("a bus request with no valid token");
        return StatusCode::NOT_FOUND.into_response();
    };
    if !host_is_allowed(request.uri(), request.headers(), state.port)
        || request.headers().contains_key(http::header::ORIGIN)
    {
        tracing::warn!(member = %member.member, "a bus request with a foreign Host or an Origin");
        return StatusCode::FORBIDDEN.into_response();
    }
    let (parts, body) = request.into_parts();
    let mut inner = Request::new(body);
    *inner.method_mut() = parts.method;
    *inner.uri_mut() = Uri::from_static(MCP_PATH);
    *inner.version_mut() = parts.version;
    *inner.headers_mut() = parts.headers;
    inner.extensions_mut().insert(member);
    let mut mcp = state.mcp.clone();
    match mcp.call(inner).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

/// `true` when the `Host` (or the authority of an HTTP/2 request) is
/// `127.0.0.1:<port>` or `localhost:<port>`.
fn host_is_allowed(uri: &Uri, headers: &HeaderMap, port: u16) -> bool {
    let host = match headers.get(http::header::HOST) {
        Some(value) => value.to_str().ok(),
        None => uri.authority().map(http::uri::Authority::as_str),
    };
    let Some(host) = host else {
        return false;
    };
    allowed_hosts(port)
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
}

/// The MCP handler of `rmcp`. One value for each request.
#[derive(Clone)]
struct BusHandler {
    core: Arc<BusCore>,
}

fn rmcp_tool(spec: ToolSpec) -> Tool {
    let schema = match spec.input_schema {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    Tool::new(spec.name, spec.description, schema)
}

impl ServerHandler for BusHandler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            tools::tool_specs().into_iter().map(rmcp_tool).collect(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::tool_specs()
            .into_iter()
            .find(|spec| spec.name == name)
            .map(rmcp_tool)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // The HTTP layer put the member of the token on the request. `rmcp`
        // gives the parts of the HTTP request to the handler.
        let member = context
            .extensions
            .get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<MemberRef>())
            .cloned()
            .ok_or_else(|| ErrorData::internal_error("the request has no member", None))?;
        let args = request.arguments.map_or(Value::Null, Value::Object);
        let result = match self.core.call(&member, &request.name, args).await {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.message)]),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Mutex as StdMutex;

    use rmcp::RoleClient;
    use rmcp::ServiceExt;
    use rmcp::model::JsonObject;
    use rmcp::service::RunningService;
    use rmcp::transport::StreamableHttpClientTransport;
    use serde_json::json;

    use super::*;
    use crate::bus_mcp::tools::testing::{Fixture, answer_posts, hub, receipt};
    use crate::hub::{HubError, PostOrigin};
    use crate::model::MessageDraft;

    type Seen = Arc<StdMutex<Vec<(PostOrigin, MessageDraft)>>>;

    /// A server on a fixture, with a hub that answers each post with the
    /// seq 7 and the names of `to`. The body `closed` gets `RoomClosed`.
    async fn server(fixture: &Fixture) -> (Arc<BusServer>, Seen) {
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |draft| {
            if draft.body == "closed" {
                return Err(HubError::RoomClosed);
            }
            let names: Vec<&str> = draft.to.iter().map(String::as_str).collect();
            Ok(receipt(7, &names))
        });
        let bus = BusServer::start(hub, fixture.store.clone()).await.unwrap();
        (bus, seen)
    }

    /// The token of a URL.
    fn token_of(url: &BusUrl) -> String {
        url.expose().rsplit('/').next().unwrap().to_owned()
    }

    fn object(value: Value) -> JsonObject {
        value.as_object().unwrap().clone()
    }

    async fn connect(url: &BusUrl) -> RunningService<RoleClient, ()> {
        ().serve(StreamableHttpClientTransport::from_uri(
            url.expose().to_owned(),
        ))
        .await
        .unwrap()
    }

    async fn call_tool(
        client: &RunningService<RoleClient, ()>,
        name: &'static str,
        args: Value,
    ) -> CallToolResult {
        client
            .call_tool(CallToolRequestParams::new(name).with_arguments(object(args)))
            .await
            .unwrap()
    }

    /// The text of the first content block.
    fn text(result: &CallToolResult) -> String {
        serde_json::to_value(result).unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn initialize_body() -> String {
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}})
        .to_string()
    }

    /// A POST of an `initialize` request with plain HTTP.
    fn initialize(client: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
        client
            .post(url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(initialize_body())
    }

    #[tokio::test]
    async fn initialize_list_and_each_tool_work_over_http() {
        let mut fixture = Fixture::new().await;
        let (h, i) = (fixture.human.clone(), fixture.implementer.clone());
        fixture
            .append(&h, &[&i], crate::model::MessageKind::Task, "build it", None)
            .await;
        let (bus, seen) = server(&fixture).await;
        let url = bus.issue(&fixture.member_ref(&fixture.implementer));
        let client = connect(&url).await;

        let info = client.peer_info().unwrap();
        assert_eq!(info.server_info.as_ref().unwrap().name, SERVER_NAME);
        assert!(info.capabilities.tools.is_some());

        // `tools/list`: the three tools with the schemas of design 5.2.
        let listed = client.list_all_tools().await.unwrap();
        let specs = tools::tool_specs();
        assert_eq!(listed.len(), 3);
        for (tool, spec) in listed.iter().zip(&specs) {
            assert_eq!(tool.name, spec.name);
            assert_eq!(tool.description.as_deref(), Some(spec.description));
            assert_eq!(
                Value::Object((*tool.input_schema).clone()),
                spec.input_schema
            );
        }

        let sent = call_tool(
            &client,
            "send",
            json!({"to": ["reviewer"], "body": "review"}),
        )
        .await;
        assert_eq!(sent.is_error, Some(false));
        let expected = json!({"seq": 7, "delivered_to": ["reviewer"], "to_human": false});
        assert_eq!(sent.structured_content, Some(expected.clone()));
        assert_eq!(
            serde_json::from_str::<Value>(&text(&sent)).unwrap(),
            expected
        );
        assert_eq!(
            seen.lock().unwrap()[0].0,
            PostOrigin::Member(fixture.implementer.id.clone())
        );

        let members = call_tool(&client, "members", json!({})).await;
        assert_eq!(members.is_error, Some(false));
        let names: Vec<String> = members.structured_content.unwrap()["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["human", "impl", "reviewer"]);

        let log = call_tool(&client, "read_log", json!({"limit": 5})).await;
        assert_eq!(log.is_error, Some(false));
        assert_eq!(
            log.structured_content.unwrap()["messages"][0]["body"],
            json!("build it")
        );

        // Tool errors are results with `isError: true` and the text.
        let refused = call_tool(
            &client,
            "send",
            json!({"to": ["reviewer"], "body": "x", "from": "reviewer"}),
        )
        .await;
        assert_eq!(refused.is_error, Some(true));
        assert!(
            text(&refused).starts_with("invalid arguments: unknown field `from`"),
            "{}",
            text(&refused)
        );
        let closed = call_tool(
            &client,
            "send",
            json!({"to": ["reviewer"], "body": "closed"}),
        )
        .await;
        assert_eq!(closed.is_error, Some(true));
        assert_eq!(text(&closed), HubError::RoomClosed.to_string());
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "the refused call reached no hub"
        );

        client.cancel().await.unwrap();
        bus.stop().await;
    }

    #[tokio::test]
    async fn two_members_with_two_urls_send_as_themselves() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let implementer = connect(&bus.issue(&fixture.member_ref(&fixture.implementer))).await;
        let reviewer = connect(&bus.issue(&fixture.member_ref(&fixture.reviewer))).await;
        let (a, b) = tokio::join!(
            call_tool(
                &implementer,
                "send",
                json!({"to": ["reviewer"], "body": "from impl"})
            ),
            call_tool(
                &reviewer,
                "send",
                json!({"to": ["impl"], "body": "from reviewer"})
            ),
        );
        assert_eq!(a.is_error, Some(false));
        assert_eq!(b.is_error, Some(false));
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        for (origin, draft) in seen {
            let expected = match draft.body.as_str() {
                "from impl" => &fixture.implementer.id,
                "from reviewer" => &fixture.reviewer.id,
                other => panic!("unexpected body {other}"),
            };
            assert_eq!(origin, PostOrigin::Member(expected.clone()));
        }
        implementer.cancel().await.unwrap();
        reviewer.cancel().await.unwrap();
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_request_with_no_valid_token_gets_404_with_an_empty_body() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let member = fixture.member_ref(&fixture.implementer);
        let first = bus.issue(&member);
        let second = bus.issue(&member);
        let other = bus.issue(&fixture.member_ref(&fixture.reviewer));
        bus.revoke(&fixture.reviewer.id);
        let base = format!("http://{}", bus.local_addr());
        let unknown = format!("{base}/mcp/{}", "0".repeat(64));
        let client = reqwest::Client::new();
        for url in [
            first.expose().to_owned(),
            other.expose().to_owned(),
            unknown,
            format!("{base}/mcp/"),
            format!("{base}/mcp"),
            format!("{base}/"),
            format!("{base}/mcp/{}/x", token_of(&second)),
            format!("{base}/MCP/{}", token_of(&second)),
        ] {
            for method in [
                reqwest::Method::POST,
                reqwest::Method::GET,
                reqwest::Method::OPTIONS,
            ] {
                let response = client
                    .request(method.clone(), &url)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .header("origin", "http://evil.example")
                    .body(initialize_body())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method}");
                assert!(
                    response
                        .headers()
                        .get("access-control-allow-origin")
                        .is_none()
                );
                assert_eq!(
                    response.text().await.unwrap(),
                    "",
                    "a 404 gives no information"
                );
            }
        }
        // The MCP client cannot connect with a revoked token.
        let revoked = ().serve(StreamableHttpClientTransport::from_uri(
            first.expose().to_owned(),
        ));
        assert!(revoked.await.is_err());
        // The current token works.
        let response = initialize(&client, second.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    #[tokio::test]
    async fn the_server_listens_on_loopback_and_sends_no_cors_header() {
        let fixture = Fixture::new().await;
        let (bus, _seen) = server(&fixture).await;
        assert_eq!(
            bus.local_addr().ip(),
            std::net::IpAddr::from(Ipv4Addr::LOCALHOST)
        );
        assert_ne!(bus.port(), 0);
        let url = bus.issue(&fixture.member_ref(&fixture.implementer));
        assert!(
            url.expose()
                .starts_with(&format!("http://127.0.0.1:{}/mcp/", bus.port()))
        );
        let client = reqwest::Client::new();
        let response = initialize(&client, url.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .keys()
                .all(|name| !name.as_str().starts_with("access-control-")),
            "{:?}",
            response.headers()
        );
        assert!(response.text().await.unwrap().contains("\"room\""));
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_browser_request_gets_403_also_with_a_valid_token() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let url = bus.issue(&fixture.member_ref(&fixture.implementer));
        let port = bus.port();
        let client = reqwest::Client::new();
        // A web page sends `Origin`. A page that uses DNS rebinding sends its
        // own host name.
        let cases: Vec<(&str, String)> = vec![
            ("origin", "http://evil.example".to_owned()),
            ("origin", format!("http://127.0.0.1:{port}")),
            ("origin", "null".to_owned()),
            ("host", format!("evil.example:{port}")),
            ("host", "127.0.0.1".to_owned()),
            ("host", format!("127.0.0.1:{}", port.wrapping_add(1))),
        ];
        for (name, value) in cases {
            let response = initialize(&client, url.expose())
                .header(name, value.as_str())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}: {value}");
            assert!(
                response
                    .headers()
                    .get("access-control-allow-origin")
                    .is_none()
            );
            assert_eq!(response.text().await.unwrap(), "");
        }
        // `localhost` with the port is a loopback name.
        let response = initialize(&client, url.expose())
            .header("host", format!("localhost:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_request_over_the_size_limit_gets_413() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let url = bus.issue(&fixture.member_ref(&fixture.implementer));
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "send", "arguments": {"to": ["reviewer"],
                                          "body": "x".repeat(MAX_REQUEST_BYTES)}}})
        .to_string();
        let response = reqwest::Client::new()
            .post(url.expose())
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    /// Waits until `check` is true, for at most 5 s.
    async fn eventually(mut check: impl FnMut() -> bool) -> bool {
        for _ in 0..500 {
            if check() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        check()
    }

    async fn refuses_connections(addr: SocketAddr) -> bool {
        for _ in 0..500 {
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    fn alive_tasks() -> usize {
        tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks()
    }

    #[tokio::test]
    async fn stop_ends_the_server_and_each_task_and_can_run_two_times() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let before = alive_tasks();
        let bus = BusServer::start(hub, fixture.store.clone()).await.unwrap();
        let addr = bus.local_addr();
        let url = bus.issue(&fixture.member_ref(&fixture.implementer));
        let client = reqwest::Client::new();
        let response = initialize(&client, url.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(bus.is_running());

        bus.stop().await;
        assert!(!bus.is_running());
        assert_eq!(bus.resolve(&url), None, "stop revokes each token");
        // A kept-alive connection of the client gets no answer either.
        match initialize(&client, url.expose()).send().await {
            Err(_) => {}
            Ok(response) => assert_eq!(response.status(), StatusCode::NOT_FOUND),
        }
        drop(client);
        assert!(refuses_connections(addr).await);
        assert!(
            eventually(|| alive_tasks() <= before).await,
            "{} tasks, {before} before",
            alive_tasks()
        );
        bus.stop().await;
        assert!(!bus.is_running());
    }

    #[tokio::test]
    async fn a_drop_of_the_last_handle_ends_the_server() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let before = alive_tasks();
        let bus = BusServer::start(hub, fixture.store.clone()).await.unwrap();
        let addr = bus.local_addr();
        let url = bus.issue(&fixture.member_ref(&fixture.implementer));
        let client = connect(&url).await;
        let other = Arc::clone(&bus);
        drop(bus);
        // One handle is left: the server still serves.
        assert!(client.list_all_tools().await.is_ok());
        drop(other);
        assert!(refuses_connections(addr).await);
        assert!(client.list_all_tools().await.is_err());
        drop(client);
        assert!(
            eventually(|| alive_tasks() <= before).await,
            "{} tasks, {before} before",
            alive_tasks()
        );
    }

    #[tokio::test]
    async fn a_busy_port_gives_a_bind_error() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let error = BusServer::start_on(hub, fixture.store.clone(), port)
            .await
            .unwrap_err();
        assert!(matches!(error, BusError::Bind(_)), "{error:?}");
    }

    #[tokio::test]
    async fn issue_revokes_the_old_url_and_call_needs_no_http() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let member = fixture.member_ref(&fixture.reviewer);
        let old = bus.issue(&member);
        let new = bus.issue(&member);
        assert_eq!(bus.resolve(&old), None);
        assert_eq!(bus.resolve(&new), Some(member.clone()));
        let result = bus
            .call(&member, "send", json!({"to": ["impl"], "body": "hi"}))
            .await
            .unwrap();
        assert_eq!(result["delivered_to"], json!(["impl"]));
        assert_eq!(
            seen.lock().unwrap()[0].0,
            PostOrigin::Member(fixture.reviewer.id.clone())
        );
        // No `Debug` output holds a token.
        let debug = format!("{bus:?}");
        assert!(!debug.contains(&token_of(&new)), "{debug}");
        assert!(!debug.contains(&token_of(&old)), "{debug}");
        bus.stop().await;
    }

    /// `logging::capture(TRACE)` with a second registered dispatcher, so
    /// that a callsite that another test thread hit first is not lost (the
    /// method of `cli_env::probe::tests::capture_trace`, PR #85).
    struct TraceCapture {
        logs: crate::logging::LogCapture,
        _second: tracing::Dispatch,
    }

    fn capture_trace() -> TraceCapture {
        let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let logs = crate::logging::capture(tracing::Level::TRACE);
        tracing::callsite::rebuild_interest_cache();
        TraceCapture {
            logs,
            _second: second,
        }
    }

    /// Runs the client work on its own thread, so that the capture of this
    /// thread holds only the lines of the server.
    async fn on_client_thread<F, Fut>(work: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()>,
    {
        let (done, wait) = oneshot::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(work());
            let _ = done.send(());
        });
        wait.await.unwrap();
    }

    #[tokio::test]
    async fn no_log_line_holds_a_token() {
        let capture = capture_trace();
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let live = bus.issue(&fixture.member_ref(&fixture.implementer));
        let revoked = bus.issue(&fixture.member_ref(&fixture.reviewer));
        bus.revoke(&fixture.reviewer.id);
        let tokens = [token_of(&live), token_of(&revoked)];
        let port = bus.port();
        {
            let (live, revoked) = (live.clone(), revoked.clone());
            on_client_thread(move || async move {
                let client = connect(&live).await;
                for (tool, args) in [
                    ("send", json!({"to": ["reviewer"], "body": "secret body"})),
                    ("send", json!({"to": ["reviewer"], "body": "closed"})),
                    ("send", json!({"to": [], "body": "x", "from": "reviewer"})),
                    ("members", json!({})),
                    ("read_log", json!({"from": "nobody"})),
                    ("route", json!({})),
                ] {
                    let _ = client
                        .call_tool(CallToolRequestParams::new(tool).with_arguments(object(args)))
                        .await;
                }
                client.cancel().await.unwrap();
                let http = reqwest::Client::new();
                for url in [revoked.expose().to_owned()] {
                    let _ = initialize(&http, &url).send().await;
                }
                let _ = initialize(&http, live.expose())
                    .header("origin", "http://evil.example")
                    .send()
                    .await;
                let _ = initialize(&http, live.expose())
                    .header("host", format!("evil.example:{port}"))
                    .send()
                    .await;
            })
            .await;
        }
        bus.stop().await;
        assert_eq!(seen.lock().unwrap().len(), 2);
        let text = capture.logs.text();
        // The capture works: it has lines of the server and of the tools.
        for line in [
            "the bus server listens on loopback",
            "bus tool call",
            "a bus request with no valid token",
            "a bus request with a foreign Host or an Origin",
            "the bus server stopped",
        ] {
            assert!(text.contains(line), "no line {line:?} in:\n{text}");
        }
        for token in &tokens {
            assert!(!text.contains(token.as_str()), "a token in:\n{text}");
            assert!(
                !text.contains(&token[..16]),
                "a part of a token in:\n{text}"
            );
        }
        assert!(!text.contains("/mcp/"), "a token path in:\n{text}");
    }
}
