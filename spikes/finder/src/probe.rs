//! The login-shell environment probe (PRD 5, "Agent process environment", (a)).
//!
//! A GUI app does not get the environment of the user's shell. The probe runs
//! the shell one time as an interactive login shell and reads its environment:
//!
//! ```text
//! $SHELL -l -i -c "printf '%s' MARK; /usr/bin/env -0; printf '%s' MARK"
//! ```
//!
//! Rules, from vibe-code `shellenv.rs` (`docs/reference/vibe-code/app.md`,
//! section 3):
//!
//! - Read only the bytes between the two markers. The rc files can print
//!   other text.
//! - The closing marker counts only directly after a NUL. A value can contain
//!   the marker text.
//! - Stop at the closing marker, not at end of file. A daemon that an rc file
//!   starts can keep the pipe open.
//! - Apply a timeout. Then the caller uses its own environment.
//! - Start the shell in a new session (`setsid`). An interactive shell can
//!   then not stop the process group of the app with SIGTTIN.
//! - Never log a value. `Debug` of [`ProbeEnv`] prints the count only.

use std::{
    ffi::{CStr, OsStr, OsString},
    fmt,
    io::Read,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// The timeout of vibe-code.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Variables that belong to the probe shell itself. The app does not pass
/// them on to an agent process.
pub const SHELL_INTERNAL_VARS: &[&str] = &["_", "SHLVL", "PWD", "OLDPWD"];

/// Where the shell path came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellSource {
    /// The `SHELL` variable.
    Env,
    /// The account record (`getpwuid`).
    Passwd,
}

/// The shell of the user. `env_shell` is the value of `SHELL`, if it is set.
/// When it is not set or empty, read the shell of the account. There is no
/// fallback to `/bin/sh`: that shell does not read the rc files of the user.
pub fn user_shell(env_shell: Option<OsString>) -> Result<(PathBuf, ShellSource), String> {
    if let Some(shell) = env_shell.filter(|s| !s.is_empty()) {
        return Ok((PathBuf::from(shell), ShellSource::Env));
    }
    passwd_shell()
        .map(|shell| (shell, ShellSource::Passwd))
        .ok_or_else(|| "SHELL is not set and the account record has no shell".to_string())
}

/// `pw_shell` of the current user.
pub fn passwd_shell() -> Option<PathBuf> {
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: the buffers are valid for the call, and `result` points into
    // `pwd` and `buf`, which live until the end of this function.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_shell.is_null() {
        return None;
    }
    // SAFETY: `pw_shell` is a NUL-terminated string in `buf`.
    let shell = unsafe { CStr::from_ptr(pwd.pw_shell) }.to_bytes().to_vec();
    if shell.is_empty() {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(shell)))
}

/// How to run one probe.
#[derive(Clone)]
pub struct ProbeSpec {
    pub shell: PathBuf,
    pub timeout: Duration,
    /// Start the shell in a new session. `false` only in the control
    /// experiment that shows the SIGTTIN stop.
    pub setsid: bool,
    /// A fixed marker. `None` makes a new marker for each run. Only a test
    /// sets this.
    pub marker: Option<String>,
    /// Variables to remove from the environment of the shell.
    pub remove: Vec<String>,
    /// Variables to add to the environment of the shell. Never logged.
    pub set: Vec<(String, OsString)>,
}

impl ProbeSpec {
    pub fn new(shell: impl Into<PathBuf>) -> Self {
        Self {
            shell: shell.into(),
            timeout: DEFAULT_TIMEOUT,
            setsid: true,
            marker: None,
            remove: Vec::new(),
            set: Vec::new(),
        }
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn set(mut self, name: &str, value: impl Into<OsString>) -> Self {
        self.set.push((name.to_string(), value.into()));
        self
    }

    pub fn remove(mut self, name: &str) -> Self {
        self.remove.push(name.to_string());
        self
    }
}

/// The environment that the shell printed.
#[derive(Clone)]
pub struct ProbeEnv {
    pub shell: PathBuf,
    pub vars: Vec<(OsString, OsString)>,
    pub elapsed: Duration,
    /// Bytes that the rc files printed before the opening marker.
    pub junk_before: usize,
    /// Process ID of the shell.
    pub shell_pid: u32,
    /// Session ID of the shell, read while it ran. With `setsid` it is equal
    /// to `shell_pid`.
    pub shell_sid: i32,
    /// `true` when the shell was alive 2 s after the closing marker. The
    /// probe then sent SIGKILL to the shell (not to its process group).
    pub shell_killed: bool,
}

/// Names and counts only. A value never goes into a log through this type.
impl fmt::Debug for ProbeEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ProbeEnv({})", self.summary())
    }
}

