// The texts that tell the user the status of a provider (PRD 5 (e), PRD 11.6).
// They decide on the fields of `ProviderStatus`, never on its `id`.

import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { shortenHome } from "../../core/coreText";

/** A short status for the option of a select. */
export function providerShortStatus(status: ProviderStatus): string {
  if (status.install.state !== "installed") {
    return "not found";
  }
  if (status.usable) {
    const version = status.install.version.length > 0 ? ` ${status.install.version}` : "";
    const login = status.credential === "subscription" ? ", subscription login" : "";
    return `installed${version}${login}`;
  }
  if (status.missingFlags.length > 0) {
    return "CLI version not supported";
  }
  switch (status.credential) {
    case "login_needed":
    case "no_credential":
      return "login needed";
    case "api_key":
      return "no subscription login";
    case "other_credential":
      return "credential not supported";
    case "unknown":
      return "login state unknown";
    case "subscription":
      return "not usable";
  }
}

/**
 * Why the provider is not usable, as full sentences. `null` when it is usable.
 * The reasons are in the order that the user must fix them.
 */
export function providerReasons(status: ProviderStatus): string[] | null {
  if (status.usable) {
    return null;
  }
  const reasons: string[] = [];
  const login = status.loginCommand.trim();
  const loginHint = login.length > 0 ? ` Run "${login}" in a terminal, then click Refresh.` : "";
  switch (status.install.state) {
    case "not_found":
      reasons.push("The CLI was not found. Install it, then click Refresh.");
      break;
    case "configured_path_missing":
      reasons.push(
        `The CLI was not found at the configured path ${shortenHome(status.install.path)}.`,
      );
      break;
    case "installed":
      break;
  }
  if (status.install.state === "installed") {
    if (status.missingFlags.length > 0) {
      reasons.push(
        `This version of the CLI does not support ${status.missingFlags.join(", ")}. Update the CLI.`,
      );
    }
    switch (status.credential) {
      case "login_needed":
        reasons.push(`The login must be renewed.${loginHint}`);
        break;
      case "no_credential":
        reasons.push(`The CLI is not logged in.${loginHint}`);
        break;
      case "api_key":
        reasons.push(
          `The CLI has no subscription login, only an API key.${loginHint} Or turn on "Use my API key" in Settings, Providers.`,
        );
        break;
      // docs/design-m4.md, section 6.3: an API key helper, a token or a cloud
      // provider. The app does not use it, also with "Use my API key" on.
      case "other_credential":
        reasons.push(
          `The CLI uses a credential that the app does not use (an API key helper, a token or a cloud provider). Log in with your subscription.${loginHint}`,
        );
        break;
      case "unknown":
        reasons.push(`The app could not read the login state.${loginHint}`);
        break;
      case "subscription":
        break;
    }
  }
  if (reasons.length === 0) {
    reasons.push("The provider is not usable.");
  }
  return reasons;
}

// The texts of the permission presets (PRD 6.4; docs/design-m3.md, decisions
// 4, 10 and 11; docs/design-m4.md, section 5.5). They come from the catalog
// of the core in `ProviderStatus.texts`: the UI has no text of its own that
// names a CLI.

/**
 * The distinct non-empty texts of `pick` for each provider, in the order of
 * `providers`. Two providers with the same text show it one time.
 */
function distinctTexts(
  providers: readonly ProviderStatus[],
  pick: (status: ProviderStatus) => string | null | undefined,
): string[] {
  const texts: string[] = [];
  for (const status of providers) {
    const text = pick(status)?.trim() ?? "";
    if (text.length > 0 && !texts.includes(text)) {
      texts.push(text);
    }
  }
  return texts;
}

/** What `preset` asks for on each provider of `providers` (`texts.presetHelp`). */
export function presetHelpLines(
  providers: readonly ProviderStatus[],
  preset: PermissionPreset,
): string[] {
  return distinctTexts(providers, (status) => status.texts.presetHelp[preset]);
}

/** The notes about the settings files of the CLIs (`texts.settingsNote`). */
export function settingsNotes(providers: readonly ProviderStatus[]): string[] {
  return distinctTexts(providers, (status) => status.texts.settingsNote);
}
