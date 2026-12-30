//! `CodexDriver`: the driver of one member, one thread on the shared
//! `codex app-server` process (PRD 6.2, column Codex; `docs/design.md`,
//! sections 2.2 and 5.4).
//!
//! `start` and `resume` do the checks of PRD 6.1 before `SessionReady`, in
//! this order:
//!
//! 1. `account/read`: the route must be the route of `DriverContext.route`
//!    (#32; M4, `docs/design-m4.md`, section 6.4): `account.type: "chatgpt"`
//!    for the subscription, `"apiKey"` (a key that `codex login
//!    --with-api-key` stored) for the API-key route, and nothing else.
//! 2. `model/list`: the model and the effort must be in the list (PRD 6.3).
//! 3. `config/read {cwd, includeLayers: true}`: the names of the configured
//!    MCP servers of each configuration layer, also of a layer that the read
//!    shows as off, and whether each server has `command` or `url` (#9,
//!    #368). The driver reads only these, and never logs the result.
//! 4. Before `thread/resume`: `thread/unsubscribe` until Codex has not
//!    loaded the thread (#205). A thread that is still loaded in the shared
//!    process keeps its old `config` at a resume.
//! 5. `thread/start` or `thread/resume` with the full settings of the codec:
//!    the bus entry, a complete entry with `"enabled": false` for each name,
//!    `"features.apps": false`, the trust of the working directory, the card,
//!    the approvals reviewer, the approval policy and the sandbox
//!    (`docs/drivers.md`, "Send again on each start and resume"). The thread
//!    must use the model provider `openai` (#32). Issue #422: a folder in no
//!    repository (`RepoTrust::NoRepository`) gets the permission profile of
//!    the read limit and the shell tool off in place of the sandbox, and its
//!    `turn/start` has no `sandboxPolicy` ([`protocol::has_read_limit`]).
//!    The `sandbox` of the result must be `readOnly` with no network, and no
//!    `configWarning` of the start may name the profile: else the start
//!    fails ([`protocol::read_limit_applied`], [`protocol::names_read_limit`]).
//! 6. `mcpServerStatus/list {threadId}`: only the bus started, and it is
//!    connected (#9). A server of step 3 with the status `null` is asked for
//!    alone: it must be `disabled` (#368).
//!
//! M3 (`docs/design-m3.md`, sections 5.1 and 5.3) adds the presets Ask and
//! Edit in worktree, the approval requests and their answers, `interrupt`,
//! `compact`, `set_model`, `set_permission_preset`, `list_sessions` and
//! `describe_session`. The driver keeps the preset, the model and the effort
//! ([`TurnSettings`]) and sends them on each `turn/start`.
//!
//! M4 (`docs/design-m4.md`, sections 7.2 and 7.3) adds `steer`:
//! `turn/steer` with `expectedTurnId` and `clientUserMessageId` = the input
//! ID, into the active turn of the driver only (`AppServer::steer`). The
//! route check reads the route of the context.
//!
//! M5 (`docs/design-m5.md`, section 18; decision 10): the helper-agent tools
//! of Codex are off for each member, on each preset. Step 5 also sends the
//! three keys of [`protocol::HELPER_AGENT_KEYS`] in the thread `config`, each
//! `false`: `agents.enabled`, `features.multi_agent` and
//! `features.multi_agent_v2`. The three together remove the tools in
//! codex-cli 0.177.4 (L3 of `docs/drivers.md`, "M5 live checks (#382)"); which
//! key is sufficient alone is not tested. The safety net, when an item of a
//! helper agent still comes (`collabAgentToolCall` of any tool, or
//! `subAgentActivity`, in any thread of the shared process: `server.rs`):
//! `turn/interrupt` for the turn of the item, the stop of the Codex process
//! through the stop procedure of `process/`, and the report of a stop of the
//! app. The member of the item gets `Error { kind: HelperAgentStarted,
//! recoverable: false }` with [`super::server::HELPER_AGENT_STARTED_TEXT`],
//! each other member of the process gets `StoppedByApp`, and no driver sends
//! `Exited` for this stop. A main call that fails because of the stop
//! returns its error after that last event (`end_call`). A side call
//! (`steer`, `interrupt`, `answer_permission`) does not wait: after the start
//! of the stop, a steer gets `NotSteerable`, and an interrupt and an answer
//! write nothing and return `Ok`. The next `create` starts a new process.
//!
//! The driver never writes the configuration of Codex: it sends no write
//! request of the configuration, and no answer carries a rule that Codex
//! keeps (`acceptWithExecpolicyAmendment`, `acceptForSession`). The trust of
//! the working directory goes in the thread `config` on each start and each
//! resume, for each preset (decision 11).

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use super::factory::LOGIN_COMMAND;
use super::protocol::{
    self, ApprovalDecision, McpCheckFailure, McpStartupState, McpStatusPages, RouteProblem,
    RpcError, TurnSettings, method,
};
use super::server::{
    APP_STOP_NOT_STEERABLE, AppServer, CodexOptions, MemberHandle, MemberKey, UNLOAD_POLL,
};
use crate::bus_mcp::with_peer_cause;
use crate::drivers::{
    AgentDriver, BusPeer, Capabilities, Decision, DriverError, DriverEvent, DriverResult,
    LaunchConfig, ModelInfo, ModelList, SessionSummary, StartCheck, TurnInput,
};
use crate::model::{Effort, MemberId, PermissionId, PermissionPreset, Route, SessionId, TurnId};

/// The most pages of `model/list`. `McpStatusPages` has the limit of
/// `mcpServerStatus/list`.
const MAX_PAGES: usize = 32;

/// The model provider of the subscription route (#32).
const SUBSCRIPTION_PROVIDER: &str = "openai";

/// The error text of `thread/resume` for an unknown thread, or for a thread
/// with no turn (#8).
const NO_ROLLOUT: &str = "no rollout found for thread id";