impl ProbeEnv {
    /// One line for a log: the shell, the count and the time. No values.
    pub fn summary(&self) -> String {
        format!(
            "shell={} variables={} elapsed_ms={} junk_bytes_before_marker={}",
            self.shell.display(),
            self.vars.len(),
            self.elapsed.as_millis(),
            self.junk_before
        )
    }

    pub fn get(&self, name: &str) -> Option<&OsStr> {
        self.vars
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_os_str())
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .vars
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The variables for an agent process: all the variables of the shell,
    /// minus the variables of the probe shell itself, minus `route_vars`.
    /// The removal of the route variables comes here, after the probe,
    /// because an rc file can export a key.
    pub fn for_child(&self, route_vars: &[&str]) -> Vec<(OsString, OsString)> {
        self.vars
            .iter()
            .filter(|(k, _)| {
                let name = k.to_string_lossy();
                !SHELL_INTERNAL_VARS.contains(&name.as_ref())
                    && !route_vars.contains(&name.as_ref())
            })
            .cloned()
            .collect()
    }
}

/// Why a probe gave no environment. No variant holds output of the shell.
#[derive(Debug)]
pub enum ProbeError {
    /// The shell did not start.
    Spawn(String),
    /// No closing marker came in the timeout. The probe killed the process
    /// group of the shell.
    Timeout {
        elapsed: Duration,
        shell_pid: u32,
        bytes_read: usize,
    },
    /// The shell closed its output with no complete marker pair.
    NoMarkers { bytes_read: usize },
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProbeError::Spawn(e) => write!(f, "the shell did not start: {e}"),
            ProbeError::Timeout {
                elapsed,
                bytes_read,
                ..
            } => write!(
                f,
                "no closing marker in {} ms ({bytes_read} bytes read)",
                elapsed.as_millis()
            ),
            ProbeError::NoMarkers { bytes_read } => write!(
                f,
                "the output ended with no marker pair ({bytes_read} bytes read)"
            ),
        }
    }
}

fn new_marker() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("__AGENTROOMS_ENV_{:x}_{:x}__", std::process::id(), nanos)
}

/// The command that the shell runs. `/usr/bin/env` and not `env`: an alias or
/// a `PATH` entry of the user cannot replace it.
pub fn probe_command(marker: &str) -> String {
    format!("printf '%s' {marker}; /usr/bin/env -0; printf '%s' {marker}")
}

/// The result of [`parse`].
#[derive(Debug, PartialEq)]
pub enum Parsed {
    /// The closing marker is not in the bytes yet.
    Incomplete,
    Done {
        vars: Vec<(OsString, OsString)>,
        junk_before: usize,
    },
}

/// Read the variables between the markers.
///
/// The opening marker is the first occurrence of the marker. The closing
/// marker is the first later occurrence that comes directly after a NUL (or
/// directly after the opening marker, for an empty environment). An
/// occurrence inside a value comes after other bytes, so it does not count.
pub fn parse(bytes: &[u8], marker: &str) -> Parsed {
    let m = marker.as_bytes();
    let Some(open) = find(bytes, m, 0) else {
        return Parsed::Incomplete;
    };
    let start = open + m.len();
    let mut from = start;
    let end = loop {
        let Some(pos) = find(bytes, m, from) else {
            return Parsed::Incomplete;
        };
        if pos == start || bytes[pos - 1] == 0 {
            break pos;
        }
        from = pos + 1;
    };
    let vars = bytes[start..end]
        .split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let eq = entry.iter().position(|b| *b == b'=')?;
            Some((
                OsString::from_vec(entry[..eq].to_vec()),
                OsString::from_vec(entry[eq + 1..].to_vec()),
            ))
        })
        .collect();
    Parsed::Done {
        vars,
        junk_before: open,
    }
}

