//! The failure modes of the login-shell probe, as test cases (issue #33).
//!
//! Each case runs a real shell (`zsh`, `bash`, `dash`) as an interactive
//! login shell with throwaway rc files. The rc files of the user are never
//! read and never changed:
//!
//! - zsh gets `ZDOTDIR=<throwaway directory>` and reads `.zshrc` from it.
//! - bash and dash get `HOME=<throwaway directory>` and read `.bash_profile`
//!   or `.profile` from it. Only the probe shell gets this `HOME`.
//!
//! All keys in the rc files are fake (`sk-INVALID-spike-33`).

use std::{
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::probe::{self, ProbeEnv, ProbeError, ProbeSpec, ShellSource};

pub const FAKE_KEY: &str = "sk-INVALID-spike-33";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    NotApplicable,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verdict::Pass => "pass",
            Verdict::Fail => "FAIL",
            Verdict::NotApplicable => "not applicable",
        })
    }
}

#[derive(Debug, Clone)]
pub struct CaseResult {
    /// 1 to 7 are the failure modes of the issue. 8 is "probe and API keys".
    pub id: u8,
    pub name: &'static str,
    pub shell: String,
    pub verdict: Verdict,
    /// Facts for the log. No value of a variable of the user.
    pub detail: String,
}

impl fmt::Display for CaseResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "case {} ({}) [{}]: {}. {}",
            self.id, self.name, self.shell, self.verdict, self.detail
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zsh,
    Bash,
    Dash,
}

impl Kind {
    /// The kind of a shell, from its file name.
    pub fn of(shell: &Path) -> Option<Kind> {
        match shell.file_name()?.to_str()? {
            "zsh" => Some(Kind::Zsh),
            "bash" => Some(Kind::Bash),
            "dash" => Some(Kind::Dash),
            _ => None,
        }
    }

    fn rc_file(self) -> &'static str {
        match self {
            Kind::Zsh => ".zshrc",
            Kind::Bash => ".bash_profile",
            Kind::Dash => ".profile",
        }
    }

    fn dir_var(self) -> &'static str {
        match self {
            Kind::Zsh => "ZDOTDIR",
            Kind::Bash | Kind::Dash => "HOME",
        }
    }
}

/// One shell to test, with a label for the log.
#[derive(Debug, Clone)]
pub struct Shell {
    pub label: String,
    pub path: PathBuf,
    pub kind: Kind,
}

/// The shells on this machine that the cases use.
pub fn shells() -> Vec<Shell> {
    [
        ("zsh", "/bin/zsh", Kind::Zsh),
        ("bash (system)", "/bin/bash", Kind::Bash),
        ("bash (Homebrew)", "/opt/homebrew/bin/bash", Kind::Bash),
        ("dash", "/bin/dash", Kind::Dash),
    ]
    .into_iter()
    .filter(|(_, path, _)| Path::new(path).exists())
    .map(|(label, path, kind)| Shell {
        label: label.into(),
        path: path.into(),
        kind,
    })
    .collect()
}

