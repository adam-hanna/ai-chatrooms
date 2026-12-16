//! The factory of the Claude Code driver: `new_factory`, the
//! `ProviderDescriptor` and the credential check (PRD 5 (d), (e); PRD 13;
//! `docs/design.md`, sections 2.2 and 6). M4: the data facts (the names, the
//! login command, the fallback models) come from the catalog entry that
//! `new_factory` takes (`docs/design-m4.md`, section 5.4).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use super::driver::{ClaudeDriver, Limits};
use super::launch::{FLAGS, PROJECT_FILES};
use crate::catalog::ProviderEntry;
use crate::cli_env::AgentEnv;
use crate::cli_env::service::run_check;
use crate::drivers::{
    AgentDriver, Capabilities, CredentialState, DriverContext, DriverFactory, DriverResult,
    ProviderDescriptor,
};
use crate::model::ProviderId;
use crate::process::ProcessSpawner;

/// The ID of the provider.
pub const PROVIDER_ID: &str = "claude";

/// The arguments of the credential check with no turn (`docs/drivers.md`,
/// "Claude Code: login state with no turn").
pub const AUTH_STATUS_ARGS: &[&str] = &["auth", "status", "--json"];

/// The time limit of the credential check. The command takes about 0.1 s.
/// `cli_env` has a longer limit of its own around the whole check.
pub const AUTH_STATUS_LIMIT: Duration = Duration::from_secs(5);

/// The flags that work but that `claude --help` of 2.1.335 does not show as
/// a flag of their own (PRD 13; the vendor CLI reference: "`claude --help`
/// does not list every flag").
///
/// - `--append-system-prompt-file`: tested by spike #4. The help text names
///   it only in the text of `--bare`, and the exact form of that text is not
///   recorded. The check thus does not depend on it.
/// - `--permission-prompt-tool`: tested by spike #7 and by the live checks of
///   #271, not in the help text. M3 passes it on each preset.
pub const UNDECLARED_FLAGS: &[&str] = &["--append-system-prompt-file", "--permission-prompt-tool"];

/// The route variables of Claude Code: each row for Claude Code of
/// `docs/drivers.md`, "Variables to remove", that is confirmed or from the
/// vendor documentation. `CLAUDE_CONFIG_DIR` is not one: it selects the login
/// of the user.
pub const ROUTE_VARIABLES: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
    "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
    "ANTHROPIC_PROFILE",
    "ANTHROPIC_FEDERATION_RULE_ID",
    "ANTHROPIC_ORGANIZATION_ID",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    "CLAUDE_CODE_OAUTH_SCOPES",
    "CLAUDE_CODE_SIMPLE",
    "ANTHROPIC_BEDROCK_BASE_URL",
    "ANTHROPIC_VERTEX_BASE_URL",
    "ANTHROPIC_FOUNDRY_BASE_URL",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_FOUNDRY_AUTH_TOKEN",
    "ANTHROPIC_AWS_API_KEY",
    "AWS_BEARER_TOKEN_BEDROCK",
];

/// The route variables that carry an API key and that the app keeps on the
/// API-key route (`docs/design-m4.md`, section 6.3): `ANTHROPIC_API_KEY`
/// only. `ANTHROPIC_AUTH_TOKEN` and `CLAUDE_CODE_OAUTH_TOKEN` are not
/// supported: signal 2 of a turn (`apiKeySource: "none"`) cannot prove their
/// route. It is the key source that the drivers accept on the key route
/// (`parser::KEY_SOURCE`).
pub const KEY_VARIABLES: &[&str] = &[super::parser::KEY_SOURCE];

/// The descriptor of Claude Code. `cli_env` reads it.
pub fn descriptor() -> ProviderDescriptor {
    ProviderDescriptor {
        id: ProviderId::from(PROVIDER_ID),
        version_args: &["--version"],
        // `required_flags` needs `help_args`: with no help text, each flag
        // counts as missing (PR #85).
        help_args: &["--help"],
        required_flags: FLAGS,
        undeclared_flags: UNDECLARED_FLAGS,
        route_variables: ROUTE_VARIABLES,
        key_variables: KEY_VARIABLES,
        project_files: PROJECT_FILES,
    }
}

/// Makes the factory of the Claude Code driver with its catalog entry.
/// `state.rs` calls it.
pub fn new_factory(entry: ProviderEntry) -> Arc<dyn DriverFactory> {
    new_factory_with_limits(entry, Limits::default())
}

/// The factory with other time limits, for example short limits in a test.
pub fn new_factory_with_limits(entry: ProviderEntry, limits: Limits) -> Arc<dyn DriverFactory> {
    Arc::new(ClaudeFactory {
        descriptor: descriptor(),
        limits,
        fallback_models: entry.fallback_models,
    })
}

struct ClaudeFactory {
    descriptor: ProviderDescriptor,
    limits: Limits,
    /// The fallback model list of the catalog entry. Each driver gets a
    /// copy (`docs/design-m4.md`, section 5.2).
    fallback_models: Vec<crate::drivers::ModelInfo>,
}

#[async_trait]
impl DriverFactory for ClaudeFactory {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn capabilities(&self) -> Capabilities {
        super::driver::claude_capabilities()
    }