/// The error text of `thread/resume` for a thread that unloads (#205). The
/// driver unloads the thread again and sends the resume again.
const THREAD_CLOSING: &str = "is closing; retry thread/resume";

/// The most resumes that get [`THREAD_CLOSING`] before the driver stops.
const MAX_CLOSING_RETRIES: usize = 3;

/// The error text of `thread/unsubscribe` for a thread ID that is not valid.
const INVALID_THREAD_ID: &str = "invalid thread id";

/// A stable part of the error text of `thread/resume` when another process
/// of Codex holds the thread as its writer (#308). codex-cli 0.177.4 sends
/// error -32600 "thread <id> already has an active writer" while its
/// managed service of the TUI still holds the thread.
const ACTIVE_WRITER: &str = "already has an active writer";

/// The text of [`DriverError::SessionBusy`] for the user. It holds no thread
/// ID.
const ACTIVE_WRITER_TEXT: &str = "another Codex process still has this session open. \
     Codex can keep a background service that holds the session for some minutes \
     after you exit Codex in the terminal";

/// The error text of `thread/start` when the bus did not start (#9).
const BUS_FAILED: &str = "required MCP servers failed to initialize";

/// The text of [`DriverError::InvalidConfig`] when the opened thread does not
/// send its approval requests to the app (#368 review).
const REVIEWER_TEXT: &str = "Codex does not send the approval requests of this thread to the \
     app (the approvals reviewer is not \"user\"). A managed Codex configuration can require \
     another reviewer";

/// The text of [`DriverError::InvalidConfig`] when Codex did not apply the
/// read limit of a thread in a folder with no repository (issue #422): the
/// `sandbox` of the result is not `readOnly` with no network, or a
/// `configWarning` of the start named the profile of the app.
const READ_LIMIT_TEXT: &str = "Codex did not apply the read limit of the app to this thread \
     (its sandbox is not read-only with no network, or Codex warned about the permission \
     profile \"aichatrooms-no-repository\"). A managed Codex configuration with a list of \
     allowed permission profiles, or a Codex CLI older than 0.131, can cause this. Update the \
     Codex CLI, or ask the administrator to allow the profile; else use an agent of another \
     provider for this role";

/// The driver of one Codex member.
pub struct CodexDriver {
    member: MemberId,
    /// `None` after `shutdown`.
    server: Option<Arc<AppServer>>,
    /// Its member on the server, and its forwarder task.
    handle: MemberHandle,
    key: MemberKey,
    thread: Option<SessionId>,
    /// The settings of the next `turn/start`. `None` before the first start.
    settings: Option<TurnSettings>,
    options: CodexOptions,
    /// `true` from the start of a call to its end. When it is still `true` at
    /// the next call, the supervisor dropped the future of the earlier call.
    in_call: bool,
    /// A call future was dropped. Only `shutdown` is valid now.
    broken: bool,
    /// M4: the route that `ProviderService::ready` chose. The start check
    /// accepts only this route (`docs/design-m4.md`, section 6.4).
    route: Route,
}

impl CodexDriver {
    pub(crate) fn new(
        member: MemberId,
        server: Arc<AppServer>,
        handle: MemberHandle,
        options: CodexOptions,
        route: Route,
    ) -> Self {
        Self {
            member,
            server: Some(server),
            key: handle.key,
            handle,
            thread: None,
            settings: None,
            options,
            in_call: false,
            broken: false,
            route,
        }
    }

    /// The start of each main call: [`Self::begin_now`], and after a stop of
    /// the app its error returns after the last event of the member
    /// ([`Self::end_call`]).
    async fn begin(&mut self, call: &'static str) -> DriverResult<Arc<AppServer>> {
        let result = self.begin_now(call);
        match (result, self.server.clone()) {
            (Err(error @ DriverError::Exited { .. }), Some(server)) => {
                self.end_call(&server, Err(error)).await
            }
            (result, _) => result,
        }
    }

    /// The start of a side call (`steer`, `interrupt`, `answer_permission`),
    /// with no `.await`. `Ok(None)`: a stop of the app began (design-m5 18),
    /// and the call writes nothing.
    fn begin_side(&mut self, call: &'static str) -> DriverResult<Option<Arc<AppServer>>> {
        if !self.in_call
            && !self.broken
            && self
                .server
                .as_ref()
                .is_some_and(|server| server.stopped_by_app())
        {
            return Ok(None);
        }
        self.begin_now(call).map(Some)
    }

    /// The checks at the start of each call but `shutdown`.
    fn begin_now(&mut self, call: &'static str) -> DriverResult<Arc<AppServer>> {
        if self.in_call {
            self.broken = true;
        }
        if self.broken {
            tracing::warn!(
                member = %self.member,
                call,
                "a Codex driver call after a dropped call; only shutdown is valid"
            );
            return Err(DriverError::Protocol(format!(
                "{call} after a dropped call: only shutdown is valid"
            )));
        }
        let Some(server) = self.server.clone() else {
            return Err(DriverError::Protocol(format!("{call} after shutdown")));
        };
        if let Some(code) = server.exit_code() {
            return Err(DriverError::Exited { code });
        }
        self.in_call = true;
        Ok(server)
    }

    /// The end of each main call (not `shutdown` and not a side call of
    /// [`Self::begin_side`]). M5 (`docs/design-m5.md`, section 18): after a
    /// stop of the app, an error returns only when the
    /// last event of the member (`StoppedByApp`, or the error of the member
    /// that started a helper agent) is in the channel of the supervisor. The
    /// supervisor then reads that event before the result, and does not take
    /// the error for an exit of the process (`DriverEvent::StoppedByApp`).
    async fn end_call<T>(
        &mut self,
        server: &AppServer,
        result: DriverResult<T>,
    ) -> DriverResult<T> {
        if result.is_err() && server.stopped_by_app() {
            self.handle.wait_drained(self.options.request_timeout).await;
        }
        self.in_call = false;
        result
    }

