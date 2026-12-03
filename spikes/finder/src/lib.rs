//! Spike for issue #33: agent CLIs from a Finder-launched app. Throwaway.
//!
//! - [`probe`]: the login-shell environment probe of vibe-code, in Rust.
//! - [`discover`]: the CLI discovery order (override, `PATH`, fallback paths).
//! - [`cases`]: the failure modes of the probe as test cases. `cargo test`
//!   runs them, and the app bundle runs them again from a GUI start.

pub mod cases;
pub mod discover;
pub mod probe;
