//! The probe of the login shell (`docs/design.md`, section 6, "Probe"; PRD 5,
//! "Agent process environment", (a)).
//!
//! An app that Finder or launchd starts does not have the environment of the
//! shell of the user. The probe runs the shell one time as a login shell and an
//! interactive shell, and reads its environment:
//!
//! ```text
//! <shell> -l -i -c "/bin/sh -c 'printf %s <m>; /usr/bin/env -0 && printf %s <m>'"
//! ```
//!
//! The login shell reads the rc files of the user and then runs one command.
//! Thus a hook of the shell that prints before each command (a `DEBUG` trap)
//! prints only before the opening marker. `/bin/sh` and `/usr/bin/env` have
//! absolute paths, so that an alias or a `PATH` entry cannot replace them. The
//! closing marker comes only when `env` succeeded: an environment that is too
//! large for `exec` (`E2BIG`) gives no closing marker.
//!
//! The rules come from spike #33 (`docs/drivers.md`, "The login-shell probe"):
//!
//! - The marker is new for each run.
//! - Read only the bytes between the two markers. An rc file can print other
//!   text, for example a banner or a clear-screen sequence.
//! - The closing marker counts only directly after a NUL, because a value can
//!   hold the marker text. An empty environment is a failure.
//! - Stop at the closing marker, not at end of file. A daemon that an rc file
//!   starts can keep the pipe open.
//! - The limit holds also for a shell that prints with no end.
//! - Start the shell in a new session, so that an interactive shell cannot
//!   stop the app with SIGTTIN.
//! - On a failure, stop the shell, its process group and its descendants with
//!   the stop procedure of `process/`. On success, do not: a daemon of the user
//!   can be in the group.
//! - Never log a value. Log the shell, the count and the time.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::Instant;

use super::{ProbeError, ProbeOptions, ProbeReport};
use crate::process::platform::{self, IdentityCheck, ProcessIdentity};
use crate::process::stop::{Graceful, StopTarget, stop_tree};

/// The most bytes of the environment between the markers. A larger output
/// makes the probe fail, not use all the memory. Text before the opening
/// marker is not kept.
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

/// The size of one read from the pipe.
const CHUNK: usize = 64 * 1024;

/// After the closing marker, the time that the shell has to exit. Then the
/// probe kills the shell, but not its group.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// After a kill, the time that the probe waits for the shell to exit.
pub(super) const KILL_WAIT: Duration = Duration::from_secs(1);

/// When the leader exited and another process keeps the output open, the
/// time to wait for the rest of the output.
pub(super) const PIPE_GRACE: Duration = Duration::from_millis(500);

/// The interval of the check that the leader still runs.
pub(super) const LEADER_POLL: Duration = Duration::from_millis(100);

/// Runs the login shell of the app and returns its environment.
///
/// # Errors
///
/// Returns a [`ProbeError`]. The caller then uses the environment of the app.
pub async fn probe_login_shell(
    limit: Duration,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    probe_login_shell_with(&ProbeOptions::from_app_env(limit)).await
}

/// Runs the login shell with these options and returns its environment.
///
/// The shell is `options.shell_var`. When it is `None` or empty, the shell is
/// the shell of the account (`platform::account_shell`), not `/bin/sh`. The
/// shell gets the environment of the app and `options.shell_env`.
///
/// # Errors
///
/// - [`ProbeError::NoShell`]: no shell is given and the account has none.
/// - [`ProbeError::Spawn`]: the shell does not start.
/// - [`ProbeError::Timeout`]: no closing marker came before `options.limit`,
///   also when the shell prints with no end.
/// - [`ProbeError::NoMarkers`]: the output ended with no closing marker, the
///   environment between the markers is empty or larger than 8 MiB, or `env`
///   failed.
pub async fn probe_login_shell_with(
    options: &ProbeOptions,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    let started = Instant::now();
    let mut diag = Diagnostic::default();
    let result = run_probe(options, started, &mut diag).await;
    match &result {
        Ok((_, report)) => tracing::debug!(
            shell = %report.shell.display(),
            variables = report.count,
            elapsed_ms = report.elapsed.as_millis(),
            "the login-shell probe has the environment"
        ),
        // The exit of the shell tells if another process ended it. The line
        // holds no value of the environment.
        Err(error) => tracing::warn!(
            elapsed_ms = started.elapsed().as_millis(),
            %error,
            pid = diag.pid,
            gone_for_ms = diag.gone_for_ms,
            gone_sample_at_stop = diag.gone_sample_at_stop,
            exit_status = %diag.exit_status,
            bytes_read = diag.bytes_read,
            "the login-shell probe failed"
        ),
    }
    result
}

/// The variable that turns the login-shell probe off, except for a probe
/// with a `HOME` and a `ZDOTDIR` of its own. The test scripts and CI set it,
/// so that an integration test cannot run the rc files of the user.
pub const NO_LOGIN_SHELL_VAR: &str = "AICHATROOMS_NO_LOGIN_SHELL";

/// Tells if this build of the library is a test build: a unit test
/// (`cfg(test)`), or any build with the feature `no-login-shell`, which the
/// self dev-dependency of `Cargo.toml` turns on for integration tests and
/// doctests (issue #139). The app (`cargo run`, `tauri dev`, the bundle) does
/// not have the feature. In such a build the probe refuses each probe that
/// lacks a `HOME` or a `ZDOTDIR` of its own, also with no
/// [`NO_LOGIN_SHELL_VAR`].
///
/// ```
/// // A doctest is a test build.
/// assert!(ai_chatrooms::cli_env::probe::refused_by_this_build());
/// ```
pub fn refused_by_this_build() -> bool {
    cfg!(test) || cfg!(feature = "no-login-shell")
}

/// Tells if the probe must refuse to start: in a test build of the library,
/// or with [`NO_LOGIN_SHELL_VAR`] set to `1`, a probe that does not give the
/// shell both a `HOME` and a `ZDOTDIR` of its own (a missing or empty one is
/// enough to refuse) would run the rc files of the user (zsh reads an
/// inherited `ZDOTDIR` also with another `HOME`).
///
/// "Of its own" means given in `shell_env`, not empty, and not the value that
/// the test process inherited (`inherited`, from the environment of the
/// process: a test that passes on the real `HOME` or `ZDOTDIR` is refused).
fn refuses(
    test_build: bool,
    variable: Option<&std::ffi::OsStr>,
    options: &ProbeOptions,
    inherited: &dyn Fn(&str) -> Option<OsString>,
) -> bool {
    let off = test_build || variable.is_some_and(|value| value == "1");
    let own = |wanted: &str| {
        options.shell_env.iter().any(|(name, value)| {
            name == wanted
                && !value.is_empty()
                && inherited(wanted).as_deref() != Some(value.as_os_str())
                && inherited("HOME").as_deref() != Some(value.as_os_str())
        })
    };
    off && !(own("HOME") && own("ZDOTDIR"))
}

/// The variables that an interactive `sh` or `bash` reads as an rc file. A
/// test build removes them from the probe shell unless the options give them.
const RC_FILE_VARIABLES: &[&str] = &["ENV", "BASH_ENV"];

