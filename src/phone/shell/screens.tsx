// The screens that only the phone has (docs/design-phone.md, sections 8, 12,
// 16.1 and 17; phone issue 4.1). Each screen has words: no empty screen and
// no spinner with no text. `PhoneShell.tsx` decides which one shows.

import { type JSX, type ReactNode, useEffect, useId, useRef, useState } from "react";
import type { LinkState } from "../../bindings/LinkState";
import { useBackLayer } from "../../features/roomSettings/Modal";
import { type Action, useAction } from "./context";
import { hintFrom, type LinkMemory, NO_MEMORY, nextMemory } from "./linkMemory";
import type { PhoneApi } from "./phoneApi";
import {
  CHOOSE_ANOTHER,
  COMPUTERS_TITLE,
  CONNECTING_TITLE,
  LOCKED_HINT,
  LOCKED_TITLE,
  NO_COMPUTER_TEXT,
  NO_CONNECTION_TEXT,
  NO_CONNECTION_TITLE,
  NOT_UNLOCKED,
  PAIR_BEGIN_BUSY,
  PAIR_DIGITS_TEXT,
  PAIR_SCAN_BUSY,
  PAIR_STOPPING,
  PAIR_TEXT_HINT,
  PAIR_TEXT_LABEL,
  PAIR_TITLE,
  PASSWORD_HINT,
  PASSWORD_HINT_AFTER_MS,
  REMOVE_COMPUTER_QUESTION,
  reasonText,
  START_AGAIN_BUSY,
  START_AGAIN_LABEL,
  START_AGAIN_QUESTION,
  STARTING_TEXT,
  UNLOCK_WAITING,
} from "./texts";
import type { ComputerView, PairingView, Removed } from "./types";

// ---------------------------------------------------------------------------
// Small parts

/** A page of the shell: a heading and its content, with the safe areas of the phone. */
function ShellPage(props: {
  title: string;
  children: ReactNode;
  onBack?: (() => void) | undefined;
  backLabel?: string;
}): JSX.Element {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    heading.current?.focus();
  }, []);
  return (
    <main className="phone-shell-page">
      <header className="phone-shell-bar">
        {props.onBack !== undefined && (
          <button type="button" onClick={props.onBack}>
            {props.backLabel ?? "Back"}
          </button>
        )}
        <h1 ref={heading} tabIndex={-1}>
          {props.title}
        </h1>
      </header>
      <div className="phone-shell-body">{props.children}</div>
    </main>
  );
}

function ErrorLine(props: { text: string | null }): JSX.Element | null {
  return props.text === null ? null : (
    <p className="field-error" role="alert">
      {props.text}
    </p>
  );
}

function BusyLine(props: { text: string }): JSX.Element {
  return (
    <p className="phone-shell-busy" role="status">
      {props.text}
    </p>
  );
}

// ---------------------------------------------------------------------------
// The cover (design 12, point 1 of PR #609)

/** A plain cover over each screen, with no content, while the app goes to the background. */
export function Cover(): JSX.Element {
  return <div className="phone-cover" data-testid="phone-cover" aria-hidden="true" />;
}

// ---------------------------------------------------------------------------
// The start, and a state that did not read

export function StartingScreen(): JSX.Element {
  return (
    <ShellPage title="Starting">
      <BusyLine text={STARTING_TEXT} />
    </ShellPage>
  );
}

export function ReadFailedScreen(props: { text: string; onRetry: () => void }): JSX.Element {
  return (
    <ShellPage title="The phone app did not start">
      <p className="field-error" role="alert">
        {props.text}
      </p>
      <button type="button" onClick={props.onRetry}>
        Try again
      </button>
    </ShellPage>
  );
}

// ---------------------------------------------------------------------------
// "Start again on this phone" (design 16.1, points 5, 7 and 11 of PR #609)

/**
 * The button "Start again on this phone" with its question. While the phone
 * Rust works (up to 2 s for a pairing, then the key store), the button is
 * busy and says so. The phone Rust loads the page again after it; `onDone`
 * reads the state for a page that stays (the browser).
 */
