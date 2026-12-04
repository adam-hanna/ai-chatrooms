//! `BusServer`: the Streamable HTTP server of `rmcp` in `axum`, on loopback
//! (`docs/design.md`, section 5.1).
//!
//! Stub of wave 0 (#56). Issue #65 writes it. Until then `start` fails with
//! `BusError::NotImplemented`, so no value of this type exists.

use std::sync::Arc;

// Issue #65 builds the server with these crates. Wave 0 added them to
// `Cargo.toml`, so that no later issue edits the manifest. These lines keep
// the lint `cargo::unused_dependencies` quiet until then.
use axum as _;
use rmcp as _;
use tower_service as _;

use super::{BusEndpoints, BusError, MemberRef, ToolError, ToolOutcome};
use crate::drivers::BusUrl;
use crate::hub::HubHandle;
use crate::model::MemberId;
use crate::store::Store;

/// The bus MCP server. It holds the token table, the hub handle and the store.
#[derive(Debug)]
pub struct BusServer {
    _private: (),
}

impl BusServer {
    /// Binds `127.0.0.1` on a free port and starts to serve.
    ///
    /// # Errors
    ///
    /// Returns a [`BusError`]. The stub of wave 0 always returns
    /// [`BusError::NotImplemented`].
    pub async fn start(_hub: HubHandle, _store: Store) -> Result<Arc<Self>, BusError> {
        Err(BusError::NotImplemented("the bus server (issue #65)"))
    }

    /// The port of the server.
    pub fn port(&self) -> u16 {
        0
    }

    /// Stops the server.
    pub async fn stop(&self) {}

    /// The tool logic with no HTTP. Tests and `FakeDriver` use it.
    pub async fn call(
        &self,
        _member: &MemberRef,
        _tool: &str,
        _args: serde_json::Value,
    ) -> ToolOutcome {
        Err(ToolError::new(
            "the bus tools are not implemented (issue #65)",
        ))
    }
}

impl BusEndpoints for BusServer {
    fn issue(&self, _member: &MemberRef) -> BusUrl {
        BusUrl::new(String::new())
    }

    fn revoke(&self, _member: &MemberId) {}
}
