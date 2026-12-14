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
//! - **One step at a time.** The task does the readiness check, `create`,
//!   the call and `shutdown`, all in `Limits::start`. A `shutdown` that does
//!   not end in time does not discard the result: the drop of the driver
//!   then stops its process.
//! - **The events of the driver** are read and discarded while the task
//!   runs, so that a driver never waits for room in its event channel.
//! - **Privacy.** A session holds the first prompt of the user and a path.
//!   The task logs neither, and no error text holds them.
//! - **`describe`** does not filter: a pasted ID that the app knows gets
//!   `SessionInUse` from the hub (section 9.2), with a clear text.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::actor::ActorContext;
use super::{Reply, SupervisorError};
use crate::drivers::{
    AgentDriver, DriverContext, DriverError, DriverEvent, EVENT_CHANNEL_CAPACITY, SessionSummary,
};
use crate::model::{MemberId, ProviderId, SessionId, SessionOption};

/// The most characters of `firstPrompt` in the list.
pub const FIRST_PROMPT_CHARS: usize = 200;

/// The text of an unknown session ID (a pasted ID).
pub const UNKNOWN_SESSION_TEXT: &str = "the CLI does not know this session";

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
    let ctx = ctx.clone();
    Box::pin(async move {
        let result = list_sessions(&ctx, &provider, cwd).await;
        if let Err(error) = &result {
            tracing::warn!(provider = %provider, %error, "the session list failed");
        }
        let _ = reply.send(result);
    })
}

/// `DescribeSession`: the task that reads one session of `provider`.
pub(crate) fn describe(
    ctx: &ActorContext,
    provider: ProviderId,
    id: SessionId,
    reply: Reply<SessionOption>,
) -> SessionTask {
    let ctx = ctx.clone();
    Box::pin(async move {
        let result = describe_session(&ctx, &provider, &id).await;
        if let Err(error) = &result {
            tracing::debug!(provider = %provider, %error, "a session cannot be described");
        }
        let _ = reply.send(result);
    })
}

/// The list of the CLI with no session that the app knows.
async fn list_sessions(
    ctx: &ActorContext,
    provider: &ProviderId,
    cwd: PathBuf,
) -> Result<Vec<SessionOption>, SupervisorError> {
    let known =
        ctx.store.vendor_sessions(provider).await.map_err(|error| {
            SupervisorError::Provider(format!("cannot read the sessions: {error}"))
        })?;
    let mut open = OpenDriver::new(ctx, provider).await?;
    let call = open.driver.list_sessions(&cwd);
    let listed = within(ctx, open.deadline, drain_while(&mut open.events, call)).await;
    open.close(ctx, provider).await;
    let sessions = listed
        .ok_or_else(|| timeout(provider))?
        .map_err(|error| driver_error(provider, error))?;
    Ok(sessions
        .into_iter()
        .filter(|session| !known.contains(&session.id))
        .map(option)
        .collect())
}

/// One session by its vendor ID.
async fn describe_session(
    ctx: &ActorContext,
    provider: &ProviderId,
    id: &SessionId,
) -> Result<SessionOption, SupervisorError> {
    let mut open = OpenDriver::new(ctx, provider).await?;
    let call = open.driver.describe_session(id);
    let described = within(ctx, open.deadline, drain_while(&mut open.events, call)).await;
    open.close(ctx, provider).await;
    described
        .ok_or_else(|| timeout(provider))?
        .map(option)
        .map_err(|error| driver_error(provider, error))
}

/// The view of one session, with the first prompt cut.
fn option(session: SessionSummary) -> SessionOption {
    SessionOption {
        id: session.id,
        first_prompt: cut(&session.first_prompt),
        cwd: session.cwd.to_string_lossy().into_owned(),
        last_active: session.last_active,
    }
}

