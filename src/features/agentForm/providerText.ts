// The texts that tell the user the status of a provider (PRD 5 (e), PRD 11.6).
// They decide on the fields of `ProviderStatus`, never on its `id`.

import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { shortenHome } from "../../core/coreText";
import { FULL_AUTO_WARNING } from "../members/PresetWarningBadge";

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
    // M4: a stub text until issue 4.3 (docs/design-m4.md, section 6.3).
    case "other_credential":
      return "no subscription login";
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
          `The CLI has only an API key. This version needs the subscription login.${loginHint}`,
        );
        break;
      // M4: a stub text until issue 4.3 (docs/design-m4.md, section 6.3).
      case "other_credential":
        reasons.push(
          `The CLI uses a credential that the app does not use. Log in with your subscription.${loginHint}`,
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

// The texts of the permission presets (PRD 6.4; docs/design-m3.md, sections
// 5.2, 5.3, 7.1 and decisions 4, 10 and 11).
//
// `ProviderStatus` has no field that says what a preset does on a provider,
// and the UI never compares a provider ID with a literal. So each text names
// the CLI that it is about, and the form shows the texts of each CLI. A
// follow-up can give these texts from the driver of each provider.

/** What each preset asks for, one line for each CLI. */
export const PRESET_HELP: Record<PermissionPreset, readonly string[]> = {
  ask: [
    "Claude Code asks before each edit and each command.",
    "Codex asks before each edit. A command that only reads runs with no request. A command that writes is blocked by the sandbox, with no request, unless the agent asks to run it with no sandbox.",
  ],
  edit_worktree: [
    "Edits in the working folder run with no request. Each git commit asks.",
    "Claude Code asks before other commands. Codex runs other commands in its sandbox, which can write only in the working folder.",
  ],
  full_auto: [FULL_AUTO_WARNING],
};

/** Decision 10: the allow rules of the Claude settings files apply. */
export const CLAUDE_SETTINGS_HELP =
  "Allow rules in your Claude settings, and in .claude/settings.json of the repository, also apply.";

/** Decision 11: the trust of a Codex folder for an adopted session. */
export const CODEX_TRUST_HELP =
  "For a Codex session, the app marks the folder of the session as trusted in the thread of the agent. The project settings of that folder (.codex/config.toml, hooks, rules) then load, also when you did not trust the folder.";