    /// [`Self::open`] in `start_timeout`, which is shorter than the limit of
    /// the supervisor for a start (PR #132). At the limit the thread of the
    /// driver is closed: the driver stays usable.
    async fn open_in_time(
        &mut self,
        server: &AppServer,
        cfg: &LaunchConfig,
        resume: Option<&SessionId>,
    ) -> DriverResult<SessionId> {
        let limit = self.options.start_timeout;
        let result = match tokio::time::timeout(limit, self.open(server, cfg, resume)).await {
            Ok(result) => result,
            Err(_) => {
                server.close_thread(self.key);
                self.thread = None;
                Err(DriverError::Timeout(limit))
            }
        };
        if let Err(error) = &result {
            // Issue #471: the folder, with the home as `~`, and the kind of
            // the error. The text of the error can hold the text of the CLI
            // (`docs/drivers.md`, "Never log"), so only debug gets it.
            let folder = crate::logging::shown_path(&cfg.cwd);
            tracing::warn!(
                member = %self.member,
                %folder,
                kind = %error.variant_name(),
                "codex: the start failed"
            );
            tracing::debug!(member = %self.member, %folder, %error, "codex: the start failed");
        }
        result
    }

    /// `start` (`resume` is `None`) or `resume`.
    async fn open(
        &mut self,
        server: &AppServer,
        cfg: &LaunchConfig,
        resume: Option<&SessionId>,
    ) -> DriverResult<SessionId> {
        // A start or a resume replaces the thread of the driver.
        if self.thread.take().is_some() {
            server.close_thread(self.key);
        }
        // The settings that need no request: the preset, the working
        // directory and the model name. M1 maps only Full auto.
        protocol::thread_start_params(cfg, &protocol::McpIsolation::default())?;
        let route = check_route(server, &self.options, self.route).await?;
        let models = list_models(server, &self.options).await?;
        check_model(cfg, &models)?;
        let session = match open_checked_thread(server, self.key, cfg, resume, &self.options).await
        {
            Ok(session) => session,
            Err(error) => {
                server.close_thread(self.key);
                return Err(error);
            }
        };
        let flushed = server.ready(
            self.key,
            DriverEvent::SessionReady {
                session_id: session.clone(),
                route,
            },
        )?;
        // `SessionReady` reaches the supervisor before the call returns: the
        // supervisor reads events while a call is pending (design 2.2). The
        // limit only guards against a supervisor that does not read. An
        // error: the forwarder is gone, and nobody reads the events.
        if tokio::time::timeout(self.options.request_timeout, flushed)
            .await
            .is_err()
        {
            tracing::debug!(member = %self.member, "SessionReady waits in the queue");
        }
        self.thread = Some(session.clone());
        self.settings = Some(TurnSettings::of(cfg));
        tracing::info!(
            member = %self.member,
            resumed = resume.is_some(),
            "the Codex thread is ready"
        );
        Ok(session)
    }

    async fn prompt_on(&self, server: &AppServer, input: &TurnInput) -> DriverResult<TurnId> {
        let Some(thread) = &self.thread else {
            return Err(DriverError::NoSession);
        };
        let Some(settings) = &self.settings else {
            return Err(DriverError::NoSession);
        };
        let params = protocol::turn_start_params_with(thread, input, settings);
        server
            .start_turn(self.key, &input.id, params, self.options.request_timeout)
            .await?
            .map_err(|error| DriverError::Protocol(format!("turn/start failed: {error}")))
    }

    /// The model and the effort of the next turns (design-m3 5.1, 10.1).
    /// `None` is the default of Codex: the `isDefault` model of `model/list`
    /// and its `defaultReasoningEffort` (a thread keeps its last values,
    /// #10).
    async fn change_model(
        &mut self,
        server: &AppServer,
        model: Option<&str>,
        effort: Option<Effort>,
    ) -> DriverResult<()> {
        if self.settings.is_none() {
            return Err(DriverError::NoSession);
        }
        let (models, defaults) = model_pages(server, &self.options).await?;
        let id = match model {
            Some(model) => model.to_owned(),
            None => models
                .iter()
                .find(|model| model.is_default)
                .map(|model| model.id.clone())
                .ok_or_else(|| DriverError::InvalidConfig("Codex lists no default model".into()))?,
        };
        let info = models.iter().find(|model| model.id == id).ok_or_else(|| {
            DriverError::InvalidConfig(format!("the model {id} is not in the model list of Codex"))
        })?;
        let effort = match effort {
            Some(effort) if !info.effort_levels.contains(&effort) => {
                return Err(DriverError::InvalidConfig(format!(
                    "the model {id} has no effort level {}",
                    effort.as_str()
                )));
            }
            Some(effort) => Some(protocol::effort_value(effort).to_owned()),
            None => defaults
                .into_iter()
                .find(|(model, _)| *model == id)
                .and_then(|(_, effort)| effort),
        };
        if let Some(settings) = &mut self.settings {
            settings.model = Some(id);
            settings.effort = effort;
        }
        Ok(())
    }
}

/// The tested values of PRD 6.1 (`docs/drivers.md`, "Capabilities";
/// `docs/design-m3.md`, section 5.1). M4: `steer` is `true` (tested on
/// codex-cli 0.177.4, #315; `docs/design-m4.md`, section 7.2).
/// `compact_keep` is `false`: `thread/compact/start` has no keep text (#11).
/// The factory gives the same value.
pub(crate) fn codex_capabilities() -> Capabilities {
    Capabilities {
        resume: true,
        list_sessions: true,
        steer: true,
        compact: true,
        compact_keep: false,
        set_model_live: true,
        effort_levels: Effort::ALL.to_vec(),
        reports_context_usage: true,
        permission_requests: true,
        interrupt: true,
    }
}

#[async_trait]
impl AgentDriver for CodexDriver {
    fn capabilities(&self) -> Capabilities {
        codex_capabilities()
    }

