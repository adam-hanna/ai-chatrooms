//! Drivers: the adapters between the supervisor and the headless protocol of
//! each vendor CLI (PRD 5, "Components"; PRD 6).
//!
//! This module will hold the driver trait (PRD 6.1), a scripted `FakeDriver` for
//! tests, and one file for each provider: `claude.rs` and `codex.rs`. Provider
//! specific code belongs here or in `providers.json`. Model names never go in
//! Rust source.
