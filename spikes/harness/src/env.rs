//! API-key variables. This file is the one place that lists them.
//!
//! The agents must run on the user's subscription login (PRD 2, D3). Each
//! variable below can move a turn off that login: a key or a token replaces
//! the login, a provider selector or a base URL sends the turn to another
//! service. Thus the harness removes these variables from each child process
//! by default.
//!
//! The list holds the variables that spike #32 tested (`docs/drivers.md`,
//! "Variables to remove"). That section also lists variables that come from
//! the vendor documentation only. They are not here.

/// Variable names, by provider. The values are never read or logged.
pub const API_KEY_VARS: &[(&str, &[&str])] = &[
    (
        "claude",
        &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
        ],
    ),
    // Codex 0.158.0 uses only `CODEX_API_KEY`, and only on `codex exec`. The
    // two others are removed because another version can read them.
    (
        "codex",
        &["CODEX_API_KEY", "OPENAI_API_KEY", "OPENAI_BASE_URL"],
    ),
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
