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
  /** `list_providers { refresh: true }`. Rejects with a `CoreError`. */
  onCheckAgain(): Promise<void>;
  /** The core opens the file panel. Rejects with a `CoreError`. */
  onChooseCli(provider: string): Promise<void>;
  /** Removes the CLI path setting ("Use automatic"). Rejects with a `CoreError`. */
  onClearCli(provider: string): Promise<void>;
  /**
   * Writes the opt-in of decision 1. Off returns after the release of the key
   * route (design-m4 6.3). Rejects with a `CoreError`.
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

/** What one provider does now: one action of the user at a time. */
type Busy = "choose" | "clear" | "key-on" | "key-off";

/** The result of the last action of one provider. */
type Outcome =
  | { kind: "done"; text: string }
  | { kind: "failed"; prefix: string | null; error: CoreError };

export function ProvidersGroup(props: ProvidersGroupProps): JSX.Element {
  const id = useId();
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState<CoreError | null>(null);
  const [checkDone, setCheckDone] = useState(false);
  // One file panel at a time (design-m4 6.5): the core refuses a second one.
  const [panelOpen, setPanelOpen] = useState(false);
  const panelRef = useRef(false);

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

  /** Runs `choose` with the panel lock. `false`: a panel is open. */
  async function withPanel(choose: () => Promise<void>): Promise<boolean> {
    if (panelRef.current) return false;
    panelRef.current = true;
    setPanelOpen(true);
    try {
      await choose();
    } finally {
      panelRef.current = false;
      setPanelOpen(false);
    }
    return true;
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
            panelOpen={panelOpen}
            withPanel={withPanel}
            onChooseCli={props.onChooseCli}
            onClearCli={props.onClearCli}
            onSetApiKeyFallback={props.onSetApiKeyFallback}
          />
        ))
      )}
    </fieldset>
  );
}

function ProviderSection(props: {
  status: ProviderStatus;
  apiKeyOn: boolean;
  panelOpen: boolean;
  withPanel(choose: () => Promise<void>): Promise<boolean>;
  onChooseCli(provider: string): Promise<void>;
  onClearCli(provider: string): Promise<void>;
  onSetApiKeyFallback(provider: string, on: boolean): Promise<void>;
}): JSX.Element {
  const { status } = props;
  const id = useId();
  const [busy, setBusy] = useState<Busy | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [confirming, setConfirming] = useState(false);
  const confirmButton = useRef<HTMLButtonElement>(null);
  const toggle = useRef<HTMLInputElement>(null);

  // The question gets the focus when it shows: the user reads the cost first.
  useEffect(() => {
    if (confirming) confirmButton.current?.focus();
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

  async function run(kind: Busy, action: () => Promise<void>, done: string, prefix: string | null) {
    setBusy(kind);
    setOutcome(null);
    try {
      await action();
      setOutcome({ kind: "done", text: done });
    } catch (reason: unknown) {
      setOutcome({ kind: "failed", prefix, error: toCoreError(reason) });
    } finally {
      setBusy(null);
    }
  }

  async function chooseCli(): Promise<void> {
    if (busy !== null) return;
    setBusy("choose");
    setOutcome(null);
    try {
      const opened = await props.withPanel(() => props.onChooseCli(status.id));
      setOutcome({
        kind: "done",
        text: opened
          ? "The file panel is closed. The status above shows the CLI that the app uses."
          : "A file panel is already open. Close it first.",
      });
    } catch (reason: unknown) {
      setOutcome({
        kind: "failed",
        prefix: "The CLI was not changed:",
        error: toCoreError(reason),
      });
    } finally {
      setBusy(null);
    }
  }

  function setKey(on: boolean): void {
    if (busy !== null) return;
    setConfirming(false);
    void run(
      on ? "key-on" : "key-off",
      () => props.onSetApiKeyFallback(status.id, on),
      on
        ? "The setting is on. When the subscription login is not found, agents of this provider use your API key."
        : "The setting is off. No new turn of this provider starts on your API key. After you log in again with your subscription, click Check again.",
      on ? "The setting was not changed:" : null,
    ).then(() => toggle.current?.focus());
  }

  const keyText = busy === "key-on" ? "Turning on…" : busy === "key-off" ? "Turning off…" : null;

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
          aria-disabled={props.panelOpen || busy !== null}
          aria-describedby={`${id}-cli-hint`}
          onClick={() => {
            if (!props.panelOpen && busy === null) void chooseCli();
          }}
        >
          {busy === "choose" ? "Choosing…" : "Choose CLI…"}
        </button>
        {canClear && (
          <button
            type="button"
            aria-disabled={busy !== null}
            onClick={() => {
              if (busy === null) {
                void run(
                  "clear",
                  () => props.onClearCli(status.id),
                  "The app now finds the CLI by itself.",
                  "The CLI path was not removed:",
                );
              }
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
            aria-disabled={busy !== null}
            aria-describedby={`${id}-key-warning`}
            onChange={(event) => {
              if (busy !== null) return;
              if (event.target.checked) {
                setConfirming(true);
                setOutcome(null);
              } else {
                setKey(false);
              }
            }}
          />
          {API_KEY_LABEL}
        </label>
        <p className="hint" id={`${id}-key-warning`}>
          {API_KEY_WARNING}
        </p>
        {confirming && !props.apiKeyOn && (
          <fieldset
            className="settings-warning settings-confirm"
            aria-labelledby={`${id}-cost`}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                setConfirming(false);
                toggle.current?.focus();
              }
            }}
          >
            <p id={`${id}-cost`}>
              Turn on "Use my API key" for <bdi>{status.displayName}</bdi>? {API_KEY_COST}
            </p>
            <div className="settings-actions">
              <button
                type="button"
                ref={confirmButton}
                className="primary"
                onClick={() => setKey(true)}
              >
                Use my API key
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirming(false);
                  toggle.current?.focus();
                }}
              >
                Cancel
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
          {outcome.prefix !== null && `${outcome.prefix} `}
          {errorText(outcome.error)}
        </p>
      )}
    </section>
  );
}
