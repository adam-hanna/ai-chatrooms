//! The parent: it stands in for the core. It starts one agent with one
//! cleanup mechanism, waits until the agent is busy, and then exits by the
//! path that the test names.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::json;
use spike_cleanup::{
    TOKEN_VAR,
    kill::{self, Scope},
    procs,
    record::{self, Entry},
    trigger::Trigger,
};

use crate::{Args, agents, logs_dir, nested_env_names, parse_graceful};

/// The cleanup mechanisms of one run. `none` has no part set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Mech {
    /// The parent kills the process group of the agent in its own exit code:
    /// at a normal exit, in the panic hook, and after SIGTERM.
    group: bool,
    /// A watchdog process runs the sweep when the parent dies.
    watchdog: Option<Trigger>,
    /// A wrapper around the agent kills it when the parent dies.
    wrapper: Option<Trigger>,
}

fn parse_mech(text: &str) -> Result<Mech> {
    let mut mech = Mech::default();
    match text {
        "none" => {}
        "group" => mech.group = true,
        // The recommended combination: the exit code, and the watchdog for
        // the exit paths that run no code.
        "product" => {
            mech.group = true;
            mech.watchdog = Some(Trigger::Pipe);
        }
        other => {
            let (kind, trig) = other.split_once('-').context("--mechanism")?;
            let trig = Trigger::parse(trig).context("--mechanism: unknown trigger")?;
            match kind {
                "watchdog" => mech.watchdog = Some(trig),
                "wrapper" => mech.wrapper = Some(trig),
                _ => bail!("unknown --mechanism {other}"),
            }
        }
    }
    Ok(mech)
}

struct Cleanup {
    entry: Entry,
    scope: Scope,
    graceful: Option<(i32, Duration)>,
    record: PathBuf,
}

static CLEANUP: OnceLock<Cleanup> = OnceLock::new();
static CLEANUP_DONE: AtomicBool = AtomicBool::new(false);
static TERM: AtomicBool = AtomicBool::new(false);

extern "C" fn on_term(_signal: libc::c_int) {
    TERM.store(true, Ordering::SeqCst);
}

/// The exit code of the mechanism `group`. It runs one time.
fn cleanup_now(by: &str) {
    let Some(c) = CLEANUP.get() else { return };
    if CLEANUP_DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let report = kill::terminate(&c.entry, c.scope, c.graceful, None);
    eprintln!("parent: cleanup by {by}: {report:?}");
    record::ended(&c.record, &c.entry.token).ok();
}

/// Runs the cleanup when the main function unwinds.
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        cleanup_now("drop guard");
    }
}

