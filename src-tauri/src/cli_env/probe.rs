//! The probe of the login shell (`docs/design.md`, section 6, "Probe"; PRD 5,
//! "Agent process environment", (a)).
//!
//! An app that Finder or launchd starts does not have the environment of the
//! shell of the user. The probe runs the shell one time as a login shell and an
//! interactive shell, and reads its environment:
//!
//! ```text
//! <shell> -l -i -c "printf '%s' <marker>; /usr/bin/env -0; printf '%s' <marker>"
//! ```
//!
//! The rules come from spike #33 (`docs/drivers.md`, "The login-shell probe"):
//!
//! - The marker is new for each run.
//! - Read only the bytes between the two markers. An rc file can print other
//!   text, for example a banner or a clear-screen sequence.
//! - The closing marker counts only directly after a NUL, because a value can
//!   hold the marker text.
//! - Stop at the closing marker, not at end of file. A daemon that an rc file
//!   starts can keep the pipe open.
//! - Start the shell in a new session, so that an interactive shell cannot
//!   stop the app with SIGTTIN.
//! - On a failure, kill the process group of the shell. On success, do not: a
//!   daemon of the user can be in the group.
//! - Never log a value. Log the shell, the count and the time.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::time::Instant;

use super::{ProbeError, ProbeOptions, ProbeReport};
use crate::process::platform::{self, ProcessIdentity, Signal};

/// The most bytes that the probe reads. An rc file that prints with no end
/// makes the probe fail, not use all the memory.
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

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
/// - [`ProbeError::Timeout`]: no closing marker came before `options.limit`.
/// - [`ProbeError::NoMarkers`]: the output ended, or became too large, with
///   no closing marker.
pub async fn probe_login_shell_with(
    options: &ProbeOptions,
) -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError> {
    let started = Instant::now();
    let result = run_probe(options, started).await;
    match &result {
        Ok((_, report)) => tracing::debug!(
            shell = %report.shell.display(),
            variables = report.count,
            elapsed_ms = report.elapsed.as_millis(),
            "the login-shell probe has the environment"
        ),
        Err(error) => tracing::debug!(
            elapsed_ms = started.elapsed().as_millis(),
            %error,
            "the login-shell probe failed"
        ),
    }
    result
}

/// The body of [`probe_login_shell_with`].
async fn run_probe(
    options: &ProbeOptions,
    started: Instant,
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
    // `spawn` returns after the `exec`, so the shell already leads its own
    // session and process group.
    let leader = child
        .id()
        .and_then(platform::facts)
        .map(|facts| facts.identity());

    match read_until_closing_marker(&mut child, &marker, deadline).await {
        Ok(vars) => {
            reap_in_background(child);
            let report = ProbeReport {
                shell,
                count: vars.len(),
                elapsed: started.elapsed(),
            };
            Ok((vars, report))
        }
        Err(error) => {
            kill_shell_and_group(&mut child, leader.as_ref()).await;
            Err(error)
        }
    }
}

/// Reads the stdout of the shell until the variables between the markers are
/// complete.
async fn read_until_closing_marker(
    child: &mut Child,
    marker: &str,
    deadline: Instant,
) -> Result<BTreeMap<OsString, OsString>, ProbeError> {
    let Some(mut stdout) = child.stdout.take() else {
        return Err(ProbeError::Spawn("the shell has no stdout pipe".to_owned()));
    };
    let mut bytes: Vec<u8> = Vec::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        if let Some(vars) = parse(&bytes, marker.as_bytes()) {
            return Ok(vars);
        }
        if bytes.len() > MAX_OUTPUT {
            return Err(ProbeError::NoMarkers);
        }
        match tokio::time::timeout_at(deadline, stdout.read(&mut chunk)).await {
            Err(_) => return Err(ProbeError::Timeout),
            Ok(Ok(0) | Err(_)) => return Err(ProbeError::NoMarkers),
            Ok(Ok(count)) => bytes.extend_from_slice(chunk.get(..count).unwrap_or_default()),
        }
    }
}

