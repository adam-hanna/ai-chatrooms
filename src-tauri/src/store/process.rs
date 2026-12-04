//! `ProcessLog`: the record of each child process in `child_processes`, and
//! the heartbeat in `app_meta` (`docs/design.md`, sections 3.3 and 4.5).
//!
//! Stub of wave 0 (#56). Issue #57 writes the bodies.

use sqlx::SqlitePool;

use super::{StoreError, StoreResult};
use crate::model::{EndReason, UnixMillis};
use crate::process::ProcessIdentity;

/// The writer of `child_processes`. Clones share the pools.
#[derive(Debug, Clone)]
pub struct ProcessLog {
    #[allow(dead_code, reason = "Issue #57 writes the bodies.")]
    writer: SqlitePool,
    #[allow(dead_code, reason = "Issue #57 writes the bodies.")]
    reader: SqlitePool,
}

/// A row of `child_processes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildRow {
    pub id: String,
    /// A member ID, or `provider:<provider id>`.
    pub owner: String,
    pub marker: String,
    /// `None` between the marker write and the start.
    pub pid: Option<u32>,
    pub pgid: Option<u32>,
    pub started_at_us: Option<i64>,
    /// For the log only.
    pub executable: Option<String>,
    pub descendants: Vec<ProcessIdentity>,
    pub recorded_at: UnixMillis,
    /// `None` while the child lives, and after a crash of the core.
    pub ended_at: Option<UnixMillis>,
    pub end_reason: Option<EndReason>,
}

impl ProcessLog {
    pub(super) fn new(writer: SqlitePool, reader: SqlitePool) -> Self {
        Self { writer, reader }
    }

    /// Writes a row with the marker, before the start. Returns the row ID.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn record_spawning(&self, _owner: &str, _marker: &str) -> StoreResult<String> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the pid, the process group, the start time and the executable,
    /// directly after the start.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn record_started(
        &self,
        _id: &str,
        _pid: u32,
        _pgid: u32,
        _started_at_us: i64,
        _executable: &str,
    ) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the descendants of a live child.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn record_descendants(
        &self,
        _id: &str,
        _descendants: &[ProcessIdentity],
    ) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Writes `ended_at` and the reason.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn record_ended(&self, _id: &str, _reason: EndReason) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// Each row with no `ended_at`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_children(&self) -> StoreResult<Vec<ChildRow>> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the heartbeat time to `app_meta`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn heartbeat(&self, _now: UnixMillis) -> StoreResult<()> {
        Err(StoreError::NotImplemented)
    }

    /// The last heartbeat time.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn last_heartbeat(&self) -> StoreResult<Option<UnixMillis>> {
        Err(StoreError::NotImplemented)
    }
}