    async fn list_models(&mut self) -> DriverResult<ModelList> {
        let server = self.begin("list_models").await?;
        let result = list_models(&server, &self.options).await;
        let result = self.end_call(&server, result).await;
        // M4: the Codex entry of the catalog has no fallback list
        // (`docs/design-m4.md`, section 5.2).
        result.map(|models| ModelList {
            models,
            from_fallback: false,
        })
    }

    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
        let server = self.begin("start").await?;
        let result = self.open_in_time(&server, cfg, None).await;
        self.end_call(&server, result).await
    }

    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
        let server = self.begin("resume").await?;
        let result = self.open_in_time(&server, cfg, Some(id)).await.map(|_| ());
        self.end_call(&server, result).await
    }

    /// `thread/list` of the working directory (design-m3 5.3; C9 of #271).
    /// It holds the threads of the app too (source `vscode`): the supervisor
    /// filters them.
    async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        let server = self.begin("list_sessions").await?;
        let result = list_threads(&server, cwd, &self.options).await;
        self.end_call(&server, result).await
    }

    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        let server = self.begin("prompt").await?;
        let result = self.prompt_on(&server, &input).await;
        self.end_call(&server, result).await
    }

    /// `turn/steer` into the running turn of the driver (`docs/design-m4.md`,
    /// sections 7.2 and 7.3). Returns after the write, with no `.await`: the
    /// call cannot be dropped in its middle. `NotSteerable` writes nothing.
    /// M5: after the start of a stop of the app, `NotSteerable` (design-m5
    /// 18): the supervisor holds the input, and `StoppedByApp` returns it
    /// with no attempt. Never `Exited`, which the supervisor would take for
    /// an exit of the process before it reads `StoppedByApp`.
    async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
        let Some(server) = self.begin_side("steer")? else {
            return Err(DriverError::NotSteerable(APP_STOP_NOT_STEERABLE));
        };
        let result = server.steer(self.key, &input);
        self.in_call = false;
        result
    }

    /// Returns after the write, with no `.await`: the call cannot be dropped
    /// in its middle (design-m3 5.1). M5: after the start of a stop of the
    /// app it writes nothing and returns `Ok`: `StoppedByApp` ends the turn.
    async fn interrupt(&mut self) -> DriverResult<()> {
        let Some(server) = self.begin_side("interrupt")? else {
            return Ok(());
        };
        let result = server.interrupt(self.key);
        self.in_call = false;
        result
    }

    /// `thread/compact/start` (#11). Codex takes no keep text
    /// (`Capabilities.compact_keep` is `false`).
    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
        if keep.is_some() {
            return Err(DriverError::Unsupported(
                "a keep text of a Codex compaction",
            ));
        }
        let server = self.begin("compact").await?;
        let result = server
            .compact(
                self.key,
                self.options.request_timeout,
                self.options.compact_timeout,
            )
            .await;
        self.end_call(&server, result).await
    }

    /// Allow is `accept`, Deny is `decline` (the reason goes with
    /// `turn/steer`), Deny and stop is `cancel` (design-m3 5.3). Returns
    /// after the write, with no `.await`.
    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()> {
        // M5: after the start of a stop of the app, nothing: the request
        // gets `PermissionClosed` before `StoppedByApp`.
        let Some(server) = self.begin_side("answer_permission")? else {
            return Ok(());
        };
        let (decision, reason) = match &d {
            Decision::Allow => (ApprovalDecision::Accept, None),
            Decision::Deny { reason } => (ApprovalDecision::Decline, reason.as_deref()),
            Decision::DenyAndStop => (ApprovalDecision::Cancel, None),
        };
        let result = server.answer(self.key, &id, decision, reason);
        self.in_call = false;
        result
    }

    async fn set_model(&mut self, model: Option<&str>, effort: Option<Effort>) -> DriverResult<()> {
        let server = self.begin("set_model").await?;
        let result = self.change_model(&server, model, effort).await;
        self.end_call(&server, result).await
    }

    /// `thread/read` with no turns (C9 of #271). An unknown thread is
    /// `UnknownSession`.
    async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary> {
        let server = self.begin("describe_session").await?;
        let result = read_thread(&server, id, &self.options).await;
        self.end_call(&server, result).await
    }

    /// The preset of the next turns: `turn/start` carries it (design-m3
    /// 5.3). No restart is necessary.
    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        let _server = self.begin("set_permission_preset").await?;
        let result = match &mut self.settings {
            Some(settings) => {
                settings.preset = preset;
                Ok(())
            }
            None => Err(DriverError::NoSession),
        };
        self.in_call = false;
        result
    }

    /// Ends the use of the thread. The driver sends no event after this call.
    /// Each turn of the thread, also a stale turn, gets `turn/interrupt`: at
    /// once when it runs, and at its `turn/started` when it did not start yet
    /// (rule 6 of `ThreadParser`, in `AppServer::remove_member`). The driver starts
    /// no process of its own: when it holds the last handle of the shared
    /// process, the process stops here, and the call waits until it ended.
    async fn shutdown(&mut self) -> DriverResult<()> {
        self.in_call = false;
        self.thread = None;
        let Some(server) = self.server.take() else {
            return Ok(());
        };
        // No event goes out after `close`.
        let forwarder = self.handle.close();
        server.remove_member(self.key);
        if let Some(forwarder) = forwarder {
            let _ = forwarder.await;
        }
        AppServer::release(server).await;
        tracing::debug!(member = %self.member, "the Codex driver is shut down");
        Ok(())
    }
}

impl Drop for CodexDriver {
    /// A dropped driver sends no more events, and its turn gets
    /// `turn/interrupt` as in `shutdown`. The process stops when this was its
    /// last handle; the drop does not wait for it.
    fn drop(&mut self) {
        self.handle.close();
        if let Some(server) = self.server.take() {
            server.remove_member(self.key);
        }
    }
}

