// The controls of the human in the timeline (docs/design-m2.md, 11.4;
// docs/design-m5.md, 15.4): Deliver, Redirect and Dismiss on a message that
// waits at the gate, Continue on a depth-cap event, and Accept and Keep open
// on a close proposal. Each control shows the error of its call near itself.

import { type FormEvent, type JSX, useId, useRef, useState } from "react";
import type { DecisionDraft } from "../../bindings/DecisionDraft";
import type { MemberView } from "../../bindings/MemberView";
import type { MessageView } from "../../bindings/MessageView";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { ActionsOffNote, describedBy as joinIds, useActionsOff } from "../actionsOff/actionsOff";
import { charCount, DELIVER_NONE_TEXT, NOTE_LIMIT, type Part, REASON_HINT } from "./describe";

/** A line of parts. Each member name is isolated in a `bdi`. */
export function Parts(props: { parts: readonly Part[] }): JSX.Element {
  return (
    <>
      {props.parts.map((part, index) =>
        typeof part === "string" ? (
          // biome-ignore lint/suspicious/noArrayIndexKey: the parts of one line are fixed.
          <span key={index}>{part}</span>
        ) : (
          // biome-ignore lint/suspicious/noArrayIndexKey: the parts of one line are fixed.
          <bdi key={index} className="timeline-name">
            {part.name}
          </bdi>
        ),
      )}
    </>
  );
}

/**
 * The text of an error of the core under a control. The hub writes its texts
 * for an agent, in lower case (design-m5 9.4). The timeline shows them as a
 * sentence: "Decide message #10 first: …" (design-m5 15.4).
 */
export function controlErrorText(reason: unknown): string {
  const text = errorText(toCoreError(reason));
  const first = text.codePointAt(0);
  if (first === undefined) {
    return text;
  }
  const head = String.fromCodePoint(first);
  const sentence = head.toUpperCase() + text.slice(head.length);
  // A sentence ends with a stop, as the example of 15.4.
  return /[.?!…]$/.test(sentence) ? sentence : `${sentence}.`;
}

/**
 * Runs one call of a control: `busy` while it runs, and its error text when
 * it rejects. A second call while one runs does nothing: a ref holds the
 * busy state, so two clicks before the next render send one command.
 */
function useCall(): {
  busy: boolean;
  error: string | null;
  run: (call: () => Promise<void>) => Promise<boolean>;
  clear: () => void;
} {
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const [error, setError] = useState<string | null>(null);
  async function run(call: () => Promise<void>): Promise<boolean> {
    if (running.current) {
      return false;
    }
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      await call();
      return true;
    } catch (reason) {
      // Show the text of the core. Decide on nothing in it.
      setError(controlErrorText(reason));
      return false;
    } finally {
      running.current = false;
      setBusy(false);
    }
  }
  return { busy, error, run, clear: () => setError(null) };
}

/** Calls `onDone` after a call that the core took. */
async function finish(done: Promise<boolean>, onDone: (() => void) | undefined): Promise<void> {
  if (await done) {
    onDone?.();
  }
}

function CallError(props: { id: string; error: string | null }): JSX.Element | null {
  if (props.error === null) {
    return null;
  }
  return (
    <p id={props.id} className="field-error timeline-control-error" role="alert">
      {props.error}
    </p>
  );
}

/** The count of characters of a note, with a warning above the limit. */
function Counter(props: { id: string; text: string }): JSX.Element {
  const count = charCount(props.text);
  const over = count > NOTE_LIMIT;
  return (
    <span id={props.id} className={over ? "timeline-counter field-error" : "timeline-counter hint"}>
      {over
        ? `${count} of ${NOTE_LIMIT} characters: too long.`
        : `${count} of ${NOTE_LIMIT} characters.`}
    </span>
  );
}

