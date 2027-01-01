// The context meter and the M3 actions of a member card (PRD 11.4, F4, F5,
// 8.4 to 8.6; docs/design-m3.md, sections 8, 9.4, 10 and 13.4).

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { CapabilityView } from "../../bindings/CapabilityView";
import type { MemberView } from "../../bindings/MemberView";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";
import { LateLine } from "../roomSettings/LateLine";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import {
  contextActions,
  KEEP_NOTE,
  meterStale,
  meterText,
  meterView,
  queuedLabel,
  queuedWhen,
  STALE_NOTE,
} from "./contextText";
import { attempt, Confirm, useBackFocus } from "./MemberActions";

/**
 * The M3 calls of a card. Each one rejects with a `CoreError` (for example
 * `invalid` for `NotRunning` or `Unsupported`): the card shows its text. An
 * `undefined` call hides its action.
 */
export type MemberM3Calls = {
  onCompact?: ((memberId: string, keep: string | null) => Promise<void>) | undefined;
  onRestart?: ((memberId: string) => Promise<void>) | undefined;
  onStopTurn?: ((memberId: string) => Promise<void>) | undefined;
  onStartFresh?: ((memberId: string) => Promise<void>) | undefined;
  /** Transcript: shows the view "Agents" of the room with this agent. */
  onOpenAgent?: ((memberId: string) => void) | undefined;
  /** Opens the Edit dialog of the member (the panel shows it). */
  onOpenEdit?: ((memberId: string) => void) | undefined;
};

/**
 * The context meter (section 8.1): percent and tokens, tokens only with no
 * window, "Not reported", the old value as "Compacted. Was ..." with no bar
 * after a compaction (issue #458), the queued request and "Compacting". The
 * meter element has the threshold of the member as its `high` mark.
 */
export function ContextMeter(props: {
  member: MemberView;
  capabilities: CapabilityView | null;
}): JSX.Element {
  const { member } = props;
  const view = meterView(member, props.capabilities);
  const stale = meterStale(view);
  const queued = member.queued;
  const when = queued === null ? null : queuedWhen(member);
  return (
    <div className="member-context">
      <p
        className={stale ? "member-context-line member-context-line-stale" : "member-context-line"}
      >
        <span className="member-context-label">Context: </span>
        <span className="member-context-value">{meterText(view)}</span>
      </p>
      {stale && <p className="member-context-stale-note">{STALE_NOTE}</p>}
      {/* A stale value has no bar: a bar of the old value looks current. */}
      {view.kind === "percent" && !stale && (
        <meter
          className="member-context-meter"
          min={0}
          max={view.window}
          value={Math.min(view.tokens, view.window)}
          low={(view.window * member.compactThreshold) / 100}
          high={(view.window * member.compactThreshold) / 100}
          optimum={0}
          aria-label={`Context of ${member.name}`}
          aria-valuetext={meterText(view)}
        />
      )}
      {member.state === "compacting" && <p className="member-context-step">Compacting…</p>}
      {queued !== null && (
        <p className="member-context-queued">
          {queuedLabel(queued)}
          {when !== null && `: ${when}`}
        </p>
      )}
    </div>
  );
}

/** The action whose last call failed, with its text. */
type Failure = { action: string; text: string };

/** The open part of the actions. */
type Open = "none" | "compact" | "restart" | "startFresh";

/**
 * The M3 actions of an agent card: Stop turn, Compact (a dialog with the keep
 * text), Restart with handoff and Start fresh (each with a confirmation),
 * Edit and Transcript. `contextActions` decides which ones show.
 *
 * A reply with no error changes nothing here: the core sends the new state
 * of the member (`member://changed`). A refusal shows its text below the
 * actions, also when the action went away meanwhile (for example Stop turn
 * after the turn ended).
 */
