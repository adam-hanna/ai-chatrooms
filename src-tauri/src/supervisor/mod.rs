//! The supervisor: one actor for each agent member (PRD 5, "Components"; PRD 8).
//!
//! Each actor owns the driver, the state machine and the turn queue of its
//! member. A member runs one turn at a time. The supervisor is the only code that
//! calls a driver. It is Rust code, not an LLM.
//!
//! Provider names stay out of this module.
