//! Spike binary for the codex CLI. Throwaway (PRD 13, M0).
//!
//! This is the empty spike. It only runs the preflight. Issues #8 to #12 add
//! the real steps and record their results in `docs/drivers.md`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    spike_harness::preflight("codex", "codex", "SPIKE_CODEX_BIN").await?;
    println!("No spike steps yet. See issues #8 to #12.");
    Ok(())
}
