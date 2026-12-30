//! Commands about the providers (`docs/design.md`, section 8.2).
//!
//! M4 (`docs/design-m4.md`, sections 6 and 14.1, issue 3.2):
//! `choose_cli_path`, `clear_cli_path`, `get_provider_settings`,
//! `set_provider_settings` and `set_api_key_fallback` (issue #357), and the
//! `release_key_route` call of
//! `list_providers { refresh: true }`. No command takes a path: the core
//! opens the file panel itself (section 6.5).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.

use std::path::PathBuf;

use tauri::{AppHandle, Manager as _, Runtime, State};

use super::support::{ready, store_error, supervisor_error};

use crate::cli_env::service::{CliPathError, SettingsLock};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
use crate::model::{
    CredentialState, ModelOption, ModelOptions, ProviderId, ProviderSettings, ProviderStatus,
};
use crate::state::{Core, CoreState};
use crate::supervisor::SupervisorError;

/// Returns the status of each provider. With `refresh: true` it finds and
/// checks each CLI again first.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_providers(
    core: State<'_, CoreState>,
    refresh: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    list_providers_with(&*ready(&core, "list_providers").await?, refresh).await
}

/// The body of [`list_providers`]. `refresh: false` returns the statuses of
/// the last refresh and runs nothing. `refresh: true` ("Check again") runs
/// `ProviderService::refresh`, which has its own time limits and sends
/// `providers://changed` (`docs/design.md`, section 6). A click while a
/// refresh runs joins that refresh (`docs/design-m4.md`, section 6.2).
///
/// M4 (section 6.3, "The login comes back"): after a refresh, each provider
/// whose check with the stripped environment gives the subscription gets
/// `release_key_route`. A member of that provider that runs on the key then
/// drops its driver at the first moment with no turn and starts again on the
/// subscription. A driver on the subscription is not touched.
///
/// # Errors
///
/// Returns a [`CommandError`]. The provider service gives no error: a provider
/// that fails a check has a status that says why. A release that does not
/// end in time is logged: the statuses are still the answer, and each actor
/// reads the command when it can.
pub async fn list_providers_with(
    core: &Core,
    refresh: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    const COMMAND: &str = "list_providers";
    tracing::debug!(command = COMMAND, refresh, "command");
    let providers = core.providers();
    if !refresh {
        return Ok(providers.statuses());
    }
    let statuses = providers.refresh().await;
    for status in &statuses {
        if status.credential != CredentialState::Subscription {
            continue;
        }
        if let Err(error) = core
            .supervisors()
            .release_key_route(status.id.clone())
            .await
        {
            // `supervisor_error` logs the failure. The command still answers
            // with the statuses.
            let _ = supervisor_error(COMMAND, error);
        }
    }
    Ok(statuses)
}

/// Returns the models of a provider for the agent form (PRD 6.3, 11.6). With
/// `refresh: true` the supervisor reads them again.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_models(
    core: State<'_, CoreState>,
    provider: ProviderId,
    refresh: bool,
) -> Result<ModelOptions, CommandError> {
    list_models_with(&*ready(&core, "list_models").await?, provider, refresh).await
}

/// The body of [`list_models`]. Only the supervisor calls a driver
/// (`docs/design-m2.md`, section 6.6). M4: the answer has the mark
/// `from_fallback` (`docs/design-m4.md`, section 5.4).
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_models_with(
    core: &Core,
    provider: ProviderId,
    refresh: bool,
) -> Result<ModelOptions, CommandError> {
    const COMMAND: &str = "list_models";
    tracing::debug!(command = COMMAND, provider = %provider, refresh, "command");
    let list = core
        .supervisors()
        .list_models(provider, refresh)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))?;
    Ok(ModelOptions {
        models: list
            .models
            .into_iter()
            .map(|model| ModelOption {
                id: model.id,
                display_name: model.display_name,
                is_default: model.is_default,
                effort_levels: model.effort_levels,
            })
            .collect(),
        from_fallback: list.from_fallback,
    })
}

