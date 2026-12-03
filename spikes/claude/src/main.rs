//! Spike binary for the claude CLI. Throwaway (PRD 13, M0).
//!
//! Issue #3: session lifecycle. The results are in `docs/drivers.md`,
//! "Claude Code", "Session lifecycle (#3)". The README tells how to run each
//! subcommand.
//!
//! Each subcommand except `env`, `newdir` and `list` spends real turns on the
//! subscription login.

mod list;
mod run;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

const USAGE: &str = "\
Usage: spike-claude <command> [options]

Commands that spend no turn:
  env                 Print the names of the nested-session variables.
  newdir              Make a throwaway git directory and print its path.
  list --dir <dir>    List the sessions of one working directory.

Commands that spend real turns (subscription login):
  turn        One process for one turn. Prompt on stdin, then EOF.
  per-turn    Three turns, one process per turn (--session-id, then --resume).
  long-lived  Several turns on one process (--input-format stream-json).
  fixture     Record one turn with the harness recorder.

Options:
  --dir <dir>            Working directory of the child. Necessary.
  --prompt <text>        A prompt. Repeat it for `long-lived`.
  --session-id <uuid>    Pass --session-id. The value `new` makes a UUID.
  --resume <id-or-path>  Pass --resume.
  --partial              Pass --include-partial-messages.
  --model <name>         Default: haiku
  --effort <level>       Default: low
  --arg <value>          One more argument for the CLI. Repeat it.
  --name <text>          A name for the log file.
  --shape <s>            long-lived: the user message shape for all turns:
                         string, blocks or full. Default: one of each in turn.
  --idle-secs <n>        long-lived: wait time between turns. Default: 3
  --wait-init-secs <n>   long-lived: wait for output before the first message.
  --kill-after-deltas <n>     SIGKILL after n text deltas (needs --partial).
  --kill-after-tool-ms <ms>   SIGKILL this long after the first tool_use.
  --kill-after-ms <ms>        SIGKILL this long after the start.
  --kill-idle                 long-lived: SIGKILL after the last turn.

Environment:
  SPIKE_CLAUDE_BIN=<path>      The CLI to run.
  SPIKE_KEEP_NESTED_ENV=1      Do not remove the nested-session variables.
";

/// A `claude` process that this binary starts from inside a Claude Code
/// session inherits variables of that session. A normal app does not have
/// them. This binary removes them from its own environment before it starts
/// a thread, so each child starts without them. Names only are printed.
fn nested_env_names() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            name == "CLAUDECODE"
                || name == "AI_AGENT"
                || name == "CLAUDE_PID"
                || name == "CLAUDE_EFFORT"
                || name.starts_with("CLAUDE_CODE_")
        })
        .collect();
    names.sort();
    names
}

#[derive(Debug, Default, Clone)]
pub struct Opts {
    pub dir: Option<PathBuf>,
    pub prompts: Vec<String>,
    pub session_id: Option<String>,
    pub resume: Option<String>,
    pub partial: bool,
    pub model: String,
    pub effort: String,
    pub extra: Vec<String>,
    pub name: Option<String>,
    pub shape: Option<String>,
    pub idle_secs: u64,
    pub wait_init_secs: u64,
    pub kill_after_deltas: Option<usize>,
    pub kill_after_tool_ms: Option<u64>,
    pub kill_after_ms: Option<u64>,
    pub kill_idle: bool,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Self> {
        let mut o = Opts {
            model: "haiku".into(),
            effort: "low".into(),
            idle_secs: 3,
            ..Opts::default()
        };
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            match flag.as_str() {
                "--partial" => o.partial = true,
                "--kill-idle" => o.kill_idle = true,
                _ => {
                    let v = it
                        .next()
                        .with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?
                        .clone();
                    match flag.as_str() {
                        "--dir" => o.dir = Some(PathBuf::from(v)),
                        "--prompt" => o.prompts.push(v),
                        "--session-id" => {
                            o.session_id = Some(if v == "new" { run::uuid_v4()? } else { v })
                        }
                        "--resume" => o.resume = Some(v),
                        "--model" => o.model = v,
                        "--effort" => o.effort = v,
                        "--arg" => o.extra.push(v),
                        "--name" => o.name = Some(v),
                        "--shape" => o.shape = Some(v),
                        "--idle-secs" => o.idle_secs = v.parse()?,
                        "--wait-init-secs" => o.wait_init_secs = v.parse()?,
                        "--kill-after-deltas" => o.kill_after_deltas = Some(v.parse()?),
                        "--kill-after-tool-ms" => o.kill_after_tool_ms = Some(v.parse()?),
                        "--kill-after-ms" => o.kill_after_ms = Some(v.parse()?),
                        other => bail!("unknown option {other}\n\n{USAGE}"),
                    }
                }
            }
        }
        Ok(o)
    }

    /// The working directory of the child. It must not be in this repository,
    /// because the child would load the `CLAUDE.md` of this project.
    pub fn dir(&self) -> Result<PathBuf> {
        let dir = self.dir.clone().context("--dir is necessary")?;
        let dir = dir
            .canonicalize()
            .with_context(|| format!("no directory {}", dir.display()))?;
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        if let Ok(repo) = repo.canonicalize()
            && dir.starts_with(&repo)
        {
            bail!("--dir is in this repository. Use `spike-claude newdir`.");
        }
        Ok(dir)
    }
}

fn main() -> Result<()> {
    // Remove the nested-session variables before the runtime starts a thread.
    let nested = nested_env_names();
    let keep = std::env::var_os("SPIKE_KEEP_NESTED_ENV").is_some();
    if !keep {
        for name in &nested {
            // SAFETY: no other thread exists yet.
            unsafe { std::env::remove_var(name) };
        }
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main(nested, keep))
}

async fn async_main(nested: Vec<String>, keep: bool) -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().cloned() else {
        print!("{USAGE}");
        return Ok(());
    };
    let opts = Opts::parse(&args[1..])?;

    println!("nested-session variables found (names only): {nested:?}");
    println!(
        "nested-session variables {}",
        if keep {
            "kept (SPIKE_KEEP_NESTED_ENV)"
        } else {
            "removed from each child"
        }
    );

    match command.as_str() {
        "env" => Ok(()),
        "newdir" => {
            println!("dir: {}", run::newdir()?.display());
            Ok(())
        }
        "list" => list::list(&opts.dir()?),
        "turn" | "per-turn" | "long-lived" | "fixture" => {
            let program = spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
            match command.as_str() {
                "turn" => run::turn(&program, &opts).await.map(|_| ()),
                "per-turn" => run::per_turn(&program, &opts).await,
                "long-lived" => run::long_lived(&program, &opts).await,
                _ => run::fixture(&program, &opts).await,
            }
        }
        other => bail!("unknown command {other}\n\n{USAGE}"),
    }
}
