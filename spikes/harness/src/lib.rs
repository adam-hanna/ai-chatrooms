//! Shared code for the M0 spikes (PRD 13). Throwaway. This is not product code.
//!
//! - [`env`]: the API-key variables that the harness removes from each child.
//! - [`child`]: start a CLI with piped stdio, exchange one JSON value per line,
//!   log each line, kill the process.
//! - [`fixture`]: record the raw output of one real CLI turn for parser tests.

pub mod child;
pub mod env;
pub mod fixture;

pub use child::{Child, ChildSpec, Line};

/// The start of each spike binary: find the CLI, print its version, and print
/// the names of the API-key variables that the harness removes. Each spike
/// issue replaces the body of its `main` and keeps this first step.
///
/// `env_override` names a variable that holds the path of the CLI, for example
/// `SPIKE_CLAUDE_BIN`. Without it, the harness finds `default_program` on `PATH`.
pub async fn preflight(
    cli: &str,
    default_program: &str,
    env_override: &str,
) -> anyhow::Result<std::path::PathBuf> {
    use anyhow::Context;
    let program = std::env::var_os(env_override)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| default_program.into());
    let version = child::cli_version(&program).await.with_context(|| {
        format!(
            "cannot run `{} --version`. Install the {cli} CLI, or set {env_override} to its path",
            program.display()
        )
    })?;
    println!("cli: {cli}");
    println!("program: {}", program.display());
    println!("version: {version}");
    println!(
        "api-key variables in this shell (names only): {:?}",
        env::api_key_vars_in_parent()
    );
    println!(
        "api-key variables removed from each child: {:?}",
        env::all_api_key_vars()
    );
    Ok(program)
}

/// Milliseconds since the Unix epoch. Used for log timestamps.
pub fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