/// The positive route check of PRD 5 (d) with no turn: `account/read` (#32).
/// Only the `expected` route passes (`docs/design-m4.md`, section 6.4): the
/// check fails closed. Codex reads no route signal in a turn (section 6.3),
/// so this check runs at each start and each resume. The error texts hold no
/// part of the result and of the environment.
async fn check_route(
    server: &AppServer,
    options: &CodexOptions,
    expected: Route,
) -> DriverResult<Route> {
    // The result holds the e-mail address and the plan: never log it.
    let result = server
        .call(
            method::ACCOUNT_READ,
            protocol::account_read_params(),
            options.request_timeout,
        )
        .await?
        .map_err(|error| failed_with_code("account/read", &error))?;
    let checked = route_check(protocol::route_from_account_read(&result), expected);
    if matches!(
        checked,
        Err(DriverError::LoginNeeded(_)
            | DriverError::StartCheck {
                check: StartCheck::Route,
                ..
            })
    ) {
        // `docs/design-m4.md`, section 6.3, "The login comes back": the
        // app's own check chose `expected` just before this start. A process
        // that disagrees can hold the login of its start (L5.4 is not
        // tested): the next driver gets a new process.
        server.mark_login_stale();
    }
    checked
}

/// The decision of [`check_route`] for the route that `account/read` gave.
fn route_check(read: Result<Route, RouteProblem>, expected: Route) -> DriverResult<Route> {
    match read {
        Ok(route) if route == expected => Ok(route),
        Ok(Route::ApiKey) => Err(DriverError::StartCheck {
            check: StartCheck::Route,
            message: format!(
                "Codex uses a stored API key, and the app runs this agent on the \
                 subscription login. Run `{LOGIN_COMMAND}` in a terminal, then retry."
            ),
        }),
        Ok(Route::Subscription) => Err(DriverError::StartCheck {
            check: StartCheck::Route,
            message: "Codex uses the subscription login, and the app chose the API-key \
                      route for this agent. Retry the agent."
                .into(),
        }),
        Err(RouteProblem::LoginNeeded) => Err(DriverError::LoginNeeded(format!(
            "Codex has no login. Run `{LOGIN_COMMAND}` in a terminal, then retry."
        ))),
        Err(problem @ (RouteProblem::OtherProvider | RouteProblem::UnknownAccountType)) => {
            Err(DriverError::StartCheck {
                check: StartCheck::Route,
                message: problem.to_string(),
            })
        }
        Err(problem @ RouteProblem::Shape(_)) => Err(DriverError::Protocol(problem.to_string())),
    }
}

/// Each page of `model/list` (#10).
async fn list_models(server: &AppServer, options: &CodexOptions) -> DriverResult<Vec<ModelInfo>> {
    Ok(model_pages(server, options).await?.0)
}

/// The default effort of a model, by model ID (the Codex value).
type DefaultEfforts = Vec<(String, Option<String>)>;

/// Each page of `model/list`: the models and their default efforts.
async fn model_pages(
    server: &AppServer,
    options: &CodexOptions,
) -> DriverResult<(Vec<ModelInfo>, DefaultEfforts)> {
    let mut models = Vec::new();
    let mut defaults = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let result = server
            .call(
                method::MODEL_LIST,
                protocol::model_list_params(cursor.as_deref()),
                options.request_timeout,
            )
            .await?
            .map_err(|error| DriverError::Protocol(format!("model/list failed: {error}")))?;
        models.extend(protocol::models_from_model_list(&result)?);
        defaults.extend(protocol::default_efforts_from_model_list(&result)?);
        match protocol::model_list_next_cursor(&result)? {
            Some(next) => cursor = Some(next),
            None => return Ok((models, defaults)),
        }
    }
    Err(DriverError::Protocol(format!(
        "model/list has more than {MAX_PAGES} pages"
    )))
}

/// A model that is not in the list is `InvalidConfig` (design 2.2). So is an
/// effort level that the model (or the default model) does not have: Codex
/// does not check the values, and a bad value stays on the thread (#10).
fn check_model(cfg: &LaunchConfig, models: &[ModelInfo]) -> DriverResult<()> {
    let model = match &cfg.model {
        Some(name) => Some(
            models
                .iter()
                .find(|model| model.id == *name)
                .ok_or_else(|| {
                    DriverError::InvalidConfig(format!(
                        "the model {name} is not in the model list of Codex"
                    ))
                })?,
        ),
        None => match models.iter().find(|model| model.is_default) {
            Some(model) => Some(model),
            // With no default model, an effort cannot be checked: fail closed.
            None if cfg.effort.is_some() => {
                return Err(DriverError::InvalidConfig(
                    "Codex lists no default model, so the effort level cannot be checked; \
                     choose a model"
                        .into(),
                ));
            }
            None => None,
        },
    };
    if let (Some(effort), Some(model)) = (cfg.effort, model)
        && !model.effort_levels.contains(&effort)
    {
        return Err(DriverError::InvalidConfig(format!(
            "the model {} has no effort level {}",
            model.id,
            effort.as_str()
        )));
    }
    Ok(())
}

