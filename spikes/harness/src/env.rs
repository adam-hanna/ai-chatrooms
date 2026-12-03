//! API-key variables. This file is the one place that lists them.
//!
//! The agents must run on the user's subscription login (PRD 2, D3). Both
//! Claude Code and Codex use a key in place of the login when a key is in the
//! environment (`docs/reference/vibe-code/claude-code.md` and `codex.md`,
//! "Subscription login"). Thus the harness removes these variables from each
//! child process by default.

/// Variable names, by provider. The values are never read or logged.
pub const API_KEY_VARS: &[(&str, &[&str])] = &[
    ("claude", &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]),
    ("codex", &["CODEX_API_KEY", "OPENAI_API_KEY"]),
    // Spike #13 must find the variables that Gemini CLI honours and add them.
    ("gemini", &[]),
];

/// All the variable names that the harness removes.
pub fn all_api_key_vars() -> Vec<&'static str> {
    API_KEY_VARS
        .iter()
        .flat_map(|(_, vars)| vars.iter().copied())
        .collect()
}

/// The names (not the values) of the API-key variables that are set in the
/// environment of this process. A spike prints this list to show what the
/// harness removed.
pub fn api_key_vars_in_parent() -> Vec<&'static str> {
    all_api_key_vars()
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some())
        .collect()
}

/// The names to remove from a child: all API-key variables, minus `keep`.
/// `keep` exists for spike #32, which tests a stray key.
pub fn vars_to_remove(keep: &[String]) -> Vec<&'static str> {
    all_api_key_vars()
        .into_iter()
        .filter(|name| !keep.iter().any(|k| k == name))
        .collect()
}
