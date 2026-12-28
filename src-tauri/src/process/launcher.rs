//! The watched launcher: a child that dies with the core, and an identity
//! that the core reads before the program runs (`docs/design.md`, section
//! 6, "Watched launcher"; issue #141).
//!
//! The login-shell probe of `cli_env` starts its shell through it. The probe
//! is not a recorded child (owner decision, issue #141): it must keep each
//! daemon of an rc file. The CLI runs of a refresh are recorded children of
//! `ProcessSpawner`. The program starts as `/bin/sh -c '<script>' sh
//! <program> <args>`, in a new session, with stdin a pipe from the core. The
//! script waits for `go <its pid>`, starts a watcher that kills its own
//! process group when the pipe gives end of file (the core died), and then
//! runs the program with `exec`, so the pid and the start time stay the
//! same. Each signal of this module goes through
//! `platform.rs` with an identity or with the handle that is not reaped (I2).

use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};
use tokio::time::Instant;

use super::group;
use super::platform::{self, IdentityCheck, ProcessIdentity};
use super::stop::{Graceful, StopTarget, stop_tree};

/// After a kill, the time that a caller waits for the program to exit.
pub(crate) const KILL_WAIT: Duration = Duration::from_secs(1);

/// When the leader exited and another process keeps the output open, the
/// time to wait for the rest of the output.
pub(crate) const PIPE_GRACE: Duration = Duration::from_millis(500);

/// The interval of the check that the leader still runs.
pub(crate) const LEADER_POLL: Duration = Duration::from_millis(100);

/// The interval of the check that the leader still runs, during a stop.
const STOP_POLL: Duration = Duration::from_millis(2);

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
pub(crate) struct Launcher {
    command: Command,
}

impl Launcher {
    /// The launcher of `program`, in a new session (`setsid`), with a piped
    /// stdin and `kill_on_drop`. The watcher kills its own process group,
    /// which thus is never the group of the core. No signal of the terminal
    /// of the core reaches the program, and an interactive shell cannot stop
    /// the core.
    pub(crate) fn new(program: &Path) -> Self {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(WATCHED_LAUNCHER)
            .arg("sh")
            .arg(program)
            .stdin(Stdio::piped())
            .kill_on_drop(true);
        platform::new_session(&mut command);
        // The program is not a part of the app: it gets no library and no
        // folder of the package (an AppImage).
        for (name, value) in platform::own_package_env_changes() {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        if let Some(dir) = platform::own_package_start_dir() {
            command.current_dir(dir);
        }
        Self { command }
    }

    pub(crate) fn arg(&mut self, arg: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.command.arg(arg);
        self
    }

    pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.command.args(args);
        self
    }

    pub(crate) fn env(
        &mut self,
        name: impl AsRef<std::ffi::OsStr>,
        value: impl AsRef<std::ffi::OsStr>,
    ) -> &mut Self {
        self.command.env(name, value);
        self
    }

    pub(crate) fn env_remove(&mut self, name: impl AsRef<std::ffi::OsStr>) -> &mut Self {
        self.command.env_remove(name);
        self
    }

    pub(crate) fn stdout(&mut self, stdout: Stdio) -> &mut Self {
        self.command.stdout(stdout);
        self
    }

    pub(crate) fn stderr(&mut self, stderr: Stdio) -> &mut Self {
        self.command.stderr(stderr);
        self
    }