/// The first [`FIRST_PROMPT_CHARS`] characters of `text`.
fn cut(text: &str) -> String {
    match text.char_indices().nth(FIRST_PROMPT_CHARS) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

/// The error of a driver call, for the user. `UnknownSession` gets a fixed
/// text: the text of the driver holds the ID.
fn driver_error(provider: &ProviderId, error: DriverError) -> SupervisorError {
    match error {
        DriverError::UnknownSession(_) => {
            SupervisorError::Provider(UNKNOWN_SESSION_TEXT.to_owned())
        }
        DriverError::Unsupported(_) => SupervisorError::Unsupported("a list of its sessions"),
        DriverError::Timeout(_) => timeout(provider),
        other => SupervisorError::Provider(other.to_string()),
    }
}

fn timeout(provider: &ProviderId) -> SupervisorError {
    SupervisorError::Provider(format!(
        "the CLI of {provider} did not give its sessions in time"
    ))
}

/// The member ID of the driver of a session task. It is not the ID of a
/// member row: those are UUIDs.
fn sessions_member(provider: &ProviderId) -> MemberId {
    MemberId::from(format!("sessions:{provider}"))
}

/// A driver of a session task, with its events and the deadline of
/// `Limits::start`.
struct OpenDriver {
    driver: Box<dyn AgentDriver>,
    events: mpsc::Receiver<DriverEvent>,
    deadline: Duration,
}

impl OpenDriver {
    /// The readiness check and `create`, in the time of `Limits::start`.
    async fn new(ctx: &ActorContext, provider: &ProviderId) -> Result<Self, SupervisorError> {
        let deadline = ctx.clock.now() + ctx.limits.start;
        let (sender, events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let prepare = async {
            let ready = ctx
                .providers
                .ready(provider)
                .await
                .map_err(|error| SupervisorError::Provider(error.to_string()))?;
            // Its own scratch directory, in the scratch root of the core.
            // The name has no colon, so that it is a valid name on each
            // system.
            let scratch_dir = ctx.scratch_root.join(format!("sessions-{provider}"));
            tokio::fs::create_dir_all(&scratch_dir)
                .await
                .map_err(|error| {
                    SupervisorError::Provider(format!(
                        "cannot make the scratch directory of the session list: {error}"
                    ))
                })?;
            let context = DriverContext {
                member: sessions_member(provider),
                executable: ready.executable,
                // M4: the environment and the route of `ReadyProvider`
                // (`docs/design-m4.md`, section 6.3).
                env: ready.env,
                spawner: Arc::clone(&ctx.spawner),
                scratch_dir,
                events: sender,
                route: ready.route,
            };
            ready
                .factory
                .create(context)
                .await
                .map_err(|error| SupervisorError::Provider(error.to_string()))
        };
        let driver = within(ctx, deadline, prepare)
            .await
            .ok_or_else(|| timeout(provider))??;
        Ok(Self {
            driver,
            events,
            deadline,
        })
    }

    /// `shutdown` in the time that is left. A `shutdown` that does not end
    /// in time does not discard the result: the drop of the driver then
    /// stops its process.
    async fn close(mut self, ctx: &ActorContext, provider: &ProviderId) {
        let shutdown = self.driver.shutdown();
        if within(ctx, self.deadline, drain_while(&mut self.events, shutdown))
            .await
            .is_none()
        {
            tracing::warn!(provider = %provider, "the shutdown of a session driver did not end in its limit");
        }
    }
}

/// `future` until `deadline` of the supervisor clock. `None` at the
/// deadline.
async fn within<T>(
    ctx: &ActorContext,
    deadline: Duration,
    future: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        value = future => Some(value),
        () = ctx.clock.sleep_until(deadline) => None,
    }
}

/// Runs `future` and discards the events of the driver meanwhile.
async fn drain_while<T>(
    events: &mut mpsc::Receiver<DriverEvent>,
    future: impl Future<Output = T>,
) -> T {
    tokio::pin!(future);
    let mut open = true;
    loop {
        tokio::select! {
            value = &mut future => return value,
            event = events.recv(), if open => {
                if event.is_none() {
                    open = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cut_keeps_at_most_200_characters_on_a_char_boundary() {
        assert_eq!(cut("short"), "short");
        let long = "é".repeat(FIRST_PROMPT_CHARS + 5);
        let cut_text = cut(&long);
        assert_eq!(cut_text.chars().count(), FIRST_PROMPT_CHARS);
        assert_eq!(
            cut(&"a".repeat(FIRST_PROMPT_CHARS)).len(),
            FIRST_PROMPT_CHARS
        );
    }

    #[test]
    fn an_unknown_session_has_a_fixed_text_with_no_id() {
        let error = driver_error(
            &ProviderId::from("fake"),
            DriverError::UnknownSession("secret-id".to_owned()),
        );
        assert!(!error.to_string().contains("secret-id"));
    }

    /// M4: an environment that differs from `ProviderService::env()`, for the
    /// tests of `docs/design-m4.md`, section 6.3 ("The supervisor builds
    /// each `DriverContext` from `ReadyProvider`").
    fn marked_env() -> Arc<crate::cli_env::AgentEnv> {
        let mut vars = std::collections::BTreeMap::new();
        vars.insert("AICHATROOMS_TEST_MARK".into(), "ready".into());
        Arc::new(crate::cli_env::AgentEnv::from_vars(vars))
    }

    /// M4 (`docs/design-m4.md`, section 6.3): the driver of a session task
    /// gets the environment and the route of `ReadyProvider`, not
    /// `ProviderService::env()`.
    #[tokio::test]
    async fn a_session_task_gives_the_driver_the_environment_and_route_of_ready_provider() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _hub, _provider, fake) =
            crate::supervisor::actor::tests::test_context(&dir).await;
        let marked = marked_env();
        ctx.providers
            .override_ready_env(Arc::clone(&marked), crate::model::Route::ApiKey);
        let (reply, answer) = tokio::sync::oneshot::channel();
        list(
            &ctx,
            ProviderId::from("fake"),
            PathBuf::from("/repo"),
            reply,
        )
        .await;
        assert_eq!(answer.await.unwrap(), Ok(Vec::new()));
        let creates = fake.creates(&sessions_member(&ProviderId::from("fake")));
        assert_eq!(creates.len(), 1);
        assert!(Arc::ptr_eq(&creates[0].env, &marked));
        assert!(!Arc::ptr_eq(&creates[0].env, &ctx.providers.env()));
        assert_eq!(creates[0].route, crate::model::Route::ApiKey);
    }
}
