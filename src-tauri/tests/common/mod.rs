//! Helpers of the M1 scenario tests (issue #75): the bus of the fake agents
//! over HTTP, an event sink that records each event, and waits with a
//! deadline.

#![allow(dead_code, reason = "Each test binary uses a part of the helpers.")]

use std::sync::Mutex;
use std::time::Duration;

use ai_chatrooms::bus_mcp::{ToolError, ToolOutcome};
use ai_chatrooms::drivers::BusUrl;
use ai_chatrooms::drivers::fake::FakeBus;
use ai_chatrooms::events::{EventSink, UiEvent};
use async_trait::async_trait;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, JsonObject};
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::Value;
use tokio::sync::watch;

/// The longest real time that a test waits for one condition.
pub const WAIT: Duration = Duration::from_secs(20);

/// The longest real time between two checks of a condition that no event
/// signals.
pub const RECHECK: Duration = Duration::from_millis(25);

/// The bus of the fake agents: an MCP client over HTTP. Each call opens a
/// connection to the bus URL of the `LaunchConfig` (the URL holds the member
/// token), calls the tool and closes the connection, as a CLI does.
#[derive(Default)]
pub struct HttpFakeBus {
    /// Each call: the URL, the tool and the result.
    calls: Mutex<Vec<(String, String, ToolOutcome)>>,
}

impl HttpFakeBus {
    /// Each call so far: the URL, the tool and the result.
    pub fn calls(&self) -> Vec<(String, String, ToolOutcome)> {
        self.calls.lock().unwrap().clone()
    }
}

/// A tool error for a transport error, with the chain of its sources (an
/// error of the OS is at the end of the chain).
fn transport(error: &(dyn std::error::Error + 'static)) -> ToolError {
    let mut text = format!("transport: {error}");
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    ToolError::new(text)
}

/// Calls one tool of the bus over HTTP. A transport error is a tool error
/// whose text starts with `transport:`.
pub async fn call_over_http(url: &str, tool: &str, args: Value) -> ToolOutcome {
    let client =
        ().serve(StreamableHttpClientTransport::from_uri(url.to_owned()))
            .await
            .map_err(|error| transport(&error))?;
    let arguments: JsonObject = args.as_object().cloned().unwrap_or_default();
    let result = client
        .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments))
        .await;
    let _ = client.cancel().await;
    let result = result.map_err(|error| transport(&error))?;
    let value = serde_json::to_value(&result).unwrap();
    if value["isError"].as_bool() == Some(true) {
        let text = value["content"][0]["text"].as_str().unwrap_or_default();
        return Err(ToolError::new(text));
    }
    // One text block with the JSON, and no `structuredContent` (issue #415).
    assert!(value.get("structuredContent").is_none(), "{value}");
    let text = value["content"][0]["text"].as_str().unwrap_or_default();
    Ok(serde_json::from_str(text).unwrap())
}

#[async_trait]
impl FakeBus for HttpFakeBus {
    async fn call(&self, url: &BusUrl, tool: &str, args: Value) -> ToolOutcome {
        let outcome = call_over_http(url.expose(), tool, args).await;
        self.calls.lock().unwrap().push((
            url.expose().to_owned(),
            tool.to_owned(),
            outcome.clone(),
        ));
        outcome
    }
}

/// An event sink that records each event and signals each one.
pub struct Sink {
    events: Mutex<Vec<UiEvent>>,
    progress: watch::Sender<u64>,
}

impl Default for Sink {
    fn default() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            progress: watch::Sender::new(0),
        }
    }
}

impl Sink {
    /// Each event so far, in order.
    pub fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }

    /// A receiver that changes at each event.
    pub fn progress(&self) -> watch::Receiver<u64> {
        self.progress.subscribe()
    }
}

impl EventSink for Sink {
    fn emit(&self, event: UiEvent) {
        self.events.lock().unwrap().push(event);
        self.progress
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

/// Waits until `check` is true. Each event of the sink checks it again, and at
/// the latest after [`RECHECK`]. After [`WAIT`] the test fails with `what`.
pub async fn eventually(sink: &Sink, what: &str, check: impl AsyncFnMut() -> bool) {
    eventually_or(sink, what, check, async || String::new()).await;
}

/// As [`eventually`], but at the deadline the failure text also holds the
/// text of `describe`, for example the state of each member.
pub async fn eventually_or(
    sink: &Sink,
    what: &str,
    mut check: impl AsyncFnMut() -> bool,
    mut describe: impl AsyncFnMut() -> String,
) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let mut progress = sink.progress();
        if check().await {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            let details = describe().await;
            panic!("no progress in {WAIT:?} while the test waits for: {what}\n{details}");
        }
        let _ = tokio::time::timeout(RECHECK, progress.changed()).await;
    }
}

pub mod earlier;