    /// The names of the variables that the launcher removes from the
    /// environment of the program, in order of the name.
    #[cfg(test)]
    pub(crate) fn removed_variables(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .command
            .as_std()
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Starts the launcher, reads its identity while it waits for `go`, and
    /// sends `go` only when it leads a group that is not the group of the
    /// core. Each failure ends the launcher before the program starts.
    ///
    /// # Errors
    ///
    /// A text for the log: the start failed, or the identity was not found
    /// or not valid (with the exit status of the launcher).
    pub(crate) async fn spawn(mut self) -> Result<Watched, String> {
        // The spawn lock: no pipe of another spawn (the watchdog pipe, the
        // stdout of an agent or of a CLI run) leaks into the launcher between
        // the two calls that make a pipe on macOS.
        let spawned = {
            let _guard = super::watchdog::spawn_lock();
            self.command.spawn()
        };
        let mut child = spawned.map_err(|error| format!("cannot start /bin/sh: {error}"))?;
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
pub(crate) struct Watched {
    pub(crate) child: Child,
    /// The identity of the launcher, which is the program after its `exec`.
    pub(crate) leader: ProcessIdentity,
    watch: Option<ChildStdin>,
}

impl Watched {
    /// Tells if the program is gone or a zombie. A process in the middle of
    /// an `exec` also has no facts: a caller treats a short "gone" as no
    /// exit.
    pub(crate) fn exited(&self) -> bool {
        platform::check(&self.leader) != IdentityCheck::Same
    }

    /// Tells the watcher to exit with no kill: the program and the processes
    /// of its group may outlive the core. An error (the watcher is gone) is
    /// not a problem.
    pub(crate) async fn release(&mut self) {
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
    /// `wait`: `stop_tree` then finds no tree and refuses the group. Thus
    /// the stop waits until the leader no longer runs, and then signals the
    /// group through the handle that is not reaped until the group is empty
    /// (`group::kill_group_after_leader`, as `ChildControl` does, I1). This
    /// also stops a member that forks during the stop, and a member whose
    /// watcher is gone. The close of the watch pipe then makes the watcher,
    /// if it still lives, kill the rest of the group from inside it
    /// (`kill -KILL 0`).
    pub(crate) async fn stop(&mut self) -> Option<ExitStatus> {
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
        // The child is not reaped yet, so its pid is still its own. A child
        // that already exited is a zombie, and the kill has no effect.
        let _ = self.child.start_kill();
        // A program that exited is a zombie until `wait`, and `stop_tree`
        // then cannot check its group. The handle that is not reaped is the
        // identity of the group (I2): when the leader no longer runs, signal
        // the rest of the group with it until the group is empty.
        group::kill_group_after_leader(&self.child, Some(KILL_WAIT), STOP_POLL).await;
        drop(self.watch.take());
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
pub(crate) struct GoneSince(Option<Instant>);

impl GoneSince {
    /// Records one check. True when each check since `PIPE_GRACE` ago found
    /// the leader gone.
    pub(crate) fn exited(&mut self, gone: bool, now: Instant) -> bool {
        if !gone {
            self.0 = None;
            return false;
        }
        let since = *self.0.get_or_insert(now);
        now.duration_since(since) >= PIPE_GRACE
    }

    /// How long each check found the leader gone, up to `now`. `None` when
    /// the last check found it.
    pub(crate) fn gone_for(&self, now: Instant) -> Option<Duration> {
        self.0.map(|since| now.duration_since(since))
    }
}

/// The exit status as text for the log: `code N` or `signal N`.
pub(crate) fn describe(status: ExitStatus) -> String {
    match (status.code(), platform::exit_signal(&status)) {
        (Some(code), _) => format!("code {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        (None, None) => "unknown".to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::process::Stdio;

    use tokio::io::AsyncWriteExt;

    use super::*;
    use crate::process::platform::Signal;

    /// Waits until `path` holds a pid and a newline, and reads it.
    pub(crate) async fn wait_for_pid(path: &Path) -> u32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = read_pid(path) {
                return pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no pid in {}",
                path.display()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The pid in `path`, when the file holds a pid and a newline.
    pub(crate) fn read_pid(path: &Path) -> Option<u32> {
        std::fs::read_to_string(path)
            .ok()
            .filter(|text| text.ends_with('\n'))
            .and_then(|text| text.trim().parse().ok())
    }

    /// The processes that a test started. Drop kills each one that is still
    /// the same process, so that a failed test leaves no orphan.
    #[derive(Default)]
    pub(crate) struct Started(Vec<ProcessIdentity>);

    impl Started {
        /// Records the live process `pid` and returns its identity.
        pub(crate) fn record(&mut self, pid: u32) -> ProcessIdentity {
            self.try_record(pid)
                .unwrap_or_else(|| panic!("the process {pid} is not alive"))
        }

        /// Records the process `pid` and returns its identity. `None` when
        /// the process is not alive.
        pub(crate) fn try_record(&mut self, pid: u32) -> Option<ProcessIdentity> {
            let identity = platform::facts(pid)?.identity();
            self.0.push(identity);
            Some(identity)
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

    #[tokio::test]
    async fn the_watched_launcher_kills_the_program_when_the_core_dies() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        // A stand-in core: a process that holds the write end of the pipe to
        // the launcher and sends it `go`. Its death closes the pipe, as the
        // death of the core does.
        let home = tempfile::tempdir().unwrap();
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
        let core = started.record(wait_for_pid(&core_pid).await);
        let child = started.record(wait_for_pid(&child_pid).await);
        assert!(platform::signal(&core, Signal::Kill));
        assert!(is_gone(&child).await, "the program outlived the core");
        let _ = tokio::time::timeout(Duration::from_secs(3), outer.wait()).await;
    }

    #[tokio::test]
    async fn exported_shell_functions_do_not_replace_the_builtins_of_the_launcher() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        // bash, which is `/bin/sh` on macOS, imports `BASH_FUNC_<name>%%`. A
        // `read` that returns at once would end the launcher before `go`, and
        // a `kill` that does nothing would keep the watcher from its kill.
        let mut launcher = Launcher::new(Path::new("/bin/echo"));
        launcher
            .arg("ran")
            .env("BASH_FUNC_read%%", "() { return 0; }")
            .env("BASH_FUNC_kill%%", "() { return 0; }")
            .stdout(Stdio::piped());
        let mut watched = launcher.spawn().await.unwrap();
        let mut stdout = watched.child.stdout.take().unwrap();
        let mut text = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut stdout, &mut text)
            .await
            .unwrap();
        let status = tokio::time::timeout(Duration::from_secs(5), watched.child.wait())
            .await
            .unwrap()
            .unwrap();
        watched.release().await;
        assert_eq!(text, "ran\n");
        assert!(status.success(), "{status:?}");
    }

    #[tokio::test]
    async fn a_released_watch_keeps_the_program_and_a_stop_ends_it() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        let mut launcher = Launcher::new(Path::new("/bin/sleep"));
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

    /// The live processes of the group `pgid`, with no zombie.
    fn group_members(pgid: u32) -> Vec<platform::ProcessFacts> {
        platform::all_processes()
            .into_iter()
            .filter(|process| process.pgid == pgid)
            .collect()
    }

    /// A program that forks 100 `sleep 2` in its group, as `FORK_LOOP` of
    /// `tests/process_cleanup.rs` does.
    const FORK_LOOP: &str =
        "echo ready; i=0; while [ $i -lt 100 ]; do /bin/sleep 2 & i=$((i+1)); done; wait";

    /// A stop while the program forks: a process that the program forks
    /// during the stop must not survive (#138, #141). The count of rounds is
    /// `AICHATROOMS_DROP_ROUNDS` (default 50). One group signal with no
    /// repeat leaves a member in about 1 of 10 stops.
    #[tokio::test]
    async fn a_stop_while_the_program_forks_leaves_no_process_in_its_group() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        use tokio::io::AsyncBufReadExt;
        let rounds: u32 = std::env::var("AICHATROOMS_DROP_ROUNDS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(50);
        let mut started = Started::default();
        for round in 0..rounds {
            let mut launcher = Launcher::new(Path::new("/bin/sh"));
            launcher.arg("-c").arg(FORK_LOOP).stdout(Stdio::piped());
            let mut watched = launcher.spawn().await.unwrap();
            started.0.push(watched.leader);
            let stdout = watched.child.stdout.take().unwrap();
            let mut line = String::new();
            tokio::io::BufReader::new(stdout)
                .read_line(&mut line)
                .await
                .unwrap();
            assert_eq!(line.trim(), "ready");
            let pgid = watched.leader.pid;
            watched.stop().await;
            // A survivor is a `sleep 2`: check now and once more after a
            // short time, well inside its 2 s.
            for check in 0..2 {
                let members = group_members(pgid);
                assert!(
                    members.is_empty(),
                    "round {round}, check {check}: the group {pgid} has {} live members",
                    members.len()
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    /// The program kills its watcher, starts a job in its group and exits.
    /// The close of the watch pipe then kills nothing, and `stop_tree`
    /// refuses the group of a zombie. Only the group signal through the
    /// handle stops the job.
    #[tokio::test]
    async fn a_stop_kills_a_group_job_also_when_the_watcher_is_gone() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let job_file = dir.path().join("job");
        let program = format!(
            "/bin/sleep 600 & echo $! > '{}'; exit 3",
            job_file.display()
        );
        let mut launcher = Launcher::new(Path::new("/bin/sh"));
        launcher.arg("-c").arg(&program);
        let mut watched = launcher.spawn().await.unwrap();
        let mut started = Started::default();
        let job = started.record(wait_for_pid(&job_file).await);
        let leader = watched.leader;
        // The leader exited: it is a zombie until the stop reaps it.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while platform::facts(leader.pid).is_some() {
            assert!(std::time::Instant::now() < deadline, "the program runs");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Kill the watcher: each live member of the group but the job.
        let watchers: Vec<_> = group_members(leader.pid)
            .into_iter()
            .filter(|process| process.pid != job.pid)
            .map(|process| process.identity())
            .collect();
        assert!(!watchers.is_empty(), "no watcher in the group");
        for watcher in &watchers {
            assert!(platform::signal(watcher, Signal::Kill));
            assert!(is_gone(watcher).await);
        }
        assert_eq!(platform::check(&job), IdentityCheck::Same);
        let status = watched.stop().await;
        assert_eq!(status.and_then(|status| status.code()), Some(3));
        assert!(
            is_gone(&job).await,
            "the job of the group survived the stop"
        );
    }

    #[tokio::test]
    async fn the_launcher_starts_nothing_without_the_go_line_of_its_own_pid() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        let home = tempfile::tempdir().unwrap();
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
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no watched launcher");
            return;
        }
        // The program runs `exec` three times. The core reads the identity of
        // the parked launcher, before any `exec` of the program.
        for _ in 0..40 {
            let mut launcher = Launcher::new(Path::new("/bin/sh"));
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
}