/// M4: the user chooses the CLI of a provider in a file panel that the core
/// opens (`docs/design-m4.md`, sections 6.2 and 6.5). Returns the path, or
/// `None` when the user cancelled. The command takes no path: the webview
/// never gives the core a program to start.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn choose_cli_path<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
    provider: ProviderId,
) -> Result<Option<String>, CommandError> {
    let core = ready(&core, "choose_cli_path").await?;
    choose_cli_path_with(&core, provider, move || pick_file(&app)).await
}

/// The file panel of the dialog plugin (the Rust side). The webview has no
/// dialog permission. `None` when the user cancelled, or when the plugin is
/// not there (a test runtime).
fn pick_file<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    let dialog = app.try_state::<tauri_plugin_dialog::Dialog<R>>()?;
    dialog
        .file()
        .set_title("Choose the CLI")
        .blocking_pick_file()?
        .into_path()
        .ok()
}

/// The body of [`choose_cli_path`]. `panel` opens the file panel and returns
/// the chosen file; it runs off the async threads (`spawn_blocking`), so a
/// test gives a stand-in panel. The core checks that the file is an
/// executable file, writes `cli.path.<provider id>` and refreshes the
/// statuses (`ProviderService::set_cli_path`).
///
/// # Errors
///
/// Returns a [`CommandError`]: `not_found` for an unknown provider, `invalid`
/// for a file that is not executable or while a panel is open.
pub async fn choose_cli_path_with<F>(
    core: &Core,
    provider: ProviderId,
    panel: F,
) -> Result<Option<String>, CommandError>
where
    F: FnOnce() -> Option<PathBuf> + Send + 'static,
{
    const COMMAND: &str = "choose_cli_path";
    tracing::debug!(command = COMMAND, provider = %provider, "command");
    if core.providers().capabilities(&provider).is_none() {
        return Err(cli_path_error(
            COMMAND,
            CliPathError::UnknownProvider(provider),
        ));
    }
    // One panel at a time. The override variable of a provider still wins
    // over the chosen file: the status then shows `source: override`.
    let Some(_panel) = core.providers().panel() else {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "A file panel is already open.",
        ));
    };
    let chosen = tokio::task::spawn_blocking(panel).await.map_err(|error| {
        tracing::warn!(command = COMMAND, %error, "the file panel failed");
        CommandError::new(ErrorKind::Internal, "the file panel failed")
    })?;
    let Some(path) = chosen else {
        return Ok(None);
    };
    core.providers()
        .set_cli_path(&provider, &path)
        .await
        .map(Some)
        .map_err(|error| cli_path_error(COMMAND, error))
}

/// Maps an error of the CLI path setting.
fn cli_path_error(command: &'static str, error: CliPathError) -> CommandError {
    match error {
        CliPathError::Store(error) => store_error(command, error),
        CliPathError::UnknownProvider(_) => {
            tracing::debug!(command, %error, "the command failed");
            CommandError::new(ErrorKind::NotFound, error.to_string())
        }
        CliPathError::NotExecutable(_) | CliPathError::NotText => {
            tracing::debug!(command, %error, "the command failed");
            CommandError::new(
                ErrorKind::Invalid,
                format!("The chosen file cannot be used as the CLI: {error}."),
            )
        }
    }
}

/// M4: removes the CLI path setting of a provider and refreshes the
/// statuses (section 6.2, "Use automatic").
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn clear_cli_path(
    core: State<'_, CoreState>,
    provider: ProviderId,
) -> Result<(), CommandError> {
    clear_cli_path_with(&*ready(&core, "clear_cli_path").await?, provider).await
}

/// The body of [`clear_cli_path`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn clear_cli_path_with(core: &Core, provider: ProviderId) -> Result<(), CommandError> {
    const COMMAND: &str = "clear_cli_path";
    tracing::debug!(command = COMMAND, provider = %provider, "command");
    core.providers()
        .clear_cli_path(&provider)
        .await
        .map_err(|error| cli_path_error(COMMAND, error))
}