/// Facts about one run for the log line of a failure. They hold no value of
/// the environment.
#[derive(Debug, Default)]
struct Diagnostic {
    pid: u32,
    /// How long the debounced checks of the read loop found the shell gone
    /// (or a zombie) before the stop, in ms. -1: the last check found it.
    gone_for_ms: i64,
    /// One check directly before the stop. A shell inside `execve` also
    /// gives `true`.
    gone_sample_at_stop: bool,
    /// The exit status that the `wait` after the stop gave, for example
    /// `signal 9`.
    exit_status: String,
    bytes_read: usize,
}

/// The body of [`probe_login_shell_with`].
async fn run_probe(
    options: &ProbeOptions,
    started: Instant,
    diag: &mut Diagnostic,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    if refuses(
        refused_by_this_build(),
        std::env::var_os(NO_LOGIN_SHELL_VAR).as_deref(),
        options,
        &|name| std::env::var_os(name),
    ) {
        return Err(ProbeError::Disabled);
    }
    let shell = match options.shell_var.as_ref().filter(|shell| !shell.is_empty()) {
        Some(shell) => PathBuf::from(shell),
        None => platform::account_shell().ok_or(ProbeError::NoShell)?,
    };
    // The shell starts through the watched launcher (`/bin/sh`), which cannot
    // report a failed `exec` of the shell as a spawn error. Check it here.
    if !shell.is_absolute() || !platform::is_executable_file(&shell) {
        return Err(ProbeError::Spawn(format!(
            "{}: not an executable file",
            shell.display()
        )));
    }
    let deadline = started + options.limit;
    let marker = new_marker();

    let mut launcher = Launcher::new(&shell, Isolation::Session);
    launcher
        .args(["-l", "-i", "-c"])
        .arg(probe_command(&marker))
        .stdout(Stdio::piped())
        // stderr can hold values, for example with `set -x`. Discard it.
        .stderr(Stdio::null());
    if refused_by_this_build() {
        for name in RC_FILE_VARIABLES {
            launcher.env_remove(name);
        }
    }
    for (name, value) in &options.shell_env {
        launcher.env(name, value);
    }
    let mut watched = launcher.spawn().await.map_err(ProbeError::Spawn)?;
    diag.pid = watched.leader.pid;
    let Some(mut stdout) = watched.child.stdout.take() else {
        watched.stop().await;
        return Err(ProbeError::Spawn("the shell has no stdout pipe".to_owned()));
    };

    let mut scanner = Scanner::new(marker.as_bytes(), MAX_OUTPUT);
    let mut gone = GoneSince::default();
    let outcome = read_environment(&mut stdout, &mut scanner, deadline, &watched, &mut gone).await;
    diag.bytes_read = scanner.bytes_read;
    match outcome {
        Ok(vars) => {
            watched.release().await;
            reap_in_background(watched.child, stdout);
            let report = ProbeReport {
                shell,
                count: vars.len(),
                elapsed: started.elapsed(),
            };
            Ok((vars, report))
        }
        Err(error) => {
            // Read the state with no `wait`: a `wait` reaps the shell, and
            // then the stop cannot find its group.
            diag.gone_for_ms = gone.gone_for(Instant::now()).map_or(-1, |gone| {
                i64::try_from(gone.as_millis()).unwrap_or(i64::MAX)
            });
            diag.gone_sample_at_stop = watched.exited();
            diag.exit_status = watched
                .stop()
                .await
                .map_or_else(|| "unknown".to_owned(), describe);
            Err(error)
        }
    }
}

/// How the child of the watched launcher is cut off from the core. The
/// launcher cannot be built without one: the watcher kills its own process
/// group, which must never be the group of the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Isolation {
    /// A new session (`setsid`): no signal of the terminal of the core reaches
    /// the child, and an interactive shell cannot stop the core.
    Session,
    /// A new process group.
    Group,
}

/// The script of the watched launcher. Its stdin is a pipe from the core.
///
/// 1. `unset -f` removes the functions that the environment can export into
///    `/bin/sh` (bash imports `BASH_FUNC_<name>%%`), so that `read` and
///    `kill` are the builtins. `unset` is a special builtin: no function
///    replaces it.
/// 2. It waits for the line `go <its pid>`. The core sends it after it read
///    the identity of the parked launcher and checked that the launcher leads
///    a group that is not the group of the core. Any other line or the end of
///    the pipe ends the launcher with no watcher and no program.
/// 3. A watcher in the background keeps the pipe. It exits when the core
///    writes a line. When the core dies, the pipe gives end of file, and the
///    watcher kills its own process group, which is the group of the program
///    (`docs/drivers.md`, "Process cleanup details (#18)": the pipe needs no
///    pid). The watcher writes nothing to the output of the program.
/// 4. It runs the program with stdin from `/dev/null`, with the same pid.
///
/// The script uses no `[` (a command that a function could replace): `case`
/// is syntax.
const WATCHED_LAUNCHER: &str = "unset -f read kill; exec 3<&0; IFS= read -r go <&3 || exit 125; case \"$go\" in \"go $$\") ;; *) exit 125 ;; esac; (if read -r line <&3; then exit 0; fi; kill -KILL 0) >/dev/null 2>&1 & exec \"$@\" 3<&- </dev/null";

/// The exit code of a launcher that got no valid `go` line.
#[cfg(test)]
const NO_GO_EXIT: i32 = 125;

/// The time that the core waits for the identity of the parked launcher.
const IDENTITY_WAIT: Duration = Duration::from_secs(2);

/// A command that runs a program through the watched launcher. Only the
/// methods below change it, so that no caller can remove the isolation or
/// the pipe.
pub(super) struct Launcher {
    command: Command,
}

impl Launcher {
    /// The launcher of `program`, in a new session or a new process group,
    /// with a piped stdin and `kill_on_drop`.
    pub(super) fn new(program: &Path, isolation: Isolation) -> Self {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(WATCHED_LAUNCHER)
            .arg("sh")
            .arg(program)
            .stdin(Stdio::piped())
            .kill_on_drop(true);
        match isolation {
            Isolation::Session => platform::new_session(&mut command),
            Isolation::Group => platform::new_process_group(&mut command),
        }
        Self { command }
    }

    pub(super) fn arg(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.command.arg(arg);
        self
    }

    pub(super) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.command.args(args);
        self
    }

    pub(super) fn env(
        &mut self,
        name: impl AsRef<std::ffi::OsStr>,
        value: impl AsRef<std::ffi::OsStr>,
    ) -> &mut Self {
        self.command.env(name, value);
        self
    }

    pub(super) fn env_remove(&mut self, name: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.command.env_remove(name);
        self
    }

    /// Only these variables, no variable of the core.
    pub(super) fn env_exactly<'a>(
        &mut self,
        vars: impl IntoIterator<Item = (&'a std::ffi::OsStr, &'a std::ffi::OsStr)>,
    ) -> &mut Self {
        self.command.env_clear().envs(vars);
        self
    }

    pub(super) fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.command.current_dir(dir);
        self
    }

    pub(super) fn stdout(&mut self, stdout: Stdio) -> &mut Self {
        self.command.stdout(stdout);
        self
    }

    pub(super) fn stderr(&mut self, stderr: Stdio) -> &mut Self {
        self.command.stderr(stderr);
        self
    }

    /// Starts the launcher, reads its identity while it waits for `go`, and
    /// sends `go` only when it leads a group that is not the group of the
    /// core. Each failure ends the launcher before the program starts.
    ///
    /// # Errors
    ///
    /// A text for the log: the start failed, or the identity was not found
    /// or not valid (with the exit status of the launcher).
    pub(super) async fn spawn(mut self) -> Result<Watched, String> {
        let mut child = self
            .command
            .spawn()
            .map_err(|error| format!("cannot start /bin/sh: {error}"))?;
        let pid = child.id().unwrap_or_default();
        let identity = match child.stdin.take() {
            Some(watch) => parked_identity(pid).await.map(|facts| (facts, watch)),
            None => None,
        };
        let own_group = platform::facts(std::process::id()).map(|facts| facts.pgid);
        match identity {
            Some((facts, mut watch)) if may_watch(&facts, own_group) => {
                if let Err(error) = watch.write_all(format!("go {pid}\n").as_bytes()).await {
                    tracing::debug!(%error, "cannot send go to the launcher");
                }
                Ok(Watched {
                    child,
                    leader: facts.identity(),
                    watch: Some(watch),
                })
            }
            other => {
                // With no `go` line the launcher exits and starts nothing.
                drop(other);
                let _ = child.start_kill();
                let status = tokio::time::timeout(KILL_WAIT, child.wait())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map_or_else(|| "unknown".to_owned(), describe);
                Err(format!(
                    "the launcher {pid} has no valid identity (exit: {status})"
                ))
            }
        }
    }
}

