//! The model list of a provider for the agent form (PRD 6.3, 11.6;
//! `docs/design-m2.md`, section 6.6).
//!
//! Only the supervisor calls a driver (AGENTS.md), so `list_models` is a
//! supervisor command. For a `ListModels`, the manager runs one task (in its
//! `JoinSet`, with a core token) that calls `providers.ready(provider)`,
//! makes a driver with the member ID `models:<provider id>` and its own
//! scratch directory, calls `list_models`, then `shutdown`, all in
//! `Limits::start`. Two requests for one provider share one task.
//!
//! Wave 0 (#213): the manager answers `SupervisorError::NotImplemented`.
//! Issue #223 writes this file.

use std::time::Duration;

/// How long the manager keeps the model list of a provider. `refresh: true`
/// reads it again before this time.
pub const MODEL_LIST_TTL: Duration = Duration::from_secs(10 * 60);