/// M4: the provider settings (decision 1, section 6.3).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_provider_settings(
    core: State<'_, CoreState>,
) -> Result<ProviderSettings, CommandError> {
    get_provider_settings_with(&*ready(&core, "get_provider_settings").await?).await
}

/// The body of [`get_provider_settings`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_provider_settings_with(core: &Core) -> Result<ProviderSettings, CommandError> {
    const COMMAND: &str = "get_provider_settings";
    tracing::debug!(command = COMMAND, "command");
    core.store()
        .provider_settings()
        .await
        .map_err(|error| store_error(COMMAND, error))
}

/// M4: writes the provider settings. For each provider that is off, it
/// calls `SupervisorHandle::release_key_route` and returns after it (section
/// 6.3). Returns the statuses after a refresh. The map replaces the stored
/// one: a provider that the map does not name goes off. It cannot turn an
/// opt-in on: [`set_api_key_fallback`] does that (issue #357).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_provider_settings(
    core: State<'_, CoreState>,
    settings: ProviderSettings,
) -> Result<Vec<ProviderStatus>, CommandError> {
    set_provider_settings_with(&*ready(&core, "set_provider_settings").await?, settings).await
}

/// The body of [`set_provider_settings`] (`docs/design-m4.md`, section 6.3,
/// "The command" and "One change at a time"). It holds the lock of the
/// provider settings (`ProviderService::lock_settings`) from its read to the
/// end of its refresh.
///
/// The rule of issue #357: this command never turns an opt-in on. A map with
/// `true` for a provider whose stored value is not `true` is refused with
/// `invalid` and writes nothing. Only [`set_api_key_fallback`], the explicit
/// action of the user for one provider, turns an opt-in on. A stale map of
/// another caller thus cannot turn a provider on. A `true` that equals the
/// stored value, and each `false` (or a missing entry), is allowed; a
/// provider that the map does not name goes off and is released. The
/// command reads the stored value only when the map has a `true`: a save
/// that turns each provider off works also when the store cannot be read. A
/// failed read with a `true` in the map fails the command and writes
/// nothing.
///
/// Then the steps of [`write_release_refresh`], with each provider that is
/// off in the new settings released.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_provider_settings_with(
    core: &Core,
    settings: ProviderSettings,
) -> Result<Vec<ProviderStatus>, CommandError> {
    const COMMAND: &str = "set_provider_settings";
    tracing::debug!(command = COMMAND, "command");
    let lock = core.providers().lock_settings().await;
    let on: Vec<&ProviderId> = settings
        .api_key_fallback
        .iter()
        .filter(|(_, on)| **on)
        .map(|(provider, _)| provider)
        .collect();
    if !on.is_empty() {
        let stored = lock
            .read()
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        let refused: Vec<&ProviderId> = on
            .into_iter()
            .filter(|provider| {
                !stored
                    .api_key_fallback
                    .get(*provider)
                    .copied()
                    .unwrap_or(false)
            })
            .collect();
        if !refused.is_empty() {
            tracing::debug!(
                command = COMMAND,
                providers = refused.len(),
                "the command failed: the map turns an API-key opt-in on"
            );
            return Err(CommandError::new(
                ErrorKind::Invalid,
                turn_on_refused_text(core, &refused),
            ));
        }
    }
    write_release_refresh(core, COMMAND, lock, &settings, |_| true).await
}

/// M4: turns the opt-in "Use my API key" of one provider on or off
/// (decision 1, section 6.3, issue #357). Returns the statuses after the
/// release (off only) and a refresh.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_api_key_fallback(
    core: State<'_, CoreState>,
    provider: ProviderId,
    on: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    set_api_key_fallback_with(&*ready(&core, "set_api_key_fallback").await?, provider, on).await
}

