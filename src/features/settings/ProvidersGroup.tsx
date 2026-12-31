// The settings group "Providers" (PRD 5 (b) to (e), 11.8, 14;
// docs/design-m4.md, sections 6, 9 and 14.3; decisions 1 and 3). For each
// provider: the status, the path with its source, Choose CLI… and Use
// automatic, the version with the untested warning, the login state with the
// login command, the route, the toggle "Use my API key" with its warning, the
// probe warning and the catalog note. One "Check again" button.
//
// The core keeps each value. The statuses come from `providers://changed` and
// from the answers of the commands; the group only shows them.

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { COMMANDS } from "../../core/commands";
import { errorText, shortenHomePaths } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import type { ProviderChangeKind, ProviderChangeState } from "../../state/reducer";
import {
  credentialText,
  pathText,
  routeText,
  sourceText,
  statusReasons,
  statusText,
  versionText,
} from "./providerStatusText";
import "./settings.css";
import { ActionsOffNote, describedBy as joinIds, useActionsOff } from "../actionsOff/actionsOff";

export type ProvidersGroupProps = {
  statuses: ProviderStatus[];
  settings: ProviderSettings;
  /**
   * The change of the provider settings that runs in the app, and the last
   * result of each provider (`UiState.providerChange`, issue 5.1). While a
   * change runs, each key toggle, each "Use my API key" button, Choose CLI
   * and Use automatic are blocked. The controller keeps both, so a closed
   * and opened settings page still shows them.
   */
  change: ProviderChangeState;
  /**
   * The last read of `settings` failed: the group cannot confirm the stored
   * value, so each key toggle stays blocked until a read succeeds.
   */
  settingsReadFailed: boolean;
  /** `list_providers { refresh: true }`. Rejects with a `CoreError`. */
  onCheckAgain(): Promise<void>;
  /** The core opens the file panel. Rejects with a `CoreError`. */
  onChooseCli(provider: string): Promise<void>;
  /** Removes the CLI path setting ("Use automatic"). Rejects with a `CoreError`. */
  onClearCli(provider: string): Promise<void>;
  /**
   * Writes the opt-in of decision 1 for one provider
   * (`set_api_key_fallback`: the core changes only the entry of this
   * provider). Off returns after the release of the key route (design-m4
   * 6.3). Rejects with a `CoreError`, after a read of the stored value.
   */
  onSetApiKeyFallback(provider: string, on: boolean): Promise<void>;
  /** Removes the last result of a provider. */
  onDismissResult(provider: string): void;
};

/** The label of the toggle (design-m4 9). The documentation site (site/reference/settings.md) uses it. */
export const API_KEY_LABEL = "Use my API key when there is no subscription login";

/** The warning of the toggle (issue 5.1, design-m4 9). */
export const API_KEY_WARNING =
  "Turns of this provider then use your API key and its billing when the subscription login is not found. When you turn it off, each agent on the key stops at the end of its turn.";

/** The question before the toggle goes on: each turn on the key costs money. */
export const API_KEY_COST =
  "Each turn of an agent on the key costs money on your own API account, not on your subscription.";

/** The hint of the group: the login state is read only at a check. */
export const CHECK_AGAIN_HINT =
  "The app checks each CLI and its login when it starts. After you log in to a CLI in a terminal, or install or update a CLI, click Check again. Agents that use your API key go back to the subscription at that check when the login is back.";

/** The probe warning (PRD 5 (b)). */
export const PROBE_WARNING =
  "The app could not read the environment of your login shell. It uses its own environment for this CLI, so a PATH or an API key from your shell profile is not seen.";

/** The note of a CLI that an environment variable sets: it wins over Choose CLI. */
export const OVERRIDE_NOTE =
  "An environment variable of the app sets this CLI. It wins over a CLI that you choose here.";

/** The warning of a version that the app was not tested with (PRD 14). */
export const UNTESTED_VERSION =
  "The app was not tested with this version of the CLI. It can work. If an agent fails, update the CLI or tell the developers.";