/** The props of `GateControls` (docs/design-m5.md, section 15.7). */
export type GateControlsProps = {
  message: MessageView;
  /** The members that a redirect can name: each active agent but the sender. */
  targets: MemberView[];
  /** The message names an active agent that "Deliver" can deliver to. */
  canDeliver: boolean;
  /** The gate decision of the human. Rejects with a `CoreError`. */
  onDecide(decision: DecisionDraft): Promise<void>;
  /** Called after a decision that the core took: the controls then go away. */
  onDone?: () => void;
};

/**
 * "Deliver", "Redirect…" and "Dismiss…" of the human on a message that waits
 * (PRD 11.2; docs/design-m5.md, sections 5.6 and 15.4). The reason is
 * optional (decision 12): the hub tells the sender in each case. The hub
 * checks each name and each rule again and is the authority. A reason with
 * no visible character is no reason. While a call runs, each control is
 * disabled, and one click sends one command.
 */
export function GateControls(props: GateControlsProps): JSX.Element {
  const { message, targets, canDeliver, onDecide } = props;
  const seq = message.seq;
  const id = useId();
  const [open, setOpen] = useState<"redirect" | "dismiss" | null>(null);
  const [picked, setPicked] = useState<readonly string[]>([]);
  const [reason, setReason] = useState("");
  const call = useCall();
  // Design 12 (issue #632): each decision is off while the phone has no connection.
  const actionsOff = useActionsOff();

  const names = targets.map((member) => member.name);
  // Only the names that can still be named (a member can leave while the form is open).
  const chosen = picked.filter((name) => names.includes(name));
  const reasonOver = charCount(reason) > NOTE_LIMIT;
  const reasonValue = reason.trim().length === 0 ? null : reason;
  const canRedirect = !call.busy && chosen.length > 0 && !reasonOver;
  const canDismiss = !call.busy && !reasonOver;

  function toggle(form: "redirect" | "dismiss"): void {
    call.clear();
    setOpen((current) => (current === form ? null : form));
  }

  async function decide(decision: DecisionDraft): Promise<void> {
    if (actionsOff.off) return;
    if (await call.run(() => onDecide(decision))) {
      setOpen(null);
      setPicked([]);
      setReason("");
      props.onDone?.();
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (open === "redirect" && canRedirect) {
      await decide({ action: "redirect", to: [...chosen], reason: reasonValue });
    } else if (open === "dismiss" && canDismiss) {
      await decide({ action: "refuse", reason: reasonValue });
    }
  }

  const errorId = `${id}-error`;
  const reasonDescribed = `${id}-count ${id}-hint${call.error === null ? "" : ` ${errorId}`}`;
  return (
    <div className="timeline-controls timeline-gate">
      <div className="timeline-control-buttons timeline-gate-buttons">
        <button
          type="button"
          className="primary"
          aria-label={`Deliver message #${seq}`}
          aria-busy={call.busy && open === null}
          aria-describedby={joinIds(canDeliver ? undefined : `${id}-deliver`, actionsOff.noteId)}
          disabled={call.busy || !canDeliver || actionsOff.off}
          onClick={() => void decide({ action: "allow" })}
        >
          Deliver
        </button>
        <button
          type="button"
          aria-label={`Redirect message #${seq}`}
          aria-expanded={open === "redirect"}
          aria-controls={open === "redirect" ? `${id}-form` : undefined}
          disabled={call.busy}
          onClick={() => toggle("redirect")}
        >
          Redirect…
        </button>
        <button
          type="button"
          aria-label={`Dismiss message #${seq}`}
          aria-expanded={open === "dismiss"}
          aria-controls={open === "dismiss" ? `${id}-form` : undefined}
          disabled={call.busy}
          onClick={() => toggle("dismiss")}
        >
          Dismiss…
        </button>
      </div>
      {!canDeliver && (
        <p id={`${id}-deliver`} className="hint timeline-control-hint">
          {DELIVER_NONE_TEXT}
        </p>
      )}
      {open !== null && (
        <form
          id={`${id}-form`}
          className="timeline-decide"
          aria-label={open === "redirect" ? `Redirect message #${seq}` : `Dismiss message #${seq}`}
          onSubmit={(event) => void submit(event)}
        >
          {open === "redirect" && (
            <fieldset className="timeline-targets" disabled={call.busy}>
              <legend>Recipients</legend>
              {targets.length === 0 ? (
                <p className="hint">No agent can get this message.</p>
              ) : (
                targets.map((member) => (
                  <label key={member.id} className="timeline-target">
                    <input
                      type="checkbox"
                      checked={chosen.includes(member.name)}
                      onChange={(event) => {
                        const on = event.target.checked;
                        const name = member.name;
                        setPicked((before) =>
                          on ? [...before, name] : before.filter((item) => item !== name),
                        );
                      }}
                    />
                    <bdi>{member.name}</bdi>
                  </label>
                ))
              )}
            </fieldset>
          )}
          <label className="timeline-field" htmlFor={`${id}-reason`}>
            Reason (optional)
          </label>
          <textarea
            id={`${id}-reason`}
            rows={2}
            value={reason}
            readOnly={call.busy}
            aria-describedby={reasonDescribed}
            aria-invalid={reasonOver}
            onChange={(event) => setReason(event.target.value)}
          />
          <Counter id={`${id}-count`} text={reason} />
          <p id={`${id}-hint`} className="hint timeline-control-hint">
            {REASON_HINT}
          </p>
          <div className="timeline-control-buttons">
            <button
              type="submit"
              className="primary"
              aria-busy={call.busy}
              aria-describedby={actionsOff.noteId}
              disabled={(open === "redirect" ? !canRedirect : !canDismiss) || actionsOff.off}
            >
              {open === "redirect" ? "Redirect" : "Dismiss"}
            </button>
            <button type="button" disabled={call.busy} onClick={() => setOpen(null)}>
              Cancel
            </button>
          </div>
        </form>
      )}
      <ActionsOffNote state={actionsOff} />
      <CallError id={errorId} error={call.error} />
    </div>
  );
}

/** Continue on a depth-cap event while its message is `capped` (design-m2 5.5). */
export function ContinueControl(props: {
  seq: number;
  onContinue: (seq: number) => Promise<void>;
  onDone?: () => void;
}): JSX.Element {
  const id = useId();
  const call = useCall();
  const actionsOff = useActionsOff();
  return (
    <div className="timeline-controls">
      <div className="timeline-control-buttons">
        <button
          type="button"
          className="primary"
          aria-label={`Continue message #${props.seq}`}
          aria-busy={call.busy}
          aria-describedby={joinIds(call.error === null ? undefined : id, actionsOff.noteId)}
          disabled={call.busy || actionsOff.off}
          onClick={() =>
            void finish(
              call.run(() => props.onContinue(props.seq)),
              props.onDone,
            )
          }
        >
          Continue
        </button>
      </div>
      <ActionsOffNote state={actionsOff} />
      <CallError id={id} error={call.error} />
    </div>
  );
}

/** Accept and Keep open on a close proposal while it is open (design-m2 5.8). */
export function CloseControls(props: {
  onAnswerClose: (accept: boolean) => Promise<void>;
  onDone?: () => void;
}): JSX.Element {
  const id = useId();
  const call = useCall();
  const actionsOff = useActionsOff();
  const describedBy = joinIds(call.error === null ? undefined : id, actionsOff.noteId);
  return (
    <div className="timeline-controls">
      <div className="timeline-control-buttons">
        <button
          type="button"
          className="primary"
          aria-describedby={describedBy}
          disabled={call.busy || actionsOff.off}
          onClick={() =>
            void finish(
              call.run(() => props.onAnswerClose(true)),
              props.onDone,
            )
          }
        >
          Accept
        </button>
        <button
          type="button"
          aria-describedby={describedBy}
          disabled={call.busy || actionsOff.off}
          onClick={() =>
            void finish(
              call.run(() => props.onAnswerClose(false)),
              props.onDone,
            )
          }
        >
          Keep open
        </button>
      </div>
      <ActionsOffNote state={actionsOff} />
      <CallError id={id} error={call.error} />
    </div>
  );
}
