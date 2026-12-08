// The texts that tell the user the status of a provider (PRD 5 (e), PRD 11.6).
// They decide on the fields of `ProviderStatus`, never on its `id`.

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
