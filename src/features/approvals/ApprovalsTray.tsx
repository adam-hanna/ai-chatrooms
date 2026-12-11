// The approvals tray (PRD 11.7; docs/design-m3.md, sections 7 and 13.4).

import {
  type JSX,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { ApprovalAnswer } from "../../bindings/ApprovalAnswer";
import type { ApprovalView } from "../../bindings/ApprovalView";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorKey, errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { type InputView, inputView, visibleText } from "./inputView";
import "./approvals.css";

export type ApprovalsTrayProps = {
  /** The open requests of each room. */
  approvals: ApprovalView[];
  rooms: Record<string, RoomSummary>;
  /** The member of a request, or `null` when the state has no such member. */
  members: (memberId: string) => MemberView | null;
  /** Rejects with a `CoreError`. */
  onAnswer: (approvalId: string, answer: ApprovalAnswer) => Promise<void>;
};

/**
 * The local state of one request in the tray. `reason`: the reason field is
 * open. `sending`: an answer waits for the core. `sent`: the core took the
 * answer, and the row goes when `approval://changed` comes. `failed`: the
 * core refused the answer; the tray then checks if the request is still open.
 */
type RowState = {
  phase: "idle" | "reason" | "sending" | "sent" | "failed";
  reason: string;
  error: CoreError | null;
};

/** A text about a request that left the tray. The human closes it. */
type TrayNote = { key: string; text: string };

const IDLE: RowState = { phase: "idle", reason: "", error: null };

/** The name of the agent and the room of a request, for the texts of the tray. */
function whoOf(props: ApprovalsTrayProps, approval: ApprovalView): string {
  const agent = props.members(approval.memberId)?.name ?? "an agent";
  const room = props.rooms[approval.roomId]?.name ?? "a room";
  return `${agent} in ${room} (${visibleText(approval.tool)})`;
}

/**
 * The approvals tray: a button with the count of the open requests, for the
 * header of the app, and the list of the requests below it.
 *
 * Each request shows its room, its agent, its tool, its exact input, the
 * working directory and the note of the driver as a warning. The actions
 * are Allow once, Always allow for this agent, and Deny with a reason. The
 * keys on a request: `A` allows once, `D` opens the reason field, `Enter`
 * in that field denies, the arrow keys move to the next or the previous
 * request. Always allow has no key: it is a wide action.
 *
 * The tray shows the requests of `approvals` and nothing else: the core is
 * the source of truth. A request can close at any time (the end of its turn,
 * Stop turn, an exit), also while its reason field is open or its answer is
 * in flight. When the human was at work on such a request, the tray keeps a
 * note about it. When the core refuses an answer and the request is still in
 * `approvals`, the request stays with the error text, and the human can
 * answer again.
 */
export function ApprovalsTray(props: ApprovalsTrayProps): JSX.Element {
  const { approvals, onAnswer } = props;
  const [open, setOpen] = useState(false);
  const [rows, setRows] = useState<Record<string, RowState>>({});
  const [notes, setNotes] = useState<TrayNote[]>([]);
  const panelId = useId();
  const button = useRef<HTMLButtonElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const items = useRef(new Map<string, HTMLElement>());
  /** The request that has the focus, and its place in the list. */
  const focused = useRef<{ id: string; index: number } | null>(null);
  /** The texts of the requests that the tray showed last, for the notes of a request that left. */
  const shown = useRef(new Map<string, string>());
  const noteCount = useRef(0);
  for (const approval of approvals) {
    shown.current.set(approval.id, whoOf(props, approval));
  }

  const setRow = useCallback((id: string, change: (row: RowState) => RowState) => {
    setRows((current) => ({ ...current, [id]: change(current[id] ?? IDLE) }));
  }, []);

  const addNote = useCallback((text: string) => {
    noteCount.current += 1;
    const key = `note-${noteCount.current}`;
    setNotes((current) => [...current, { key, text }]);
  }, []);

  // A request that left the tray: drop its local state. When the human was
  // at work on it (the reason field, or an answer that the core refused),
  // keep a note. An answer in flight waits for its result.
  useEffect(() => {
    const ids = new Set(approvals.map((approval) => approval.id));
    // Forget the texts of the requests that left and have no local state.
    for (const id of shown.current.keys()) {
      if (!ids.has(id) && !(id in rows)) {
        shown.current.delete(id);
      }
    }
    const gone = Object.entries(rows).filter(
      ([id, row]) => !ids.has(id) && row.phase !== "sending",
    );
    const failed = Object.entries(rows).filter(
      ([id, row]) => ids.has(id) && row.phase === "failed",
    );
    if (gone.length === 0 && failed.length === 0) {
      return;
    }
    for (const [id, row] of gone) {
      const who = shown.current.get(id) ?? "a request";
      if (row.phase === "failed" && row.error !== null) {
        addNote(`The request of ${who} ended before the answer: ${errorText(row.error)}`);
      } else if (row.phase === "reason") {
        addNote(`The request of ${who} ended before your answer.`);
      }
      shown.current.delete(id);
    }
    setRows((current) => {
      const next = { ...current };
      for (const [id] of gone) {
        delete next[id];
      }
      // The core refused the answer, and the request is still open: show
      // the error on the request, and let the human answer again.
      for (const [id] of failed) {
        const row = next[id];
        if (row !== undefined) {
          next[id] = { ...row, phase: "idle" };
        }
      }
      return next;
    });
  }, [approvals, rows, addNote]);

  // The request with the focus left: move the focus to the request at its
  // place, or to the heading of the tray.
  useLayoutEffect(() => {
    const current = focused.current;
    if (current === null || approvals.some((approval) => approval.id === current.id)) {
      return;
    }
    focused.current = null;
    const active = document.activeElement;
    if (active !== null && active !== document.body) {
      return;
    }
    const next = approvals[Math.min(current.index, approvals.length - 1)];
    const element = next === undefined ? null : items.current.get(next.id);
    (element ?? heading.current)?.focus();
  }, [approvals]);

  const answer = useCallback(
    async (approval: ApprovalView, value: ApprovalAnswer) => {
      setRow(approval.id, (row) => ({ ...row, phase: "sending", error: null }));
      try {
        await onAnswer(approval.id, value);
        setRow(approval.id, (row) => ({ ...row, phase: "sent" }));
      } catch (reason: unknown) {
        // The effect above decides: the request is still open (show the
        // error on it) or it left (keep a note).
        setRow(approval.id, (row) => ({ ...row, phase: "failed", error: toCoreError(reason) }));
      }
    },
    [onAnswer, setRow],
  );

  function move(from: number, step: number): void {
    const next = approvals[from + step];
    if (next !== undefined) {
      items.current.get(next.id)?.focus();
    }
  }

  function toggle(): void {
    setOpen((value) => !value);
  }

  // The tray opens: the focus goes to the first request, or to the heading.
  const wasOpen = useRef(false);
  useEffect(() => {
    if (open && !wasOpen.current) {
      const first = approvals[0];
      const element = first === undefined ? null : items.current.get(first.id);
      (element ?? heading.current)?.focus();
    }
    wasOpen.current = open;
  }, [open, approvals]);

  function close(): void {
    setOpen(false);
    button.current?.focus();
  }

  const count = approvals.length;

  return (
    <div className="approvals">
      <button
        ref={button}
        type="button"
        className={count > 0 ? "approvals-button approvals-waiting" : "approvals-button"}
        aria-expanded={open}
        aria-controls={panelId}
        onClick={toggle}
      >
        Approvals <span className="badge approvals-count">{count}</span>
      </button>
      {open && (
        <section
          id={panelId}
          className="approvals-panel"
          aria-label="Approvals"
          onKeyDown={(event) => {
            if (event.key === "Escape" && !event.defaultPrevented) {
              event.preventDefault();
              close();
            }
          }}
        >
          <div className="approvals-head">
            <h2 ref={heading} tabIndex={-1}>
              Open requests
            </h2>
            <button type="button" onClick={close}>
              Close
            </button>
          </div>
          {notes.length > 0 && (
            <ul className="approvals-notes" aria-label="Requests that ended">
              {notes.map((note) => (
                <li key={note.key} className="notice notice-error" role="alert">
                  <span>{note.text}</span>{" "}
                  <button
                    type="button"
                    onClick={() =>
                      setNotes((current) => current.filter((item) => item.key !== note.key))
                    }
                  >
                    Dismiss
                  </button>
                </li>
              ))}
            </ul>
          )}
          {count === 0 ? (
            <p className="muted">No request waits for an answer.</p>
          ) : (
            <>
              <p className="hint">
                Keys on a request: A allows once, D opens the reason field and Enter denies, the
                arrow keys move.
              </p>
              <ul className="approvals-list">
                {approvals.map((approval, index) => (
                  <li key={approval.id}>
                    <ApprovalItem
                      approval={approval}
                      room={props.rooms[approval.roomId] ?? null}
                      member={props.members(approval.memberId)}
                      row={rows[approval.id] ?? IDLE}
                      register={(element) => {
                        if (element === null) {
                          items.current.delete(approval.id);
                        } else {
                          items.current.set(approval.id, element);
                        }
                      }}
                      onFocus={() => {
                        focused.current = { id: approval.id, index };
                      }}
                      onMove={(step) => move(index, step)}
                      onAnswer={(value) => void answer(approval, value)}
                      onReason={(reason) => setRow(approval.id, (row) => ({ ...row, reason }))}
                      onOpenReason={() =>
                        setRow(approval.id, (row) =>
                          row.phase === "idle" ? { ...row, phase: "reason" } : row,
                        )
                      }
                      onCloseReason={() => {
                        setRow(approval.id, (row) =>
                          row.phase === "reason" ? { ...row, phase: "idle" } : row,
                        );
                        items.current.get(approval.id)?.focus();
                      }}
                    />
                  </li>
                ))}
              </ul>
            </>
          )}
        </section>
      )}
    </div>
  );
}

type ItemProps = {
  approval: ApprovalView;
  room: RoomSummary | null;
  member: MemberView | null;
  row: RowState;
  register: (element: HTMLElement | null) => void;
  onFocus: () => void;
  onMove: (step: number) => void;
  onAnswer: (answer: ApprovalAnswer) => void;
  onReason: (reason: string) => void;
  onOpenReason: () => void;
  onCloseReason: () => void;
};

/** One request of the tray. */
function ApprovalItem(props: ItemProps): JSX.Element {
  const { approval, row } = props;
  const id = useId();
  const reasonField = useRef<HTMLInputElement>(null);
  const busy = row.phase === "sending" || row.phase === "sent";
  const agent = props.member?.name ?? "Unknown agent";
  const room = props.room?.name ?? "Unknown room";
  const tool = visibleText(approval.tool);
  const view = inputView(approval.input);

  // The reason field opens: it takes the focus.
  useEffect(() => {
    if (row.phase === "reason") {
      reasonField.current?.focus();
    }
  }, [row.phase]);

  function deny(): void {
    const reason = row.reason.trim();
    props.onAnswer({ kind: "deny", reason: reason.length === 0 ? null : reason });
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>): void {
    if (event.altKey || event.ctrlKey || event.metaKey) {
      return;
    }
    const target = event.target as HTMLElement;
    const onItem = target === event.currentTarget;
    // The arrow keys also move from a button of the request, not from a field.
    if (
      (event.key === "ArrowDown" || event.key === "ArrowUp") &&
      (onItem || target.tagName === "BUTTON")
    ) {
      event.preventDefault();
      props.onMove(event.key === "ArrowDown" ? 1 : -1);
      return;
    }
    if (!onItem || busy) {
      return;
    }
    if (event.key === "a" || event.key === "A") {
      event.preventDefault();
      props.onAnswer({ kind: "allow_once" });
    } else if (event.key === "d" || event.key === "D") {
      event.preventDefault();
      props.onOpenReason();
    }
  }

  return (
    <article
      ref={props.register}
      className="approval"
      // The request takes the focus, so that its keys work (A, D, the arrows).
      // biome-ignore lint/a11y/noNoninteractiveTabindex: the request has keys of its own.
      tabIndex={0}
      aria-labelledby={`${id}-title`}
      onFocus={props.onFocus}
      onKeyDown={onKeyDown}
    >
      <h3 id={`${id}-title`} className="approval-title">
        <span className="approval-agent">{agent}</span>
        <span className="approval-room">in {room}</span>
        <span className="approval-tool">wants to use {tool}</span>
      </h3>
      <InputBlock view={view} raw={approval.input} />
      <dl className="approval-facts">
        <dt>Working directory</dt>
        <dd>{approval.cwd === null ? "not known" : visibleText(shortenHome(approval.cwd))}</dd>
      </dl>
      {approval.note !== null && (
        <p className="approval-note">
          <strong>Warning:</strong> {visibleText(approval.note)}
        </p>
      )}
      {row.error !== null && (
        <p className="field-error" role="alert" key={errorKey(row.error)}>
          The answer was not sent: {errorText(row.error)}
        </p>
      )}
      {row.phase === "reason" ? (
        <div className="approval-reason">
          <label htmlFor={`${id}-reason`}>Reason for the agent (optional)</label>
          <input
            id={`${id}-reason`}
            ref={reasonField}
            type="text"
            value={row.reason}
            onChange={(event) => props.onReason(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                deny();
              } else if (event.key === "Escape") {
                event.preventDefault();
                props.onCloseReason();
              }
            }}
          />
          <div className="approval-actions">
            <button type="button" onClick={deny}>
              Deny
            </button>
            <button type="button" onClick={props.onCloseReason}>
              Cancel
            </button>
          </div>
        </div>
      ) : (
        <div className="approval-actions">
          <button
            type="button"
            className="primary"
            disabled={busy}
            onClick={() => props.onAnswer({ kind: "allow_once" })}
          >
            Allow once
          </button>
          <button
            type="button"
            disabled={busy}
            aria-describedby={`${id}-always`}
            onClick={() => props.onAnswer({ kind: "always_allow" })}
          >
            Always allow for this agent
          </button>
          <button type="button" disabled={busy} onClick={props.onOpenReason}>
            Deny…
          </button>
        </div>
      )}
      <p className="hint" id={`${id}-always`}>
        Always allow lets {agent} use {tool} with this exact input again, with no request. Any other
        input asks again.
      </p>
      {row.phase === "sending" && (
        <p className="muted" role="status">
          Sending the answer…
        </p>
      )}
      {row.phase === "sent" && (
        <p className="muted" role="status">
          The answer was sent.
        </p>
      )}
    </article>
  );
}