pub fn main(args: &Args) -> Result<()> {
    let mech = parse_mech(args.need("--mechanism")?)?;
    let scope = Scope::parse(args.get("--scope").unwrap_or("group")).context("--scope")?;
    let exit = args.need("--exit")?.to_string();
    let isolation = args.get("--isolation").unwrap_or("group").to_string();
    let record_file = PathBuf::from(args.need("--record")?);
    let token = args.need("--token")?.to_string();
    let name = args.get("--name").unwrap_or("case").to_string();
    let graceful = parse_graceful(args.get("--graceful"))?;
    let rundir = PathBuf::from(args.need("--rundir")?);
    let kind = args.need("--child")?;
    let opts = agents::Opts {
        kind: kind.trim_end_matches("-idle").to_string(),
        idle: kind.ends_with("-idle"),
        model: args.get("--model").map(str::to_string),
        mcp_url: args.get("--mcp-url").map(str::to_string),
        workdir: rundir.join("work"),
        rundir: rundir.clone(),
        warmup: args.flag("--warmup"),
    };
    let me = std::process::id();
    let exe = std::env::current_exe()?;
    std::fs::create_dir_all(logs_dir()).ok();
    let log = |suffix: &str| -> Result<File> {
        let path = logs_dir().join(format!("cleanup-{name}-{suffix}"));
        File::create(&path).with_context(|| format!("create {}", path.display()))
    };

    // The watchdog starts before the agent, in a new session, so that a
    // signal to the group of the parent does not reach it.
    let mut watchdog_pid = None;
    let mut watchdog_stdin = None;
    if let Some(trig) = mech.watchdog {
        let mut cmd = Command::new(&exe);
        cmd.args(["watchdog", "--trigger", trig.name()])
            .args(["--parent-pid", &me.to_string()])
            .arg("--record")
            .arg(&record_file)
            .args(["--scope", scope.name()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(log("watchdog.stderr")?);
        if let Some(g) = args.get("--graceful") {
            cmd.args(["--graceful", g]);
        }
        // SAFETY: `setsid` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().context("start the watchdog")?;
        // The write end of the pipe. Rust sets close-on-exec on it, so no
        // other child gets a copy. It stays open until this process dies.
        watchdog_stdin = child.stdin.take();
        watchdog_pid = Some(child.id());
    }

    let plan = agents::plan(&opts)?;
    let mut cmd = match mech.wrapper {
        Some(trig) => {
            let mut c = Command::new(&exe);
            c.args(["wrap", "--trigger", trig.name()])
                .args(["--parent-pid", &me.to_string()])
                .args(["--scope", scope.name(), "--"])
                .arg(&plan.program);
            c
        }
        _ => Command::new(&plan.program),
    };
    cmd.args(&plan.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log("agent.stderr")?);
    if let Some(cwd) = &plan.cwd {
        cmd.current_dir(cwd);
    }
    // The subscription login: remove the API-key variables (the list of the
    // harness) and the variables of a parent Claude Code session.
    for var in spike_harness::env::vars_to_remove(&[]) {
        cmd.env_remove(var);
    }
    for var in nested_env_names() {
        cmd.env_remove(var);
    }
    cmd.env(TOKEN_VAR, &token);
    match isolation.as_str() {
        "group" => {
            cmd.process_group(0);
        }
        "session" => {
            // SAFETY: `setsid` is async-signal-safe.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        "none" => {}
        other => bail!("unknown --isolation {other}"),
    }
    // The pipe for the wrapper: the wrapper gets the read end as file
    // descriptor 3. The write end has close-on-exec and stays in the parent.
    let mut pipe_write = None;
    if mech.wrapper == Some(Trigger::Pipe) {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: plain system calls on descriptors that this code owns.
        unsafe {
            if libc::pipe(fds.as_mut_ptr()) != 0 {
                bail!("pipe failed");
            }
            libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
            let read_end = fds[0];
            cmd.pre_exec(move || {
                if read_end == 3 {
                    libc::fcntl(3, libc::F_SETFD, 0);
                } else if libc::dup2(read_end, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        pipe_write = Some(fds);
    }

    // Record the intent before the start, and the process directly after it.
    record::spawning(&record_file, &token)?;
    let mut child = cmd
        .spawn()
        .with_context(|| format!("start {}", plan.program.display()))?;
    let agent_pid = child.id() as i32;
    let entry = record::started(&record_file, &token, agent_pid)?;
    if let Some(fds) = pipe_write {
        // SAFETY: the parent does not need the read end.
        unsafe { libc::close(fds[0]) };
    }

    let _guard = if mech.group {
        CLEANUP
            .set(Cleanup {
                entry: entry.clone(),
                scope,
                graceful,
                record: record_file.clone(),
            })
            .ok();
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            cleanup_now("panic hook");
            default_hook(info);
        }));
        // SAFETY: the handler only stores to an atomic value.
        unsafe {
            libc::signal(
                libc::SIGTERM,
                on_term as extern "C" fn(libc::c_int) as libc::sighandler_t,
            );
        }
        Some(Guard)
    } else {
        None
    };

    // Read the stdout of the agent in a thread. Raw lines go to `logs/`.
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take().context("stdout of the agent")?;
    let (tx, rx) = mpsc::channel::<String>();
    let mut raw = log("agent.jsonl")?;
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            writeln!(raw, "{line}").ok();
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let marker = plan.marker;
    let found = || {
        let mut list = procs::tree(agent_pid);
        list.extend(procs::with_env(TOKEN_VAR, &token));
        list.iter().any(|p| procs::command(p.pid).contains(marker))
    };
    let facts = match agents::drive(&opts, &mut stdin, &rx, &found) {
        Ok(facts) => facts,
        Err(e) => {
            // Do not leave an agent alive after a failed start.
            let report = kill::terminate(&entry, Scope::Token, None, None);
            eprintln!("parent: the agent did not become busy. Killed: {report:?}");
            record::ended(&record_file, &token).ok();
            return Err(e);
        }
    };
    if opts.kind != "standin" {
        // Let the shell of the tool start its command.
        std::thread::sleep(Duration::from_millis(1500));
    }
    if args.flag("--record-descendants") {
        // The product does this at each tool event and at an interval.
        let count = record::descendants(&record_file, &token, agent_pid)?;
        eprintln!("parent: recorded {count} descendants");
    }
    println!(
        "READY {}",
        json!({"agent_pid": agent_pid, "watchdog_pid": watchdog_pid, "facts": facts})
    );

    // Wait for the test runner. It takes a snapshot of the process tree
    // first.
    let mut go = String::new();
    std::io::stdin().lock().read_line(&mut go).ok();

    let acted = |what: &str| {
        println!("ACTED {what}");
        let mut sink = Vec::new();
        std::io::stdin().lock().read_to_end(&mut sink).ok();
    };
    match exit.as_str() {
        "normal" => {
            if mech.group {
                cleanup_now("normal exit");
                child.wait().ok();
            }
        }
        "panic" => panic!("spike: a panic in the parent"),
        "abort" => std::process::abort(),
        "sigterm" | "sigkill" => loop {
            std::thread::sleep(Duration::from_millis(20));
            if TERM.load(Ordering::SeqCst) {
                cleanup_now("SIGTERM handler");
                std::process::exit(143);
            }
        },
        // The cases below are not exit paths. The parent does one action on
        // the agent and stays alive, so that the test runner can see what
        // the children of the agent do.
        "kill-agent" | "int-agent" | "term-agent" => {
            let signal = match exit.as_str() {
                "kill-agent" => libc::SIGKILL,
                "int-agent" => libc::SIGINT,
                _ => libc::SIGTERM,
            };
            // The parent holds the handle of this child and did not reap it.
            // Thus the pid is still the pid of the agent.
            // SAFETY: a signal to the direct child of this process.
            unsafe { libc::kill(agent_pid, signal) };
            acted(&exit);
        }
        "kill-group" => {
            let sent = kill::signal_group(
                agent_pid,
                entry.start_sec.unwrap_or(0),
                entry.start_usec.unwrap_or(0),
                libc::SIGKILL,
            );
            acted(&format!("kill-group sent={sent}"));
        }
        "close-stdin" => {
            stdin.take();
            acted(&exit);
        }
        other => bail!("unknown --exit {other}"),
    }
    drop(watchdog_stdin);
    drop(stdin);
    Ok(())
}
