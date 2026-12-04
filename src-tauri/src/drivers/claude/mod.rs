//! The Claude Code driver (PRD 6.2, column Claude Code).
//!
//! `protocol.rs` and `parser.rs` are the pure part (issue #61). `launch.rs`,
//! `driver.rs` and `factory.rs` are the process part (issue #66). Only
//! `state.rs` names the factory outside `drivers/`.

pub mod driver;
pub mod factory;
pub mod launch;
pub mod parser;
pub mod protocol;
