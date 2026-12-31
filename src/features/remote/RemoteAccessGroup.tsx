// The settings group "Remote access" of the desktop (docs/design-phone.md,
// sections 8, 9.1, 9.4, 10, 13, 18 and 19.3; phone issue 2.2): the switch
// with its state and the reason of a failure, the pairing with the QR code,
// the list of phones, start at login, stay awake, the own relay and "Reset
// remote access".
//
// - The state comes only from the core (`RemoteApi`). The group never shows
//   a change before the core says so: a "Turn off" that takes a moment shows
//   "Turning off…" with the switch still on.
// - Each state has a way to off (design 9.2): the switch in `starting` and
//   `on`, "Turn off" in `failed` and after a failed read. "Turn off" has its
//   own busy flag: it stays active while a "Turn on" waits for the question
//   of the OS or the key store. The core then answers the "Turn off" at once,
//   and the waiting "Turn on" answers `conflict`, which shows as a status.
// - The questions "Turn on remote access?" and "Reset remote access?" are
//   panels of the OS that the core opens (design 8.2). The page asks nothing
//   itself for them, so no click in the webview can answer them.
// - The pairing text is a secret for 5 minutes. It lives only in the state of
//   this group, and only while the step "show the code" is open. It is never
//   in a log, a store of the UI, an error text or the clipboard (no Copy
//   button). `cancel_pairing` runs when the user leaves the pairing step, when
//   the clock passes the end of the code, and when the group goes away (a
//   close of the settings page). It never waits for another action.
// - "Keep the computer awake" and "Own relay" show only when the core has
//   read the settings file (`on`, or `failed` because of the own relay):
//   before that, the view holds default values, not the stored ones.

import { type JSX, type RefObject, useCallback, useEffect, useId, useRef, useState } from "react";
import type { PairedPhone } from "../../bindings/PairedPhone";
import type { RemoteAccessChange } from "../../bindings/RemoteAccessChange";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import type { StayAwake } from "../../bindings/StayAwake";
import type { UpdateSystem } from "../../bindings/UpdateSystem";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { Modal } from "../roomSettings/Modal";
import { ChangedLine } from "../settings/ChangedLine";
import type { RemoteApi } from "./api";
import { QrCode } from "./QrCode";
import {
  ASKING_TEXT,
  canTryAgain,
  endedText,
  failedText,
  IN_EFFECT_START,
  LOGIN_UNKNOWN_TEXT,
  LOGIN_WHILE_OFF_TEXT,
  LOOKUP_TEXT,
  NOT_CONFIRMED_TEXT,
  networkText,
  OWN_RELAY_TEXT,
  PASSWORD_TEXT,
  previewText,
  QUESTION_OPEN_TEXT,
  RESET_TEXT,
  SCAN_TEXT,
  SETTINGS_LATER_TEXT,
  START_AT_LOGIN_TEXT,
  STARTING_TEXT,
  STAY_AWAKE_LABELS,
  STAY_AWAKE_TEXT,
  stateSentence,
  stateText,
  switchTexts,
  TURN_OFF_TEXT,
  timeLeft,
} from "./remoteText";
import "../settings/settings.css";
import "../roomSettings/roomSettings.css";
import "./remote.css";

export type RemoteAccessGroupProps = {
  api: RemoteApi;
  /** A time of the core as text. The tests give a fixed one. */
  formatTime?: (at: number) => string;
  /** The time now in milliseconds since the epoch. */
  now?: () => number;
  /** Calls `tick` each `ms` until the returned function runs. The tests give their own. */
  every?: (ms: number, tick: () => void) => () => void;
};

/**
 * What runs now. Only one of these runs at a time. "Turn off" and the end of
 * a pairing are not in it: they never wait for another action.
 */
type Action = Exclude<RemoteAccessChange["kind"], "turn_off"> | "pair" | "remove";

/** The part of the group where the result of an action shows. */
type Area = "switch" | "pairing" | "phones" | "login" | "awake" | "relay" | "reset";

export type Outcome = { area: Area; action: Action | "turn_off" | "leave"; error: CoreError };

