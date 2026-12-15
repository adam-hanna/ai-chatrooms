// The texts of the settings group "Providers" (PRD 5 (b) to (e), 11.8, 14;
// docs/design-m4.md, sections 6 and 9). Each function maps the fields of one
// `ProviderStatus` to a text. No text names a provider: the name comes from
// the catalog through `displayName` (docs/design-m4.md, section 5.5).

import type { CliSource } from "../../bindings/CliSource";
import type { CredentialState } from "../../bindings/CredentialState";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { Route } from "../../bindings/Route";
import { shortenHome } from "../../core/coreText";

/** The step that the user does after a fix outside the app. */
export const CHECK_AGAIN_STEP = "then click Check again";

/** The text for a value that is not in the bindings of this version. */
function unknownValue(value: unknown): string {
  return typeof value === "string" && value.length > 0 ? value.slice(0, 40) : "Unknown";
}

/** How the discovery found the CLI (`ProviderStatus.source`). */
export function sourceText(source: CliSource | null): string | null {
  switch (source) {
    case null:
      return null;
    case "override":
      return "set by an environment variable";
    case "setting":
      return "set in Settings";
    case "path":
      return "found on your PATH";
    case "fallback":
      return "found in a standard folder";
    default:
      return unknownValue(source);
  }
}

/** The path of the CLI as the group shows it, with the home folder as `~`. */
export function pathText(status: ProviderStatus): string {
  switch (status.install.state) {
    case "installed":
      return shortenHome(status.install.path);
    case "configured_path_missing":
      return shortenHome(status.install.path);
    case "not_found":
      return "Not found";
    default:
      return "Unknown";
  }
}

/** The version text, or `null` when the CLI is not installed. */
export function versionText(status: ProviderStatus): string | null {
  if (status.install.state !== "installed") {
    return null;
  }
  return status.install.version.trim().length > 0 ? status.install.version : "Unknown";
}

/** The login state of the CLI, as one short label. */
export function credentialText(state: CredentialState): string {
  switch (state) {
    case "subscription":
      return "Subscription login";
    case "login_needed":
      return "Login needed";
    case "api_key":
      return "API key, no subscription login";
    case "no_credential":
      return "Not logged in";
    case "other_credential":
      return "A credential that the app does not use";
    case "unknown":
      return "Unknown";
    default:
      return unknownValue(state);
  }
}

/** The route of the next agent (`ProviderStatus.route`, design-m4 6.3). */
export function routeText(route: Route | null): { text: string; warning: boolean } {
  switch (route) {
    case null:
      return { text: "None: no agent of this provider can start", warning: false };
    case "subscription":
      return { text: "Subscription", warning: false };
    case "api_key":
      return { text: "API key (your subscription login is not found)", warning: true };
    default:
      return { text: unknownValue(route), warning: false };
  }
}

/** A short status for the heading of a provider. */
export function statusText(status: ProviderStatus): string {
  if (status.usable) {
    return status.route === "api_key" ? "Ready, on your API key" : "Ready";
  }
  return "Not usable";
}

/**
 * Why the provider is not usable, as full sentences, in the order that the
 * user fixes them. Empty when it is usable.
 */
export function statusReasons(status: ProviderStatus): string[] {
  if (status.usable) {
    return [];
  }
  const reasons: string[] = [];
  const login = status.loginCommand.trim();
  const runLogin = login.length > 0 ? ` Run "${login}" in a terminal, ${CHECK_AGAIN_STEP}.` : "";
  switch (status.install.state) {
    case "not_found":
      reasons.push(`The CLI was not found. Install it or choose it, ${CHECK_AGAIN_STEP}.`);
      break;
    case "configured_path_missing":
      reasons.push(
        // The status does not say which setting names the file: the setting
        // of Choose CLI or a variable `AICHATROOMS_CLI_<NAME>` (review of
        // PR #354, P3-2). Use automatic removes only the setting.
        "The configured CLI path is not an executable file. Choose another CLI, or use the automatic search. If a variable AICHATROOMS_CLI_<NAME> names the file, change or remove the variable, then restart the app.",
      );
      break;
    case "installed":
      if (status.missingFlags.length > 0) {
        reasons.push(
          `This version of the CLI does not support ${status.missingFlags.join(", ")}. Update the CLI, ${CHECK_AGAIN_STEP}.`,
        );
      }
      switch (status.credential) {
        case "login_needed":
          reasons.push(`The login must be renewed.${runLogin}`);
          break;
        case "no_credential":
          reasons.push(`The CLI is not logged in.${runLogin}`);
          break;
        case "api_key":
          reasons.push(
            `The CLI has an API key and no subscription login. Log in with your subscription, or turn on "Use my API key".${runLogin}`,
          );
          break;
        case "other_credential":
          reasons.push(
            `The CLI uses a credential that the app does not use (an API key helper, a token or a cloud provider). Log in with your subscription.${runLogin}`,
          );
          break;
        case "unknown":
          reasons.push(`The app could not read the login state.${runLogin}`);
          break;
        default:
          break;
      }
      break;
    default:
      break;
  }
  if (reasons.length === 0) {
    reasons.push("The provider is not usable.");
  }
  return reasons;
}
