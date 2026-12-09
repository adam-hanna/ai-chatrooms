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
//! The manager owns a [`ModelLists`] and calls its three methods: `request`
//! for each `ListModels`, `on_task_end` and `on_task_failed` when a model
//! task of its `JoinSet` ends. All other code of the model list is in this
//! file. Wave 0 (#213): `request` answers `SupervisorError::NotImplemented`.
//! Issue #223 writes this file.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::oneshot;

use super::SupervisorError;
use super::actor::ActorContext;
use crate::drivers::ModelInfo;
use crate::model::ProviderId;

/// How long the manager keeps the model list of a provider. `refresh: true`
/// reads it again before this time.
pub const MODEL_LIST_TTL: Duration = Duration::from_secs(10 * 60);

/// The reply of one `ListModels`.
pub(crate) type ModelsReply = oneshot::Sender<Result<Vec<ModelInfo>, SupervisorError>>;

/// The future of one model task. The manager runs it in its `JoinSet`, with
/// a core token, and gives its result to [`ModelLists::on_task_end`].
pub(crate) type ModelTask = Pin<Box<dyn Future<Output = ModelsDone> + Send>>;

/// The result of one model task.
#[derive(Debug)]
#[expect(dead_code, reason = "the model task of #223 makes it")]
pub(crate) struct ModelsDone {
    pub(crate) provider: ProviderId,
    pub(crate) result: Result<Vec<ModelInfo>, SupervisorError>,
}

/// The model lists of the manager: the cache, the replies that wait for a
/// task, and the task of each provider. The manager calls only the three
/// methods below (`docs/design-m2.md`, section 6.6).
#[derive(Debug, Default)]
pub(crate) struct ModelLists {}

impl ModelLists {
    /// A `ListModels`. Answers from the cache, or keeps the reply until the
    /// task of the provider ends. Returns a task for the manager to run when
    /// no task of that provider runs yet. Wave 0 (#213) answers
    /// `NotImplemented` and starts no task.
    pub(crate) fn request(
        &mut self,
        ctx: &ActorContext,
        provider: ProviderId,
        refresh: bool,
        reply: ModelsReply,
    ) -> Option<ModelTask> {
        let _ = (ctx, provider, refresh);
        let _ = reply.send(Err(SupervisorError::NotImplemented));
        None
    }

    /// A model task ended: keep its list and answer each reply that waits.
    pub(crate) fn on_task_end(&mut self, done: ModelsDone) {
        let _ = done;
    }

    /// The model task of `provider` stopped with no result (a panic or an
    /// abort): answer each reply that waits with an error.
    pub(crate) fn on_task_failed(&mut self, provider: &ProviderId) {
        let _ = provider;
    }
}
