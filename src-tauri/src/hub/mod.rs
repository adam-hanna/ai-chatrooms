//! The hub: rooms, members, the message log, routing, deliveries and guardrails
//! (PRD 5, "Components"; PRD 7).
//!
//! One task owns all hub mutations. Other code sends requests to it through one
//! channel. No other code writes messages, deliveries or routing rows.
//!
//! Provider names stay out of this module.
