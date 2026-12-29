//! Spike #18: child process cleanup on macOS. Throwaway. Not product code.
//!
//! One binary with these roles:
//!
//! - `run`, `matrix`, `sweep-demo`: the test runner. It starts the parent,
//!   ends it by one exit path, and reports which processes stay alive.
//! - `parent`: stands in for the core. It starts one agent and then exits by
//!   the path that the test names.
//! - `standin`: stands in for an agent. It starts three grandchildren.
//! - `watchdog`: a helper of the parent. It runs the sweep when the parent
//!   dies.
//! - `wrap`: a wrapper around the agent. It kills the agent when the parent
//!   dies.
//! - `sweep`: the startup sweep on a record file.

mod agents;
mod orchestrate;
mod parent;

use std::{
    collections::HashMap,
    io::Read,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::json;
use spike_cleanup::{
    TOKEN_VAR,
    kill::{self, Scope},
    procs,
    record::Entry,
    trigger::{self, Trigger},
};

const USAGE: &str = "\
spike-cleanup <command>

  matrix [--scopes group,token] [--mechanisms a,b] [--exits a,b]
      Run each mechanism and each exit path with the stand-in agent. No real CLI.
  run --child <standin|standin-eof|claude|claude-turn|codex-app|codex-exec|claude-idle|codex-app-idle>
      --mechanism <none|group|product|watchdog-pipe|watchdog-kqueue|wrapper-ppid|wrapper-pipe|wrapper-kqueue>
      --exit <normal|panic|abort|sigterm|sigkill|kill-agent|kill-group|int-agent|term-agent|close-stdin>
      [--scope <group|tree|token>] [--isolation <group|session|none>]
      [--graceful <int|term>] [--model <name>] [--warmup] [--sweep-after]
      [--record-descendants]
      Run one case. A real CLI child spends one turn of the subscription
      (two with --warmup). The `-idle` children start the CLI and send no turn.
  sweep-demo
      Show the startup sweep: a survivor of a SIGKILL run is killed, and an
      unrelated process with a recorded pid is not.
  sweep --record <file> [--scope <group|tree|token>]
      Run the startup sweep on one record file.

Internal commands: parent, standin, watchdog, wrap.
";

/// `--key value` options, flags, and the words after `--`.
pub struct Args {
    values: HashMap<String, String>,
    flags: Vec<String>,
    pub rest: Vec<String>,
}

const FLAGS: &[&str] = &[
    "--warmup",
    "--sweep-after",
    "--exit-on-eof",
    "--record-descendants",
];

impl Args {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut out = Self {
            values: HashMap::new(),
            flags: Vec::new(),
            rest: Vec::new(),
        };
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if a == "--" {
                out.rest = args[i + 1..].to_vec();
                break;
            }
            if FLAGS.contains(&a.as_str()) {
                out.flags.push(a.clone());
                i += 1;
            } else if a.starts_with("--") {
                let v = args
                    .get(i + 1)
                    .with_context(|| format!("{a} needs a value"))?;
                out.values.insert(a.clone(), v.clone());
                i += 2;
            } else {
                bail!("unexpected argument {a}");
            }
        }
        Ok(out)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn need(&self, key: &str) -> Result<&str> {
        self.get(key).with_context(|| format!("{key} is necessary"))
    }

    pub fn flag(&self, key: &str) -> bool {
        self.flags.iter().any(|f| f == key)
    }
}

pub fn random_hex(bytes: usize) -> Result<String> {
    let mut b = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

pub fn logs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../logs")
}

pub fn parse_graceful(text: Option<&str>) -> Result<Option<(i32, Duration)>> {
    Ok(match text {
        None => None,
        Some("int") => Some((libc::SIGINT, Duration::from_secs(2))),
        Some("term") => Some((libc::SIGTERM, Duration::from_secs(2))),
        Some(other) => bail!("unknown --graceful {other}"),
    })
}

/// Variables that a parent Claude Code session puts in the environment. A
/// normal app does not have them. The names only.
fn nested_env_names() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            name == "CLAUDECODE"
                || name == "AI_AGENT"
                || name == "CLAUDE_PID"
                || name == "CLAUDE_EFFORT"
                || name.starts_with("CLAUDE_CODE_")
        })
        .collect()
}