/** How an error answer shows: an error, a warning (the change is in effect) or a status. */
export function outcomeKind(outcome: Outcome): "error" | "warning" | "status" {
  const error = outcome.error;
  // The core answers `conflict` to a "Turn on" that a "Turn off" overtook:
  // remote access stays off, as the user asked last.
  if (outcome.action === "turn_on" && error.kind === "conflict") return "status";
  if (error.kind !== "io") return "error";
  // Each `io` answer of a "Turn off" comes after remote access went off for
  // this run; the other `io` answers are in effect only when they say so.
  if (outcome.action === "turn_off" || errorText(error).startsWith(IN_EFFECT_START)) {
    return "warning";
  }
  return "error";
}

function defaultFormatTime(at: number): string {
  return new Date(at).toLocaleString();
}

function defaultEvery(ms: number, tick: () => void): () => void {
  const id = setInterval(tick, ms);
  return () => clearInterval(id);
}

/**
 * The view as the group keeps it: the pairing text only while the step
 * shows the code. In each other step the text is not needed, so the group
 * does not keep it.
 */
export function keptView(view: RemoteAccessView): RemoteAccessView {
  const pairing = view.pairing;
  if (pairing === null || pairing.step.kind === "show_code") {
    return view;
  }
  return { ...view, pairing: { ...pairing, text: "" } };
}

const STAY_AWAKE_ORDER: StayAwake[] = ["while_agents_work", "while_remote_access_is_on", "never"];

