//! The flag check (`docs/design.md`, section 6, "Flag check").
//!
//! Stub of wave 0 (#56). Issue #58 writes the body.

/// The flags of `required` that `help_text` does not declare, without
/// `undeclared`.
///
/// The stub of wave 0 fails closed: it reports each flag of `required` that is
/// not in `undeclared` as missing.
pub fn missing_flags(_help_text: &str, required: &[&str], undeclared: &[&str]) -> Vec<String> {
    required
        .iter()
        .filter(|flag| !undeclared.contains(flag))
        .map(|flag| (*flag).to_owned())
        .collect()
}