/// The facts of the launcher while it waits for `go`. A process that is in
/// its `exec` of `/bin/sh` has no facts for a short time, so the core tries
/// again for [`IDENTITY_WAIT`]. The child is not reaped, so its pid cannot go
/// to another process.
async fn parked_identity(pid: u32) -> Option<platform::ProcessFacts> {
    let deadline = Instant::now() + IDENTITY_WAIT;
    loop {
        if let Some(facts) = platform::facts(pid) {
            return Some(facts);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Tells if the watcher of this launcher may run: the launcher leads its own
/// process group, and that group is not the group of the core.
fn may_watch(launcher: &platform::ProcessFacts, own_group: Option<u32>) -> bool {
    launcher.pgid == launcher.pid && own_group.is_some_and(|own| own != launcher.pgid)
}

/// A started program of the watched launcher.
pub(super) struct Watched {
    pub(super) child: Child,
    /// The identity of the launcher, which is the program after its `exec`.
    pub(super) leader: ProcessIdentity,
    watch: Option<ChildStdin>,
}

impl Watched {
    /// Tells if the program is gone or a zombie. A process in the middle of
    /// an `exec` also has no facts: a caller treats a short "gone" as no
    /// exit.
    pub(super) fn exited(&self) -> bool {
        platform::check(&self.leader) != IdentityCheck::Same
    }

    /// Tells the watcher to exit with no kill: the program and the processes
    /// of its group may outlive the core. An error (the watcher is gone) is
    /// not a problem.
    pub(super) async fn release(&mut self) {
        if let Some(mut watch) = self.watch.take() {
            let _ = watch.write_all(b"done\n").await;
            let _ = watch.flush().await;
        }
    }

    /// Stops the program, its group and its descendants with the one stop
    /// procedure of `process/`, so that a command that hangs also stops when
    /// it runs in another group. Then it closes the watch pipe and reaps the
    /// program, and returns its exit status.
    ///
    /// Call it before any `wait`. A program that exited is a zombie until
    /// `wait`: `stop_tree` then finds no tree and refuses the group. The close
    /// of the watch pipe makes the watcher kill the rest of the group from
    /// inside it (`kill -KILL 0`): the watcher is a member, so the group ID
    /// cannot belong to another group.
    pub(super) async fn stop(&mut self) -> Option<ExitStatus> {
        let leader = self.leader;
        let target = StopTarget {
            leader,
            pgid: leader.pid,
            recorded_descendants: Vec::new(),
        };
        let stop = tokio::task::spawn_blocking(move || stop_tree(&target, Graceful::No));
        if let Err(error) = stop.await {
            tracing::warn!(%error, "the stop task of a child failed");
        }
        drop(self.watch.take());
        // The child is not reaped yet, so its pid is still its own. A child
        // that already exited is a zombie, and the kill has no effect.
        let _ = self.child.start_kill();
        tokio::time::timeout(KILL_WAIT, self.child.wait())
            .await
            .ok()
            .and_then(Result::ok)
    }
}

/// The debounce of "the leader is gone". A process inside `execve` has no
/// facts for a moment, so one check that finds no process is not an exit.
/// Only a leader that each check finds gone for [`PIPE_GRACE`] counts.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct GoneSince(Option<Instant>);

impl GoneSince {
    /// Records one check. True when each check since `PIPE_GRACE` ago found
    /// the leader gone.
    pub(super) fn exited(&mut self, gone: bool, now: Instant) -> bool {
        if !gone {
            self.0 = None;
            return false;
        }
        let since = *self.0.get_or_insert(now);
        now.duration_since(since) >= PIPE_GRACE
    }

    /// How long each check found the leader gone, up to `now`. `None` when
    /// the last check found it.
    fn gone_for(&self, now: Instant) -> Option<Duration> {
        self.0.map(|since| now.duration_since(since))
    }
}

/// Reads the stdout of the shell until the variables between the markers are
/// complete, the output ends, or the deadline passes. When the shell stays
/// gone for [`PIPE_GRACE`] while another process keeps the pipe open, the
/// probe fails then, not at the full limit.
async fn read_environment(
    stdout: &mut ChildStdout,
    scanner: &mut Scanner<'_>,
    deadline: Instant,
    watched: &Watched,
    gone: &mut GoneSince,
) -> Result<BTreeMap<OsString, OsString>, ProbeError> {
    let mut chunk = vec![0_u8; CHUNK];
    let mut checked = Instant::now();
    loop {
        let now = Instant::now();
        // A pipe that is always ready never lets a timer fire.
        if now >= deadline {
            return Err(ProbeError::Timeout);
        }
        // Check the shell each `LEADER_POLL`, also when the output arrives
        // more often: a job of an rc file can write while the shell is gone.
        if now.duration_since(checked) >= LEADER_POLL {
            checked = now;
            if gone.exited(watched.exited(), now) {
                return Err(ProbeError::NoMarkers);
            }
        }
        let wake = deadline.min(checked + LEADER_POLL);
        let count = match tokio::time::timeout_at(wake, stdout.read(&mut chunk)).await {
            Err(_) => continue,
            Ok(Ok(0) | Err(_)) => return Err(ProbeError::NoMarkers),
            Ok(Ok(count)) => count,
        };
        match scanner.push(chunk.get(..count).unwrap_or_default()) {
            Scan::More => {}
            Scan::TooLarge => return Err(ProbeError::NoMarkers),
            Scan::Done(vars) if vars.is_empty() => return Err(ProbeError::NoMarkers),
            Scan::Done(vars) => return Ok(vars),
        }
    }
}

/// The shell exits after the last `printf`. Give it [`EXIT_GRACE`] (for
/// example a slow logout file), then kill the shell only. A daemon that an rc
/// file started stays alive: the user wants it. The task also reads and drops
/// the rest of the output, so that a daemon that writes to the inherited
/// stdout later gets no `SIGPIPE`.
fn reap_in_background(mut child: Child, mut stdout: ChildStdout) {
    tokio::spawn(async move {
        let mut sink = vec![0_u8; CHUNK];
        while matches!(stdout.read(&mut sink).await, Ok(count) if count > 0) {}
    });
    tokio::spawn(async move {
        // `wait` reaps the shell. A kill of a reaped child sends nothing:
        // tokio keeps its exit status.
        if tokio::time::timeout(EXIT_GRACE, child.wait())
            .await
            .is_err()
        {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_WAIT, child.wait()).await;
        }
    });
}

/// The exit status as text for the log: `code N` or `signal N`.
fn describe(status: ExitStatus) -> String {
    match (status.code(), platform::exit_signal(&status)) {
        (Some(code), _) => format!("code {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "unknown".to_owned(),
    }
}

/// A new marker for each run, from the random source of the OS.
fn new_marker() -> String {
    let mut bytes = [0_u8; 16];
    let random = match getrandom::fill(&mut bytes) {
        Ok(()) => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        // No random source: the pid and the time are unique enough for one
        // probe. The marker is not a secret.
        Err(_) => {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default();
            format!("{:x}{nanos:x}", std::process::id())
        }
    };
    format!("__AICHATROOMS_ENV_{random}__")
}

/// The one command that the login shell runs. The marker holds only letters,
/// digits and `_`, so it needs no quotes.
fn probe_command(marker: &str) -> String {
    format!("/bin/sh -c 'printf %s {marker}; /usr/bin/env -0 && printf %s {marker}'")
}

/// The result of one [`Scanner::push`].
#[derive(Debug, PartialEq, Eq)]
enum Scan {
    /// The closing marker did not come yet.
    More,
    /// The variables between the markers.
    Done(BTreeMap<OsString, OsString>),
    /// The bytes after the opening marker are more than the limit.
    TooLarge,
}

/// Finds the variables between the markers in the output, one chunk at a
/// time. Each byte is searched one time. Text before the opening marker is
/// dropped, so the memory stays below the limit.
///
/// The opening marker is the first occurrence of the marker. The closing
/// marker is the first later occurrence that comes directly after a NUL, or
/// directly after the opening marker (an empty environment). An occurrence in
/// a value comes after other bytes, so it does not count.
struct Scanner<'m> {
    marker: &'m [u8],
    max: usize,
    /// Before the opening marker: the last bytes, which can start a marker.
    /// After it: the bytes from the opening marker on.
    bytes: Vec<u8>,
    /// The index in `bytes` of the first byte after the opening marker.
    start: Option<usize>,
    /// The first index in `bytes` where a marker can still start.
    next: usize,
    /// The count of bytes in all chunks.
    bytes_read: usize,
}

impl<'m> Scanner<'m> {
    fn new(marker: &'m [u8], max: usize) -> Self {
        Self {
            marker,
            max,
            bytes: Vec::new(),
            start: None,
            next: 0,
            bytes_read: 0,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Scan {
        self.bytes_read = self.bytes_read.saturating_add(chunk.len());
        self.bytes.extend_from_slice(chunk);
        let width = self.marker.len();
        let start = match self.start {
            Some(start) => start,
            None => match find(&self.bytes, self.marker, self.next) {
                Some(at) => {
                    // Drop the text before the opening marker.
                    self.bytes.drain(..at + width);
                    self.start = Some(0);
                    self.next = 0;
                    0
                }
                None => {
                    let keep_from = self.bytes.len().saturating_sub(width.saturating_sub(1));
                    self.bytes.drain(..keep_from);
                    self.next = 0;
                    return Scan::More;
                }
            },
        };
        while let Some(at) = find(&self.bytes, self.marker, self.next) {
            if at == start
                || at.checked_sub(1).and_then(|before| self.bytes.get(before)) == Some(&0)
            {
                return Scan::Done(entries(self.bytes.get(start..at).unwrap_or_default()));
            }
            self.next = at + 1;
        }
        self.next = self
            .bytes
            .len()
            .saturating_sub(width.saturating_sub(1))
            .max(self.next);
        if self.bytes.len() - start > self.max {
            Scan::TooLarge
        } else {
            Scan::More
        }
    }
}

/// The variables of the output of `env -0`. An entry with no `=` or with an
/// empty name is skipped. When a name occurs two times, the last value wins.
fn entries(bytes: &[u8]) -> BTreeMap<OsString, OsString> {
    bytes
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let equals = entry.iter().position(|byte| *byte == b'=')?;
            let (name, value) = (entry.get(..equals)?, entry.get(equals + 1..)?);
            (!name.is_empty()).then(|| {
                (
                    platform::os_string_from_bytes(name.to_vec()),
                    platform::os_string_from_bytes(value.to_vec()),
                )
            })
        })
        .collect()
}

/// The first position of `needle` in `haystack` at or after `from`.
fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use super::*;
    use crate::process::platform::Signal;

    /// A throwaway home directory with test rc files. The probe shell gets it
    /// as `HOME` and `ZDOTDIR`, so it reads no file of the user.
    pub(crate) struct RcHome {
        pub(crate) dir: tempfile::TempDir,
    }

    impl RcHome {
        /// Writes `body` as the rc file of zsh (`.zshrc`), of a bash login
        /// shell (`.bash_profile`) and of a POSIX login shell (`.profile`).
        /// Each shell reads only one of them.
        pub(crate) fn new(body: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            for name in [".zshrc", ".bash_profile", ".profile"] {
                std::fs::write(dir.path().join(name), body).unwrap();
            }
            Self { dir }
        }

        pub(crate) fn path(&self) -> &Path {
            self.dir.path()
        }

        /// The options of a probe with this home and this shell.
        pub(crate) fn options(&self, shell: Option<&Path>, limit: Duration) -> ProbeOptions {
            let home = self.path().as_os_str().to_owned();
            ProbeOptions {
                limit,
                shell_var: shell.map(|shell| shell.as_os_str().to_owned()),
                shell_env: vec![
                    ("HOME".into(), home.clone()),
                    ("ZDOTDIR".into(), home.clone()),
                    ("XDG_CONFIG_HOME".into(), home),
                ],
            }
        }

        /// Waits until the rc file wrote the pid file `name`, and reads it.
        pub(crate) async fn wait_for_pid(&self, name: &str) -> u32 {
            let path = self.path().join(name);
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(pid) = std::fs::read_to_string(&path)
                    .ok()
                    .filter(|text| text.ends_with('\n'))
                    .and_then(|text| text.trim().parse().ok())
                {
                    return pid;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the rc file did not write {name}"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    /// The processes that a test started through an rc file. Drop kills each
    /// one that is still the same process, so that a failed test leaves no
    /// orphan.
    #[derive(Default)]
    pub(crate) struct Started(Vec<ProcessIdentity>);

    impl Started {
        /// Records the live process `pid` and returns its identity.
        pub(crate) fn record(&mut self, pid: u32) -> ProcessIdentity {
            let identity = platform::facts(pid)
                .unwrap_or_else(|| panic!("the process {pid} is not alive"))
                .identity();
            self.0.push(identity);
            identity
        }
    }

    impl Drop for Started {
        fn drop(&mut self) {
            for identity in &self.0 {
                platform::signal(identity, Signal::Kill);
            }
        }
    }

    /// Waits until the process is gone. `false` when it is alive after 3 s.
    pub(crate) async fn is_gone(identity: &ProcessIdentity) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if platform::check(identity) != platform::IdentityCheck::Same {
                return true;
            }
            if std::time::Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits until no live process is in the group `pgid`.
    async fn group_is_empty(pgid: u32) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if !platform::all_processes()
                .iter()
                .any(|process| process.pgid == pgid)
            {
                return true;
            }
            if std::time::Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The log lines of each level, of the current thread.
    pub(crate) struct TraceCapture {
        pub(crate) logs: crate::logging::LogCapture,
        _second: tracing::Dispatch,
    }

    /// `logging::capture(TRACE)` with a second registered dispatcher.
    ///
    /// While only one dispatcher is registered, `tracing-core` computes the
    /// interest of a new callsite from the default dispatcher of the thread
    /// that hits the callsite first, and keeps it. When a test on another
    /// thread with no subscriber hits a callsite first, the interest is
    /// "never", and the capture loses the lines of that callsite. With two
    /// registered dispatchers, `tracing-core` asks each registered one.
    pub(crate) fn capture_trace() -> TraceCapture {
        let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let logs = crate::logging::capture(tracing::Level::TRACE);
        tracing::callsite::rebuild_interest_cache();
        TraceCapture {
            logs,
            _second: second,
        }
    }

    /// A probe that must succeed. A failure shows the log line of the
    /// failure: the pid of the shell, its exit before the stop procedure (for
    /// example `signal 9`) and the count of bytes read.
    pub(crate) async fn probe_ok(
        options: &ProbeOptions,
    ) -> (BTreeMap<OsString, OsString>, ProbeReport) {
        let capture = capture_trace();
        match probe_login_shell_with(options).await {
            Ok(result) => result,
            Err(error) => panic!(
                "the probe of {:?} failed: {error}\n{}",
                options.shell_var,
                capture.logs.text()
            ),
        }
    }

    /// A probe that must fail: the error, and the log of the probe for the
    /// failure text of the test (the exit of the shell before the stop).
    pub(crate) async fn probe_err(options: &ProbeOptions) -> (ProbeError, String) {
        let capture = capture_trace();
        match probe_login_shell_with(options).await {
            Ok((_, report)) => panic!("the probe did not fail: {report:?}"),
            Err(error) => (error, capture.logs.text()),
        }
    }

    /// The real shells of the acceptance tests. macOS has both. A Linux
    /// machine can have no zsh: then only bash runs.
    pub(crate) fn shells() -> Vec<PathBuf> {
        let shells: Vec<PathBuf> = ["/bin/zsh", "/bin/bash"]
            .into_iter()
            .map(PathBuf::from)
            .filter(|shell| shell.exists())
            .collect();
        if std::env::consts::OS == "macos" {
            assert_eq!(shells.len(), 2, "macOS has /bin/zsh and /bin/bash");
        }
        assert!(shells.iter().any(|shell| shell.ends_with("bash")));
        shells
    }

    fn get<'a>(vars: &'a BTreeMap<OsString, OsString>, name: &str) -> Option<&'a str> {
        vars.get(&OsString::from(name))
            .and_then(|value| value.to_str())
    }

    fn var(name: &str, value: &str) -> (OsString, OsString) {
        (name.into(), value.into())
    }

    /// The result of a scanner that gets `bytes` in chunks of `size` bytes.
    fn scan(bytes: &[u8], size: usize) -> Scan {
        let mut scanner = Scanner::new(b"MK", 1024);
        let mut last = Scan::More;
        for chunk in bytes.chunks(size) {
            last = scanner.push(chunk);
            if last != Scan::More {
                break;
            }
        }
        last
    }

    /// The same result for each chunk size.
    fn scan_each_size(bytes: &[u8]) -> Scan {
        let whole = scan(bytes, bytes.len().max(1));
        for size in [1, 2, 3, 5] {
            assert_eq!(scan(bytes, size), whole, "chunks of {size} bytes");
        }
        whole
    }

    fn done(pairs: &[(&str, &str)]) -> Scan {
        Scan::Done(pairs.iter().map(|(name, value)| var(name, value)).collect())
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        platform::set_mode(&path, 0o755).unwrap();
        path
    }

    // The scanner.

    #[test]
    fn the_scanner_reads_only_the_bytes_between_the_markers() {
        assert_eq!(
            scan_each_size(b"banner\x1b[2J\x1b[H\nMKA=1\0PATH=/bin\0MKbye\n"),
            done(&[("A", "1"), ("PATH", "/bin")])
        );
    }

    #[test]
    fn the_scanner_counts_the_closing_marker_only_after_a_nul() {
        // `_=MK` (the dash case of vibe-code) and `B=xMKy` hold the marker. A
        // parser that stops at the second marker loses `PATH`.
        assert_eq!(
            scan_each_size(b"MKA=1\0_=MK\0B=xMKy\0PATH=/bin\0MK"),
            done(&[("A", "1"), ("_", "MK"), ("B", "xMKy"), ("PATH", "/bin")])
        );
    }

    #[test]
    fn the_scanner_waits_for_the_closing_marker() {
        for bytes in [
            &b""[..],
            b"junk",
            b"M",
            b"MKA=1\0PATH=/b",
            b"MKA=1\0_=MK",
            b"MKA=1\0_=MK\0",
            b"MKA=1\0M",
        ] {
            assert_eq!(scan_each_size(bytes), Scan::More, "{bytes:?}");
        }
    }

    #[test]
    fn the_scanner_reads_an_empty_environment_newlines_and_odd_entries() {
        assert_eq!(scan_each_size(b"MKMK"), done(&[]));
        assert_eq!(
            scan_each_size(b"MKA=line1\nline2=x\0no-equals\0=nameless\0B=\0MK"),
            done(&[("A", "line1\nline2=x"), ("B", "")])
        );
    }

    #[test]
    fn the_scanner_keeps_no_text_before_the_opening_marker_and_stops_at_its_limit() {
        let mut scanner = Scanner::new(b"MK", 100);
        for _ in 0..1000 {
            assert_eq!(scanner.push(&[b'y'; 1000]), Scan::More);
        }
        assert!(scanner.bytes.len() < 2, "{}", scanner.bytes.len());
        assert_eq!(scanner.bytes_read, 1_000_000);
        assert_eq!(scanner.push(b"yyMKA=1\0"), Scan::More);
        assert_eq!(scanner.push(&[b'x'; 100]), Scan::TooLarge);
    }

    #[test]
    fn each_marker_is_new_and_needs_no_quotes() {
        let first = new_marker();
        let second = new_marker();
        assert_ne!(first, second);
        assert!(
            first.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "{first}"
        );
        assert_eq!(
            probe_command("M"),
            "/bin/sh -c 'printf %s M; /usr/bin/env -0 && printf %s M'"
        );
    }

    // The acceptance tests with real shells and throwaway rc files.

    #[tokio::test]
    async fn rc_files_that_print_a_banner_and_clear_the_screen_give_only_the_variables() {
        let home = RcHome::new(
            "printf '\\033[2J\\033[H'\necho 'Welcome banner'\nexport AICHATROOMS_PROBE_TEST=banner-ok\n",
        );
        for shell in shells() {
            let (vars, report) =
                probe_ok(&home.options(Some(&shell), Duration::from_secs(10))).await;
            assert_eq!(
                get(&vars, "AICHATROOMS_PROBE_TEST"),
                Some("banner-ok"),
                "{shell:?}"
            );
            assert!(get(&vars, "PATH").is_some(), "{shell:?}");
            assert_eq!(get(&vars, "HOME"), home.path().to_str());
            for (name, value) in &vars {
                let text = format!("{}={}", name.to_string_lossy(), value.to_string_lossy());
                assert!(!text.contains("Welcome"), "{shell:?}: {text}");
                assert!(!text.contains('\u{1b}'), "{shell:?}: {text}");
            }
            assert_eq!(report.shell, shell);
            assert_eq!(report.count, vars.len());
        }
    }

    #[tokio::test]
    async fn a_value_that_holds_the_marker_does_not_end_the_environment() {
        // The rc file reads the marker from the command of the probe and
        // exports it as a value, before and after other variables.
        let home = RcHome::new(concat!(
            "export AICHATROOMS_BEFORE=1\n",
            "m=\"${ZSH_EXECUTION_STRING:-$BASH_EXECUTION_STRING}\"\n",
            "m=\"${m#*printf %s }\"; m=\"${m%%;*}\"\n",
            "export AICHATROOMS_TRAP_A=\"$m\" AICHATROOMS_TRAP_Z=\"x$m\"\n",
            "export AICHATROOMS_AFTER=1\n",
        ));
        for shell in shells() {
            let (vars, _) = probe_ok(&home.options(Some(&shell), Duration::from_secs(10))).await;
            let trap = get(&vars, "AICHATROOMS_TRAP_A").unwrap_or_default();
            assert!(
                trap.starts_with("__AICHATROOMS_ENV_") && trap.ends_with("__"),
                "{shell:?}: the rc file did not get the marker: {trap:?}"
            );
            assert_eq!(
                get(&vars, "AICHATROOMS_TRAP_Z"),
                Some(format!("x{trap}").as_str())
            );
            for name in ["AICHATROOMS_BEFORE", "AICHATROOMS_AFTER", "PATH", "HOME"] {
                assert!(get(&vars, name).is_some(), "{shell:?}: {name} is lost");
            }
        }
    }

    #[tokio::test]
    async fn a_hook_that_prints_before_each_command_does_not_break_the_probe() {
        let home = RcHome::new(concat!(
            "if [ -n \"$ZSH_VERSION\" ]; then\n",
            "  TRAPDEBUG() { printf '[hook]'; }\n",
            "else\n",
            "  trap 'printf \"[hook]\"' DEBUG\n",
            "fi\n",
            "trap 'printf \"[exit]\"' EXIT\n",
            "export AICHATROOMS_PROBE_TEST=hook-ok\n",
        ));
        for shell in shells() {
            let (vars, _) = probe_ok(&home.options(Some(&shell), Duration::from_secs(10))).await;
            assert_eq!(get(&vars, "AICHATROOMS_PROBE_TEST"), Some("hook-ok"));
            for (name, value) in &vars {
                let text = format!("{}={}", name.to_string_lossy(), value.to_string_lossy());
                assert!(!text.contains("[hook]"), "{shell:?}: {text}");
            }
        }
    }

    #[tokio::test]
    async fn a_hung_rc_file_gives_a_timeout_and_the_stop_leaves_no_process() {
        // The hung command runs in the background: an interactive shell with
        // job control can give it a process group of its own.
        let home = RcHome::new(concat!(
            "echo $$ > \"$HOME/shell.pid\"\n",
            "/bin/sleep 600 &\n",
            "echo $! > \"$HOME/hung.pid\"\n",
            "wait\n",
        ));
        let capture = capture_trace();
        let own_group = platform::facts(std::process::id()).unwrap().pgid;
        let own_session = platform::session_id(std::process::id()).unwrap();
        for shell in shells() {
            for name in ["shell.pid", "hung.pid"] {
                let _ = std::fs::remove_file(home.path().join(name));
            }
            let mut started = Started::default();
            let options = home.options(Some(&shell), Duration::from_secs(2));
            let begin = std::time::Instant::now();
            let probe = tokio::spawn(async move { probe_login_shell_with(&options).await });

            // While the shell lives: it leads its own session and group.
            let shell_pid = home.wait_for_pid("shell.pid").await;
            let hung_pid = home.wait_for_pid("hung.pid").await;
            let shell_process = started.record(shell_pid);
            let hung = started.record(hung_pid);
            let facts = platform::facts(shell_pid).unwrap();
            assert_eq!(
                facts.pgid, shell_pid,
                "{shell:?}: the shell leads its group"
            );
            assert_ne!(facts.pgid, own_group, "{shell:?}");
            assert_eq!(
                platform::session_id(shell_pid),
                Some(shell_pid),
                "{shell:?}: the shell leads its session"
            );
            assert_ne!(platform::session_id(shell_pid), Some(own_session));

            let result = probe.await.unwrap();
            let elapsed = begin.elapsed();
            assert_eq!(
                result.unwrap_err(),
                ProbeError::Timeout,
                "{shell:?}\n{}",
                capture.logs.text()
            );
            assert!(
                elapsed >= Duration::from_millis(1900) && elapsed < Duration::from_secs(5),
                "{shell:?}: {elapsed:?}"
            );
            assert!(is_gone(&hung).await, "{shell:?}: the hung command is alive");
            assert!(
                is_gone(&shell_process).await,
                "{shell:?}: the shell is alive"
            );
            assert!(
                group_is_empty(shell_pid).await,
                "{shell:?}: the group {shell_pid} has a live process"
            );
        }
    }

    #[tokio::test]
    async fn a_daemon_that_keeps_stdout_open_does_not_hold_the_probe() {
        let plain = RcHome::new("export AICHATROOMS_PROBE_TEST=plain\n");
        let home = RcHome::new(concat!(
            "/bin/sleep 30 &\n",
            "echo $! > \"$HOME/daemon.pid\"\n",
            "export AICHATROOMS_PROBE_TEST=daemon-ok\n",
        ));
        for shell in shells() {
            let _ = std::fs::remove_file(home.path().join("daemon.pid"));
            let mut started = Started::default();
            // The time of a probe with no daemon on this machine now.
            let begin = std::time::Instant::now();
            probe_ok(&plain.options(Some(&shell), Duration::from_secs(10))).await;
            let baseline = begin.elapsed();

            // The daemon lives 30 s. A probe that waits for the end of the
            // output gives `Timeout` after the limit of 5 s.
            let begin = std::time::Instant::now();
            let (vars, _) = probe_ok(&home.options(Some(&shell), Duration::from_secs(5))).await;
            let elapsed = begin.elapsed();
            assert_eq!(get(&vars, "AICHATROOMS_PROBE_TEST"), Some("daemon-ok"));
            assert!(
                elapsed < Duration::from_secs(1).max(baseline * 2),
                "{shell:?}: {elapsed:?} (a probe with no daemon: {baseline:?})"
            );

            // The probe did not kill the daemon. The test stops it.
            let daemon = started.record(home.wait_for_pid("daemon.pid").await);
            assert!(platform::signal(&daemon, Signal::Kill));
            assert!(is_gone(&daemon).await, "{shell:?}: the daemon is alive");
        }
    }

    #[tokio::test]
    async fn a_daemon_can_write_to_its_stdout_after_the_probe() {
        // The background process writes after the probe returned. With a
        // closed pipe it gets SIGPIPE and does not write the file.
        let home = RcHome::new(concat!(
            "(/bin/sleep 1; echo late; echo done > \"$HOME/wrote\") &\n",
            "export AICHATROOMS_PROBE_TEST=late-ok\n",
        ));
        let shell = shells().remove(0);
        let (vars, _) = probe_ok(&home.options(Some(&shell), Duration::from_secs(10))).await;
        assert_eq!(get(&vars, "AICHATROOMS_PROBE_TEST"), Some("late-ok"));
        let wrote = home.path().join("wrote");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !wrote.exists() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(wrote.exists(), "the background process did not write");
    }

    #[tokio::test]
    async fn with_no_shell_variable_the_probe_uses_the_shell_of_the_account() {
        let account = platform::account_shell().unwrap();
        // The probe needs a shell that accepts `-l -i -c`. tcsh does not: the
        // probe then fails safe, which other tests cover.
        let name = account
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !["zsh", "bash", "sh", "dash", "ksh"].contains(&name) {
            eprintln!("skipped: the shell of the account is {name}");
            return;
        }
        let home = RcHome::new("export AICHATROOMS_PROBE_TEST=account-ok\n");
        let mut options = home.options(None, Duration::from_secs(10));
        for shell_var in [None, Some(OsString::new())] {
            options.shell_var = shell_var;
            let (vars, report) = probe_ok(&options).await;
            assert_eq!(report.shell, account);
            assert_eq!(get(&vars, "AICHATROOMS_PROBE_TEST"), Some("account-ok"));
        }
    }

    #[tokio::test]
    async fn a_shell_that_does_not_start_or_prints_no_markers_fails() {
        let home = RcHome::new("");
        let missing = home.path().join("no-such-shell");
        let (error, log) = probe_err(&home.options(Some(&missing), Duration::from_secs(5))).await;
        assert!(matches!(error, ProbeError::Spawn(_)), "{error:?}\n{log}");

        let quiet = write_script(home.path(), "quiet", "#!/bin/sh\necho junk\nexit 0\n");
        let (error, log) = probe_err(&home.options(Some(&quiet), Duration::from_secs(10))).await;
        assert_eq!(error, ProbeError::NoMarkers, "{log}");
    }

    #[tokio::test]
    async fn the_limit_holds_for_a_shell_that_prints_with_no_end() {
        let home = RcHome::new("");
        let endless = write_script(home.path(), "endless", "#!/bin/sh\nexec /usr/bin/yes\n");
        let begin = std::time::Instant::now();
        let (error, log) = probe_err(&home.options(Some(&endless), Duration::from_secs(1))).await;
        let elapsed = begin.elapsed();
        assert_eq!(error, ProbeError::Timeout, "{log}");
        assert!(elapsed < Duration::from_millis(2500), "{elapsed:?}");
    }

    #[tokio::test]
    async fn an_environment_that_env_cannot_print_is_a_failure() {
        // A value larger than the argument limit of `exec` (1 MiB on macOS,
        // 128 KiB for one string on Linux): each `exec` fails with E2BIG.
        let home = RcHome::new(concat!(
            "AICHATROOMS_BIG=$(/usr/bin/head -c 2500000 /dev/zero | /usr/bin/tr '\\0' a)\n",
            "export AICHATROOMS_BIG\n",
        ));
        for shell in shells() {
            let (error, log) =
                probe_err(&home.options(Some(&shell), Duration::from_secs(10))).await;
            assert_eq!(error, ProbeError::NoMarkers, "{shell:?}\n{log}");
        }
    }

    #[test]
    fn a_short_gone_state_is_not_an_exit_and_a_long_one_is() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut gone = GoneSince::default();
        assert!(!gone.exited(true, at(0)));
        // A check that finds the process again starts the count again.
        assert!(!gone.exited(false, at(300)));
        assert_eq!(gone.gone_for(at(300)), None);
        assert!(!gone.exited(true, at(400)));
        assert!(!gone.exited(true, at(800)));
        assert_eq!(gone.gone_for(at(800)), Some(Duration::from_millis(400)));
        assert!(gone.exited(true, at(900)));
    }

    #[test]
    fn the_guard_refuses_a_probe_with_no_home_or_zdotdir_of_its_own_in_tests_and_with_the_variable()
    {
        let home = RcHome::new("");
        let isolated = home.options(None, Duration::from_secs(1));
        let without = |name: &str| {
            let mut options = isolated.clone();
            options.shell_env.retain(|(other, _)| other != name);
            options
        };
        let empty = |name: &str| {
            let mut options = isolated.clone();
            for (other, value) in &mut options.shell_env {
                if other == name {
                    *value = OsString::new();
                }
            }
            options
        };
        let shared = [
            without("HOME"),
            without("ZDOTDIR"),
            empty("HOME"),
            empty("ZDOTDIR"),
        ];
        let on = Some(std::ffi::OsStr::new("1"));
        let other = Some(std::ffi::OsStr::new("0"));
        let none = |_: &str| None;
        // The app: no test build, no variable. Each probe runs.
        for options in &shared {
            assert!(!refuses(false, None, options, &none));
            assert!(!refuses(false, other, options, &none));
        }
        // A test build or the variable: only a probe with its own HOME and
        // ZDOTDIR runs.
        for (test_build, variable) in [(true, None), (false, on), (true, on)] {
            for options in &shared {
                assert!(refuses(test_build, variable, options, &none), "{options:?}");
            }
            assert!(!refuses(test_build, variable, &isolated, &none));
        }
        // A HOME or a ZDOTDIR that is the inherited one (the real one of the
        // user) is not of its own.
        let given = home.path().as_os_str().to_owned();
        for inherited_name in ["HOME", "ZDOTDIR"] {
            let inherited = |name: &str| (name == inherited_name).then(|| given.clone());
            assert!(
                refuses(true, None, &isolated, &inherited),
                "{inherited_name}"
            );
            assert!(
                !refuses(false, None, &isolated, &inherited),
                "{inherited_name}"
            );
        }
    }

    #[tokio::test]
    async fn a_test_build_never_runs_a_shell_with_the_home_of_the_user() {
        // A stand-in shell that records each start.
        let home = RcHome::new("");
        let record = home.path().join("started");
        let shell = write_script(
            home.path(),
            "recording-shell",
            &format!("#!/bin/sh\necho started >> '{}'\n", record.display()),
        );
        for missing in ["HOME", "ZDOTDIR"] {
            let mut options = home.options(Some(&shell), Duration::from_secs(5));
            options.shell_env.retain(|(name, _)| name != missing);
            let (error, log) = probe_err(&options).await;
            assert_eq!(error, ProbeError::Disabled, "{missing}: {log}");
            assert!(!record.exists(), "{missing}: the stand-in shell started");
        }
        // With a HOME and a ZDOTDIR of its own, the same shell starts.
        let (error, log) = probe_err(&home.options(Some(&shell), Duration::from_secs(5))).await;
        assert_eq!(error, ProbeError::NoMarkers, "{log}");
        assert!(record.exists(), "the stand-in shell did not start");
    }

    #[tokio::test]
    async fn a_shell_that_exits_while_a_job_keeps_its_output_open_fails_fast() {
        // The rc file starts a job that holds stdout, then the shell exits
        // with no marker. One job is quiet, one writes each 20 ms: the probe
        // must also check the shell when output keeps coming.
        let quiet = RcHome::new(concat!(
            "/bin/sleep 45 &\n",
            "echo $! > \"$HOME/job.pid\"\n",
            "exit 0\n",
        ));
        let writing = RcHome::new(concat!(
            "(while :; do echo tick; /bin/sleep 0.02; done) &\n",
            "echo $! > \"$HOME/job.pid\"\n",
            "exit 0\n",
        ));
        for (home, shell) in [&quiet, &writing]
            .into_iter()
            .flat_map(|home| shells().into_iter().map(move |shell| (home, shell)))
        {
            let _ = std::fs::remove_file(home.path().join("job.pid"));
            let mut started = Started::default();
            let options = home.options(Some(&shell), Duration::from_secs(10));
            let begin = std::time::Instant::now();
            let probe = tokio::spawn(async move { probe_err(&options).await });
            let job = started.record(home.wait_for_pid("job.pid").await);
            let (error, log) = probe.await.unwrap();
            let elapsed = begin.elapsed();
            assert_eq!(error, ProbeError::NoMarkers, "{shell:?}\n{log}");
            assert!(elapsed < Duration::from_secs(4), "{shell:?}: {elapsed:?}");
            assert!(
                is_gone(&job).await,
                "{shell:?}: the job of the exited shell is alive"
            );
        }
    }

    #[tokio::test]
    async fn the_watched_launcher_kills_the_program_when_the_core_dies() {
        // A stand-in core: a process that holds the write end of the pipe to
        // the launcher and sends it `go`. Its death closes the pipe, as the
        // death of the core does.
        let home = RcHome::new("");
        let launcher_pid = home.path().join("launcher.pid");
        let core_pid = home.path().join("core.pid");
        let child_pid = home.path().join("child.pid");
        let core = "while [ ! -s \"$1\" ]; do /bin/sleep 0.05; done; echo \"go $(cat \"$1\")\"; echo $$ > \"$2\"; exec /bin/sleep 600";
        let launcher = "echo $$ > \"$1\"; shift; exec /bin/sh -c \"$@\"";
        let child = format!("echo $$ > '{}'; exec /bin/sleep 600", child_pid.display());
        let mut outer = Command::new("/bin/sh");
        outer
            .arg("-c")
            .arg("/bin/sh -c \"$1\" core \"$2\" \"$3\" | /bin/sh -c \"$4\" launcher \"$2\" \"$5\" sh /bin/sh -c \"$6\"")
            .arg("outer")
            .arg(core)
            .arg(&launcher_pid)
            .arg(&core_pid)
            .arg(launcher)
            .arg(WATCHED_LAUNCHER)
            .arg(child)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        platform::new_process_group(&mut outer);
        let mut outer = outer.spawn().unwrap();
        let mut started = Started::default();
        let core = started.record(home.wait_for_pid("core.pid").await);
        let child = started.record(home.wait_for_pid("child.pid").await);
        assert!(platform::signal(&core, Signal::Kill));
        assert!(is_gone(&child).await, "the program outlived the core");
        let _ = tokio::time::timeout(Duration::from_secs(3), outer.wait()).await;
    }

    #[tokio::test]
    async fn a_released_watch_keeps_the_program_and_a_stop_ends_it() {
        let mut launcher = Launcher::new(Path::new("/bin/sleep"), Isolation::Group);
        launcher.arg("30");
        let mut watched = launcher.spawn().await.unwrap();
        let mut started = Started::default();
        started.0.push(watched.leader);
        watched.release().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(platform::check(&watched.leader), IdentityCheck::Same);
        watched.stop().await;
        assert!(is_gone(&watched.leader).await);
    }

    #[tokio::test]
    async fn the_launcher_starts_nothing_without_the_go_line_of_its_own_pid() {
        let home = RcHome::new("");
        let ran = home.path().join("ran");
        let program = format!("echo ran > '{}'", ran.display());
        for go in [None, Some("go 1\n"), Some("start\n")] {
            let mut command = Command::new("/bin/sh");
            command
                .arg("-c")
                .arg(WATCHED_LAUNCHER)
                .arg("sh")
                .arg("/bin/sh")
                .arg("-c")
                .arg(&program)
                .stdin(Stdio::piped())
                .kill_on_drop(true);
            platform::new_process_group(&mut command);
            let mut child = command.spawn().unwrap();
            let mut stdin = child.stdin.take().unwrap();
            if let Some(go) = go {
                stdin.write_all(go.as_bytes()).await.unwrap();
            }
            drop(stdin);
            let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(status.code(), Some(NO_GO_EXIT), "{go:?}");
            assert!(!ran.exists(), "{go:?}: the program ran");
        }
    }

    #[test]
    fn the_watcher_runs_only_in_a_group_that_the_launcher_leads_and_the_core_does_not() {
        let facts = |pid, pgid| platform::ProcessFacts {
            pid,
            ppid: 1,
            pgid,
            started_at_us: 1,
        };
        assert!(may_watch(&facts(500, 500), Some(400)));
        // Not the leader of its group: the group can be the group of the core.
        assert!(!may_watch(&facts(500, 400), Some(400)));
        assert!(!may_watch(&facts(500, 300), Some(400)));
        // The group of the core.
        assert!(!may_watch(&facts(400, 400), Some(400)));
        // The group of the core is not known.
        assert!(!may_watch(&facts(500, 500), None));
    }

    #[tokio::test]
    async fn the_identity_of_a_program_that_runs_an_exec_chain_is_always_found() {
        // The program runs `exec` three times. The core reads the identity of
        // the parked launcher, before any `exec` of the program.
        for _ in 0..40 {
            let mut launcher = Launcher::new(Path::new("/bin/sh"), Isolation::Group);
            launcher.args([
                "-c",
                "exec /bin/sh -c 'exec /bin/sh -c \"exec /bin/sleep 30\"'",
            ]);
            let mut watched = launcher.spawn().await.unwrap();
            let mut started = Started::default();
            started.0.push(watched.leader);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(platform::check(&watched.leader), IdentityCheck::Same);
            watched.stop().await;
            assert!(is_gone(&watched.leader).await);
        }
    }

    #[tokio::test]
    async fn an_rc_file_that_reads_stdin_gets_end_of_file() {
        // The program gets stdin from /dev/null, not the watch pipe.
        let home = RcHome::new("read line\nexport AICHATROOMS_PROBE_TEST=read-ok\n");
        for shell in shells() {
            let begin = std::time::Instant::now();
            let (vars, _) = probe_ok(&home.options(Some(&shell), Duration::from_secs(5))).await;
            assert_eq!(get(&vars, "AICHATROOMS_PROBE_TEST"), Some("read-ok"));
            assert!(begin.elapsed() < Duration::from_secs(3), "{shell:?}");
        }
    }

    #[tokio::test]
    async fn no_log_line_and_no_debug_output_holds_a_value() {
        let secret = "sk-INVALID-test";
        let home = RcHome::new(&format!("export AICHATROOMS_PROBE_SECRET={secret}\n"));
        let capture = capture_trace();
        let shell = shells().remove(0);
        let options = home.options(Some(&shell), Duration::from_secs(10));
        let (vars, report) = match probe_login_shell_with(&options).await {
            Ok(result) => result,
            Err(error) => panic!("{error}\n{}", capture.logs.text()),
        };
        assert_eq!(get(&vars, "AICHATROOMS_PROBE_SECRET"), Some(secret));

        // A failed probe logs too.
        let mut failing = home.options(Some(&home.path().join("none")), Duration::from_secs(1));
        failing
            .shell_env
            .push(("AICHATROOMS_PROBE_SECRET".into(), secret.into()));
        let error = probe_login_shell_with(&failing).await.unwrap_err();

        let text = capture.logs.text();
        assert!(
            text.contains("the login-shell probe has the environment")
                && text.contains("the login-shell probe failed"),
            "the capture has each line: {text}"
        );
        let debug = format!("{report:?} {options:?} {failing:?} {error:?} {error}");
        for output in [&text, &debug] {
            assert!(!output.contains(secret), "{output}");
        }
    }
}
