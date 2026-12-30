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
//! check L5.4), so the app does not depend on it: a process that reported a
//! login problem (a login error or a refused key in a turn, or an
//! `account/read` that does not match the route of the app's own check) is
//! not given to a new driver. The next `create` (a Retry) starts a new
//! process, which reads the current login at its start.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use tokio::sync::Mutex;

use super::driver::CodexDriver;
use super::protocol;
pub use super::server::CodexOptions;
use super::server::{AppServer, TaskCounter};
use crate::catalog::ProviderEntry;
use crate::cli_env::AgentEnv;
use crate::cli_env::service::run_check;
use crate::drivers::{
    AgentDriver, Capabilities, CredentialState, DriverContext, DriverFactory, DriverResult,
    ProviderDescriptor,
};
use crate::model::{ProviderId, Route};
use crate::process::{ChildSpec, GracefulSignal, ProcessSpawner};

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
            project_files: protocol::PROJECT_FILES,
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
    /// A process with a login problem is not used again.
    pub async fn server_pid(&self) -> Option<u32> {
        self.server
            .lock()
            .await
            .0
            .upgrade()
            .filter(|server| server.is_usable() && !server.login_stale())
            .map(|server| server.pid())
    }

    /// The running process of the route of `ctx`, or a new one. The lock is
    /// held only while the process starts: the handshake runs after it, with
    /// its own limit.
    async fn server(&self, ctx: &DriverContext) -> DriverResult<Arc<AppServer>> {
        let server = {
            let mut slot = self.server.lock().await;
            let running = slot.0.upgrade().filter(|server| server.is_usable());
            if let Some(server) = &running {
                if slot.1 != ctx.route {
                    tracing::info!(
                        pid = server.pid(),
                        from = slot.1.as_str(),
                        to = ctx.route.as_str(),
                        "the route of Codex changed; a new shared process starts for the new route"
                    );
                } else if server.login_stale() {
                    tracing::info!(
                        pid = server.pid(),
                        "the shared Codex process reported a login problem; a new process \
                         reads the current login"
                    );
                }
            }
            match running.filter(|server| slot.1 == ctx.route && !server.login_stale()) {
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
                        // #431, R3 (`docs/design-agent-identity.md`, section
                        // 8.2): loopback goes around a proxy.
                        extra_env: crate::drivers::loopback_no_proxy(&ctx.env),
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
    async fn credential_state(
        &self,
        executable: &Path,
        env: &AgentEnv,
        spawner: &dyn ProcessSpawner,
    ) -> CredentialState {
        // Issue #361: a recorded child of `process/`, in `/`, with the stop
        // procedure after the limit.
        let run = run_check(
            spawner,
            &self.descriptor.id,
            executable,
            &["login", "status"],
            env,
            self.options.credential_timeout,
        )
        .await;
        let output = match run {
            Ok(output) => output,
            Err(error) => {
                tracing::warn!(%error, "the Codex login status failed");
                return CredentialState::Unknown;
            }
        };
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        let state = login_state(output.exit.code, &text);
        tracing::debug!(state = state.as_str(), "the Codex credential state");
        state
    }

    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        let server = self.server(&ctx).await?;
        let handle = server.add_member(ctx.events.clone(), ctx.route)?;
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

/// The state of an output of `codex login status`. The CLI prints its lines
/// on stderr. Each output that `docs/drivers.md` ("Codex: login state with
/// no turn") does not list is `Unknown`.
///
/// A stored API key: 0.158.0 prints "Logged in using an API key - <masked
/// key>"; 0.177.4 prints "API key configured - <masked key>" and a second
/// line (`codex-rs/cli/src/login.rs`, `run_login_status`, at the tag
/// `rust-v0.177.4`; the L5 run of 15 December 2026 found it). A login that
/// is neither ChatGPT nor a stored key (an access token, a personal access
/// token, Amazon Bedrock, workload identity) is `OtherCredential`: the app
/// refuses it (`docs/design-m4.md`, section 6.3, step 2).
fn login_state(code: Option<i32>, text: &str) -> CredentialState {
    const OTHER: &[&str] = &[
        "Logged in using access token",
        "Logged in using personal access token",
        "Logged in using Amazon Bedrock",
        "Logged in using workload identity",
    ];
    let starts = |prefix: &str| text.lines().any(|line| line.starts_with(prefix));
    match code {
        Some(0) if OTHER.iter().any(|prefix| starts(prefix)) => CredentialState::OtherCredential,
        Some(0) if starts("Logged in using ChatGPT") => CredentialState::Subscription,
        Some(0) if starts("Logged in using an API key") || starts("API key configured") => {
            CredentialState::ApiKey
        }
        Some(1) if starts("Not logged in") => CredentialState::LoginNeeded,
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

    /// The outputs of `codex login status` of 0.177.4
    /// (`tests/fixtures/codex-0.177.4/login-status/cases.json`, written from
    /// the vendor source; the masked key is obviously fake). A missing
    /// fixture fails the test.
    #[test]
    fn login_state_reads_each_output_of_0_177_4() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/codex-0.177.4/login-status/cases.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let cases: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
        assert!(cases.len() >= 4);
        for case in cases {
            let code = case["exit"].as_i64().map(|code| code as i32);
            let stderr = case["stderr"].as_str().unwrap();
            let state = login_state(code, stderr);
            assert_eq!(
                state.as_str(),
                case["state"].as_str().unwrap(),
                "{}",
                case["case"]
            );
        }
        // The L5 case: a stored key on 0.177.4 is the key, not unknown.
        assert_eq!(
            login_state(
                Some(0),
                "API key configured - sk-INVAL***st-00\nAuthentication is checked when you send a request.\n"
            ),
            CredentialState::ApiKey
        );
        // The text alone is not enough: the exit code must match.
        assert_eq!(
            login_state(Some(1), "API key configured - sk-INVAL***st-00\n"),
            CredentialState::Unknown
        );
        // Review of PR #349 (P2-2): a known text counts only at the start of
        // a line. In the middle of a line, or after other text, it is
        // `Unknown`, with the exit code of that text.
        for (code, text) in [
            (0, "Logged in using ChatGPT"),
            (0, "Logged in using an API key - sk-FAKE***00"),
            (0, "API key configured - sk-FAKE***00"),
            (0, "Logged in using access token"),
            (0, "Logged in using Amazon Bedrock API key"),
            (1, "Not logged in"),
        ] {
            for line in [
                format!("warning: {text}\n"),
                format!("note: the old state was {text}\n"),
                format!(" {text}\n"),
            ] {
                assert_eq!(
                    login_state(Some(code), &line),
                    CredentialState::Unknown,
                    "{line:?}"
                );
            }
            // At the start of a line after another line, it counts.
            assert_ne!(
                login_state(Some(code), &format!("warning: x\n{text}\n")),
                CredentialState::Unknown,
                "{text}"
            );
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