/// The shell exits after the last `printf`. Give it [`EXIT_GRACE`] (for
/// example a slow logout file), then kill the shell only. A daemon that an rc
/// file started stays alive: the user wants it.
fn reap_in_background(mut child: Child) {
    tokio::spawn(async move {
        if tokio::time::timeout(EXIT_GRACE, child.wait())
            .await
            .is_err()
        {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_WAIT, child.wait()).await;
        }
    });
}

/// Kills the process group of the shell, so that a command that hangs in an
/// rc file also stops, then kills and reaps the shell.
async fn kill_shell_and_group(child: &mut Child, leader: Option<&ProcessIdentity>) {
    if let Some(leader) = leader {
        // The shell leads its own group: `new_session` made the group ID
        // equal to its pid. `signal_group` refuses when the shell is gone.
        platform::signal_group(leader, leader.pid, Signal::Kill);
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(KILL_WAIT, child.wait()).await;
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

/// The command that the shell runs. `/usr/bin/env` and not `env`: an alias or
/// a `PATH` entry of the user cannot replace it. The marker holds only
/// letters, digits and `_`, so it needs no quotes.
fn probe_command(marker: &str) -> String {
    format!("printf '%s' {marker}; /usr/bin/env -0; printf '%s' {marker}")
}

/// The variables between the markers, or `None` while the closing marker is
/// not in `bytes`.
///
/// The opening marker is the first occurrence of the marker. The closing
/// marker is the first later occurrence that comes directly after a NUL, or
/// directly after the opening marker (an empty environment). An occurrence in
/// a value comes after other bytes, so it does not count. An entry with no `=`
/// is skipped. When a name occurs two times, the last value wins.
fn parse(bytes: &[u8], marker: &[u8]) -> Option<BTreeMap<OsString, OsString>> {
    let open = find(bytes, marker, 0)?;
    let start = open + marker.len();
    let mut from = start;
    let end = loop {
        let at = find(bytes, marker, from)?;
        if at == start || bytes.get(at - 1) == Some(&0) {
            break at;
        }
        from = at + 1;
    };
    let vars = bytes
        .get(start..end)?
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let equals = entry.iter().position(|byte| *byte == b'=')?;
            let (name, value) = (entry.get(..equals)?, entry.get(equals + 1..)?);
            (!name.is_empty()).then(|| {
                (
                    OsString::from_vec(name.to_vec()),
                    OsString::from_vec(value.to_vec()),
                )
            })
        })
        .collect();
    Some(vars)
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

        fn read_pid(&self, name: &str) -> u32 {
            std::fs::read_to_string(self.path().join(name))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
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

    // The parser.

    #[test]
    fn parse_reads_only_the_bytes_between_the_markers() {
        let bytes = b"banner\x1b[2J\x1b[H\nMKA=1\0PATH=/bin\0MKbye\n";
        assert_eq!(
            parse(bytes, b"MK"),
            Some(BTreeMap::from([var("A", "1"), var("PATH", "/bin")]))
        );
    }

    #[test]
    fn parse_counts_the_closing_marker_only_after_a_nul() {
        // `_=MK` (the dash case of vibe-code) and `B=xMKy` hold the marker. A
        // parser that stops at the second marker loses `PATH`.
        let bytes = b"MKA=1\0_=MK\0B=xMKy\0PATH=/bin\0MK";
        assert_eq!(
            parse(bytes, b"MK"),
            Some(BTreeMap::from([
                var("A", "1"),
                var("_", "MK"),
                var("B", "xMKy"),
                var("PATH", "/bin"),
            ]))
        );
    }

    #[test]
    fn parse_waits_for_the_closing_marker() {
        assert_eq!(parse(b"", b"MK"), None);
        assert_eq!(parse(b"junk", b"MK"), None);
        assert_eq!(parse(b"MKA=1\0PATH=/b", b"MK"), None);
        // A marker in a value is not the end.
        assert_eq!(parse(b"MKA=1\0_=MK", b"MK"), None);
        assert_eq!(parse(b"MKA=1\0_=MK\0", b"MK"), None);
    }

    #[test]
    fn parse_accepts_an_empty_environment_newlines_and_odd_entries() {
        assert_eq!(parse(b"MKMK", b"MK"), Some(BTreeMap::new()));
        assert_eq!(
            parse(b"MKA=line1\nline2=x\0no-equals\0=nameless\0B=\0MK", b"MK"),
            Some(BTreeMap::from([var("A", "line1\nline2=x"), var("B", "")]))
        );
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
            "printf '%s' M; /usr/bin/env -0; printf '%s' M"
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
                probe_login_shell_with(&home.options(Some(&shell), Duration::from_secs(10)))
                    .await
                    .unwrap();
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
            "m=\"${m#* }\"; m=\"${m#* }\"; m=\"${m%%;*}\"\n",
            "export AICHATROOMS_TRAP_A=\"$m\" AICHATROOMS_TRAP_Z=\"x$m\"\n",
            "export AICHATROOMS_AFTER=1\n",
        ));
        for shell in shells() {
            let (vars, _) =
                probe_login_shell_with(&home.options(Some(&shell), Duration::from_secs(10)))
                    .await
                    .unwrap();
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
    async fn a_hung_rc_file_gives_a_timeout_and_the_group_of_the_shell_is_empty() {
        let home = RcHome::new("echo $$ > \"$HOME/shell.pid\"\nsleep 600\n");
        for shell in shells() {
            let started = std::time::Instant::now();
            let result =
                probe_login_shell_with(&home.options(Some(&shell), Duration::from_secs(2))).await;
            let elapsed = started.elapsed();
            assert_eq!(result.unwrap_err(), ProbeError::Timeout, "{shell:?}");
            assert!(
                elapsed >= Duration::from_millis(1900) && elapsed < Duration::from_secs(4),
                "{shell:?}: {elapsed:?}"
            );
            let pgid = home.read_pid("shell.pid");
            assert!(
                group_is_empty(pgid).await,
                "{shell:?}: the group {pgid} has a live process"
            );
        }
    }

    #[tokio::test]
    async fn a_daemon_that_keeps_stdout_open_does_not_hold_the_probe() {
        let home = RcHome::new(concat!(
            "/bin/sleep 30 &\n",
            "echo $! > \"$HOME/daemon.pid\"\n",
            "export AICHATROOMS_PROBE_TEST=daemon-ok\n",
        ));
        for shell in shells() {
            let started = std::time::Instant::now();
            let (vars, _) =
                probe_login_shell_with(&home.options(Some(&shell), Duration::from_secs(10)))
                    .await
                    .unwrap();
            let elapsed = started.elapsed();
            assert!(elapsed < Duration::from_secs(1), "{shell:?}: {elapsed:?}");
            assert_eq!(get(&vars, "AICHATROOMS_PROBE_TEST"), Some("daemon-ok"));

            // The probe did not kill the daemon. The test stops it.
            let daemon = platform::facts(home.read_pid("daemon.pid"))
                .unwrap_or_else(|| panic!("{shell:?}: the daemon is alive after the probe"));
            assert!(platform::signal(&daemon.identity(), Signal::Kill));
        }
    }

    #[tokio::test]
    async fn with_no_shell_variable_the_probe_uses_the_shell_of_the_account() {
        let account = platform::account_shell().unwrap();
        let home = RcHome::new("export AICHATROOMS_PROBE_TEST=account-ok\n");
        let mut options = home.options(None, Duration::from_secs(10));
        for shell_var in [None, Some(OsString::new())] {
            options.shell_var = shell_var;
            let (vars, report) = probe_login_shell_with(&options).await.unwrap();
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

        // Stand-in shells: one exits with no output, one prints with no end.
        for (name, body) in [
            ("quiet", "#!/bin/sh\necho junk\nexit 0\n"),
            ("endless", "#!/bin/sh\nexec /usr/bin/yes\n"),
        ] {
            let shell = home.path().join(name);
            std::fs::write(&shell, body).unwrap();
            std::fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            let result =
                probe_login_shell_with(&home.options(Some(&shell), Duration::from_secs(10))).await;
            assert_eq!(result.unwrap_err(), ProbeError::NoMarkers, "{name}");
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
