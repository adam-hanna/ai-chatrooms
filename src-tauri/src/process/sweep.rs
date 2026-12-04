//! The startup sweep (`docs/design.md`, section 4.5): it stops each child that
//! an earlier core left, from the rows of `child_processes` with no
//! `ended_at`.
//!
//! Wave 0 (#56) declares the report. Issue #68 writes the six steps of the
//! sweep. Until then `ProcessManager::sweep` returns an empty report.

/// What the sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Processes that got `SIGKILL`.
    pub killed: u32,
    /// Recorded processes that were already gone.
    pub gone: u32,
    /// Recorded pids that another process has now. They got no signal.
    pub reused_pid: u32,
}
