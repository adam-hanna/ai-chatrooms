//! The parser of one Claude Code session: it turns the stdout lines of the CLI
//! into `DriverEvent` values and internal signals. No process and no I/O.
//!
//! Stub of wave 0 (#56). Issue #61 writes it, tested with the fixtures of
//! `tests/fixtures/claude-<version>/`.
