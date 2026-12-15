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
import { errorText, shortenHomePaths } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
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

export type ProvidersGroupProps = {
  statuses: ProviderStatus[];
  settings: ProviderSettings;
  /**
   * A change of the provider settings runs in the app (`UiState.providerChange`,
   * issue 5.1): each key toggle, each "Use my API key" button, Choose CLI and
   * Use automatic are blocked.
   */
  changing: boolean;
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
   * Writes the opt-in of decision 1 for one provider. The controller builds
   * the settings from a read at the time of the send. Off returns after the
   * release of the key route (design-m4 6.3). Rejects with a `CoreError`,
   * after a read of the stored value.
   */
  onSetApiKeyFallback(provider: string, on: boolean): Promise<void>;
};

/** The label of the toggle (design-m4 9). README.md uses the first words. */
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

/** One change of the provider settings: one at a time in the whole group. */
type Busy = "choose" | "clear" | "key-on" | "key-off";

/** The result of the last change of one provider. */
type Outcome = { kind: "done"; text: string } | { kind: "failed"; busy: Busy; error: CoreError };

export function ProvidersGroup(props: ProvidersGroupProps): JSX.Element {
  const id = useId();
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState<CoreError | null>(null);
  const [checkDone, setCheckDone] = useState(false);
  // One change at a time in the group (issue 5.1). The ref blocks a second
  // click before React renders the state.
  const [active, setActive] = useState<{ provider: string; busy: Busy } | null>(null);
  const activeRef = useRef(false);
  const [outcomes, setOutcomes] = useState<{ [provider: string]: Outcome }>({});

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

  const blocked = active !== null || props.changing;

  /** Runs one change of a provider, when no change runs. */
  async function change(
    provider: string,
    busy: Busy,
    action: () => Promise<void>,
    done: string,
  ): Promise<void> {
    if (activeRef.current || props.changing) return;
    if ((busy === "key-on" || busy === "key-off") && props.settingsReadFailed) return;
    activeRef.current = true;
    setActive({ provider, busy });
    setOutcomes(({ [provider]: _old, ...rest }) => rest);
    let outcome: Outcome;
    try {
      await action();
      outcome = { kind: "done", text: done };
    } catch (reason: unknown) {
      outcome = { kind: "failed", busy, error: toCoreError(reason) };
    } finally {
      activeRef.current = false;
      setActive(null);
    }
    setOutcomes((current) => ({ ...current, [provider]: outcome }));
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
            busy={active?.provider === status.id ? active.busy : null}
            blocked={blocked}
            settingsReadFailed={props.settingsReadFailed}
            outcome={outcomes[status.id] ?? null}
            onChooseCli={() =>
              change(
                status.id,
                "choose",
                () => props.onChooseCli(status.id),
                "The file panel is closed. The status above shows the CLI that the app uses.",
              )
            }
            onClearCli={() =>
              change(
                status.id,
                "clear",
                () => props.onClearCli(status.id),
                "The app now finds the CLI by itself.",
              )
            }
            onSetApiKeyFallback={(on) =>
              change(
                status.id,
                on ? "key-on" : "key-off",
                () => props.onSetApiKeyFallback(status.id, on),
                on
                  ? "The setting is on. When the subscription login is not found, agents of this provider use your API key."
                  : "The setting is off. No new turn of this provider starts on your API key. After you log in again with your subscription, click Check again.",
              )
            }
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
  busy: Busy | null;
  /** A change of any provider runs. */
  blocked: boolean;
  settingsReadFailed: boolean;
  outcome: Outcome | null;
  onChooseCli(): Promise<void>;
  onClearCli(): Promise<void>;
  onSetApiKeyFallback(on: boolean): Promise<void>;
}): JSX.Element {
  const { status, busy, outcome } = props;
  const id = useId();
  const [confirming, setConfirming] = useState(false);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const toggle = useRef<HTMLInputElement>(null);
  const keyBlocked = props.blocked || props.settingsReadFailed;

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
  const canClear =
    status.source === "setting" || status.install.state === "configured_path_missing";

  function cancel(): void {
    setConfirming(false);
    toggle.current?.focus();
  }

  function turnOn(): void {
    if (keyBlocked) return;
    setConfirming(false);
    // The question goes; the focus goes to the toggle at once (P3-5).
    toggle.current?.focus();
    void props.onSetApiKeyFallback(true);
  }

  const keyText = busy === "key-on" ? "Turning on…" : busy === "key-off" ? "Turning off…" : null;
  const keyError =
    outcome?.kind === "failed" && (outcome.busy === "key-on" || outcome.busy === "key-off");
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
      <div className="settings-actions">
        <button
          type="button"
          aria-disabled={props.blocked}
          aria-describedby={`${id}-cli-hint`}
          onClick={() => {
            if (!props.blocked) void props.onChooseCli();
          }}
        >
          {busy === "choose" ? "Choosing…" : "Choose CLI…"}
        </button>
        {canClear && (
          <button
            type="button"
            aria-disabled={props.blocked}
            onClick={() => {
              if (!props.blocked) void props.onClearCli();
            }}
          >
            {busy === "clear" ? "Removing…" : "Use automatic"}
          </button>
        )}
      </div>
      <p className="hint" id={`${id}-cli-hint`}>
        Choose CLI… opens a file panel. The app checks that the file is a program, then uses it for
        this provider. Use automatic removes your choice.
      </p>

      <div className="settings-field">
        <label className="settings-check">
          <input
            ref={toggle}
            type="checkbox"
            checked={props.apiKeyOn}
            aria-disabled={keyBlocked}
            aria-describedby={`${id}-key-warning${waitText !== null ? ` ${id}-key-wait` : ""}`}
            onChange={(event) => {
              if (keyBlocked) return;
              if (event.target.checked) {
                setConfirming(true);
              } else {
                setConfirming(false);
                void props.onSetApiKeyFallback(false);
              }
            }}
          />
          {API_KEY_LABEL}
        </label>
        <p className="hint" id={`${id}-key-warning`}>
          {API_KEY_WARNING}
        </p>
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
              <button type="button" className="primary" aria-disabled={keyBlocked} onClick={turnOn}>
                Use my API key
              </button>
            </div>
          </fieldset>
        )}
      </div>
      <div aria-live="polite">
        {keyText !== null && <p className="hint">{keyText}</p>}
        {outcome?.kind === "done" && <p className="hint">{outcome.text}</p>}
      </div>
      {outcome?.kind === "failed" && (
        <p className="field-error" role="alert">
          {keyError
            ? sentences(errorText(outcome.error), stored)
            : `${outcome.busy === "choose" ? "The CLI was not changed:" : "The CLI path was not removed:"} ${errorText(outcome.error)}`}
        </p>
      )}
    </section>
  );
}

/** Two texts as sentences: a text of the core can end with no full stop. */
function sentences(first: string, second: string): string {
  const text = first.trim();
  return `${text}${/[.!?]$/.test(text) ? "" : "."} ${second}`;
}