/// The body of [`set_api_key_fallback`]. Under the lock of the provider
/// settings it reads the stored settings, changes the entry of `provider`
/// only, and then does the steps of [`write_release_refresh`]: off releases
/// the key route of `provider` (also when it was off before, as
/// [`set_provider_settings_with`] does); on releases nothing. The entries of
/// the other providers are the stored ones at the time of the write, so a
/// change of one provider never loses or changes the value of another.
///
/// # Errors
///
/// Returns a [`CommandError`]: `not_found` for an unknown provider (nothing
/// is read or written); a store error when the read fails (nothing is
/// written); `unavailable` when a release did not end in time (the setting
/// is saved).
pub async fn set_api_key_fallback_with(
    core: &Core,
    provider: ProviderId,
    on: bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    const COMMAND: &str = "set_api_key_fallback";
    tracing::debug!(command = COMMAND, provider = %provider, on, "command");
    if core.providers().capabilities(&provider).is_none() {
        tracing::debug!(command = COMMAND, provider = %provider, "the command failed: unknown provider");
        return Err(CommandError::new(
            ErrorKind::NotFound,
            format!("unknown provider {provider}"),
        ));
    }
    let lock = core.providers().lock_settings().await;
    let mut settings = lock
        .read()
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    settings.api_key_fallback.insert(provider.clone(), on);
    write_release_refresh(core, COMMAND, lock, &settings, |id| id == &provider).await
}

/// The text of a refused `set_provider_settings` that turns an opt-in on.
fn turn_on_refused_text(core: &Core, refused: &[&ProviderId]) -> String {
    let statuses = core.providers().statuses();
    let names: Vec<String> = refused
        .iter()
        .map(|provider| {
            statuses
                .iter()
                .find(|status| &status.id == *provider)
                .map_or_else(
                    || provider.to_string(),
                    |status| status.display_name.clone(),
                )
        })
        .collect();
    format!(
        "The settings are not saved: 'Use my API key' is off for {} in the saved settings. \
         Only the toggle of one provider turns it on (set_api_key_fallback).",
        names.join(", ")
    )
}

/// The common steps of the two commands that write the provider settings
/// (`docs/design-m4.md`, section 6.3, "The command"). It holds `lock` until
/// it returns. The order is the guarantee:
///
/// 1. Write the setting. From now on each `ProviderService::ready` reads the
///    new value, so an actor that starts or launches again after this step
///    never gets the key.
/// 2. For each known provider that is off in the new settings and that
///    `release` selects, call `release_key_route` and wait for it (the
///    review of PR #349, P2-1: also when the stored value was off before, so
///    that a retry after a timeout, or a second "off" while the first one
///    waits, returns only after a release). The calls run at the same time.
///    When they return, no turn, compaction, handoff turn or apply step
///    starts on the key. A turn that started before it ends as normal (it
///    was already paid), and its member drops the driver at its end. A
///    release does nothing to a member with no driver or with a driver on
///    the subscription.
/// 3. Refresh the statuses and return them.
///
/// A release that does not end in `Limits::start` gives an `unavailable`
/// error: "The settings are saved. <n> agents did not confirm in time that
/// they stopped using the API key of <providers> ('Use my API key' is off
/// for them); …". It names only the providers whose release was late, so it
/// is true also when the same save turned another provider on (the review
/// of PR #354). The settings stay saved, and each command stays in the
/// inbox of its actor.
async fn write_release_refresh(
    core: &Core,
    command: &'static str,
    lock: SettingsLock<'_>,
    settings: &ProviderSettings,
    release: impl Fn(&ProviderId) -> bool,
) -> Result<Vec<ProviderStatus>, CommandError> {
    lock.write(settings)
        .await
        .map_err(|error| store_error(command, error))?;
    // Phone issue 0.2: the write is done, also when a release below is late.
    core.data_changed(DataPart::Providers);
    let off: Vec<(ProviderId, String)> = core
        .providers()
        .statuses()
        .into_iter()
        .filter(|status| {
            release(&status.id)
                && !settings
                    .api_key_fallback
                    .get(&status.id)
                    .copied()
                    .unwrap_or(false)
        })
        .map(|status| (status.id, status.display_name))
        .collect();
    let releases = off.into_iter().map(|(provider, name)| async move {
        tracing::debug!(
            provider = %provider,
            "the API-key opt-in of a provider is off; its key route is released"
        );
        (name, core.supervisors().release_key_route(provider).await)
    });
    let mut late = Vec::new();
    for (name, result) in futures::future::join_all(releases).await {
        match result {
            Ok(()) => {}
            Err(SupervisorError::Timeout(count)) => late.push((name, count)),
            Err(error) => return Err(supervisor_error(command, error)),
        }
    }
    let statuses = core.providers().refresh_now().await;
    drop(lock);
    if let Some(text) = release_timeout_text(&late) {
        tracing::warn!(
            command,
            providers = late.len(),
            "agents did not confirm the release of the key route in time"
        );
        return Err(CommandError::new(ErrorKind::Unavailable, text));
    }
    Ok(statuses)
}