export function StartAgain(props: { api: PhoneApi; onDone: () => void }): JSX.Element {
  const [asking, setAsking] = useState(false);
  const action = useAction();
  if (action.busy) {
    return <BusyLine text={START_AGAIN_BUSY} />;
  }
  return (
    <div className="phone-start-again">
      {asking ? (
        <fieldset className="phone-question">
          <legend>{START_AGAIN_QUESTION}</legend>
          <div className="phone-shell-buttons">
            <button
              type="button"
              className="danger"
              onClick={() => {
                setAsking(false);
                action.run(() => props.api.startAgain(), props.onDone);
              }}
            >
              {START_AGAIN_LABEL}
            </button>
            <button type="button" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </fieldset>
      ) : (
        <button type="button" onClick={() => setAsking(true)}>
          {START_AGAIN_LABEL}…
        </button>
      )}
      <ErrorLine text={action.error} />
    </div>
  );
}

// ---------------------------------------------------------------------------
// The lock (design 16.1, points 2 and 6 of PR #609)

export function LockScreen(props: {
  api: PhoneApi;
  onUnlocked: () => void;
  onStartedAgain: () => void;
}): JSX.Element {
  const action = useAction();
  const [still, setStill] = useState(false);
  return (
    <ShellPage title={LOCKED_TITLE}>
      <p>{LOCKED_HINT}</p>
      {action.busy ? (
        <BusyLine text={UNLOCK_WAITING} />
      ) : (
        <button
          type="button"
          className="primary"
          onClick={() => {
            setStill(false);
            action.run(
              () => props.api.unlock(),
              (unlocked) => {
                if (unlocked) props.onUnlocked();
                else setStill(true);
              },
            );
          }}
        >
          Unlock
        </button>
      )}
      {still && <p role="status">{NOT_UNLOCKED}</p>}
      <ErrorLine text={action.error} />
      <StartAgain api={props.api} onDone={props.onStartedAgain} />
    </ShellPage>
  );
}

// ---------------------------------------------------------------------------
// A key that does not read (point 5 of PR #609)

export function KeyProblemScreen(props: {
  text: string;
  api: PhoneApi;
  onStartedAgain: () => void;
}): JSX.Element {
  return (
    <ShellPage title="This phone has no key">
      <p className="field-error" role="alert">
        {props.text}
      </p>
      <StartAgain api={props.api} onDone={props.onStartedAgain} />
    </ShellPage>
  );
}

// ---------------------------------------------------------------------------
// The list of computers

export function ComputersScreen(props: {
  api: PhoneApi;
  computers: ComputerView[];
  listProblem: string | null;
  /** A sentence of an earlier step: a stopped pairing, a removal. */
  flash: string | null;
  /** `null`: no way back (no computer is open). */
  onBack: (() => void) | null;
  onOpened: () => void;
  onPair: () => void;
  onRemoved: (removed: Removed, computer: ComputerView) => void;
}): JSX.Element {
  useBackLayer(props.onBack !== null, () => {
    props.onBack?.();
    return true;
  });
  const open = useAction();
  return (
    <ShellPage
      title={COMPUTERS_TITLE}
      onBack={props.onBack ?? undefined}
      backLabel="Back to the computer"
    >
      {props.flash !== null && (
        <p className="notice" role="status">
          {props.flash}
        </p>
      )}
      <ErrorLine text={props.listProblem} />
      {props.computers.length === 0 ? (
        <p>{NO_COMPUTER_TEXT}</p>
      ) : (
        <ul className="phone-computers" aria-label="Paired computers">
          {props.computers.map((computer) => (
            <ComputerRow
              key={computer.key}
              api={props.api}
              computer={computer}
              opening={open}
              onOpened={props.onOpened}
              onRemoved={(removed) => props.onRemoved(removed, computer)}
            />
          ))}
        </ul>
      )}
      <ErrorLine text={open.error} />
      <button type="button" className="primary" onClick={props.onPair}>
        Pair a computer
      </button>
    </ShellPage>
  );
}

