//! The moderator of a live room (M5, `docs/design-m5.md`, section 13.1;
//! review of PR #419, P1-2). Each room of M5 has a moderator, and a message
//! of an agent to another agent waits at the gate for its decision. The live
//! tests of M1 to M4 test other subjects, so their moderator runs on a
//! `FakeProvider`:
//!
//! - It starts no process and makes no real turn. Its turns count in
//!   `moderator_turns`, not in the turn budget of the room, so the turn caps
//!   of the live tests do not change.
//! - It reaches the real bus over HTTP with its own token, as a CLI does, and
//!   allows each gate item (the default decision of the fake). A message of
//!   an agent to another agent thus gets its delivery after one fake turn.
//! - The CLI check of the provider runs the stand-in [`moderator_cli`]
//!   (`/usr/bin/true` on Unix), never a real CLI. The fake has no required flag, so
//!   the check passes with no output.
//!
//! The live test of M5 (`live_m5`, issue 6.1) runs real moderators through
//! the product launch; it does not use this file but [`HttpBus`].

use std::path::PathBuf;
use std::sync::Arc;

use ai_chatrooms::bus_mcp::{ToolError, ToolOutcome};
use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::drivers::fake::{FakeBus, FakeControl, FakeProvider};
use ai_chatrooms::drivers::{BusUrl, DriverFactory};
use ai_chatrooms::model::{ModeratorSettings, NewModerator, ProviderId};
use async_trait::async_trait;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, JsonObject};
use rmcp::transport::StreamableHttpClientTransport;
use serde_json::Value;

/// The provider ID of the moderator of a live room.
pub const LIVE_MODERATOR: &str = "live-moderator";

/// The name of the moderator of a live room.
pub const MODERATOR_NAME: &str = "moderator";

/// The stand-in executable for the CLI check of [`LIVE_MODERATOR`] when the
/// options check each CLI: it exits 0 and writes nothing (`/usr/bin/true`
/// on Unix, `true.exe` of Git for Windows on Windows).
pub fn moderator_cli() -> PathBuf {
    ai_chatrooms::process::platform::true_program()
}

/// The factory of the moderator provider, with its bus over HTTP. Keep the
/// control until the core stops, or drop it: the fake works with no control.
pub fn moderator_factory() -> (Arc<dyn DriverFactory>, FakeControl) {
    let (factory, control) = FakeProvider::new(LIVE_MODERATOR);
    control.bus(Arc::new(HttpBus));
    (factory as Arc<dyn DriverFactory>, control)
}

/// The moderator of the spec of a live room: on [`LIVE_MODERATOR`], with no
/// model, no effort and no prompt.
pub fn moderator() -> NewModerator {
    NewModerator {
        name: MODERATOR_NAME.to_owned(),
        settings: ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(LIVE_MODERATOR),
            model: None,
            effort: None,
            prompt: String::new(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

/// `options` with the moderator provider: a catalog entry for it and for each
/// provider of `fakes` (the fake providers of a dry run), and the path of its
/// CLI ([`moderator_cli`]).
pub fn with_moderator(mut options: ProviderOptions, fakes: &[ProviderId]) -> ProviderOptions {
    let mut ids = fakes.to_vec();
    ids.push(ProviderId::from(LIVE_MODERATOR));
    options.catalog = ai_chatrooms::cli_env::test_catalog(&ids);
    options
        .cli_paths
        .insert(ProviderId::from(LIVE_MODERATOR), moderator_cli());
    options
}

/// The bus of the fake moderator: an MCP client over HTTP. Each call opens a
/// connection to the bus URL (the URL holds the member token), calls the tool
/// and closes the connection, as a CLI does. It logs nothing. The dry run of
/// `live_m5` uses it for its fake agents too.
pub struct HttpBus;

#[async_trait]
impl FakeBus for HttpBus {
    async fn call(&self, url: &BusUrl, tool: &str, args: Value) -> ToolOutcome {
        let client = ()
            .serve(StreamableHttpClientTransport::from_uri(
                url.expose().to_owned(),
            ))
            .await
            .map_err(|error| ToolError::new(format!("transport: {error}")))?;
        let arguments: JsonObject = args.as_object().cloned().unwrap_or_default();
        let result = client
            .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments))
            .await;
        let _ = client.cancel().await;
        let result = result.map_err(|error| ToolError::new(format!("transport: {error}")))?;
        let value = serde_json::to_value(&result)
            .map_err(|error| ToolError::new(format!("transport: {error}")))?;
        let text = value["content"][0]["text"].as_str().unwrap_or_default();
        if value["isError"].as_bool() == Some(true) {
            return Err(ToolError::new(text));
        }
        serde_json::from_str(text).map_err(|error| ToolError::new(format!("transport: {error}")))
    }
}
