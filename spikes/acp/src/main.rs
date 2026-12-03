//! Spike binary for the gemini CLI. Throwaway (PRD 13, M0).
//!
//! This is the empty spike. It only runs the preflight. Issues #13 to #17 add
//! the real steps and record their results in `docs/drivers.md`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    spike_harness::preflight("gemini", "gemini", "SPIKE_GEMINI_BIN").await?;
    println!("No spike steps yet. See issues #13 to #17.");
    Ok(())
}