    /// `claude auth status --json`, as a recorded child of `spawner`, in
    /// `/`, with the agent environment and [`AUTH_STATUS_LIMIT`]. After the
    /// limit, the stop procedure of `process/` stops the command and each
    /// process that it started (issue #361).
    async fn credential_state(
        &self,
        executable: &Path,
        env: &AgentEnv,
        spawner: &dyn ProcessSpawner,
    ) -> CredentialState {
        let run = run_check(
            spawner,
            &self.descriptor.id,
            executable,
            AUTH_STATUS_ARGS,
            env,
            AUTH_STATUS_LIMIT,
        )
        .await;
        match run {
            Ok(output) => {
                let state = credential_from_status(&output.stdout);
                tracing::debug!(
                    code = ?output.exit.code,
                    state = state.as_str(),
                    "claude: the credential check is complete"
                );
                state
            }
            Err(error) => {
                tracing::warn!(%error, "claude: the credential check failed");
                CredentialState::Unknown
            }
        }
    }

    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        Ok(Box::new(ClaudeDriver::new(
            ctx,
            self.limits.clone(),
            self.fallback_models.clone(),
        )))
    }
}

/// The credential state from the stdout of `claude auth status --json`. It
/// reads `loggedIn` and `authMethod`, never the exit code alone: with no
/// credential the CLI exited with 0 in one spike and with 1 in another
/// (`docs/drivers.md`, "Contradictions between spikes"). The function keeps
/// no value of the output: the output holds the e-mail address.
pub fn credential_from_status(stdout: &[u8]) -> CredentialState {
    let Ok(Value::Object(status)) = serde_json::from_slice::<Value>(stdout) else {
        return CredentialState::Unknown;
    };
    match status.get("loggedIn").and_then(Value::as_bool) {
        Some(false) => return CredentialState::LoginNeeded,
        Some(true) => {}
        None => return CredentialState::Unknown,
    }
    match status.get("authMethod").and_then(Value::as_str) {
        // The subscription login. The value of `subscriptionType` is not
        // read: only that it is present (PRD 12).
        Some("claude.ai")
            if status
                .get("subscriptionType")
                .is_some_and(|plan| !plan.is_null()) =>
        {
            CredentialState::Subscription
        }
        // M4 (`docs/design-m4.md`, section 6.3): only a key in
        // `ANTHROPIC_API_KEY` is a key that the app can prove at each turn.
        // `cli_env` tells a key of the environment from a key of a settings
        // file (the same source) by the environment of the check.
        Some("api_key")
            if status.get("apiKeySource").and_then(Value::as_str)
                == Some(super::parser::KEY_SOURCE) =>
        {
            CredentialState::ApiKey
        }
        // A key of another source, a helper, a token, a cloud provider.
        Some("api_key" | "api_key_helper" | "oauth_token" | "third_party") => {
            CredentialState::OtherCredential
        }
        Some("none") => CredentialState::LoginNeeded,
        _ => CredentialState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_credential_state_comes_from_the_json_fields() {
        let cases: &[(&str, CredentialState)] = &[
            (
                r#"{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"<plan>"}"#,
                CredentialState::Subscription,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"claude.ai"}"#,
                CredentialState::Unknown,
            ),
            (
                r#"{"loggedIn":false,"authMethod":"none","loginExpiresAt":null}"#,
                CredentialState::LoginNeeded,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}"#,
                CredentialState::ApiKey,
            ),
            // M4: each other credential is `OtherCredential`
            // (`docs/design-m4.md`, section 6.3).
            (
                r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"apiKeyHelper"}"#,
                CredentialState::OtherCredential,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key"}"#,
                CredentialState::OtherCredential,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_AUTH_TOKEN"}"#,
                CredentialState::OtherCredential,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"api_key_helper"}"#,
                CredentialState::OtherCredential,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"oauth_token"}"#,
                CredentialState::OtherCredential,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"third_party","apiProvider":"bedrock"}"#,
                CredentialState::OtherCredential,
            ),
            (
                r#"{"loggedIn":true,"authMethod":"something new"}"#,
                CredentialState::Unknown,
            ),
            (r#"{"authMethod":"claude.ai"}"#, CredentialState::Unknown),
            ("Logged in as somebody", CredentialState::Unknown),
            ("[]", CredentialState::Unknown),
            ("", CredentialState::Unknown),
        ];
        for (text, state) in cases {
            assert_eq!(credential_from_status(text.as_bytes()), *state, "{text}");
        }
    }

    #[test]
    fn the_descriptor_lists_each_launch_flag_and_no_login_directory() {
        let descriptor = descriptor();
        assert_eq!(descriptor.required_flags, FLAGS);
        assert!(!descriptor.help_args.is_empty());
        assert!(!descriptor.route_variables.contains(&"CLAUDE_CONFIG_DIR"));
        for key in descriptor.key_variables {
            assert!(descriptor.route_variables.contains(key), "{key}");
        }
        // M4: only `ANTHROPIC_API_KEY` (`docs/design-m4.md`, section 6.3).
        assert_eq!(descriptor.key_variables, ["ANTHROPIC_API_KEY"]);
        // M4: the login command is in the catalog entry.
        let catalog = crate::catalog::builtin().unwrap();
        let entry = catalog.entry(&descriptor.id).unwrap();
        assert!(!entry.login_command.is_empty());
    }
}
