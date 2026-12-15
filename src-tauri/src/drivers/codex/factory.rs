//! The factory of the Codex driver: `new_factory`, the `ProviderDescriptor`,
//! the credential check and the shared `codex app-server` process (PRD 2,
//! D11; `docs/design.md`, section 2.2). M4: the data facts come from the
//! catalog entry that `new_factory` takes (`docs/design-m4.md`, section
//! 5.4).
//!
//! The factory owns the process. It starts it at the first `create`, and
//! again at the next `create` after the process ended. Each driver holds a
//! handle of the process, and the process stops when the last driver is gone
//! (`shutdown`, or a drop). When the core stops, `ProcessManager::stop_all`
//! also stops it.
//!
//! M4 (`docs/design-m4.md`, section 6.3, "The login comes back"): one process
//! serves one route. A `create` with another route than the running process
//! starts a new process for the new route, so that a changed login (a stored
//! key, or a new subscription login) is read by a new process. The old
//! process serves its drivers until the last one is gone. Whether a running
//! `codex app-server` reads a changed login by itself is not tested (live
//! check L5).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use tokio::sync::Mutex;

use super::driver::CodexDriver;
pub use super::server::CodexOptions;
use super::server::{AppServer, TaskCounter};
use crate::catalog::ProviderEntry;
use crate::cli_env::AgentEnv;
use crate::drivers::{
    AgentDriver, Capabilities, CredentialState, DriverContext, DriverFactory, DriverResult,
    ProviderDescriptor,
};
use crate::model::{ProviderId, Route};
use crate::process::{ChildSpec, GracefulSignal};

/// The ID of the provider.
pub const PROVIDER_ID: &str = "codex";

/// The command that a user runs to log in (`docs/drivers.md`, "Codex: how a
/// user logs in"). Only the texts of the driver use it. The UI gets the
/// login command of the catalog entry.
pub(crate) const LOGIN_COMMAND: &str = "codex login";

/// `docs/drivers.md`, "Variables to remove", the rows for Codex.
const ROUTE_VARIABLES: &[&str] = &["CODEX_API_KEY", "OPENAI_API_KEY", "OPENAI_BASE_URL"];

/// The arguments of the shared process (#205).
const UNLOAD_ARGS: &[&str] = &["app-server", "-c", "thread_unload_delay_secs=0"];

/// Makes the factory of the Codex driver with its catalog entry.
/// `state.rs` calls it.
pub fn new_factory(entry: ProviderEntry) -> Arc<dyn DriverFactory> {
    new_factory_with(entry, CodexOptions::default())
}

/// The factory with other limits. Tests use it. The Codex driver uses no
/// fact of the entry yet: the Codex entry has no fallback model list (PRD
/// 6.3).
pub fn new_factory_with(entry: ProviderEntry, options: CodexOptions) -> Arc<CodexFactory> {
    let _ = entry;
    Arc::new(CodexFactory {
        descriptor: ProviderDescriptor {
            id: ProviderId::from(PROVIDER_ID),
            version_args: &["--version"],
            // No flag check: the check for Codex is the `initialize` reply
            // (PRD 13). The driver passes no flag but `app-server` and one
            // `-c` setting (#205).
            help_args: &[],
            required_flags: &[],
            undeclared_flags: &[],
            route_variables: ROUTE_VARIABLES,
            // `codex app-server` ignores the key variables (#32): a Codex
            // key route exists only for a stored key (`docs/design-m4.md`,
            // section 6.3).
            key_variables: &[],
        },
        options,
        server: Mutex::new((Weak::new(), Route::Subscription)),
        tasks: TaskCounter::default(),
    })
}

/// The factory of the Codex driver. It owns the shared `codex app-server`
/// process.
pub struct CodexFactory {
    descriptor: ProviderDescriptor,
    options: CodexOptions,
    /// The process of the drivers and its route. A weak handle: the drivers
    /// keep it alive.
    server: Mutex<(Weak<AppServer>, Route)>,
    tasks: TaskCounter,
}

impl CodexFactory {
    /// The tasks of the factory, its processes and its drivers that did not
    /// end. Tests read it to prove that no task leaks.
    pub fn live_tasks(&self) -> usize {
        self.tasks.live()
    }

    /// The largest size of one member event queue so far: bytes and events.
    /// Tests compare it with the budget of `CodexOptions`.
    pub fn queue_high_water(&self) -> (usize, usize) {
        self.tasks.queue_high_water()
    }

    /// The pid of the process that the next `create` uses, if one runs.
    pub async fn server_pid(&self) -> Option<u32> {
        self.server
            .lock()
            .await
            .0
            .upgrade()
            .filter(|server| server.is_usable())
            .map(|server| server.pid())
    }