/// The text of the releases that did not end in time (section 6.3), or
/// `None` when each one ended. `late` holds the display name of each
/// provider whose release was late, with its count of late agents. The text
/// says that the settings are saved, and names only those providers: each
/// one is off in the saved settings, so the text is true also when the same
/// save turned another provider on. Each release goes to each actor, so one
/// stuck actor is late in each release: with more than one late release the
/// count is the largest one, and the text says "At least".
fn release_timeout_text(late: &[(String, usize)]) -> Option<String> {
    let count = late.iter().map(|(_, count)| *count).max()?;
    let names: Vec<&str> = late.iter().map(|(name, _)| name.as_str()).collect();
    let names = match names.as_slice() {
        [] => return None,
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    let (agents, they) = if count == 1 {
        ("agent", "it")
    } else {
        ("agents", "they")
    };
    let count = if late.len() > 1 {
        format!("At least {count}")
    } else {
        count.to_string()
    };
    Some(format!(
        "The settings are saved. {count} {agents} did not confirm in time that {they} stopped \
         using the API key of {names} ('Use my API key' is off for {names}). Each one drops \
         its key process when it reads the command."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each release ended: no error.
    #[test]
    fn no_late_release_gives_no_text() {
        assert_eq!(release_timeout_text(&[]), None);
    }

    /// The save turned one provider off, and its release was late.
    #[test]
    fn a_late_release_of_the_provider_that_went_off() {
        assert_eq!(
            release_timeout_text(&[("Claude Code".to_owned(), 2)]).unwrap(),
            "The settings are saved. 2 agents did not confirm in time that they stopped using \
             the API key of Claude Code ('Use my API key' is off for Claude Code). Each one \
             drops its key process when it reads the command."
        );
        let one = release_timeout_text(&[("Claude Code".to_owned(), 1)]).unwrap();
        assert!(
            one.contains(" 1 agent did not confirm in time that it stopped"),
            "{one}"
        );
    }

    /// The review of PR #354: the save turned Claude Code ON, and the late
    /// release is the one of Codex, which stayed off. The text names Codex
    /// only, and never says that the changed setting is off.
    #[test]
    fn a_save_that_turns_a_provider_on_names_only_the_late_provider() {
        // Only the providers that are off in the saved settings are
        // released, so Claude Code (on) is never in `late`.
        let text = release_timeout_text(&[("Codex".to_owned(), 1)]).unwrap();
        assert!(text.starts_with("The settings are saved."), "{text}");
        assert!(text.contains("the API key of Codex"), "{text}");
        assert!(text.contains("is off for Codex"), "{text}");
        assert!(!text.contains("Claude"), "{text}");
        assert!(!text.contains("The setting is off"), "{text}");
    }

    /// Two late releases: the largest count, "At least", and both names.
    #[test]
    fn two_late_releases_say_at_least() {
        let text = release_timeout_text(&[("Claude Code".to_owned(), 1), ("Codex".to_owned(), 2)])
            .unwrap();
        assert!(
            text.contains("saved. At least 2 agents did not confirm"),
            "{text}"
        );
        assert!(text.contains("API key of Claude Code and Codex"), "{text}");
    }
}