function ComputerRow(props: {
  api: PhoneApi;
  computer: ComputerView;
  opening: Action;
  onOpened: () => void;
  onRemoved: (removed: Removed) => void;
}): JSX.Element {
  const { computer } = props;
  const [asking, setAsking] = useState(false);
  const remove = useAction();
  return (
    <li className="phone-computer">
      <p className="phone-computer-name">
        <strong>{computer.called}</strong>{" "}
        <span className="hint">
          {computer.shortKey}
          {computer.open ? " · open" : ""}
        </span>
      </p>
      {remove.busy ? (
        <BusyLine text="Removing the computer…" />
      ) : asking ? (
        <fieldset className="phone-question">
          <legend>{REMOVE_COMPUTER_QUESTION}</legend>
          <div className="phone-shell-buttons">
            <button
              type="button"
              className="danger"
              onClick={() => {
                setAsking(false);
                remove.run(() => props.api.removeComputer(computer.key), props.onRemoved);
              }}
            >
              Remove
            </button>
            <button type="button" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </fieldset>
      ) : (
        <div className="phone-shell-buttons">
          <button
            type="button"
            disabled={props.opening.busy}
            aria-label={`Open ${computer.called}`}
            onClick={() => props.opening.run(() => props.api.open(computer.key), props.onOpened)}
          >
            Open
          </button>
          <button
            type="button"
            aria-label={`Remove ${computer.called}…`}
            onClick={() => setAsking(true)}
          >
            Remove…
          </button>
        </div>
      )}
      <ErrorLine text={remove.error} />
    </li>
  );
}

// ---------------------------------------------------------------------------
// Pairing (design 8.1, points 11 and 12 of PR #609)

export type PairingStep =
  | { step: "enter"; error: string | null }
  | { step: "scanning" }
  | { step: "beginning" }
  | { step: "digits"; view: PairingView }
  | { step: "stopping" };

export function PairingScreen(props: {
  step: PairingStep;
  canScan: boolean;
  onScan: () => void;
  onBegin: (text: string) => void;
  /** Back: gives `false` while the phone stops the pairing (the page stays). */
  onBack: () => boolean;
}): JSX.Element {
  const { step } = props;
  const [text, setText] = useState("");
  const id = useId();
  useBackLayer(true, () => props.onBack());
  return (
    <ShellPage
      title={PAIR_TITLE}
      onBack={() => {
        props.onBack();
      }}
    >
      {step.step === "enter" && (
        <form
          className="phone-pair-form"
          onSubmit={(event) => {
            event.preventDefault();
            if (text.trim() !== "") props.onBegin(text);
          }}
        >
          {props.canScan && (
            <button type="button" onClick={props.onScan}>
              Scan the code
            </button>
          )}
          <label htmlFor={`${id}-text`}>{PAIR_TEXT_LABEL}</label>
          <textarea
            id={`${id}-text`}
            value={text}
            rows={3}
            autoCapitalize="off"
            autoComplete="off"
            autoCorrect="off"
            spellCheck={false}
            aria-describedby={`${id}-hint`}
            onChange={(event) => setText(event.target.value)}
          />
          <p className="hint" id={`${id}-hint`}>
            {PAIR_TEXT_HINT}
          </p>
          <ErrorLine text={step.error} />
          <button type="submit" className="primary" disabled={text.trim() === ""}>
            Pair
          </button>
        </form>
      )}
      {step.step === "scanning" && <BusyLine text={PAIR_SCAN_BUSY} />}
      {step.step === "beginning" && <BusyLine text={PAIR_BEGIN_BUSY} />}
      {step.step === "digits" && (
        <div className="phone-pair-digits">
          {step.view.computerName !== null && (
            <p>
              Computer: <strong>{step.view.computerName}</strong>
            </p>
          )}
          <p className="phone-digits">
            <span aria-hidden="true">{step.view.digits}</span>
            <span className="phone-sr-only">
              The number: {step.view.digits.split("").join(" ")}
            </span>
          </p>
          <p>{PAIR_DIGITS_TEXT}</p>
          <BusyLine text="Waiting for the answer of the computer…" />
        </div>
      )}
      {step.step === "stopping" && <BusyLine text={PAIR_STOPPING} />}
    </ShellPage>
  );
}