export function RemoteAccessGroup(props: RemoteAccessGroupProps): JSX.Element {
  const { api } = props;
  const id = useId();
  const now = props.now ?? Date.now;
  const formatTime = props.formatTime ?? defaultFormatTime;
  const every = props.every ?? defaultEvery;

  const [view, setView] = useState<RemoteAccessView | null>(null);
  const [readError, setReadError] = useState<CoreError | null>(null);
  const [system, setSystem] = useState<UpdateSystem | null>(null);
  const [action, setAction] = useState<Action | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [turningOff, setTurningOff] = useState(false);
  // A "Turn off" answered while the page's "Turn on" still waits (for the
  // question of the OS): the page does not say "Turning on…" then.
  const [offDuringOn, setOffDuringOn] = useState(false);
  const [offOutcome, setOffOutcome] = useState<Outcome | null>(null);
  const [showText, setShowText] = useState(false);
  const [removing, setRemoving] = useState<PairedPhone | null>(null);
  const [clock, setClock] = useState(now);

  const mounted = useRef(true);
  const busy = useRef(false);
  const offBusy = useRef(false);
  const running = useRef<Action | null>(null);
  const readCount = useRef(0);

  /** Reads the state of the core. Only the newest read counts. */
  const refresh = useCallback(() => {
    const count = ++readCount.current;
    api.getRemoteAccess().then(
      (next) => {
        if (!mounted.current || count !== readCount.current) return;
        setView(keptView(next));
        setReadError(null);
      },
      (reason: unknown) => {
        if (!mounted.current || count !== readCount.current) return;
        setReadError(toCoreError(reason));
      },
    );
  }, [api]);

  // The start: listen first, then read, so that no change is lost: the
  // first read starts when the listen call ends, also when it fails (the
  // rule at the top of `events.rs`). The end: stop listening, and end a
  // live pairing (the page closed).
  useEffect(() => {
    mounted.current = true;
    let unlisten: (() => void) | null = null;
    let stopped = false;
    api.listen(refresh).then(
      (stop) => {
        if (stopped) stop();
        else {
          unlisten = stop;
          refresh();
        }
      },
      () => {
        // With no events, the reads after each action still show the state.
        if (!stopped) refresh();
      },
    );
    api.getSystem().then(
      (value) => {
        if (mounted.current) setSystem(value);
      },
      () => {
        // Not known: the texts of each system that is not macOS show.
        if (mounted.current) setSystem("other");
      },
    );
    return () => {
      mounted.current = false;
      stopped = true;
      unlisten?.();
      api.cancelPairing().catch(() => {
        // The group is gone; nothing can show it. The code ends by itself
        // after 5 minutes.
      });
    };
  }, [api, refresh]);

  const pairing = view?.pairing ?? null;
  const showingCode = pairing?.step.kind === "show_code";

  // The time left of the code, each second while it shows.
  useEffect(() => {
    if (!showingCode) return;
    setClock(now());
    return every(1000, () => setClock(now()));
  }, [showingCode, every, now]);

  // "Show as text" is for one code only.
  const pairingText = showingCode ? pairing?.text : undefined;
  const [shownFor, setShownFor] = useState<string | undefined>(undefined);
  if (shownFor !== pairingText) {
    setShownFor(pairingText);
    setShowText(false);
  }

  /** Runs one action of the user, then reads the state again. */
  async function run(next: Action, area: Area, step: () => Promise<unknown>): Promise<boolean> {
    if (busy.current || offBusy.current) return false;
    busy.current = true;
    running.current = next;
    setAction(next);
    setOutcome(null);
    setOffDuringOn(false);
    if (next === "turn_on" || next === "reset") {
      // The result of an earlier "Turn off" is old now.
      setOffOutcome(null);
    }
    let ok = false;
    try {
      await step();
      ok = true;
    } catch (reason: unknown) {
      if (mounted.current) setOutcome({ area, action: next, error: toCoreError(reason) });
    } finally {
      busy.current = false;
      running.current = null;
      if (mounted.current) {
        setAction(null);
        setOffDuringOn(false);
        // An error can come with a change that is in effect (the two `io`
        // answers of design 9.2): the read shows it.
        refresh();
      }
    }
    return ok;
  }

  function change(
    next: Exclude<RemoteAccessChange, { kind: "turn_off" }>,
    area: Area,
  ): Promise<boolean> {
    return run(next.kind, area, () => api.setRemoteAccess(next));
  }

  /**
   * "Turn off", with its own busy flag: it runs also while another action
   * waits (a "Turn on" at the question of the OS or the key store).
   */
  async function turnOff(): Promise<void> {
    if (offBusy.current) return;
    offBusy.current = true;
    setTurningOff(true);
    setOffOutcome(null);
    try {
      await api.setRemoteAccess({ kind: "turn_off" });
    } catch (reason: unknown) {
      if (mounted.current) {
        setOffOutcome({ area: "switch", action: "turn_off", error: toCoreError(reason) });
      }
    } finally {
      offBusy.current = false;
      if (mounted.current) {
        setTurningOff(false);
        if (running.current === "turn_on") setOffDuringOn(true);
        refresh();
      }
    }
  }

  async function pair(): Promise<void> {
    await run("pair", "pairing", async () => {
      await api.beginPairing();
      if (!mounted.current) {
        // The page closed while the code was made: end it at once.
        await api.cancelPairing();
      }
    });
  }

  /**
   * Ends the pairing window. `cancel_pairing` is safe at each time, so it
   * never waits for another action.
   */
  const leavePairing = useCallback(() => {
    setShowText(false);
    api.cancelPairing().then(
      () => {
        if (mounted.current) refresh();
      },
      (reason: unknown) => {
        if (!mounted.current) return;
        setOutcome({ area: "pairing", action: "leave", error: toCoreError(reason) });
        refresh();
      },
    );
  }, [api, refresh]);

  // The clock passed the end of the code: hide it and end the window. The
  // timer of the core can end later, for example after a sleep of the
  // computer.
  const expired = showingCode && pairing !== null && clock >= pairing.endsAt;
  useEffect(() => {
    if (expired) leavePairing();
  }, [expired, leavePairing]);

  function line(item: Outcome): JSX.Element {
    // The texts of the core are whole sentences: show them as they are.
    switch (outcomeKind(item)) {
      case "status":
        return (
          <p className="hint remote-outcome" role="status">
            {errorText(item.error)}
          </p>
        );
      case "warning":
        return (
          <p className="settings-warning remote-outcome" role="status">
            {errorText(item.error)}
          </p>
        );
      case "error":
        return (
          <p className="field-error" role="alert">
            {errorText(item.error)}
          </p>
        );
    }
  }

  function outcomeLine(area: Area): JSX.Element | null {
    if (outcome === null || outcome.area !== area) return null;
    return line(outcome);
  }

  const turnOffButton = (label: string) => (
    <button
      type="button"
      aria-disabled={turningOff}
      onClick={() => {
        if (!turningOff) void turnOff();
      }}
    >
      {turningOff ? "Turning off…" : label}
    </button>
  );

  const legend = <legend>Remote access</legend>;

  if (view === null) {
    return (
      <fieldset className="settings-group remote-group">
        {legend}
        {readError === null ? (
          <p className="hint">Reading the state of remote access…</p>
        ) : (
          <>
            <p className="field-error" role="alert">
              The state of remote access was not read: {errorText(readError)}
            </p>
            <div className="settings-actions settings-actions-top">
              <button type="button" onClick={refresh}>
                Read again
              </button>
              {turnOffButton("Turn off")}
            </div>
            <p className="hint">{TURN_OFF_TEXT}</p>
            {offOutcome !== null && line(offOutcome)}
          </>
        )}
      </fieldset>
    );
  }

  const state = view.state;
  const switchedOn = state.kind === "on" || state.kind === "starting";
  // Each other control waits while an action or a "Turn off" runs.
  const isBusy = action !== null || turningOff;
  // The switch turns off in `starting` and `on`, also while a "Turn on"
  // waits; it turns on only when nothing runs.
  const switchInactive = switchedOn ? turningOff : isBusy;
  const network = networkText(system);
  // The stored values of these two are known only after the check of the
  // file, or when no file exists: the core says so in `checked` (issue #599).
  const settingsKnown = view.checked;
  // The switch shows what the OS says (design 13.2, issue #624). While
  // remote access is off, it shows only when the OS still has the login
  // item, so that the user can remove it here.
  const loginWhileOff = state.kind === "off" && view.startAtLogin && !view.startAtLoginUnknown;

  return (
    <fieldset className="settings-group remote-group" aria-describedby={`${id}-preview`}>
      {legend}
      <p className="hint" id={`${id}-preview`}>
        {previewText(view.ownRelay)}
      </p>

      <div className="settings-field">
        <label className="settings-check">
          <input
            type="checkbox"
            role="switch"
            checked={switchedOn}
            aria-checked={switchedOn}
            aria-disabled={switchInactive}
            aria-describedby={`${id}-state ${id}-texts`}
            onChange={() => {
              if (switchInactive) return;
              if (switchedOn) void turnOff();
              else void change({ kind: "turn_on" }, "switch");
            }}
          />
          Remote access
        </label>
        <div id={`${id}-state`} aria-live="polite" className="remote-state">
          {turningOff ? (
            <p>Turning off…</p>
          ) : action === "turn_on" && offDuringOn ? (
            <p>
              <span className={`remote-state-${state.kind}`}>{stateSentence(state)}</span>{" "}
              {QUESTION_OPEN_TEXT}
            </p>
          ) : action === "turn_on" ? (
            <p>Turning on… Answer the question of your computer.</p>
          ) : (
            <p>
              <span className={`remote-state-${state.kind}`}>{stateText(state)}</span>
              {state.kind === "starting" && <> {STARTING_TEXT}</>}
            </p>
          )}
          {state.kind === "failed" && action === null && !turningOff && (
            <p className="remote-failed">{failedText(state.reason)}</p>
          )}
        </div>
        {state.kind === "failed" && (
          <>
            <div className="settings-actions settings-actions-top">
              {canTryAgain(state.reason) && (
                <button
                  type="button"
                  aria-disabled={isBusy}
                  onClick={() => {
                    if (!isBusy) void change({ kind: "turn_on" }, "switch");
                  }}
                >
                  Try again
                </button>
              )}
              {turnOffButton("Turn off")}
            </div>
            <p className="hint">{TURN_OFF_TEXT}</p>
          </>
        )}
        {outcomeLine("switch")}
        {offOutcome !== null &&
          // A warning of a "Turn off" says that remote access is off: only
          // while the switch is off.
          (outcomeKind(offOutcome) !== "warning" || !switchedOn) &&
          line(offOutcome)}
        {offOutcome !== null &&
          outcomeKind(offOutcome) === "warning" &&
          !switchedOn &&
          state.kind !== "failed" && (
            // The `io` answers of "Turn off": off for this run, but the next
            // start can still read "on" (design 9.2). The switch is off, so
            // this button is the way to try the save again.
            <div className="settings-actions settings-actions-top">
              {turnOffButton("Turn off again")}
            </div>
          )}
        <ul className="hint remote-texts" id={`${id}-texts`}>
          {switchTexts(view.systemWarning).map((text) => (
            <li
              key={text}
              className={text === view.systemWarning ? "remote-system-text" : undefined}
            >
              {text}
            </li>
          ))}
          {network !== null && !switchedOn && <li>{network}</li>}
        </ul>
      </div>

      {(state.kind === "on" || pairing !== null) && (
        <PairingPart
          view={view}
          clock={clock}
          expired={expired}
          busy={isBusy}
          making={action === "pair"}
          showText={showText}
          onShowText={setShowText}
          onPair={() => void pair()}
          onLeave={leavePairing}
          outcome={outcomeLine("pairing")}
        />
      )}

      <PhonesPart
        view={view}
        busy={isBusy}
        formatTime={formatTime}
        outcome={outcomeLine("phones")}
        onRemove={setRemoving}
      />

      {(state.kind === "on" || loginWhileOff) && (
        <div className="settings-field">
          <label className="settings-check">
            <input
              type="checkbox"
              checked={view.startAtLogin}
              aria-disabled={isBusy}
              aria-describedby={`${id}-login`}
              onChange={() => {
                if (isBusy) return;
                void change({ kind: "start_at_login", on: !view.startAtLogin }, "login");
              }}
            />
            Start at login
          </label>
          <p className="hint" id={`${id}-login`}>
            {loginWhileOff ? LOGIN_WHILE_OFF_TEXT : START_AT_LOGIN_TEXT}
          </p>
          {view.startAtLoginUnknown && <p className="hint">{LOGIN_UNKNOWN_TEXT}</p>}
          {outcomeLine("login")}
        </div>
      )}

      {!settingsKnown && (
        <div className="settings-field">
          <p className="hint">{SETTINGS_LATER_TEXT}</p>
        </div>
      )}

      {settingsKnown && (
        <div className="settings-field">
          <label htmlFor={`${id}-awake`}>Keep the computer awake</label>
          <select
            id={`${id}-awake`}
            value={view.stayAwake}
            aria-disabled={isBusy}
            aria-describedby={`${id}-awake-hint`}
            onChange={(event) => {
              if (isBusy) return;
              const value = event.target.value as StayAwake;
              void change({ kind: "stay_awake", value }, "awake");
            }}
          >
            {STAY_AWAKE_ORDER.map((value) => (
              <option key={value} value={value}>
                {STAY_AWAKE_LABELS[value]}
              </option>
            ))}
          </select>
          <p className="hint" id={`${id}-awake-hint`}>
            {STAY_AWAKE_TEXT}
          </p>
          {outcomeLine("awake")}
        </div>
      )}

      {settingsKnown && (
        <OwnRelayForm
          coreValue={view.ownRelay}
          busy={isBusy}
          outcome={outcomeLine("relay")}
          onSave={(url) =>
            run("own_relay", "relay", () => api.setRemoteAccess({ kind: "own_relay", url }))
          }
        />
      )}

      <div className="settings-field">
        <div className="settings-actions settings-actions-top">
          <button
            type="button"
            className="remote-danger"
            aria-disabled={isBusy}
            aria-describedby={`${id}-reset`}
            onClick={() => {
              if (!isBusy) void change({ kind: "reset" }, "reset");
            }}
          >
            {action === "reset" ? "Waiting for your answer…" : "Reset remote access…"}
          </button>
        </div>
        <p className="hint" id={`${id}-reset`}>
          {RESET_TEXT}
        </p>
        {outcomeLine("reset")}
      </div>

      {removing !== null && (
        <RemoveDialog
          phone={removing}
          onRemove={async () => {
            // The dialog closes after the answer: the result shows under the list.
            await run("remove", "phones", () => api.revokePhone(removing.key));
            if (mounted.current) setRemoving(null);
          }}
          onClose={() => setRemoving(null)}
        />
      )}
    </fieldset>
  );
}