/** A text of the input, as text only, in a box with a limited height that scrolls. */
function TextBox(props: { label: string; text: string }): JSX.Element {
  return (
    // biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus.
    <section className="approval-text" aria-label={props.label} tabIndex={0}>
      <pre>{visibleText(props.text)}</pre>
    </section>
  );
}

/** The input of a request: a command, files with their changes, or JSON. */
function InputBlock(props: { view: InputView; raw: string }): JSX.Element {
  const { view } = props;
  switch (view.kind) {
    case "command":
      return (
        <div className="approval-input">
          <p className="approval-label">Command</p>
          <TextBox label="Command" text={view.command} />
          <Other text={view.other} />
          <Raw text={props.raw} />
        </div>
      );
    case "files":
      return (
        <div className="approval-input">
          {view.files.map((file, index) => (
            // The files of one input do not change, so the place is a stable key.
            // biome-ignore lint/suspicious/noArrayIndexKey: two changes can have the same path.
            <div key={index} className="approval-file">
              <p className="approval-label">
                <span className="approval-path">{visibleText(file.path)}</span>
                {file.change !== null && <span className="badge">{visibleText(file.change)}</span>}
              </p>
              {file.parts.map((part) => (
                <div key={part.label}>
                  <p className="approval-label">{part.label}</p>
                  <TextBox label={`${part.label}: ${file.path}`} text={part.text} />
                </div>
              ))}
            </div>
          ))}
          <Other text={view.other} />
          <Raw text={props.raw} />
        </div>
      );
    case "json":
    case "text":
      return (
        <div className="approval-input">
          <p className="approval-label">Input</p>
          <TextBox label="Input" text={view.text} />
        </div>
      );
  }
}

function Other(props: { text: string | null }): JSX.Element | null {
  if (props.text === null) {
    return null;
  }
  return (
    <>
      <p className="approval-label">Other fields</p>
      <TextBox label="Other fields" text={props.text} />
    </>
  );
}

/** The exact input as the core gave it. */
function Raw(props: { text: string }): JSX.Element {
  return (
    <details className="approval-raw">
      <summary>Exact input (JSON)</summary>
      <TextBox label="Exact input" text={props.text} />
    </details>
  );
}