export function ContextActionsPart(
  props: {
    member: MemberView;
    capabilities: CapabilityView | null;
    roomClosed: boolean;
  } & MemberM3Calls,
): JSX.Element | null {
  const { member, capabilities } = props;
  const id = useId();
  const allowed = contextActions(member, capabilities, props.roomClosed);
  const [open, setOpen] = useState<Open>("none");
  const [busy, setBusy] = useState<string | null>(null);
  // Design 12 (issue #632): Stop turn is off with no connection.
  const actionsOff = useActionsOff();
  // The phone: an action keeps the page of the card for at most 30 s.
  const write = usePageWrite(busy !== null, pageWriteReason(`${busy ?? "The action"} runs.`), {
    key: `context:${member.id}`,
    what: `${busy ?? "The action"} of ${member.name} failed`,
    roomId: member.roomId,
  });
  const holding = (action: string): boolean => busy === action && write.holding;
  const [failure, setFailure] = useState<Failure | null>(null);
  const running = useRef(false);
  const compactButton = useRef<HTMLButtonElement>(null);
  const restartButton = useRef<HTMLButtonElement>(null);
  const freshButton = useRef<HTMLButtonElement>(null);
  const backFromCompact = useBackFocus(open === "none", compactButton);
  const backFromRestart = useBackFocus(open === "none", restartButton);
  const backFromFresh = useBackFocus(open === "none", freshButton);

  // A part whose action went away closes (for example Start fresh after the
  // member left `error`).
  const shown: Open =
    (open === "compact" && !allowed.compact) ||
    (open === "restart" && !allowed.restart) ||
    (open === "startFresh" && !allowed.startFresh)
      ? "none"
      : open;
  useEffect(() => {
    if (shown === "none" && open !== "none") {
      setOpen("none");
    }
  }, [shown, open]);

  async function run(action: string, call: () => Promise<void>): Promise<boolean> {
    if (running.current) {
      return false;
    }
    running.current = true;
    setBusy(action);
    setFailure(null);
    const error = await attempt(call);
    running.current = false;
    setBusy(null);
    if (error !== null) {
      write.failed(error);
      setFailure({ action, text: error });
      return false;
    }
    write.succeeded();
    return true;
  }

  function close(back: () => void): void {
    // After the time limit: the user leaves the dialog, and the write goes on.
    if (write.late) write.leave();
    back();
    setOpen("none");
  }

  // The end of a write: close its dialog only when the user did not leave it
  // (a dialog opened again after the limit stays; review of PR #608, P1-C).
  function closeAfter(back: () => void): void {
    if (!write.gone()) close(back);
  }

  const { onCompact, onRestart, onStopTurn, onStartFresh, onOpenAgent, onOpenEdit } = props;
  const showCompact = allowed.compact && onCompact !== undefined;
  const showRestart = allowed.restart && onRestart !== undefined;
  const showStop = allowed.stopTurn && onStopTurn !== undefined;
  const showFresh = allowed.startFresh && onStartFresh !== undefined;
  const showEdit = allowed.edit && onOpenEdit !== undefined;
  const showTranscript = onOpenAgent !== undefined && member.kind === "agent";
  if (
    !showCompact &&
    !showRestart &&
    !showStop &&
    !showFresh &&
    !showEdit &&
    !showTranscript &&
    failure === null
  ) {
    return null;
  }

  return (
    <div className="member-m3">
      <div className="member-actions">
        {showStop && (
          <button
            type="button"
            className="member-stop"
            aria-label={`Stop the turn of ${member.name}`}
            aria-disabled={busy !== null || actionsOff.off}
            aria-describedby={actionsOff.noteId}
            onClick={() => {
              if (!actionsOff.off) void run("Stop turn", () => onStopTurn(member.id));
            }}
          >
            {busy === "Stop turn" ? "Stopping…" : "Stop turn"}
          </button>
        )}
        {showCompact && (
          <button
            type="button"
            ref={compactButton}
            aria-label={`Compact the context of ${member.name}`}
            aria-expanded={shown === "compact"}
            onClick={() => {
              setFailure(null);
              setOpen(shown === "compact" ? "none" : "compact");
            }}
          >
            Compact
          </button>
        )}
        {showRestart && (
          <button
            type="button"
            ref={restartButton}
            aria-label={`Restart ${member.name} with a handoff note`}
            aria-expanded={shown === "restart"}
            onClick={() => {
              setFailure(null);
              setOpen(shown === "restart" ? "none" : "restart");
            }}
          >
            Restart with handoff
          </button>
        )}
        {showFresh && (
          <button
            type="button"
            ref={freshButton}
            aria-label={`Start ${member.name} fresh`}
            aria-expanded={shown === "startFresh"}
            onClick={() => {
              setFailure(null);
              setOpen(shown === "startFresh" ? "none" : "startFresh");
            }}
          >
            Start fresh
          </button>
        )}
        {showEdit && (
          <button
            type="button"
            aria-label={`Edit ${member.name}`}
            onClick={() => onOpenEdit(member.id)}
          >
            Edit
          </button>
        )}
        {showTranscript && (
          <button
            type="button"
            aria-label={`Open the transcript of ${member.name}`}
            onClick={() => onOpenAgent(member.id)}
          >
            Transcript
          </button>
        )}
      </div>
      {showStop && <ActionsOffNote state={actionsOff} />}
      {shown === "compact" && onCompact !== undefined && (
        <CompactDialog
          member={member}
          keepTaken={capabilities?.compactKeep === true}
          busy={holding("Compact")}
          late={busy === "Compact" && write.late}
          onCompact={async (keep) => {
            if (await run("Compact", () => onCompact(member.id, keep))) {
              closeAfter(backFromCompact);
            }
          }}
          onCancel={() => close(backFromCompact)}
        />
      )}
      {shown === "restart" && onRestart !== undefined && (
        <Confirm
          label={`Restart ${member.name} with a handoff note`}
          question={
            <>
              Restart <span className="members-untrusted">{member.name}</span> with a handoff note?
              The agent writes a note, its session ends, and a new session starts with the note. It
              runs when the agent is ready.
            </>
          }
          confirmLabel="Restart"
          focusCancel
          busy={holding("Restart")}
          late={busy === "Restart" && write.late}
          onConfirm={() =>
            void run("Restart", () => onRestart(member.id)).then((ok) => {
              if (ok) closeAfter(backFromRestart);
            })
          }
          onCancel={() => close(backFromRestart)}
        />
      )}
      {shown === "startFresh" && onStartFresh !== undefined && (
        <Confirm
          label={`Start ${member.name} fresh`}
          question={
            <>
              Start <span className="members-untrusted">{member.name}</span> fresh? Its session ends
              and the context of that session is lost. The new session gets the last messages of the
              room.
            </>
          }
          confirmLabel="Start fresh"
          focusCancel
          busy={holding("Start fresh")}
          late={busy === "Start fresh" && write.late}
          onConfirm={() =>
            void run("Start fresh", () => onStartFresh(member.id)).then((ok) => {
              if (ok) closeAfter(backFromFresh);
            })
          }
          onCancel={() => close(backFromFresh)}
        />
      )}
      {failure !== null && (
        <p className="field-error" id={`${id}-error`} role="alert">
          {failure.action} failed:{" "}
          <span className="members-untrusted" dir="auto">
            {failure.text}
          </span>
        </p>
      )}
      <LateLine late={write.late} />
    </div>
  );
}