/** The text while another change of the provider settings runs. */
export const CHANGE_RUNS = "Another change of the provider settings runs. Wait until it ends.";

/** The text while the stored settings could not be read. */
export const SETTINGS_UNREAD =
  "The app could not read the stored setting. Click Try again above this group. The toggle stays blocked until the read works.";

/** The result of the last change of one provider (`UiState.providerChange`). */
type ProviderChangeResult = ProviderChangeState["results"][string];

/** The text of a change that worked, by its kind. */
const DONE_TEXT: Record<ProviderChangeKind, string> = {
  choose: "The file panel is closed. The status above shows the CLI that the app uses.",
  clear: "The app now finds the CLI by itself.",
  "key-on":
    "The setting is on. When the subscription login is not found, agents of this provider use your API key.",
  "key-off":
    "The setting is off. No new turn of this provider starts on your API key. After you log in again with your subscription, click Check again.",
};

export function ProvidersGroup(props: ProvidersGroupProps): JSX.Element {
  const id = useId();
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState<CoreError | null>(null);
  const [checkDone, setCheckDone] = useState(false);
  async function checkAgain(): Promise<void> {
    if (checking) return;
    setChecking(true);
    setCheckError(null);
    setCheckDone(false);
    try {
      await props.onCheckAgain();
      setCheckDone(true);
    } catch (reason: unknown) {
      setCheckError(toCoreError(reason));
    } finally {
      setChecking(false);
    }
  }

  const running = props.change.running;
  const blocked = running !== null;

  /**
   * Starts one change of a provider, when no change runs. The controller
   * keeps the change and its result in the state; a call that it refuses
   * (a change runs) records nothing, so the group drops the rejection.
   */
  function change(kind: ProviderChangeKind, action: () => Promise<void>): void {
    if (blocked) return;
    if ((kind === "key-on" || kind === "key-off") && props.settingsReadFailed) return;
    action().catch(() => undefined);
  }

  return (
    <fieldset className="settings-group" aria-describedby={`${id}-hint`}>
      <legend>Providers</legend>
      <p className="hint" id={`${id}-hint`}>
        {CHECK_AGAIN_HINT}
      </p>
      <div className="settings-actions settings-actions-top">
        <button
          type="button"
          aria-disabled={checking}
          onClick={() => void checkAgain()}
          aria-describedby={`${id}-check`}
        >
          {checking ? "Checking…" : "Check again"}
        </button>
      </div>
      <div id={`${id}-check`} aria-live="polite">
        {checking && <p className="hint">The app checks each CLI and its login.</p>}
        {checkDone && <p className="hint">The check is done. The statuses below are new.</p>}
      </div>
      {checkError !== null && (
        <p className="field-error" role="alert">
          The check failed: {errorText(checkError)}
        </p>
      )}
      {props.statuses.length === 0 ? (
        <p className="hint">No provider status is available.</p>
      ) : (
        props.statuses.map((status) => (
          <ProviderSection
            key={status.id}
            status={status}
            apiKeyOn={props.settings.apiKeyFallback[status.id] ?? false}
            busy={running?.provider === status.id ? running.kind : null}
            blocked={blocked}
            settingsReadFailed={props.settingsReadFailed}
            result={props.change.results[status.id] ?? null}
            onChooseCli={() => change("choose", () => props.onChooseCli(status.id))}
            onClearCli={() => change("clear", () => props.onClearCli(status.id))}
            onSetApiKeyFallback={(on) =>
              change(on ? "key-on" : "key-off", () => props.onSetApiKeyFallback(status.id, on))
            }
            onDismiss={() => props.onDismissResult(status.id)}
          />
        ))
      )}
    </fieldset>
  );
}