// ---------------------------------------------------------------------------

function PairingPart(props: {
  view: RemoteAccessView;
  clock: number;
  /** The clock passed the end of the code: the code is hidden. */
  expired: boolean;
  busy: boolean;
  making: boolean;
  showText: boolean;
  onShowText: (on: boolean) => void;
  onPair: () => void;
  onLeave: () => void;
  outcome: JSX.Element | null;
}): JSX.Element {
  const id = useId();
  const pairing = props.view.pairing;
  const on = props.view.state.kind === "on";
  const pairButton = (label: string) => (
    <button
      type="button"
      className="primary"
      aria-disabled={props.busy || !on}
      onClick={() => {
        if (!props.busy && on) props.onPair();
      }}
    >
      {props.making ? "Making a code…" : label}
    </button>
  );

  return (
    <section className="settings-field remote-pairing" aria-labelledby={`${id}-title`}>
      <h3 className="settings-subheading" id={`${id}-title`}>
        Pair a phone
      </h3>
      {pairing === null && (
        <div className="settings-actions settings-actions-top">{pairButton("Pair a phone")}</div>
      )}
      {pairing !== null && pairing.step.kind === "show_code" && props.expired && (
        <>
          <p role="status">{endedText({ kind: "no_code" })}</p>
          <div className="settings-actions settings-actions-top">
            {on && pairButton("Pair again")}
            <button type="button" onClick={props.onLeave}>
              Close
            </button>
          </div>
        </>
      )}
      {pairing !== null && pairing.step.kind === "show_code" && !props.expired && (
        <div className="remote-code">
          <QrCode text={pairing.text} label="The pairing code as a QR code" />
          <div className="remote-code-side">
            <p>{SCAN_TEXT}</p>
            <p className="settings-warning">{PASSWORD_TEXT}</p>
            <p aria-live="off">The code ends in {timeLeft(pairing.endsAt, props.clock)}.</p>
            {props.showText && (
              <p>
                <code className="remote-pair-text">{pairing.text}</code>
              </p>
            )}
            <div className="settings-actions settings-actions-top">
              <button
                type="button"
                aria-expanded={props.showText}
                onClick={() => props.onShowText(!props.showText)}
              >
                {props.showText ? "Hide the text" : "Show as text"}
              </button>
              <button type="button" onClick={props.onLeave}>
                Cancel
              </button>
            </div>
          </div>
        </div>
      )}
      {pairing !== null && pairing.step.kind === "asking" && (
        <>
          <p role="status">
            A phone asks to pair: “<bdi className="remote-name">{pairing.step.phoneName}</bdi>”.
          </p>
          <p>{ASKING_TEXT}</p>
          <div className="settings-actions settings-actions-top">
            <button type="button" onClick={props.onLeave}>
              Cancel
            </button>
          </div>
        </>
      )}
      {pairing !== null && pairing.step.kind === "paired" && (
        <>
          <p role="status">
            “<bdi className="remote-name">{pairing.step.phoneName}</bdi>” is paired.
          </p>
          <div className="settings-actions settings-actions-top">
            <button type="button" onClick={props.onLeave}>
              Done
            </button>
          </div>
        </>
      )}
      {pairing !== null && pairing.step.kind === "ended" && (
        <>
          <p role="status">{endedText(pairing.step.reason)}</p>
          <div className="settings-actions settings-actions-top">
            {on && pairButton("Pair again")}
            <button type="button" onClick={props.onLeave}>
              Close
            </button>
          </div>
        </>
      )}
      {props.outcome}
    </section>
  );
}