/// What a parser gets that stops at the second marker anywhere. This is the
/// error that vibe-code recorded. Only the test cases use it, to show that a
/// case sets the trap.
pub fn parse_naive_count(bytes: &[u8], marker: &str) -> Option<usize> {
    let m = marker.as_bytes();
    let open = find(bytes, m, 0)?;
    let start = open + m.len();
    let end = find(bytes, m, start)?;
    Some(
        bytes[start..end]
            .split(|b| *b == 0)
            .filter(|e| e.contains(&b'='))
            .count(),
    )
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// The raw bytes of one probe run, for a test that compares parsers.
pub struct RawProbe {
    pub marker: String,
    pub bytes: Vec<u8>,
}

/// Run the probe.
pub fn run(spec: &ProbeSpec) -> Result<ProbeEnv, ProbeError> {
    run_raw(spec).map(|(env, _)| env)
}

/// Run the probe and also return the bytes that it read.
pub fn run_raw(spec: &ProbeSpec) -> Result<(ProbeEnv, RawProbe), ProbeError> {
    let marker = spec.marker.clone().unwrap_or_else(new_marker);
    let started = Instant::now();

    let mut cmd = Command::new(&spec.shell);
    cmd.args(["-l", "-i", "-c"])
        .arg(probe_command(&marker))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // stderr can hold values (for example with `set -x`). Discard it.
        .stderr(Stdio::null());
    for name in &spec.remove {
        cmd.env_remove(name);
    }
    for (name, value) in &spec.set {
        cmd.env(name, value);
    }
    if spec.setsid {
        // SAFETY: `setsid` is async-signal-safe. The closure runs in the
        // child between fork and exec and touches no memory of the parent.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| ProbeError::Spawn(format!("{}: {e}", spec.shell.display())))?;
    let shell_pid = child.id();
    // `spawn` returns after the exec, so the session ID is final here.
    // SAFETY: `getsid` only reads.
    let shell_sid = unsafe { libc::getsid(shell_pid as libc::pid_t) };

    let mut stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    // The reader thread ends at end of file. When a daemon keeps the pipe
    // open, the thread stays blocked. That is acceptable for one probe at
    // the start of the app.
    std::thread::spawn(move || {
        let mut buf = [0u8; 64 * 1024];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let deadline = started + spec.timeout;
    let mut bytes: Vec<u8> = Vec::new();
    let outcome = loop {
        if let Parsed::Done { vars, junk_before } = parse(&bytes, &marker) {
            break Ok((vars, junk_before));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(true);
        }
        match rx.recv_timeout(left) {
            Ok(chunk) => bytes.extend_from_slice(&chunk),
            Err(mpsc::RecvTimeoutError::Timeout) => break Err(true),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err(false),
        }
    };

    match outcome {
        Ok((vars, junk_before)) => {
            let elapsed = started.elapsed();
            // The shell exits after the last `printf`. Give it 2 s (a slow
            // logout file), then kill the shell only. A daemon that an rc
            // file started stays alive: the user wants it.
            let mut shell_killed = false;
            let reap_deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) if Instant::now() >= reap_deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        shell_killed = true;
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            Ok((
                ProbeEnv {
                    shell: spec.shell.clone(),
                    vars,
                    elapsed,
                    junk_before,
                    shell_pid,
                    shell_sid,
                    shell_killed,
                },
                RawProbe { marker, bytes },
            ))
        }
        Err(timed_out) => {
            if spec.setsid {
                // The shell is the leader of its own process group. Kill the
                // group, so that the command that hangs dies too.
                // SAFETY: the group ID is the pid of a child of this process
                // that is not reaped yet, so the ID cannot belong to another
                // process.
                unsafe {
                    libc::kill(-(shell_pid as libc::pid_t), libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if timed_out {
                Err(ProbeError::Timeout {
                    elapsed: started.elapsed(),
                    shell_pid,
                    bytes_read: bytes.len(),
                })
            } else {
                Err(ProbeError::NoMarkers {
                    bytes_read: bytes.len(),
                })
            }
        }
    }
}

/// `true` when a process group has no live process (`kill(-pgid, 0)` fails
/// with ESRCH).
pub fn group_is_empty(pgid: u32) -> bool {
    // SAFETY: signal 0 sends nothing. It only checks.
    let rc = unsafe { libc::kill(-(pgid as libc::pid_t), 0) };
    rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// `true` when a process is alive.
pub fn pid_is_alive(pid: u32) -> bool {
    // SAFETY: signal 0 sends nothing. It only checks.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// `true` when this process has a controlling terminal.
pub fn has_controlling_tty() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .open("/dev/tty")
        .is_ok()
}

/// Bytes of an `OsStr`, for a comparison.
pub fn os_bytes(s: &OsStr) -> &[u8] {
    s.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(k: &str, v: &str) -> (OsString, OsString) {
        (k.into(), v.into())
    }

    #[test]
    fn parse_reads_only_between_the_markers() {
        let bytes = b"banner\x1b[2J\nMKA=1\0PATH=/bin\0MKbye\n";
        assert_eq!(
            parse(bytes, "MK"),
            Parsed::Done {
                vars: vec![var("A", "1"), var("PATH", "/bin")],
                junk_before: 11,
            }
        );
    }

    #[test]
    fn parse_skips_a_marker_inside_a_value() {
        // The dash case of vibe-code: `_=<marker>` in the middle.
        let bytes = b"MKA=1\0_=MK\0PATH=/bin\0MK";
        // The naive parser stops inside `_` and loses `PATH`.
        assert_eq!(parse_naive_count(bytes, "MK"), Some(2));
        assert_eq!(
            parse(bytes, "MK"),
            Parsed::Done {
                vars: vec![var("A", "1"), var("_", "MK"), var("PATH", "/bin")],
                junk_before: 0,
            }
        );
    }

    #[test]
    fn parse_waits_for_the_closing_marker() {
        assert_eq!(parse(b"junk", "MK"), Parsed::Incomplete);
        assert_eq!(parse(b"MKA=1\0PATH=/b", "MK"), Parsed::Incomplete);
        // A marker inside a value is not the end.
        assert_eq!(parse(b"MKA=1\0_=MK\0", "MK"), Parsed::Incomplete);
    }

    #[test]
    fn parse_accepts_an_empty_environment_and_a_value_with_newlines() {
        assert_eq!(
            parse(b"MKMK", "MK"),
            Parsed::Done {
                vars: vec![],
                junk_before: 0
            }
        );
        assert_eq!(
            parse(b"MKA=line1\nline2=x\0MK", "MK"),
            Parsed::Done {
                vars: vec![var("A", "line1\nline2=x")],
                junk_before: 0
            }
        );
    }

    #[test]
    fn user_shell_prefers_the_variable() {
        let (shell, source) = user_shell(Some("/bin/custom".into())).unwrap();
        assert_eq!(shell, PathBuf::from("/bin/custom"));
        assert_eq!(source, ShellSource::Env);
    }

    #[test]
    fn user_shell_reads_the_account_when_the_variable_is_absent_or_empty() {
        for env_shell in [None, Some(OsString::new())] {
            let (shell, source) = user_shell(env_shell).unwrap();
            assert_eq!(source, ShellSource::Passwd);
            assert!(shell.is_absolute());
            assert!(shell.exists());
        }
    }

    #[test]
    fn debug_and_summary_hold_no_value() {
        let env = ProbeEnv {
            shell: "/bin/zsh".into(),
            vars: vec![var("SECRET", "sk-INVALID-spike-33")],
            elapsed: Duration::from_millis(5),
            junk_before: 0,
            shell_pid: 1,
            shell_sid: 1,
            shell_killed: false,
        };
        assert!(!format!("{env:?}").contains("INVALID"));
        assert!(!env.summary().contains("INVALID"));
        assert!(!format!("{env:?}").contains("SECRET"));
    }

    #[test]
    fn for_child_removes_route_and_shell_variables() {
        let env = ProbeEnv {
            shell: "/bin/zsh".into(),
            vars: vec![
                var("PATH", "/bin"),
                var("_", "/usr/bin/env"),
                var("SHLVL", "1"),
                var("ANTHROPIC_API_KEY", "sk-INVALID-spike-33"),
            ],
            elapsed: Duration::ZERO,
            junk_before: 0,
            shell_pid: 1,
            shell_sid: 1,
            shell_killed: false,
        };
        assert_eq!(
            env.for_child(&["ANTHROPIC_API_KEY"]),
            vec![var("PATH", "/bin")]
        );
    }
}
