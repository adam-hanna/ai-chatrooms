//! Spike binary for the claude CLI. Throwaway (PRD 13, M0).
//!
//! This is the empty spike. It only runs the preflight. Issues #3 to #7 add
//! the real steps and record their results in `docs/drivers.md`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    spike_harness::preflight("claude", "claude", "SPIKE_CLAUDE_BIN").await?;
    println!("No spike steps yet. See issues #3 to #7.");
    Ok(())
}
