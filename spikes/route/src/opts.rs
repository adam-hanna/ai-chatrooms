//! Command-line options of the spike, and the rules that keep it safe.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};

pub const USAGE: &str = "\
Usage: spike-route <step> [options] [-- <extra CLI arguments>]

Steps that spend no turn:
  claude-status   claude auth status --json
  codex-status    codex login status
  codex-app       codex app-server: initialize, account/read, account/rateLimits/read

Steps that spend one turn on the subscription:
  claude-turn     one turn, one process (add --long-lived for stream-json input)
  codex-exec      one codex exec --json turn
  codex-app --turn

Options:
  --env NAME=VALUE     Set a variable in the child. A key or token variable
                       accepts only a value that contains INVALID.
  --empty-config       Use an empty, throwaway CLAUDE_CONFIG_DIR or CODEX_HOME.
  --config-file NAME=CONTENT
                       Write a file in the throwaway configuration directory.
                       This also sets --empty-config. A file that holds a key
                       must contain INVALID.
  --settings <json>    Claude: write the JSON to a throwaway file, pass --settings.
  --config <key=value> Codex: pass -c <key=value>. Repeatable.
  --long-lived         Claude: stream-json input and an initialize control request.
  --no-turn            Claude, with --long-lived: stop after initialize.
  --turn               Codex app-server: run one turn.
  --bare               Claude: add --bare. The PRD forbids it. Record only.
  --model <name>       The model. Claude default: haiku. Codex default: the user's.
  --timeout <seconds>  Kill the child after this time. Default 90.
  --keep-session-vars  Do not remove the CLAUDECODE and CLAUDE_CODE_* variables.";

#[derive(Debug, Default, PartialEq)]
pub struct Opts {
    pub envs: Vec<(String, String)>,
    pub empty_config: bool,
    pub config_files: Vec<(String, String)>,
    pub settings: Option<String>,
    pub configs: Vec<String>,
    pub long_lived: bool,
    pub no_turn: bool,
    pub turn: bool,
    pub bare: bool,
    pub model: Option<String>,
    pub timeout: Duration,
    pub keep_session_vars: bool,
    pub extra: Vec<String>,
}

/// True if the variable name looks like a credential.
pub fn is_credential_var(name: &str) -> bool {
    let upper = name.to_uppercase();
    ["KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL"]
        .iter()
        .any(|part| upper.contains(part))
}

/// The spike must never send a real key to a vendor. A credential variable
/// gets only a value that is clearly not real.
pub fn check_fake(name: &str, value: &str) -> Result<()> {
    if is_credential_var(name) && !value.contains("INVALID") {
        bail!(
            "{name} is a credential variable. Its value must contain INVALID. Never use a real key."
        );
    }
    Ok(())
}

/// The names of the variables that a parent Claude Code session sets. The
/// spike removes them from its own environment, and thus from each child.
/// `CLAUDE_CONFIG_DIR` is not one of them: it selects the user's login.
pub fn session_vars(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut found: Vec<String> = names
        .filter(|n| n.starts_with("CLAUDE") && n != "CLAUDE_CONFIG_DIR")
        .collect();
    found.sort();
    found
}

/// The CLI program: the override variable, or the name on `PATH`.
pub fn program(override_var: &str, default: &str) -> PathBuf {
    std::env::var_os(override_var)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.into())
}

impl Opts {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut opts = Opts {
            timeout: Duration::from_secs(90),
            ..Opts::default()
        };
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut next = || {
                it.next()
                    .cloned()
                    .with_context(|| format!("{arg} needs a value"))
            };
            match arg.as_str() {
                "--env" => {
                    let pair = next()?;
                    let (name, value) = pair.split_once('=').context("--env needs NAME=VALUE")?;
                    check_fake(name, value)?;
                    opts.envs.push((name.to_string(), value.to_string()));
                }
                "--empty-config" => opts.empty_config = true,
                "--config-file" => {
                    let pair = next()?;
                    let (name, content) = pair
                        .split_once('=')
                        .context("--config-file needs NAME=CONTENT")?;
                    if name.contains('/') || name.contains("..") {
                        bail!("--config-file takes a file name, not a path");
                    }
                    opts.config_files
                        .push((name.to_string(), content.to_string()));
                    opts.empty_config = true;
                }
                "--settings" => opts.settings = Some(next()?),
                "--config" => opts.configs.push(next()?),
                "--long-lived" => opts.long_lived = true,
                "--no-turn" => opts.no_turn = true,
                "--turn" => opts.turn = true,
                "--bare" => opts.bare = true,
                "--model" => opts.model = Some(next()?),
                "--timeout" => opts.timeout = Duration::from_secs(next()?.parse()?),
                "--keep-session-vars" => opts.keep_session_vars = true,
                "--" => {
                    opts.extra = it.cloned().collect();
                    break;
                }
                other => bail!("unknown option `{other}`\n{USAGE}"),
            }
        }
        Ok(opts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Opts> {
        Opts::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_real_looking_key_is_refused() {
        assert!(parse(&["--env", "ANTHROPIC_API_KEY=sk-ant-abc"]).is_err());
        assert!(parse(&["--env", "CLAUDE_CODE_OAUTH_TOKEN=abc"]).is_err());
        assert!(parse(&["--env", "OPENAI_API_KEY=sk-INVALID-spike-32"]).is_ok());
    }

    #[test]
    fn a_variable_that_is_not_a_credential_takes_any_value() {
        let opts = parse(&["--env", "CLAUDE_CODE_USE_BEDROCK=1", "--empty-config"]).unwrap();
        assert_eq!(
            opts.envs,
            vec![("CLAUDE_CODE_USE_BEDROCK".into(), "1".into())]
        );
        assert!(opts.empty_config);
    }

    #[test]
    fn a_config_file_stays_in_the_throwaway_directory() {
        assert!(parse(&["--config-file", "../auth.json={}"]).is_err());
        let opts = parse(&["--config-file", "auth.json={}"]).unwrap();
        assert!(opts.empty_config);
    }

    #[test]
    fn extra_arguments_follow_the_separator() {
        let opts = parse(&["--turn", "--timeout", "5", "--", "--ignore-user-config"]).unwrap();
        assert!(opts.turn);
        assert_eq!(opts.timeout, Duration::from_secs(5));
        assert_eq!(opts.extra, vec!["--ignore-user-config".to_string()]);
    }

    #[test]
    fn session_vars_keep_the_config_directory_variable() {
        let names = [
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CONFIG_DIR",
            "PATH",
        ]
        .map(String::from)
        .into_iter();
        assert_eq!(
            session_vars(names),
            vec!["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"]
        );
    }
}