    /// The running process of the route of `ctx`, or a new one. The lock is
    /// held only while the process starts: the handshake runs after it, with
    /// its own limit.
    async fn server(&self, ctx: &DriverContext) -> DriverResult<Arc<AppServer>> {
        let server = {
            let mut slot = self.server.lock().await;
            let running = slot.0.upgrade().filter(|server| server.is_usable());
            if let Some(server) = &running
                && slot.1 != ctx.route
            {
                tracing::info!(
                    pid = server.pid(),
                    from = slot.1.as_str(),
                    to = ctx.route.as_str(),
                    "the route of Codex changed; a new shared process starts for the new route"
                );
            }
            match running.filter(|_| slot.1 == ctx.route) {
                Some(server) => server,
                None => {
                    let spec = ChildSpec {
                        owner: format!("provider:{}", self.descriptor.id),
                        program: ctx.executable.clone(),
                        // The bus URL never goes in the arguments: it goes on
                        // stdin, in the `config` of each thread (PRD 12).
                        // Codex unloads a thread with no subscription as soon
                        // as it is idle, so that a resume loads the new
                        // `config` (#205). The default is 60 s.
                        args: UNLOAD_ARGS.iter().map(|arg| (*arg).into()).collect(),
                        env: Arc::clone(&ctx.env),
                        extra_env: Vec::new(),
                        cwd: process_dir(&ctx.scratch_dir),
                        // SIGINT is not graceful for `codex app-server` (#18).
                        graceful: GracefulSignal::Term,
                    };
                    let server = AppServer::start(
                        ctx.spawner.as_ref(),
                        spec,
                        self.options.clone(),
                        self.tasks.clone(),
                    )
                    .await?;
                    *slot = (Arc::downgrade(&server), ctx.route);
                    server
                }
            }
        };
        server.wait_ready().await?;
        Ok(server)
    }
}

#[async_trait]
impl DriverFactory for CodexFactory {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn capabilities(&self) -> Capabilities {
        super::driver::codex_capabilities()
    }

    /// `codex login status`, with a limit (`docs/drivers.md`, "Codex: login
    /// state with no turn"). The output can hold a part of an API key: it is
    /// never logged.
    async fn credential_state(&self, executable: &Path, env: &AgentEnv) -> CredentialState {
        let mut command = tokio::process::Command::new(executable);
        command
            .args(["login", "status"])
            .env_clear()
            .envs(env.iter())
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output =
            match tokio::time::timeout(self.options.credential_timeout, command.output()).await {
                Ok(Ok(output)) => output,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "cannot run the Codex login status");
                    return CredentialState::Unknown;
                }
                Err(_) => {
                    tracing::warn!("the Codex login status did not end in time");
                    return CredentialState::Unknown;
                }
            };
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        let state = login_state(output.status.code(), &text);
        tracing::debug!(state = state.as_str(), "the Codex credential state");
        state
    }

    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        let server = self.server(&ctx).await?;
        let handle = server.add_member(ctx.events.clone())?;
        tracing::debug!(member = %ctx.member, pid = server.pid(), "a Codex driver joins the process");
        Ok(Box::new(CodexDriver::new(
            ctx.member,
            server,
            handle,
            self.options.clone(),
            ctx.route,
        )))
    }
}

/// The working directory of the shared process. It is not the directory of
/// one member: a member and its scratch directory can go while the process
/// serves the others. The scratch directories of the members are in one
/// directory of the app (`SupervisorDeps.scratch_root`, design 4.2), which
/// lives as long as the core. Each thread gets its own `cwd` in
/// `thread/start` and `thread/resume`.
fn process_dir(scratch_dir: &Path) -> PathBuf {
    match scratch_dir.parent() {
        Some(parent) if parent.is_absolute() && parent.is_dir() => parent.to_path_buf(),
        _ => scratch_dir.to_path_buf(),
    }
}

/// The state of an output of `codex login status`. The CLI prints one line
/// on stderr. Each output that `docs/drivers.md` does not list is `Unknown`.
fn login_state(code: Option<i32>, text: &str) -> CredentialState {
    match code {
        Some(0) if text.contains("Logged in using ChatGPT") => CredentialState::Subscription,
        Some(0) if text.contains("Logged in using an API key") => CredentialState::ApiKey,
        Some(1) if text.contains("Not logged in") => CredentialState::LoginNeeded,
        _ => CredentialState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_state_reads_each_tested_output() {
        let cases = [
            (
                Some(0),
                "Logged in using ChatGPT\n",
                CredentialState::Subscription,
            ),
            (
                Some(0),
                "Logged in using an API key - sk-INVAL***ke-32\n",
                CredentialState::ApiKey,
            ),
            (Some(1), "Not logged in\n", CredentialState::LoginNeeded),
            (
                Some(1),
                "Logged in using ChatGPT\n",
                CredentialState::Unknown,
            ),
            (Some(0), "Not logged in\n", CredentialState::Unknown),
            (None, "Logged in using ChatGPT\n", CredentialState::Unknown),
            (Some(2), "", CredentialState::Unknown),
        ];
        for (code, text, state) in cases {
            assert_eq!(login_state(code, text), state, "{code:?} {text}");
        }
    }

    #[test]
    fn the_descriptor_has_the_route_variables_and_no_flag_check() {
        let catalog = crate::catalog::builtin().unwrap();
        let entry = catalog.entry(&ProviderId::from(PROVIDER_ID)).unwrap();
        let factory = new_factory(entry.clone());
        let descriptor = factory.descriptor();
        assert_eq!(descriptor.id.as_str(), "codex");
        assert_eq!(entry.executable_name, "codex");
        assert!(descriptor.required_flags.is_empty());
        assert_eq!(
            descriptor.route_variables,
            ["CODEX_API_KEY", "OPENAI_API_KEY", "OPENAI_BASE_URL"]
        );
        assert!(descriptor.key_variables.is_empty());
        assert_eq!(entry.login_command, "codex login");
        // The texts of the driver name the login command of the catalog.
        assert_eq!(entry.login_command, LOGIN_COMMAND);
    }
}
