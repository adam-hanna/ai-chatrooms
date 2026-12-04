//! The supervisor manager: one member actor for each agent member
//! (`docs/design.md`, section 4.2).
//!
//! Stub of wave 0 (#56). Issue #72 writes it. Until then `spawn_supervisor`
//! starts a task that drops its receiver at once, so `retry` returns
//! `SupervisorError::Stopped` and the link signals are dropped.

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{SupervisorCommand, SupervisorDeps};

/// Starts the supervisor manager.
pub fn spawn_supervisor(
    rx: mpsc::UnboundedReceiver<SupervisorCommand>,
    _deps: SupervisorDeps,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        tracing::warn!("the supervisor is not implemented (issue #72); it stops");
        drop(rx);
    })
}