function PhonesPart(props: {
  view: RemoteAccessView;
  busy: boolean;
  formatTime: (at: number) => string;
  outcome: JSX.Element | null;
  onRemove: (phone: PairedPhone) => void;
}): JSX.Element {
  const id = useId();
  const phones = props.view.phones;
  return (
    <section className="settings-field" aria-labelledby={`${id}-title`}>
      <h3 className="settings-subheading" id={`${id}-title`}>
        Paired phones
      </h3>
      {phones.length === 0 ? (
        <p className="hint">
          {props.view.state.kind === "on"
            ? "No phone is paired."
            : "The list of paired phones shows when remote access is on."}
        </p>
      ) : (
        <ul className="remote-phones" aria-labelledby={`${id}-title`}>
          {phones.map((phone) => (
            <li key={phone.key} className="remote-phone">
              <div className="remote-phone-text">
                <span className="remote-phone-name">
                  <span>
                    “<bdi className="remote-name">{phone.name}</bdi>”
                  </span>
                  {phone.connected && <span className="remote-badge">Connected now</span>}
                  {!phone.confirmed && (
                    <span className="remote-badge remote-badge-warn">Not confirmed</span>
                  )}
                </span>
                <span className="hint">
                  Paired on {props.formatTime(phone.pairedAt)}.{" "}
                  {phone.lastSeen === null
                    ? "Not seen yet."
                    : `Last seen ${props.formatTime(phone.lastSeen)}.`}{" "}
                  Key {phone.key}.
                </span>
                {!phone.confirmed && <span className="hint">{NOT_CONFIRMED_TEXT}</span>}
              </div>
              <button
                type="button"
                aria-disabled={props.busy}
                aria-label={`Remove ${phone.name}`}
                onClick={() => {
                  if (!props.busy) props.onRemove(phone);
                }}
              >
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      {props.outcome}
    </section>
  );
}

/**
 * The own relay (design 18), with the rule of two screens (design 11.2): a
 * form with an edit keeps the text of the user; when the core changed the
 * value meanwhile, the form shows "This changed while this form was open."
 */
function OwnRelayForm(props: {
  coreValue: string | null;
  busy: boolean;
  outcome: JSX.Element | null;
  onSave: (url: string | null) => Promise<boolean>;
}): JSX.Element {
  const id = useId();
  const core = props.coreValue ?? "";
  const [loaded, setLoaded] = useState(core);
  const [draft, setDraft] = useState(core);
  const [saved, setSaved] = useState<string | null>(null);
  // A new value of the core replaces a form with no edit, a form that has
  // the same value, and the form of a save that this form made.
  if (core !== loaded && (draft === loaded || draft === core || saved !== null)) {
    setLoaded(core);
    setDraft(core);
    setSaved(null);
  }
  const changed = core !== loaded;
  const edited = draft.trim() !== loaded;

  async function save(url: string | null): Promise<void> {
    setSaved(url ?? "");
    const ok = await props.onSave(url);
    if (!ok) setSaved(null);
  }

  return (
    <form
      className="settings-field"
      onSubmit={(event) => {
        event.preventDefault();
        if (props.busy || !edited) return;
        const url = draft.trim();
        void save(url === "" ? null : url);
      }}
    >
      <label htmlFor={`${id}-relay`}>Own relay</label>
      <input
        id={`${id}-relay`}
        type="url"
        inputMode="url"
        spellCheck={false}
        autoComplete="off"
        placeholder="https://relay.example.com"
        value={draft}
        aria-describedby={`${id}-relay-hint`}
        onChange={(event) => setDraft(event.target.value)}
      />
      <p className="hint" id={`${id}-relay-hint`}>
        {OWN_RELAY_TEXT} {LOOKUP_TEXT}
      </p>
      {changed && edited && (
        <ChangedLine
          onUse={() => {
            setLoaded(core);
            setDraft(core);
          }}
        />
      )}
      <div className="settings-actions settings-actions-top">
        <button type="submit" aria-disabled={props.busy || !edited}>
          Save
        </button>
        {props.coreValue !== null && (
          <button
            type="button"
            aria-disabled={props.busy}
            onClick={() => {
              if (!props.busy) void save(null);
            }}
          >
            Use the public relays
          </button>
        )}
      </div>
      {props.outcome}
    </form>
  );
}

function RemoveDialog(props: {
  phone: PairedPhone;
  onRemove: () => Promise<void>;
  onClose: () => void;
}): JSX.Element {
  const id = useId();
  const [running, setRunning] = useState(false);
  // A remove takes access away: the focus starts on Cancel.
  const cancelButton = useRef<HTMLButtonElement>(null);
  const returnFocus: RefObject<HTMLElement | null>[] = [];

  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-question`}
      initialFocus={cancelButton}
      returnFocus={returnFocus}
      busy={running}
      onClose={props.onClose}
    >
      <h2 id={`${id}-title`}>Remove the phone</h2>
      <p id={`${id}-question`}>
        Remove “<bdi className="remote-name">{props.phone.name}</bdi>”? The phone loses its access
        at once. To use it again, pair it again.
      </p>
      {running && (
        <p className="muted" role="status">
          Removing…
        </p>
      )}
      <div className="room-actions-dialog-buttons">
        <button
          type="button"
          className="remote-danger"
          aria-disabled={running}
          onClick={() => {
            if (running) return;
            setRunning(true);
            void props.onRemove();
          }}
        >
          {running ? "Removing…" : "Remove phone"}
        </button>
        <button
          ref={cancelButton}
          type="button"
          aria-disabled={running}
          onClick={() => {
            if (!running) props.onClose();
          }}
        >
          Cancel
        </button>
      </div>
    </Modal>
  );
}