/**
 * The Compact dialog (section 8.3): the optional "what to keep" text. For a
 * provider that takes no keep text (`compactKeep: false`), the dialog says
 * that the text goes with the next turn instead.
 */
function CompactDialog(props: {
  member: MemberView;
  keepTaken: boolean;
  busy: boolean;
  /** The phone: after the time limit, Cancel works and Compact stays off (see `Confirm`). */
  late?: boolean | undefined;
  onCompact: (keep: string | null) => Promise<void>;
  onCancel: () => void;
}): JSX.Element {
  const id = useId();
  const off = props.busy || props.late === true;
  const actionsOff = useActionsOff();
  const [keep, setKeep] = useState("");
  const field = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    field.current?.focus();
  }, []);
  return (
    <form
      className="member-confirm member-compact"
      aria-label={`Compact the context of ${props.member.name}`}
      onSubmit={(event) => {
        event.preventDefault();
        if (!off && !actionsOff.off) {
          void props.onCompact(keep.trim().length === 0 ? null : keep);
        }
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !props.busy) {
          event.preventDefault();
          props.onCancel();
        }
      }}
    >
      <p className="member-confirm-question">
        The agent compacts its context when it is ready. A running turn is not stopped.
      </p>
      <label htmlFor={`${id}-keep`}>What to keep (optional)</label>
      <textarea
        id={`${id}-keep`}
        ref={field}
        className="member-compact-keep"
        rows={3}
        value={keep}
        readOnly={off}
        aria-describedby={props.keepTaken ? undefined : `${id}-note`}
        onChange={(event) => setKeep(event.target.value)}
      />
      {!props.keepTaken && (
        <p className="hint" id={`${id}-note`}>
          {KEEP_NOTE}
        </p>
      )}
      <button
        type="submit"
        className="member-confirm-yes"
        aria-disabled={off || actionsOff.off}
        aria-describedby={actionsOff.noteId}
      >
        {off ? "Working…" : "Compact"}
      </button>{" "}
      <button type="button" disabled={props.busy} onClick={props.onCancel}>
        Cancel
      </button>
      <ActionsOffNote state={actionsOff} />
    </form>
  );
}