/// Steps 3 to 6 of the module documentation. Returns the thread ID.
async fn open_checked_thread(
    server: &AppServer,
    key: MemberKey,
    cfg: &LaunchConfig,
    resume: Option<&SessionId>,
    options: &CodexOptions,
) -> DriverResult<SessionId> {
    let read_limit = protocol::has_read_limit(cfg.repo_trust);
    let warnings = server.read_limit_warnings();
    // #431: a failed bus check names the cause when the bus refused a
    // request of this process for the token of the thread.
    let (result, isolation) = open_thread(server, key, cfg, resume, options)
        .await
        .map_err(|error| peer_cause(error, cfg.bus_url.peer()))?;
    let thread = protocol::opened_thread(&result)?;
    if let Some(id) = resume
        && thread.id != *id
    {
        return Err(DriverError::Protocol(
            "thread/resume opened a different thread".into(),
        ));
    }
    if thread.model_provider.as_deref() != Some(SUBSCRIPTION_PROVIDER) {
        return Err(DriverError::StartCheck {
            check: StartCheck::Route,
            message: "the thread does not use the OpenAI model provider of the login".into(),
        });
    }
    // The approval requests must come to the app (#368 review).
    if thread.approvals_reviewer.as_deref() != Some(protocol::APPROVALS_REVIEWER) {
        return Err(DriverError::InvalidConfig(REVIEWER_TEXT.into()));
    }
    // Issue #422: the read limit must be in effect. Codex sends the warnings
    // of the start before the result, so the count is complete here.
    if read_limit && (!thread.sandbox_read_only || server.read_limit_warnings() != warnings) {
        tracing::warn!("Codex did not apply the read limit of the thread");
        return Err(DriverError::InvalidConfig(READ_LIMIT_TEXT.into()));
    }
    check_servers(server, key, &thread.id, &isolation, options)
        .await
        .map_err(|error| peer_cause(error, cfg.bus_url.peer()))?;
    // #431 (`docs/design-agent-identity.md`, section 7.2): the first start
    // check that passes on this process seals its record, before
    // `SessionReady` and so before the first turn of the process. A later
    // seal changes nothing; a failed check does not seal.
    server.peer().seal();
    Ok(thread.id)
}

/// #431: a failed bus check (`StartCheck::BusConnection`) with the cause and
/// the next step when the bus refused a request for this token (`peer` has
/// the mark). Each other error stays as it is.
fn peer_cause(error: DriverError, peer: &BusPeer) -> DriverError {
    match error {
        DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message,
        } => DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message: with_peer_cause(message, peer.refused()),
        },
        other => other,
    }
}

/// `config/read`, then `thread/start` or `thread/resume` with each name
/// turned off. Each entry that turns off a server is complete, so it stays
/// valid when the server is removed between the two requests (#9, #368).
/// Before a resume, the thread must not be loaded (#205). Returns the result
/// and the isolation that the request sent.
async fn open_thread(
    server: &AppServer,
    key: MemberKey,
    cfg: &LaunchConfig,
    resume: Option<&SessionId>,
    options: &CodexOptions,
) -> DriverResult<(Value, protocol::McpIsolation)> {
    let mut closing_retries = 0;
    if let Some(id) = resume {
        unload_thread(server, id, options).await?;
    }
    loop {
        let isolation = {
            // The full configuration of the user and each layer: read the
            // names and the transport keys only, and drop the rest at once
            // (#9, #368).
            let config = server
                .call(
                    method::CONFIG_READ,
                    protocol::config_read_params(&cfg.cwd)?,
                    options.request_timeout,
                )
                .await?
                .map_err(|error| failed_with_code("config/read", &error))?;
            protocol::mcp_isolation_from_config_read(&config)?
        };
        let (method, params) = match resume {
            None => (
                method::THREAD_START,
                protocol::thread_start_params(cfg, &isolation)?,
            ),
            Some(id) => (
                method::THREAD_RESUME,
                protocol::thread_resume_params(cfg, id, &isolation)?,
            ),
        };
        // #431: the bind before the write of `thread/start` or
        // `thread/resume`: Codex connects to the bus for this thread after
        // the write. A bind of the record that the slot holds already
        // changes nothing.
        cfg.bus_url.peer().bind(Arc::clone(server.peer()))?;
        match server
            .open_thread(key, method, params, resume, options.thread_timeout)
            .await?
        {
            Ok(result) => return Ok((result, isolation)),
            Err(error)
                if closing_retries < MAX_CLOSING_RETRIES
                    && error.message.contains(THREAD_CLOSING) =>
            {
                // Codex unloads the thread now. Its last step comes after
                // `thread/closed` and the answer `notLoaded`: pause, then
                // wait until the thread is not loaded.
                tracing::debug!("a Codex thread unloads; the driver resumes it again");
                closing_retries += 1;
                if let Some(id) = resume {
                    server.close_thread(key);
                    tokio::time::sleep(UNLOAD_POLL).await;
                    unload_thread(server, id, options).await?;
                }
            }
            Err(error) => return Err(open_error(method, error, resume)),
        }
    }
}

/// `thread/list` of one working directory (#8, C9 of #271).
async fn list_threads(
    server: &AppServer,
    cwd: &Path,
    options: &CodexOptions,
) -> DriverResult<Vec<SessionSummary>> {
    let result = server
        .call(
            method::THREAD_LIST,
            protocol::thread_list_params(cwd)?,
            options.request_timeout,
        )
        .await?
        .map_err(|error| failed_with_code(method::THREAD_LIST, &error))?;
    Ok(protocol::sessions_from_thread_list(&result)?)
}

/// The JSON-RPC code of an invalid request. `thread/read` gives it for a
/// thread that Codex does not know.
const INVALID_REQUEST: i64 = -32600;

/// `thread/read` of one thread with no turns (C9 of #271).
async fn read_thread(
    server: &AppServer,
    id: &SessionId,
    options: &CodexOptions,
) -> DriverResult<SessionSummary> {
    let result = server
        .call(
            method::THREAD_READ,
            protocol::thread_read_params(id),
            options.request_timeout,
        )
        .await?
        .map_err(|error| {
            if let Some(busy) = session_busy(&error) {
                busy
            } else if error.code == INVALID_REQUEST {
                DriverError::UnknownSession(id.to_string())
            } else {
                failed_with_code(method::THREAD_READ, &error)
            }
        })?;
    Ok(protocol::session_from_thread_read(&result)?)
}