function ProviderSection(props: {
  status: ProviderStatus;
  apiKeyOn: boolean;
  /** The change of this provider that runs, or `null`. */
  busy: ProviderChangeKind | null;
  /** A change of any provider runs. */
  blocked: boolean;
  settingsReadFailed: boolean;
  /** The result of the last change of this provider, or `null`. */
  result: ProviderChangeResult | null;
  onChooseCli(): void;
  onClearCli(): void;
  onSetApiKeyFallback(on: boolean): void;
  onDismiss(): void;
}): JSX.Element {
  const { status, busy, result } = props;
  const id = useId();
  const [confirming, setConfirming] = useState(false);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const toggle = useRef<HTMLInputElement>(null);
  // Design 12 (issue #632): the switch and its confirm are off with no connection.
  const actionsOff = useActionsOff();
  const keyBlocked = props.blocked || props.settingsReadFailed || actionsOff.off;

  // The question gets the focus on Cancel: Enter or Space never turns the
  // key on by accident (review of PR #354, P1-1).
  useEffect(() => {
    if (confirming) cancelButton.current?.focus();
  }, [confirming]);

  const source = sourceText(status.source);
  const version = versionText(status);
  const route = routeText(status.route);
  const reasons = statusReasons(status);
  const login = status.loginCommand.trim();
  const needsLogin =
    status.credential !== "subscription" &&
    status.install.state === "installed" &&
    login.length > 0;
  // Only the setting `cli.path.<id>` can be removed. A missing file that the
  // override variable names has `source: "override"` (design-m4 6.3, "As
  // built"): Use automatic would not change it.
  const canClear = status.source === "setting";

  function cancel(): void {
    setConfirming(false);
    toggle.current?.focus();
  }

  function turnOn(): void {
    if (keyBlocked) return;
    setConfirming(false);
    // The question goes; the focus goes to the toggle at once (P3-5).
    toggle.current?.focus();
    props.onSetApiKeyFallback(true);
  }

  const keyText = busy === "key-on" ? "Turning on…" : busy === "key-off" ? "Turning off…" : null;
  const failure = result?.error ?? null;
  const keyResult = result !== null && (result.kind === "key-on" || result.kind === "key-off");
  // After a failed key change, the group says the stored value of the read
  // after the change (P2-1): the core can write and then fail.
  const stored = props.settingsReadFailed
    ? "The app could not read the stored setting."
    : `The stored setting is now ${props.apiKeyOn ? "on" : "off"}.`;
  const waitText =
    busy === null && keyBlocked
      ? props.settingsReadFailed && !props.blocked
        ? SETTINGS_UNREAD
        : CHANGE_RUNS
      : null;

  return (
    <section className="settings-provider" aria-labelledby={`${id}-name`}>
      <h3 id={`${id}-name`} className="settings-provider-name">
        <bdi>{status.displayName}</bdi>{" "}
        <span className={status.usable ? "muted" : "settings-provider-bad"}>
          ({statusText(status)})
        </span>
      </h3>
      {reasons.length > 0 && (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="settings-provider-reasons" role="list">
          {reasons.map((reason) => (
            <li key={reason} dir="auto">
              {reason}
            </li>
          ))}
        </ul>
      )}
      <dl className="settings-facts">
        <div>
          <dt>Path</dt>
          <dd>
            <bdi className="settings-path" dir="ltr">
              {pathText(status)}
            </bdi>
            {source !== null && <span className="muted"> ({source})</span>}
          </dd>
        </div>
        {version !== null && (
          <div>
            <dt>Version</dt>
            <dd>
              <bdi dir="ltr">{version}</bdi>
              {status.versionTested === false && (
                <p className="settings-warning settings-inline-warning" role="note">
                  {UNTESTED_VERSION}
                </p>
              )}
            </dd>
          </div>
        )}
        <div>
          <dt>Login</dt>
          <dd>
            {credentialText(status.credential)}
            {needsLogin && (
              <>
                {" "}
                <span className="muted">
                  (log in: <code dir="ltr">{login}</code>)
                </span>
              </>
            )}
          </dd>
        </div>
        <div>
          <dt>Route</dt>
          <dd className={route.warning ? "settings-route-key" : undefined}>{route.text}</dd>
        </div>
      </dl>
      {status.source === "override" && <p className="hint">{OVERRIDE_NOTE}</p>}
      {status.probeFailed && (
        <p className="settings-warning" role="note">
          {PROBE_WARNING}
        </p>
      )}
      {status.catalogNote !== null && status.catalogNote.trim().length > 0 && (
        <p className="hint" dir="auto">
          {shortenHomePaths(status.catalogNote)}
        </p>
      )}
      {/* The phone (phone issue 3.3): the file panel is at the computer. */}
      {platform.canRun(COMMANDS.chooseCliPath) && (
        <>
          <div className="settings-actions">
            <button
              type="button"
              aria-disabled={props.blocked}
              aria-describedby={`${id}-cli-hint`}
              onClick={() => {
                if (!props.blocked) props.onChooseCli();
              }}
            >
              {busy === "choose" ? "Choosing…" : "Choose CLI…"}
            </button>
            {canClear && (
              <button
                type="button"
                aria-disabled={props.blocked}
                onClick={() => {
                  if (!props.blocked) props.onClearCli();
                }}
              >
                {busy === "clear" ? "Removing…" : "Use automatic"}
              </button>
            )}
          </div>
          <p className="hint" id={`${id}-cli-hint`}>
            Choose CLI… opens a file panel. The app checks that the file is a program, then uses it
            for this provider. Use automatic removes your choice.
          </p>
        </>
      )}

      <div className="settings-field">
        <label className="settings-check">
          <input
            ref={toggle}
            type="checkbox"
            checked={props.apiKeyOn}
            aria-disabled={keyBlocked}
            aria-describedby={joinIds(
              `${id}-key-warning`,
              waitText !== null && `${id}-key-wait`,
              actionsOff.noteId,
            )}
            onChange={(event) => {
              if (keyBlocked) return;
              if (event.target.checked) {
                setConfirming(true);
              } else {
                setConfirming(false);
                props.onSetApiKeyFallback(false);
              }
            }}
          />
          {API_KEY_LABEL}
        </label>
        <p className="hint" id={`${id}-key-warning`}>
          {API_KEY_WARNING}
        </p>
        <ActionsOffNote state={actionsOff} />
        {waitText !== null && (
          <p className="hint" id={`${id}-key-wait`}>
            {waitText}
          </p>
        )}
        {confirming && !props.apiKeyOn && (
          <fieldset
            className="settings-warning settings-confirm"
            aria-labelledby={`${id}-cost`}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                cancel();
              }
            }}
          >
            <p id={`${id}-cost`}>
              Turn on "Use my API key" for <bdi>{status.displayName}</bdi>? {API_KEY_COST}
            </p>
            <div className="settings-actions">
              <button type="button" ref={cancelButton} onClick={cancel}>
                Cancel
              </button>
              <button
                type="button"
                className="primary"
                aria-disabled={keyBlocked}
                aria-describedby={actionsOff.noteId}
                onClick={turnOn}
              >
                Use my API key
              </button>
            </div>
          </fieldset>
        )}
      </div>
      <div aria-live="polite">
        {keyText !== null && <p className="hint">{keyText}</p>}
        {result !== null && failure === null && <p className="hint">{DONE_TEXT[result.kind]}</p>}
      </div>
      {result !== null && failure !== null && (
        <p className="field-error" role="alert">
          {keyResult
            ? sentences(errorText(failure), stored)
            : `${result.kind === "choose" ? "The CLI was not changed:" : "The CLI path was not removed:"} ${errorText(failure)}`}
        </p>
      )}
      {result !== null && (
        <div className="settings-actions">
          <button type="button" onClick={props.onDismiss}>
            Dismiss
          </button>
        </div>
      )}
    </section>
  );
}

/** Two texts as sentences: a text of the core can end with no full stop. */
function sentences(first: string, second: string): string {
  const text = first.trim();
  return `${text}${/[.!?]$/.test(text) ? "" : "."} ${second}`;
}
