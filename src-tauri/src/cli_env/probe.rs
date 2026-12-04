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
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::Instant;

use super::{ProbeError, ProbeOptions, ProbeReport};
use crate::process::platform::{self, ProcessIdentity};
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
const KILL_WAIT: Duration = Duration::from_secs(1);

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
        // The exit of the shell before the stop procedure tells if another
        // process ended it.
        Err(error) => tracing::debug!(
            elapsed_ms = started.elapsed().as_millis(),
            %error,
            pid = diag.pid,
            leader_found = diag.leader_found,
            exit_before_stop = %diag.exit_before_stop,
            bytes_read = diag.bytes_read,
            "the login-shell probe failed"
        ),
    }
    result
}

/// Facts about one run for the log line of a failure. They hold no value of
/// the environment.
#[derive(Debug, Default)]
struct Diagnostic {
    pid: u32,
    leader_found: bool,
    exit_before_stop: String,
    bytes_read: usize,
}

/// The body of [`probe_login_shell_with`].
async fn run_probe(
    options: &ProbeOptions,
    started: Instant,
    diag: &mut Diagnostic,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    let shell = match options.shell_var.as_ref().filter(|shell| !shell.is_empty()) {
        Some(shell) => PathBuf::from(shell),
        None => platform::account_shell().ok_or(ProbeError::NoShell)?,
    };
    let deadline = started + options.limit;
    let marker = new_marker();

    let mut command = Command::new(&shell);
    command
        .args(["-l", "-i", "-c"])
        .arg(probe_command(&marker))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // stderr can hold values, for example with `set -x`. Discard it.
        .stderr(Stdio::null())
        // A drop of the probe future (a shutdown of the core) must not leave
        // the shell alive.
        .kill_on_drop(true);
    for (name, value) in &options.shell_env {
        command.env(name, value);
    }
    platform::new_session(&mut command);

    let mut child = command
        .spawn()
        .map_err(|error| ProbeError::Spawn(format!("{}: {error}", shell.display())))?;
    diag.pid = child.id().unwrap_or_default();
    // `spawn` returns after the `exec`, so the shell already leads its own
    // session and process group. The identity holds the start time, so that
    // no signal reaches a later process with the same pid.
    let leader = child
        .id()
        .and_then(platform::facts)
        .map(|facts| facts.identity());
    diag.leader_found = leader.is_some();
    let Some(mut stdout) = child.stdout.take() else {
        stop_shell(&mut child, leader).await;
        return Err(ProbeError::Spawn("the shell has no stdout pipe".to_owned()));
    };

    let mut scanner = Scanner::new(marker.as_bytes(), MAX_OUTPUT);
    let outcome = read_environment(&mut stdout, &mut scanner, deadline).await;
    diag.bytes_read = scanner.bytes_read;
    match outcome {
        Ok(vars) => {
            reap_in_background(child, stdout);
            let report = ProbeReport {
                shell,
                count: vars.len(),
                elapsed: started.elapsed(),
            };
            Ok((vars, report))
        }
        Err(error) => {
            diag.exit_before_stop = match child.try_wait() {
                Ok(Some(status)) => describe(status),
                Ok(None) => "running".to_owned(),
                Err(error) => format!("unknown: {error}"),
            };
            stop_shell(&mut child, leader).await;
            Err(error)
        }
    }
}

/// Reads the stdout of the shell until the variables between the markers are
/// complete, the output ends, or the deadline passes.
async fn read_environment(
    stdout: &mut ChildStdout,
    scanner: &mut Scanner<'_>,
    deadline: Instant,
) -> Result<BTreeMap<OsString, OsString>, ProbeError> {
    let mut chunk = vec![0_u8; CHUNK];
    loop {
        // A pipe that is always ready never lets `timeout_at` fire.
        if Instant::now() >= deadline {
            return Err(ProbeError::Timeout);
        }
        let count = match tokio::time::timeout_at(deadline, stdout.read(&mut chunk)).await {
            Err(_) => return Err(ProbeError::Timeout),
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

/// Stops the shell, its process group and its descendants with the one stop
/// procedure of `process/`, so that a command that hangs in an rc file also
/// stops, also when it runs in another process group. Then reaps the shell.
async fn stop_shell(child: &mut Child, leader: Option<ProcessIdentity>) {
    if let Some(leader) = leader {
        // `new_session` made the group ID equal to the pid of the shell.
        let target = StopTarget {
            leader,
            pgid: leader.pid,
            recorded_descendants: Vec::new(),
        };
        if let Err(error) =
            tokio::task::spawn_blocking(move || stop_tree(&target, Graceful::No)).await
        {
            tracing::warn!(%error, "the stop task of the probe shell failed");
        }
    }
    // The shell is not reaped yet, so its pid is still its own. A shell that
    // already exited is a zombie, and the kill has no effect.
    let _ = child.start_kill();
    let _ = tokio::time::timeout(KILL_WAIT, child.wait()).await;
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
            assert_eq!(result.unwrap_err(), ProbeError::Timeout, "{shell:?}");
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
        let result =
            probe_login_shell_with(&home.options(Some(&missing), Duration::from_secs(5))).await;
        assert!(matches!(result, Err(ProbeError::Spawn(_))), "{result:?}");

        let quiet = write_script(home.path(), "quiet", "#!/bin/sh\necho junk\nexit 0\n");
        let result =
            probe_login_shell_with(&home.options(Some(&quiet), Duration::from_secs(10))).await;
        assert_eq!(result.unwrap_err(), ProbeError::NoMarkers);
    }

    #[tokio::test]
    async fn the_limit_holds_for_a_shell_that_prints_with_no_end() {
        let home = RcHome::new("");
        let endless = write_script(home.path(), "endless", "#!/bin/sh\nexec /usr/bin/yes\n");
        let begin = std::time::Instant::now();
        let result =
            probe_login_shell_with(&home.options(Some(&endless), Duration::from_secs(1))).await;
        let elapsed = begin.elapsed();
        assert_eq!(result.unwrap_err(), ProbeError::Timeout);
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
            let result =
                probe_login_shell_with(&home.options(Some(&shell), Duration::from_secs(10))).await;
            assert_eq!(result.unwrap_err(), ProbeError::NoMarkers, "{shell:?}");
        }
    }

    #[tokio::test]
    async fn no_log_line_and_no_debug_output_holds_a_value() {
        let secret = "sk-INVALID-test";
        let home = RcHome::new(&format!("export AICHATROOMS_PROBE_SECRET={secret}\n"));
        let capture = capture_trace();
        let shell = shells().remove(0);
        let options = home.options(Some(&shell), Duration::from_secs(10));
        let (vars, report) = probe_login_shell_with(&options).await.unwrap();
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
