// The controls of the human in the timeline (docs/design-m2.md, 11.4):
// Route and Dismiss on a message that needs routing, Continue on a depth-cap
// event, and Accept and Keep open on a close proposal. Each control shows the
// error of its call near itself.

import { type FormEvent, type JSX, useId, useState } from "react";
import type { DecisionDraft } from "../../bindings/DecisionDraft";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { charCount, NOTE_LIMIT, type Part } from "./describe";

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
 * Runs one call of a control: `busy` while it runs, and its error text when
 * it rejects. A second call while one runs does nothing.
 */
function useCall(): {
  busy: boolean;
  error: string | null;
  run: (call: () => Promise<void>) => Promise<boolean>;
  clear: () => void;
} {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function run(call: () => Promise<void>): Promise<boolean> {
    if (busy) {
      return false;
    }
    setBusy(true);
    setError(null);
    try {
      await call();
      return true;
    } catch (reason) {
      // Show the text of the core. Decide on nothing in it.
      setError(errorText(toCoreError(reason)));
      return false;
    } finally {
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

/**
 * Route and Dismiss of the human on a message that needs routing (PRD 11.2,
 * design-m2 5.4). `targets` holds the names of the members that a route can
 * name: each active agent but the sender. The hub checks each name again and
 * is the authority. A note with no visible character is no note.
 */
export function RoutingControls(props: {
  seq: number;
  targets: readonly string[];
  onDecide: (seq: number, decision: DecisionDraft) => Promise<void>;
  /** Called after a decision that the core took: the controls then go away. */
  onDone?: () => void;
}): JSX.Element {
  const { seq, targets, onDecide } = props;
  const id = useId();
  const [open, setOpen] = useState<"route" | "dismiss" | null>(null);
  const [picked, setPicked] = useState<readonly string[]>([]);
  const [note, setNote] = useState("");
  const [reason, setReason] = useState("");
  const call = useCall();

  // Only the names that can still be named (a member can leave while the form is open).
  const chosen = picked.filter((name) => targets.includes(name));
  const noteOver = charCount(note) > NOTE_LIMIT;
  const reasonOver = charCount(reason) > NOTE_LIMIT;
  const canRoute = !call.busy && chosen.length > 0 && !noteOver;
  const canDismiss = !call.busy && reason.trim().length > 0 && !reasonOver;

  function toggle(form: "route" | "dismiss"): void {
    call.clear();
    setOpen((current) => (current === form ? null : form));
  }

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    let decision: DecisionDraft;
    if (open === "route") {
      if (!canRoute) {
        return;
      }
      // M5 (docs/design-m5.md, section 6.3): the M2 form sends the draft
      // `redirect`. Issue 3.3 makes the M5 forms.
      decision = {
        action: "redirect",
        to: [...chosen],
        reason: note.trim().length === 0 ? null : note,
      };
    } else if (open === "dismiss") {
      if (!canDismiss) {
        return;
      }
      decision = { action: "refuse", reason };
    } else {
      return;
    }
    if (await call.run(() => onDecide(seq, decision))) {
      setOpen(null);
      setPicked([]);
      setNote("");
      setReason("");
      props.onDone?.();
    }
  }

  const errorId = `${id}-error`;
  return (
    <div className="timeline-controls">
      <div className="timeline-control-buttons">
        <button
          type="button"
          aria-label={`Route message #${seq}`}
          aria-expanded={open === "route"}
          aria-controls={open === "route" ? `${id}-form` : undefined}
          disabled={call.busy}
          onClick={() => toggle("route")}
        >
          Route…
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
      {open !== null && (
        <form
          id={`${id}-form`}
          className="timeline-decide"
          aria-label={open === "route" ? `Route message #${seq}` : `Dismiss message #${seq}`}
          onSubmit={(event) => void submit(event)}
        >
          {open === "route" ? (
            <>
              <fieldset className="timeline-targets" disabled={call.busy}>
                <legend>Recipients</legend>
                {targets.length === 0 ? (
                  <p className="hint">No agent can get this message.</p>
                ) : (
                  targets.map((name) => (
                    <label key={name} className="timeline-target">
                      <input
                        type="checkbox"
                        checked={chosen.includes(name)}
                        onChange={(event) => {
                          const on = event.target.checked;
                          setPicked((before) =>
                            on ? [...before, name] : before.filter((item) => item !== name),
                          );
                        }}
                      />
                      <bdi>{name}</bdi>
                    </label>
                  ))
                )}
              </fieldset>
              <label className="timeline-field" htmlFor={`${id}-note`}>
                Note (optional)
              </label>
              <textarea
                id={`${id}-note`}
                rows={2}
                value={note}
                readOnly={call.busy}
                aria-describedby={`${id}-count${call.error === null ? "" : ` ${errorId}`}`}
                aria-invalid={noteOver}
                onChange={(event) => setNote(event.target.value)}
              />
              <Counter id={`${id}-count`} text={note} />
            </>
          ) : (
            <>
              <label className="timeline-field" htmlFor={`${id}-reason`}>
                Reason
              </label>
              <textarea
                id={`${id}-reason`}
                rows={2}
                value={reason}
                readOnly={call.busy}
                required
                aria-describedby={`${id}-count${call.error === null ? "" : ` ${errorId}`}`}
                aria-invalid={reasonOver}
                onChange={(event) => setReason(event.target.value)}
              />
              <Counter id={`${id}-count`} text={reason} />
            </>
          )}
          <div className="timeline-control-buttons">
            <button
              type="submit"
              className="primary"
              aria-busy={call.busy}
              disabled={open === "route" ? !canRoute : !canDismiss}
            >
              {open === "route" ? "Route" : "Dismiss"}
            </button>
            <button type="button" disabled={call.busy} onClick={() => setOpen(null)}>
              Cancel
            </button>
          </div>
        </form>
      )}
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
  return (
    <div className="timeline-controls">
      <div className="timeline-control-buttons">
        <button
          type="button"
          className="primary"
          aria-label={`Continue message #${props.seq}`}
          aria-busy={call.busy}
          aria-describedby={call.error === null ? undefined : id}
          disabled={call.busy}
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
  const describedBy = call.error === null ? undefined : id;
  return (
    <div className="timeline-controls">
      <div className="timeline-control-buttons">
        <button
          type="button"
          className="primary"
          aria-describedby={describedBy}
          disabled={call.busy}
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
          disabled={call.busy}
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
      <CallError id={id} error={call.error} />
    </div>
  );
}