/// Make the throwaway directory of one case, write the rc file, and return
/// the probe specification.
fn spec(work: &Path, shell: &Shell, case: &str, rc: &str) -> (ProbeSpec, PathBuf) {
    let dir = work.join(format!(
        "{}-{case}",
        shell.label.replace([' ', '(', ')'], "")
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("make the case directory");
    std::fs::write(dir.join(shell.kind.rc_file()), rc).expect("write the rc file");
    let spec = ProbeSpec::new(&shell.path)
        .set(shell.kind.dir_var(), dir.as_os_str())
        .set("SPIKE33_DIR", dir.as_os_str());
    (spec, dir)
}

fn result(id: u8, name: &'static str, shell: &Shell, pass: bool, detail: String) -> CaseResult {
    CaseResult {
        id,
        name,
        shell: shell.label.clone(),
        verdict: if pass { Verdict::Pass } else { Verdict::Fail },
        detail,
    }
}

fn has(env: &ProbeEnv, name: &str, value: &str) -> bool {
    env.get(name).is_some_and(|v| v == value)
}

fn err_detail(e: &ProbeError) -> String {
    format!("the probe failed: {e}")
}

/// Case 1: the rc file prints a banner and a clear-screen escape.
pub fn case_banner(work: &Path, shell: &Shell) -> CaseResult {
    let rc = "printf '\\033[2J\\033[H'\necho 'Welcome. This is a banner with = signs: A=1 B=2'\nexport SPIKE33_CASE=banner\n";
    let (spec, _) = spec(work, shell, "banner", rc);
    let (pass, detail) = match probe::run(&spec) {
        Ok(env) => (
            has(&env, "SPIKE33_CASE", "banner") && env.get("PATH").is_some() && env.junk_before > 0,
            format!(
                "{} banner bytes before the marker, {} variables, PATH present: {}",
                env.junk_before,
                env.vars.len(),
                env.get("PATH").is_some()
            ),
        ),
        Err(e) => (false, err_detail(&e)),
    };
    result(1, "rc files print other text", shell, pass, detail)
}

/// Case 2: a value holds the marker text.
pub fn case_marker_in_value(work: &Path, shell: &Shell) -> CaseResult {
    // The rc file cannot know a random marker. So this case fixes the marker
    // and gives it to the rc file in a variable.
    let marker = "__SPIKE33_FIXED_MARKER__";
    let rc = "export SPIKE33_TRICK=\"$SPIKE33_MARK\"\nexport SPIKE33_AFTER=1\n";
    let (mut spec, _) = spec(work, shell, "marker", rc);
    spec.marker = Some(marker.into());
    let spec = spec.set("SPIKE33_MARK", marker);
    let (pass, detail) = match probe::run_raw(&spec) {
        Ok((env, raw)) => {
            let naive = probe::parse_naive_count(&raw.bytes, &raw.marker).unwrap_or(0);
            let underscore = env.get("_").is_some_and(|v| v == marker);
            (
                has(&env, "SPIKE33_TRICK", marker)
                    && env.get("PATH").is_some()
                    && naive < env.vars.len(),
                format!(
                    "{} variables with the rule \"closing marker after a NUL\". A parser that stops at the second marker gets {naive}. The shell exported `_=<marker>` by itself: {underscore}",
                    env.vars.len()
                ),
            )
        }
        Err(e) => (false, err_detail(&e)),
    };
    result(2, "a marker inside a value", shell, pass, detail)
}

/// Case 3: the rc file hangs. The probe stops at the timeout and kills the
/// process group of the shell.
pub fn case_hung_rc(work: &Path, shell: &Shell) -> CaseResult {
    let timeout = Duration::from_secs(2);
    let (spec, _) = spec(work, shell, "hung", "sleep 611\n");
    let started = Instant::now();
    let outcome = probe::run(&spec.timeout(timeout));
    let took = started.elapsed();
    let (pass, detail) = match outcome {
        Err(ProbeError::Timeout { shell_pid, .. }) => {
            // Give the kernel a moment to remove the killed processes.
            std::thread::sleep(Duration::from_millis(200));
            let empty = probe::group_is_empty(shell_pid);
            (
                empty && took < timeout + Duration::from_secs(2),
                format!(
                    "timeout after {} ms (limit {} ms). The process group of the shell is empty after the kill: {empty}. The caller keeps its own environment",
                    took.as_millis(),
                    timeout.as_millis()
                ),
            )
        }
        Ok(env) => (false, format!("no timeout: {env:?}")),
        Err(e) => (false, err_detail(&e)),
    };
    result(3, "a slow or hung rc file", shell, pass, detail)
}

/// Case 4: the rc file starts a daemon that keeps the stdout pipe open.
pub fn case_daemon_holds_pipe(work: &Path, shell: &Shell) -> CaseResult {
    let rc = "(nohup sh -c 'echo $$ > \"$SPIKE33_DIR/daemon.pid\"; exec sleep 612' &)\nexport SPIKE33_CASE=daemon\n";
    let (spec, dir) = spec(work, shell, "daemon", rc);
    let started = Instant::now();
    let outcome = probe::run(&spec);
    let took = started.elapsed();

    let pid_file = dir.join("daemon.pid");
    let mut daemon: Option<u32> = None;
    for _ in 0..50 {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            daemon = Some(pid);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let alive = daemon.is_some_and(probe::pid_is_alive);
    // Stop the daemon of this test. It is a `sleep` that this case started.
    if let Some(pid) = daemon {
        // SAFETY: the pid comes from the file that the daemon of this case
        // wrote a moment ago.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    let (pass, detail) = match outcome {
        Ok(env) => (
            has(&env, "SPIKE33_CASE", "daemon") && alive && took < Duration::from_secs(8),
            format!(
                "the probe returned after {} ms with {} variables. The daemon was alive and held the pipe at that time: {alive}",
                took.as_millis(),
                env.vars.len()
            ),
        ),
        Err(e) => (false, err_detail(&e)),
    };
    result(4, "a daemon keeps the pipe open", shell, pass, detail)
}

/// Case 5: the interactive shell runs in its own session, with no
/// controlling terminal. It then cannot stop the app with SIGTTIN.
pub fn case_own_session(work: &Path, shell: &Shell) -> CaseResult {
    let rc = "export SPIKE33_TTY=\"$(ps -o tty= -p $$ | tr -d ' ')\"\n";
    let (spec, _) = spec(work, shell, "session", rc);
    // SAFETY: `getsid` only reads.
    let own_sid = unsafe { libc::getsid(0) };
    let (pass, detail) = match probe::run(&spec) {
        Ok(env) => {
            let tty = env
                .get("SPIKE33_TTY")
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_default();
            let new_session = env.shell_sid == env.shell_pid as i32 && env.shell_sid != own_sid;
            (
                new_session && tty == "??",
                format!(
                    "the shell is the leader of a new session: {new_session}. Terminal of the shell (`ps -o tty=`): {tty:?}. This process has a controlling terminal: {}",
                    probe::has_controlling_tty()
                ),
            )
        }
        Err(e) => (false, err_detail(&e)),
    };
    result(
        5,
        "interactive shell from a background app (SIGTTIN)",
        shell,
        pass,
        detail,
    )
}

/// Case 6: `SHELL` is not set. The shell comes from the account record.
pub fn case_shell_unset(work: &Path) -> CaseResult {
    let name = "SHELL not set";
    let (path, source) = match probe::user_shell(None) {
        Ok(found) => found,
        Err(e) => {
            return CaseResult {
                id: 6,
                name,
                shell: "account shell".into(),
                verdict: Verdict::Fail,
                detail: e,
            };
        }
    };
    let label = format!("account shell {}", path.display());
    let Some(kind) = Kind::of(&path) else {
        return CaseResult {
            id: 6,
            name,
            shell: label,
            verdict: Verdict::NotApplicable,
            detail:
                "`getpwuid` gave the shell, but the cases have rc files only for zsh, bash and dash"
                    .into(),
        };
    };
    let shell = Shell { label, path, kind };
    let (spec, _) = spec(work, &shell, "noshell", "export SPIKE33_CASE=noshell\n");
    let (pass, detail) = match probe::run(&spec.remove("SHELL")) {
        Ok(env) => (
            source == ShellSource::Passwd
                && shell.path.is_absolute()
                && has(&env, "SPIKE33_CASE", "noshell"),
            format!(
                "`getpwuid` gave the shell. The probe ran with `SHELL` removed and read {} variables. `SHELL` is in the result: {}",
                env.vars.len(),
                env.get("SHELL").is_some()
            ),
        ),
        Err(e) => (false, err_detail(&e)),
    };
    result(6, name, &shell, pass, detail)
}

/// Case 7: no value goes into a log.
pub fn case_no_values_in_logs(work: &Path, shell: &Shell) -> CaseResult {
    let rc = format!("export SPIKE33_SECRET={FAKE_KEY}\n");
    let (spec, _) = spec(work, shell, "values", &rc);
    let (pass, detail) = match probe::run(&spec) {
        Ok(env) => {
            let text = format!("{env:?} {}", env.summary());
            let leaked = text.contains(FAKE_KEY) || text.contains("INVALID");
            (
                has(&env, "SPIKE33_SECRET", FAKE_KEY) && !leaked,
                format!(
                    "the probe read the fake secret. The log text of the result holds the value: {leaked}. Log text: {env:?}"
                ),
            )
        }
        Err(e) => (false, err_detail(&e)),
    };
    result(7, "values in logs", shell, pass, detail)
}

/// The names of the variables that a child process gets, read with
/// `/usr/bin/env` in the child. The child gets exactly `vars`.
pub fn child_env_names(vars: &[(OsString, OsString)]) -> Vec<String> {
    let output = Command::new("/usr/bin/env")
        .env_clear()
        .envs(vars.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .output()
        .expect("run /usr/bin/env");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_string()))
        .collect()
}

/// Case 8: an rc file exports API keys. The app must remove the route
/// variables after the probe, not before it.
pub fn case_api_keys(work: &Path, shell: &Shell, route_vars: &[&str]) -> CaseResult {
    let exported = ["ANTHROPIC_API_KEY", "CODEX_API_KEY", "OPENAI_API_KEY"];
    let rc: String = exported
        .iter()
        .map(|name| format!("export {name}={FAKE_KEY}\n"))
        .collect();
    let (mut spec, _) = spec(work, shell, "keys", &rc);
    // "Remove before the probe": the shell starts with no route variable.
    for name in route_vars {
        spec = spec.remove(name);
    }
    let (pass, detail) = match probe::run(&spec) {
        Ok(env) => {
            let back: Vec<&str> = exported
                .iter()
                .copied()
                .filter(|name| env.get(name).is_some())
                .collect();
            let child = child_env_names(&env.for_child(route_vars));
            let left: Vec<&String> = child
                .iter()
                .filter(|name| route_vars.contains(&name.as_str()))
                .collect();
            (
                back.len() == exported.len()
                    && left.is_empty()
                    && child.iter().any(|n| n == "PATH"),
                format!(
                    "removal before the probe is not sufficient: the rc file put back {back:?}. After the removal that follows the probe, a child process has these route variables: {left:?} ({} variables in total)",
                    child.len()
                ),
            )
        }
        Err(e) => (false, err_detail(&e)),
    };
    result(8, "probe and API keys", shell, pass, detail)
}

/// Run all cases. `work` is a throwaway directory. `route_vars` is the list
/// of the harness (`spike_harness::env::all_api_key_vars`).
pub fn run_all(work: &Path, route_vars: &[&str]) -> Vec<CaseResult> {
    let mut results = Vec::new();
    for shell in shells() {
        if shell.kind == Kind::Dash {
            // dash is not a login shell of a user on macOS. It is here for
            // the two cases that depend on how a shell prints: vibe-code saw
            // the marker inside `_` with dash.
            results.push(case_banner(work, &shell));
            results.push(case_marker_in_value(work, &shell));
            continue;
        }
        results.push(case_banner(work, &shell));
        results.push(case_marker_in_value(work, &shell));
        results.push(case_hung_rc(work, &shell));
        results.push(case_daemon_holds_pipe(work, &shell));
        results.push(case_own_session(work, &shell));
        results.push(case_no_values_in_logs(work, &shell));
        results.push(case_api_keys(work, &shell, route_vars));
    }
    results.push(case_shell_unset(work));
    results.sort_by_key(|r| r.id);
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agentrooms-spike33-cases-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn check(results: &[CaseResult]) {
        for r in results {
            println!("{r}");
        }
        let failed: Vec<String> = results
            .iter()
            .filter(|r| r.verdict == Verdict::Fail)
            .map(|r| r.to_string())
            .collect();
        assert!(failed.is_empty(), "failed cases:\n{}", failed.join("\n"));
    }

    fn unix_shells() -> Vec<Shell> {
        shells()
            .into_iter()
            .filter(|s| s.kind != Kind::Dash)
            .collect()
    }

    #[test]
    fn zsh_and_bash_are_tested_on_macos() {
        if cfg!(target_os = "macos") {
            let kinds: Vec<Kind> = shells().iter().map(|s| s.kind).collect();
            assert!(kinds.contains(&Kind::Zsh));
            assert!(kinds.contains(&Kind::Bash));
        }
    }

    #[test]
    fn case_1_banner() {
        let dir = work("1");
        check(
            &shells()
                .iter()
                .map(|s| case_banner(&dir, s))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_2_marker_in_value() {
        let dir = work("2");
        check(
            &shells()
                .iter()
                .map(|s| case_marker_in_value(&dir, s))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_3_hung_rc() {
        let dir = work("3");
        check(
            &unix_shells()
                .iter()
                .map(|s| case_hung_rc(&dir, s))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_4_daemon_holds_pipe() {
        let dir = work("4");
        check(
            &unix_shells()
                .iter()
                .map(|s| case_daemon_holds_pipe(&dir, s))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_5_own_session() {
        let dir = work("5");
        check(
            &unix_shells()
                .iter()
                .map(|s| case_own_session(&dir, s))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_6_shell_unset() {
        let dir = work("6");
        check(&[case_shell_unset(&dir)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_7_no_values_in_logs() {
        let dir = work("7");
        check(
            &unix_shells()
                .iter()
                .map(|s| case_no_values_in_logs(&dir, s))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn case_8_api_keys() {
        let dir = work("8");
        let route = spike_harness::env::all_api_key_vars();
        check(
            &unix_shells()
                .iter()
                .map(|s| case_api_keys(&dir, s, &route))
                .collect::<Vec<_>>(),
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
