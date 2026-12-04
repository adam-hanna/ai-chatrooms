//! The hub task: it owns the `HubWriter` and handles one `HubCommand` at a
//! time (`docs/design.md`, section 4.1).
//!
//! Stub of wave 0 (#56). Issue #64 writes it. Until then `spawn_hub` starts a
//! task that drops its receiver at once, so each call of the handle returns
//! `HubError::Stopped`.

use std::sync::Arc;

use tokio::task::JoinHandle;

use super::{HUB_CHANNEL_CAPACITY, HubHandle, SupervisorLink};
use crate::events::EventSink;
use crate::store::{HubWriter, Store};

/// Starts the hub task. Returns its handle and the task.
pub fn spawn_hub(
    _writer: HubWriter,
    _store: Store,
    _link: Arc<dyn SupervisorLink>,
    _events: Arc<dyn EventSink>,
) -> (HubHandle, JoinHandle<()>) {
    let (handle, rx) = HubHandle::channel(HUB_CHANNEL_CAPACITY);
    let task = tokio::spawn(async move {
        tracing::warn!("the hub is not implemented (issue #64); it stops");
        drop(rx);
    });
    (handle, task)
}
