//! The checks of the hub: a `NewRoom`, and a `MessageDraft` against its room
//! and roster (PRD 7.1, PRD 9, PRD 11.6). Pure functions, except the check that
//! the repository directory exists.
//!
//! Stub of wave 0 (#56). Issue #59 writes it. The hub actor (#64) is the only
//! caller.
