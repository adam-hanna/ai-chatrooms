//! stdio mode: an MCP server on stdin and stdout that forwards each request to
//! the HTTP server. An agent that accepts only stdio MCP servers uses this
//! (PRD 9, `agentrooms bus-proxy <url>`).
//!
//! The proxy forwards `tools/list` and `tools/call`. The test tools need no
//! other method.

use anyhow::{Context, Result};
use rmcp::{
    ErrorData, RoleClient, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, ListToolsResult, PaginatedRequestParams,
        ServerCapabilities, ServerConfig,
    },
    service::{RequestContext, RunningService, ServiceError},
    transport::StreamableHttpClientTransport,
};

/// Connect to the HTTP server as an MCP client.
pub async fn connect(url: &str) -> Result<RunningService<RoleClient, ()>> {
    let transport = StreamableHttpClientTransport::from_uri(url.to_string());
    ().serve(transport)
        .await
        .with_context(|| format!("connect to the MCP server at {}", redact(url)))
}

/// The URL holds the token. Do not print the token in an error message.
pub fn redact(url: &str) -> String {
    match url.rfind("/mcp/") {
        Some(index) => format!("{}/mcp/<token>", &url[..index]),
        None => url.to_string(),
    }
}

struct Forwarder {
    upstream: RunningService<RoleClient, ()>,
}

fn to_error(error: ServiceError) -> ErrorData {
    match error {
        ServiceError::McpError(data) => data,
        other => ErrorData::internal_error(format!("proxy: {other}"), None),
    }
}

impl ServerHandler for Forwarder {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.upstream.list_tools(request).await.map_err(to_error)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.upstream
            .call_tool_once(request)
            .await
            .map_err(to_error)
    }
}

/// Run the proxy until stdin closes.
pub async fn run(url: &str) -> Result<()> {
    let upstream = connect(url).await?;
    let service = Forwarder { upstream }
        .serve(rmcp::transport::stdio())
        .await
        .context("start the stdio MCP server")?;
    service.waiting().await.context("stdio MCP server")?;
    Ok(())
}