// ---------------------------------------------------------------------------
// The link: "Connecting" and the line with no connection (design 12)

/**
 * The memory of the link (`linkMemory.ts`), kept by the shell for the open
 * computer, so that it runs through each `connecting` and through a change
 * of screen. It renders again when the hint of design 9.5 is due.
 */
export function useLinkMemory(link: LinkState | null, open: string | null): LinkMemory {
  const [state, setState] = useState<{ open: string | null; memory: LinkMemory }>({
    open,
    memory: NO_MEMORY,
  });
  const [, setTick] = useState(0);
  const base = state.open === open ? state.memory : NO_MEMORY;
  const next = nextMemory(base, link, Date.now());
  if (next !== state.memory || state.open !== open) setState({ open, memory: next });
  const due = hintFrom(next, PASSWORD_HINT_AFTER_MS);
  useEffect(() => {
    if (due === null) return;
    const left = due - Date.now();
    if (left <= 0) return;
    const timer = setTimeout(() => setTick((value) => value + 1), left);
    return () => clearTimeout(timer);
  }, [due]);
  return next;
}

/**
 * The sentence of a link that is not connected. During a try after a failed
 * one, the last reason stays, with "Trying again…". The hint of design 9.5
 * comes when it is due.
 */
export function linkText(link: LinkState | null, memory: LinkMemory): string {
  if (link?.kind === "connected") return "";
  if (memory.reason === null) return NO_CONNECTION_TEXT;
  const due = hintFrom(memory, PASSWORD_HINT_AFTER_MS);
  const hint = due !== null && Date.now() >= due ? ` ${PASSWORD_HINT}` : "";
  const trying = link === null || link.kind !== "stopped";
  return `${reasonText(memory.reason)}${hint}${trying ? " Trying again…" : ""}`;
}

/** True while a try runs (or the state is not known yet): "Try again now" is off. */
function trying(link: LinkState | null): boolean {
  return link === null || link.kind === "connecting";
}

export function ConnectingScreen(props: {
  api: PhoneApi;
  computer: string;
  link: LinkState | null;
  memory: LinkMemory;
  onChoose: () => void;
}): JSX.Element {
  const retry = useAction();
  const first = props.memory.reason === null;
  const stopped = props.link?.kind === "stopped";
  return (
    <ShellPage title={stopped ? NO_CONNECTION_TITLE : CONNECTING_TITLE}>
      <p>
        Computer: <strong>{props.computer}</strong>
      </p>
      <p role="status">
        {first ? `Connecting to ${props.computer}…` : linkText(props.link, props.memory)}
      </p>
      {/* The buttons keep their place during each try: "Try again now" is
          only off while a try runs. */}
      <button
        type="button"
        disabled={retry.busy || trying(props.link)}
        onClick={() => retry.run(() => props.api.retry())}
      >
        Try again now
      </button>
      <ErrorLine text={retry.error} />
      <button type="button" onClick={props.onChoose}>
        {CHOOSE_ANOTHER}
      </button>
    </ShellPage>
  );
}

/** The line at the top of the app while the link is not connected (design 12). */
export function NoConnectionLine(props: {
  api: PhoneApi;
  link: LinkState | null;
  memory: LinkMemory;
  onChoose: () => void;
}): JSX.Element | null {
  const retry = useAction();
  if (props.link?.kind === "connected") return null;
  // A link that stopped keeps its buttons also during the try that "Try
  // again now" starts, so that they do not move.
  const buttons =
    props.link?.kind === "stopped" ||
    (trying(props.link) && props.memory.stopped && props.memory.reason !== null);
  return (
    <div className="phone-offline-line" role="status">
      <span>{linkText(props.link, props.memory)}</span>
      {buttons && (
        <span className="phone-shell-buttons">
          <button
            type="button"
            disabled={retry.busy || trying(props.link)}
            onClick={() => retry.run(() => props.api.retry())}
          >
            Try again now
          </button>
          <button type="button" onClick={props.onChoose}>
            {CHOOSE_ANOTHER}
          </button>
        </span>
      )}
      {retry.error !== null && <span className="field-error"> {retry.error}</span>}
    </div>
  );
}