/// [`AppServer::unload_thread`] in the request limit (#205).
async fn unload_thread(
    server: &AppServer,
    thread: &SessionId,
    options: &CodexOptions,
) -> DriverResult<()> {
    server
        .unload_thread(thread, options.request_timeout)
        .await?
        .map_err(|error| {
            if error.message.contains(INVALID_THREAD_ID) {
                DriverError::UnknownSession(thread.to_string())
            } else {
                DriverError::Protocol(format!("{} failed: {error}", method::THREAD_UNSUBSCRIBE))
            }
        })
}

/// `SessionBusy` when another process of Codex holds the thread as its
/// writer (#308), else `None`. The one match of [`ACTIVE_WRITER`].
fn session_busy(error: &RpcError) -> Option<DriverError> {
    (error.code == INVALID_REQUEST && error.message.contains(ACTIVE_WRITER))
        .then(|| DriverError::SessionBusy(ACTIVE_WRITER_TEXT.to_owned()))
}

/// The error of a failed `thread/start` or `thread/resume`. The codec removed
/// the member token from the text.
fn open_error(method: &str, error: RpcError, resume: Option<&SessionId>) -> DriverError {
    if let Some(id) = resume
        && error.message.contains(NO_ROLLOUT)
    {
        return DriverError::UnknownSession(id.to_string());
    }
    if resume.is_some()
        && let Some(busy) = session_busy(&error)
    {
        return busy;
    }
    if error.message.contains(BUS_FAILED) {
        return DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message: error.message,
        };
    }
    DriverError::Protocol(format!("{method} failed: {error}"))
}

/// The error of a request whose error text can hold data of the user: only
/// the code.
fn failed_with_code(method: &str, error: &RpcError) -> DriverError {
    DriverError::Protocol(format!("{method} failed with error code {}", error.code))
}

