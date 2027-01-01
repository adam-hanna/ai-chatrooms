//! What the desktop app and the phone app share about remote access
//! (`docs/design-phone.md`, section 4.1).
//!
//! One crate, so that the two apps cannot have two answers to one question:
//! the shape of a frame, the rule of a command for a phone, the six digits of
//! a pairing, or when a device key is made. The desktop crate depends on it.
//! The phone crate depends only on it, never on the desktop crate.
//!
//! The crate has no Tauri type, no type of `ai_chatrooms` and no provider
//! name. It knows a command by its name and its arguments as JSON.
//! `tests/architecture.rs` of the desktop crate checks these rules. Its only
//! network code is the phone side in [`client`], on `iroh`.
//!
//! - [`wire`]: the frames, the framing, the limits, the close codes, the time
//!   limits and the version range (sections 6.5 and 7).
//! - [`surface`]: the rule of each command and each event for a phone
//!   (section 5).
//! - [`pairing`]: the pairing text of the QR code, the pairing frames, the six
//!   digits and the clean-up of a phone name (section 8.1).
//! - [`identity`]: the trait of a key store and the rule "make a key only
//!   when the store says none, never replace a key that cannot be read"
//!   (section 9.4).
//! - [`view`]: the types that the UI sees (section 9.1), with TypeScript
//!   bindings.
//! - [`sample`]: one sample of each frame and each constant, for the
//!   snapshot of section 7.5.
//! - [`hex`]: lowercase hex, for keys, secrets and hashes.
//! - [`client`]: the phone side of the protocol: dial, try again, call,
//!   events and pairing, with the connection and the clock behind traits
//!   (sections 6.3, 6.4, 7 and 8).
//! - [`paired`]: the list of computers of a phone.

pub mod client;
pub mod hex;
pub mod identity;
pub mod paired;
pub mod pairing;
pub mod sample;
pub mod surface;
pub mod view;
pub mod wire;
