//! The Codex driver (PRD 6.2, column Codex).
//!
//! `protocol.rs` and `parser.rs` are the pure part (issue #62). `server.rs`,
//! `driver.rs` and `factory.rs` are the process part (issue #67). Only
//! `state.rs` names the factory outside `drivers/`.

pub mod driver;
pub mod factory;
pub mod parser;
pub mod protocol;
pub mod server;