/// The stand-in agent. It starts three grandchildren and prints their pids:
/// one in its own process group, one that makes a new group (as the tool
/// process of an agent CLI can do), and one that makes a new session
/// (`setsid`). Then it stays alive. It does not exit when its stdin closes,
/// unless `--exit-on-eof` is set.
fn standin(args: &Args) -> Result<()> {
    let same = Command::new("sleep")
        .arg("600")
        .stdin(Stdio::null())
        .spawn()?;
    let own_group = Command::new("sleep")
        .arg("601")
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()?;
    let mut cmd = Command::new("sleep");
    cmd.arg("602").stdin(Stdio::null());
    // SAFETY: `setsid` is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let own_session = cmd.spawn()?;
    println!(
        "{}",
        json!({
            "standin": std::process::id(),
            "same_group": same.id(),
            "own_group": own_group.id(),
            "own_session": own_session.id(),
        })
    );
    let mut sink = Vec::new();
    std::io::stdin().read_to_end(&mut sink).ok();
    if args.flag("--exit-on-eof") {
        return Ok(());
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// The watchdog. The parent starts it in a new session. It waits for the
/// death of the parent and then runs the sweep on the record file.
fn watchdog(args: &Args) -> Result<()> {
    let trig = Trigger::parse(args.need("--trigger")?).context("--trigger")?;
    let parent: i32 = args.need("--parent-pid")?.parse()?;
    let record = PathBuf::from(args.need("--record")?);
    let scope = Scope::parse(args.get("--scope").unwrap_or("token")).context("--scope")?;
    let graceful = parse_graceful(args.get("--graceful"))?;
    eprintln!("watchdog {}: waits for pid {parent}", trig.name());
    trigger::wait_parent_death(trig, parent, 0)?;
    eprintln!("watchdog: the parent is dead. Sweep.");
    for report in kill::sweep(&record, scope, graceful)? {
        eprintln!("watchdog: {report:?}");
    }
    Ok(())
}

/// The wrapper. The parent starts it as the leader of a new process group.
/// It starts the agent in the same group, with the same stdin and stdout.
/// When the parent dies, it kills the agent tree and its own group.
fn wrap(args: &Args) -> Result<()> {
    let trig = Trigger::parse(args.need("--trigger")?).context("--trigger")?;
    let parent: i32 = args.need("--parent-pid")?.parse()?;
    let scope = Scope::parse(args.get("--scope").unwrap_or("token")).context("--scope")?;
    let (program, rest) = args.rest.split_first().context("wrap -- <program> ...")?;
    let me = std::process::id() as i32;
    let info = procs::info(me).context("own process facts")?;
    let entry = Entry {
        token: std::env::var(TOKEN_VAR).unwrap_or_default(),
        pid: Some(me),
        pgid: Some(info.pgid),
        start_sec: Some(info.start_sec),
        start_usec: Some(info.start_usec),
        lstart: None,
        comm: None,
        descendants: Vec::new(),
    };
    let mut child = Command::new(program)
        .args(rest)
        .spawn()
        .with_context(|| format!("start {program}"))?;
    std::thread::spawn(move || {
        // File descriptor 3 is the read end of the pipe, for the pipe trigger.
        if let Err(e) = trigger::wait_parent_death(trig, parent, 3) {
            eprintln!("wrap: trigger failed: {e:#}");
            return;
        }
        eprintln!("wrap: the parent is dead. Kill the agent.");
        let report = kill::terminate(&entry, scope, None, None);
        // Reached only if this process is not the leader of its group.
        eprintln!("wrap: {report:?}");
        std::process::exit(1);
    });
    let status = child.wait()?;
    std::process::exit(status.code().unwrap_or(1));
}

fn sweep(args: &Args) -> Result<()> {
    let record = PathBuf::from(args.need("--record")?);
    let scope = Scope::parse(args.get("--scope").unwrap_or("token")).context("--scope")?;
    let reports = kill::sweep(&record, scope, None)?;
    if reports.is_empty() {
        println!("sweep: no open entry");
    }
    for r in reports {
        println!(
            "sweep: entry {}… leader {:?} identity {:?} group_signalled {} pids_signalled {:?} orphans_of_group {:?} refused {:?}",
            r.token_prefix,
            r.leader,
            r.leader_identity,
            r.group_signalled,
            r.pids_signalled,
            r.orphans_of_group,
            r.refused
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = argv.split_first() else {
        print!("{USAGE}");
        return Ok(());
    };
    let args = Args::parse(rest)?;
    match command.as_str() {
        "standin" => standin(&args),
        "watchdog" => watchdog(&args),
        "wrap" => wrap(&args),
        "sweep" => sweep(&args),
        "parent" => parent::main(&args),
        "run" | "matrix" | "sweep-demo" => {
            // Remove the variables of a parent Claude Code session before the
            // first thread starts. Each child then starts without them.
            let nested = nested_env_names();
            for name in &nested {
                // SAFETY: no other thread exists yet.
                unsafe { std::env::remove_var(name) };
            }
            if !nested.is_empty() {
                println!("removed {} nested-session variables", nested.len());
            }
            match command.as_str() {
                "run" => orchestrate::run(&args),
                "matrix" => orchestrate::matrix(&args),
                _ => orchestrate::sweep_demo(),
            }
        }
        _ => {
            print!("{USAGE}");
            bail!("unknown command {command}");
        }
    }
}
