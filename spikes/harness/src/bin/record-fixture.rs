//! Record one real CLI run as a fixture. A person runs this by hand for each
//! tested CLI version. It spends one real turn. See the README.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};
use spike_harness::{
    ChildSpec,
    child::cli_version,
    fixture::{self, Recording},
};

const USAGE: &str = "\
Usage:
  record-fixture --cli <name> --program <path> [--prompt <text>] [--out <dir>]
                 [--timeout <seconds>] -- <arguments for the CLI>...

  --cli      A short name for the directory: claude, codex, gemini.
  --program  The CLI to run.
  --prompt   Text to write to the stdin of the CLI. Prompts go on stdin.
  --out      The fixtures directory. Default: fixtures
  --timeout  Kill the CLI after this time. Default: 300
";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let (options, cli_args) = args.split_at(split);
    let cli_args: Vec<String> = cli_args.iter().skip(1).cloned().collect();

    let (mut cli, mut program, mut prompt) = (None, None, None);
    let mut out = PathBuf::from("fixtures");
    let mut timeout = 300u64;
    let mut it = options.iter();
    while let Some(option) = it.next() {
        let value = it
            .next()
            .with_context(|| format!("{option} needs a value\n\n{USAGE}"))?;
        match option.as_str() {
            "--cli" => cli = Some(value.clone()),
            "--program" => program = Some(PathBuf::from(value)),
            "--prompt" => prompt = Some(value.clone()),
            "--out" => out = PathBuf::from(value),
            "--timeout" => timeout = value.parse().context("--timeout needs a number")?,
            other => bail!("unknown option {other}\n\n{USAGE}"),
        }
    }
    let cli = cli.with_context(|| USAGE.to_string())?;
    let program = program.with_context(|| USAGE.to_string())?;

    let version = cli_version(&program).await?;
    let dir = fixture::record(
        &out,
        Recording {
            cli,
            version: version.clone(),
            spec: ChildSpec::new(&program).args(cli_args),
            stdin: prompt,
            timeout: Duration::from_secs(timeout),
        },
    )
    .await?;
    println!("version: {version}");
    println!("fixture: {}", dir.display());
    println!("Read stdout.jsonl and stderr.txt before you commit. Remove personal data.");
    Ok(())
}
