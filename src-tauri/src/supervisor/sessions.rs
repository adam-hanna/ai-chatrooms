//! The session list of a provider for the agent form (`docs/design-m3.md`,
//! sections 6.1, 9.1 and 9.2; PRD F3).
//!
//! Only the supervisor calls a driver, so `list_sessions` and
//! `describe_session` are supervisor commands. They run as the model list
//! does (`models.rs`, `docs/design-m2.md`, section 6.6): one task in the
//! `JoinSet` of the manager, with a driver of the member ID
//! `sessions:<provider id>`, `Limits::start`, and no cache. The task removes
//! each session whose vendor ID is in `Store::vendor_sessions`, and cuts
//! `firstPrompt` to [`FIRST_PROMPT_CHARS`] characters.
//!
//! The manager calls [`list`] and [`describe`], and runs the task that they
//! return. All other code of the session list is in this file.
//!
//! Wave 0 (#270) gives the stubs: each task answers `NotImplemented`. Issue
//! #280 writes them.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use super::actor::ActorContext;
use super::{Reply, SupervisorError};
use crate::model::{ProviderId, SessionId, SessionOption};

/// The most characters of `firstPrompt` in the list.
pub const FIRST_PROMPT_CHARS: usize = 200;

/// The future of one session task. The manager runs it in its `JoinSet`,
/// with a core token. The task sends its reply itself.
pub(crate) type SessionTask = Pin<Box<dyn Future<Output = ()> + Send>>;

/// `ListSessions`: the task that lists the sessions of `provider` in `cwd`.
pub(crate) fn list(
    ctx: &ActorContext,
    provider: ProviderId,
    cwd: PathBuf,
    reply: Reply<Vec<SessionOption>>,
) -> SessionTask {
    let _ = (ctx, provider, cwd);
    Box::pin(async move {
        let _ = reply.send(Err(SupervisorError::NotImplemented));
    })
}

/// `DescribeSession`: the task that reads one session of `provider`.
pub(crate) fn describe(
    ctx: &ActorContext,
    provider: ProviderId,
    id: SessionId,
    reply: Reply<SessionOption>,
) -> SessionTask {
    let _ = (ctx, provider, id);
    Box::pin(async move {
        let _ = reply.send(Err(SupervisorError::NotImplemented));
    })
}