/// The MCP isolation check and the bus check of PRD 6.1 (#9, design 5.4).
/// It waits until the bus sent the start status `ready` or `failed`, reads
/// each page of `mcpServerStatus/list {threadId}`, and then runs the check of
/// the codec: no server but the bus sent a start status, each other entry of
/// the list is `disabled`, and the bus is `connected`.
///
/// The list loads the configuration again, and there the project layer of
/// the working directory can be off (#368). An entry of a server that
/// `isolation` turned off then differs from the entry of the thread, and its
/// status is `null`. The driver asks for each such server alone: that status
/// comes from the configuration of the thread. Each request that fails is an
/// error, and each status that stays `null` fails the check.
async fn check_servers(
    server: &AppServer,
    key: MemberKey,
    thread: &SessionId,
    isolation: &protocol::McpIsolation,
    options: &CodexOptions,
) -> DriverResult<()> {
    // With `"required": true`, a bus that does not start fails
    // `thread/start`. A start status `failed` is the same failure. With no
    // start status in the limit, the list decides.
    if let Some(startup) = server.wait_bus_startup(key, options.request_timeout).await
        && startup.state == McpStartupState::Failed
    {
        return Err(DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message: startup
                .failure
                .unwrap_or_else(|| "the bus MCP server did not start".into()),
        });
    }
    // The pages fail closed: more than `MAX_MCP_STATUS_PAGES` pages, or a
    // cursor that repeats, is an error, because a server on a later page
    // would not be checked.
    let mut pages = McpStatusPages::new();
    let mut cursor: Option<String> = None;
    loop {
        let result = server
            .call(
                method::MCP_SERVER_STATUS_LIST,
                protocol::mcp_server_status_list_page_params(thread, cursor.as_deref()),
                options.request_timeout,
            )
            .await?
            .map_err(|error| {
                DriverError::Protocol(format!(
                    "{} failed: {error}",
                    method::MCP_SERVER_STATUS_LIST
                ))
            })?;
        match pages.add_page(&result)? {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let mut list = pages.servers().to_vec();
    for entry in &mut list {
        if entry.runtime_status.is_some() || !isolation.turns_off(&entry.name) {
            continue;
        }
        let result = server
            .call(
                method::MCP_SERVER_STATUS_LIST,
                protocol::mcp_server_status_params(thread, &entry.name),
                options.request_timeout,
            )
            .await?
            .map_err(|error| {
                DriverError::Protocol(format!(
                    "{} of one server failed: {error}",
                    method::MCP_SERVER_STATUS_LIST
                ))
            })?;
        entry.runtime_status = protocol::mcp_server_statuses(&result)?
            .into_iter()
            .find(|alone| alone.name == entry.name)
            .and_then(|alone| alone.runtime_status);
    }
    protocol::mcp_start_check(&server.started_servers(key), &list).map_err(|failure| {
        let check = match failure {
            McpCheckFailure::BusNotConnected => StartCheck::BusConnection,
            McpCheckFailure::OtherServers(_) => StartCheck::McpIsolation,
        };
        DriverError::StartCheck {
            check,
            message: short_list(&failure.to_string()),
        }
    })
}

/// At most 512 bytes of a list of server names, for an error text.
fn short_list(text: &str) -> String {
    let mut end = text.len().min(512);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::drivers::BusUrl;
    use crate::model::LaunchEnv;

    fn models() -> Vec<ModelInfo> {
        vec![
            ModelInfo {
                id: "model-a".into(),
                display_name: "A".into(),
                is_default: true,
                effort_levels: vec![Effort::Low, Effort::High],
            },
            ModelInfo {
                id: "model-b".into(),
                display_name: "B".into(),
                is_default: false,
                effort_levels: vec![Effort::Low],
            },
        ]
    }

    fn config(model: Option<&str>, effort: Option<Effort>) -> LaunchConfig {
        LaunchConfig {
            launch_env: LaunchEnv::Native,
            cwd: PathBuf::from("/work"),
            model: model.map(str::to_owned),
            effort,
            instructions: String::new(),
            bus_url: BusUrl::new("http://127.0.0.1:1/mcp/t".into()),
            permission_preset: PermissionPreset::FullAuto,
            repo_trust: crate::model::RepoTrust::Trusted,
        }
    }

    #[test]
    fn check_model_accepts_only_models_and_levels_of_the_list() {
        let models = models();
        assert!(check_model(&config(None, None), &models).is_ok());
        assert!(check_model(&config(Some("model-b"), Some(Effort::Low)), &models).is_ok());
        // The default model has `high`.
        assert!(check_model(&config(None, Some(Effort::High)), &models).is_ok());
        for cfg in [
            config(Some("model-x"), None),
            config(Some("model-b"), Some(Effort::High)),
            config(None, Some(Effort::Max)),
        ] {
            assert!(matches!(
                check_model(&cfg, &models),
                Err(DriverError::InvalidConfig(_))
            ));
        }
        // With no default model, an effort cannot be checked: fail closed.
        let mut no_default = models.clone();
        no_default[0].is_default = false;
        assert!(check_model(&config(None, None), &no_default).is_ok());
        assert!(matches!(
            check_model(&config(None, Some(Effort::Low)), &no_default),
            Err(DriverError::InvalidConfig(_))
        ));
    }

    /// M4 (design-m4 6.4): the start check accepts `chatgpt` only on the
    /// subscription route and `apiKey` only on the API-key route, and fails
    /// closed for each other answer on each route. No text holds a key or a
    /// value of the environment: the check sees only the account type.
    #[test]
    fn the_route_check_accepts_only_the_expected_route() {
        for expected in [Route::Subscription, Route::ApiKey] {
            for read in [Route::Subscription, Route::ApiKey] {
                let result = route_check(Ok(read), expected);
                if read == expected {
                    assert_eq!(result.unwrap(), expected);
                } else {
                    let error = result.unwrap_err();
                    assert!(
                        matches!(
                            error,
                            DriverError::StartCheck {
                                check: StartCheck::Route,
                                ..
                            }
                        ),
                        "{read:?} on {expected:?}: {error:?}"
                    );
                }
            }
            assert!(matches!(
                route_check(Err(RouteProblem::LoginNeeded), expected),
                Err(DriverError::LoginNeeded(_))
            ));
            for problem in [
                RouteProblem::OtherProvider,
                RouteProblem::UnknownAccountType,
            ] {
                assert!(matches!(
                    route_check(Err(problem), expected),
                    Err(DriverError::StartCheck {
                        check: StartCheck::Route,
                        ..
                    })
                ));
            }
            assert!(matches!(
                route_check(Err(RouteProblem::Shape("x")), expected),
                Err(DriverError::Protocol(_))
            ));
        }
    }

    #[test]
    fn open_error_maps_the_tested_error_texts() {
        let id = SessionId::from("t-1");
        let error = |message: &str| RpcError {
            code: -32600,
            message: message.into(),
            info: None,
        };
        assert!(matches!(
            open_error("thread/resume", error("no rollout found for thread id t-1"), Some(&id)),
            DriverError::UnknownSession(text) if text == "t-1"
        ));
        assert!(matches!(
            open_error(
                "thread/start",
                error("required MCP servers failed to initialize: room: x"),
                None
            ),
            DriverError::StartCheck {
                check: StartCheck::BusConnection,
                ..
            }
        ));
        assert!(matches!(
            open_error("thread/start", error("other"), None),
            DriverError::Protocol(_)
        ));
        // #308: the text of codex-cli 0.177.4, only on a resume and only
        // with the code of an invalid request.
        let busy = "thread t-1 already has an active writer";
        assert!(matches!(
            open_error("thread/resume", error(busy), Some(&id)),
            DriverError::SessionBusy(text) if !text.contains("t-1")
        ));
        assert!(matches!(
            open_error("thread/start", error(busy), None),
            DriverError::Protocol(_)
        ));
        // Another -32600 error of a resume stays a protocol error: only the
        // text of a busy thread gives `SessionBusy`.
        assert!(matches!(
            open_error("thread/resume", error("other"), Some(&id)),
            DriverError::Protocol(_)
        ));
        assert!(matches!(
            open_error(
                "thread/resume",
                error("required MCP servers failed to initialize: room: x"),
                Some(&id)
            ),
            DriverError::StartCheck {
                check: StartCheck::BusConnection,
                ..
            }
        ));
        assert!(matches!(
            open_error(
                "thread/resume",
                RpcError {
                    code: -32603,
                    message: busy.into(),
                    info: None,
                },
                Some(&id)
            ),
            DriverError::Protocol(_)
        ));
        // A start has no session to be unknown.
        assert!(matches!(
            open_error(
                "thread/start",
                error("no rollout found for thread id x"),
                None
            ),
            DriverError::Protocol(_)
        ));
    }

    /// #308: the hand-made fixture of the error of run 1 of the M3 live test
    /// (`codex-0.177.4/app-server-active-writer/`, see its `meta.json`).
    #[test]
    fn the_active_writer_error_of_codex_0_177_gives_session_busy() {
        use crate::drivers::codex::parser::test_support::{
            fixtures_root, stdout_lines, version_dir_in,
        };
        use crate::drivers::codex::protocol::{Incoming, parse_line};

        let dir = version_dir_in(&fixtures_root(), "0.177.4")
            .unwrap()
            .join("app-server-active-writer");
        let lines = stdout_lines(&dir);
        assert_eq!(lines.len(), 1);
        let Ok(Incoming::Response {
            result: Err(error), ..
        }) = parse_line(&lines[0])
        else {
            panic!("the fixture line is not an error response");
        };
        let id = SessionId::from("00000000-0000-7000-8000-000000000001");
        let busy = open_error("thread/resume", error.clone(), Some(&id));
        let DriverError::SessionBusy(text) = &busy else {
            panic!("{busy:?}");
        };
        // The text is for the user: it holds no thread ID.
        assert!(!text.contains(id.as_str()), "{text}");
        assert!(busy.to_string().starts_with("the session is busy: "));
        // `thread/read` gives the same kind, not `UnknownSession`.
        assert!(matches!(
            session_busy(&error),
            Some(DriverError::SessionBusy(_))
        ));
    }
}
