// The approvals tray (PRD 11.7; docs/design-m3.md, sections 7 and 13.4;
// docs/design-always-allow.md, section 11).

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
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoomSummary } from "../../bindings/RoomSummary";
import type { RuleChoice } from "../../bindings/RuleChoice";
import { errorKey, errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { Modal, usePageBusy } from "../roomSettings/Modal";
import { boxText, type InputView, inputView, lastLine, lineCount, visibleText } from "./inputView";
import "./approvals.css";
import "./approvals.phone.css";
import { ActionsOffNote, describedBy as joinIds, useActionsOff } from "../actionsOff/actionsOff";

export type ApprovalsTrayProps = {
  /** The open requests of each room. */
  approvals: ApprovalView[];
  rooms: Record<string, RoomSummary>;
  /** The member of a request, or `null` when the state has no such member. */
  members: (memberId: string) => MemberView | null;
  /** Rejects with a `CoreError`. */
  onAnswer: (approvalId: string, answer: ApprovalAnswer) => Promise<void>;
  /**
   * M4 (docs/design-m4.md, section 5.5): the statuses of the providers. A
   * command request with no note of the driver shows `texts.approvalNote` of
   * the provider of its agent. Optional: with no value, no such note.
   */
  providers?: ProviderStatus[] | undefined;
};

/**
 * The note of a request: the note of the driver, else for a command the
 * note of the catalog of the provider of the agent (`texts.approvalNote`).
 */
export function noteOf(
  approval: ApprovalView,
  command: boolean,
  provider: ProviderStatus | undefined,
): string | null {
  if (approval.note !== null) {
    return approval.note;
  }
  const fallback = provider?.texts.approvalNote?.trim() ?? "";
  return command && fallback.length > 0 ? fallback : null;
}

/**
 * Issue #361 (PRD 12, F7 of the review): the hint of Always allow for a
 * command. The rule compares the text of the command only, not the files
 * that the command runs.
 */
export const ALWAYS_ALLOW_COMMAND_HINT =
  "The rule does not check the files that the command runs. If the agent changes them later, the same command runs the changed files with no request.";

/**
 * Issue #361 (F17 of the review), #541: the hint of Always allow for a
 * command whose input has no working directory. The match key of the exact
 * rule is the input (with the text that only explains it left out), so the
 * rule then also matches the same command in another folder. The row
 * "Working directory" shows the folder of the agent, not a part of the input,
 * so the hint does not say that the request has no folder.
 */
export const ALWAYS_ALLOW_ANY_FOLDER_HINT =
  "The exact rule does not compare the folder, so it also allows the same command in another folder.";

/**
 * #541: the hint of Always allow for a command whose input holds its working
 * directory (`cwd`). The match key of the exact rule then holds that folder.
 * It is the `cwd` of the input (under "Other fields"), which can differ from
 * the row "Working directory" (the folder of the agent).
 */
export const ALWAYS_ALLOW_SAME_FOLDER_HINT =
  "The exact rule compares the folder in the input of this request (cwd): the same command in another folder asks again.";

/**
 * The extra hint of Always allow for a request: for a command, the hint of
 * the files that it runs, and the hint of the folder: the exact rule
 * compares the folder only when the input has a `cwd` text. Empty for each
 * other request.
 */
export function alwaysAllowCommandHint(command: boolean, input: string): string {
  if (!command) {
    return "";
  }
  let folder = false;
  try {
    const value: unknown = JSON.parse(input);
    folder =
      typeof value === "object" &&
      value !== null &&
      typeof (value as Record<string, unknown>).cwd === "string";
  } catch {
    folder = false;
  }
  return folder
    ? ` ${ALWAYS_ALLOW_COMMAND_HINT} ${ALWAYS_ALLOW_SAME_FOLDER_HINT}`
    : ` ${ALWAYS_ALLOW_COMMAND_HINT} ${ALWAYS_ALLOW_ANY_FOLDER_HINT}`;
}

/**
 * #499: the hint of a rule for the start of a command. The core made the
 * choice from its own data; the tray only names its words.
 */
export function prefixRuleHint(agent: string): string {
  return `A rule for the start of a command lets ${agent} run each command that starts with its words with no request, with any words after them and in any folder. A line with several commands runs with no request only when each of its commands has a rule, or when an exact rule has the same input. A line that the app cannot read with certainty asks, unless an exact rule has the same input. A rule for a command allows everything that this command can do, also when the command runs other programs or reads its arguments as code.`;
}

/**
 * #499: the hint of a command request for which the core offers only the
 * exact rule.
 */
export const NO_PREFIX_RULE_HINT =
  "The app offers no rule for the start of this command: it cannot read the command with certainty, or the request asks for more than the command.";

/**
 * #499: the warning of a rule for the start of a command whose commands run
 * with no sandbox (the core sets `unsandboxed`).
 */
export const UNSANDBOXED_RULE_WARNING =
  "Each command that a rule for the start of a command allows runs with no sandbox. It can change files outside the working directory.";

/** #499: the words of each start of a choice, as the core gave them. */
function startTexts(choice: RuleChoice): string[] {
  return choice.starts.map((start) => visibleText(start.join(" ")));
}

/**
 * #499: the accessible name of the button of a choice: its text, and for
 * the proposal of the core among several choices also the word "proposed"
 * (the border alone does not tell a screen reader).
 */
export function choiceName(choice: RuleChoice, count: number): string {
  return choice.proposal && count > 1 ? `${choiceLabel(choice)} (proposed)` : choiceLabel(choice);
}

/**
 * #499: the text of the button of a choice: the exact words of the rule,
 * before the click.
 */
export function choiceLabel(choice: RuleChoice): string {
  if (choice.kind === "exact") {
    return "Always allow this exact input";
  }
  return `Always allow each ${joinWords(startTexts(choice))} command`;
}

/** `a`, `a and b`, `a, b and c`. */
function joinWords(words: string[]): string {
  if (words.length <= 1) {
    return words.join("");
  }
  return `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;
}

/** The text of the button of a choice, with each start as code. */
function ChoiceText(props: { choice: RuleChoice }): JSX.Element {
  const { choice } = props;
  if (choice.kind === "exact") {
    return <>{choiceLabel(choice)}</>;
  }
  const words = startTexts(choice);
  return (
    <>
      Always allow each{" "}
      {words.map((text, index) => (
        // The starts of one choice do not change, so the place is a stable key.
        // biome-ignore lint/suspicious/noArrayIndexKey: two starts never repeat, but the place is enough.
        <span key={index}>
          {index > 0 && (index === words.length - 1 ? " and " : ", ")}
          <code className="approval-plain">{text}</code>
        </span>
      ))}{" "}
      command
    </>
  );
}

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

/** Moves the focus with `moving` set, so that the focus handler knows that the human did not move it. */
function focusByItself(
  moving: { current: boolean },
  element: HTMLElement | null | undefined,
): void {
  moving.current = true;
  try {
    element?.focus();
  } finally {
    moving.current = false;
  }
}

/**
 * The names of the agent and the room of a request. The core sends them
 * with the row (review round 1 of PR #298); the state of the UI is the
 * second source. `agentKnown: false`: no source has the name, so the tray
 * shows the member ID and offers no Always allow (a rule for an agent that
 * the human cannot name).
 */
function namesOf(
  props: Pick<ApprovalsTrayProps, "members" | "rooms">,
  approval: ApprovalView,
): { agent: string; room: string; agentKnown: boolean } {
  const name = approval.memberName ?? props.members(approval.memberId)?.name ?? null;
  const room = approval.roomName ?? props.rooms[approval.roomId]?.name ?? null;
  return {
    agent: name ?? `the agent with the ID ${approval.memberId}`,
    room: room ?? `the room with the ID ${approval.roomId}`,
    agentKnown: name !== null,
  };
}

/** The name of the agent and the room of a request, for the notes of the tray. */
function whoOf(props: ApprovalsTrayProps, approval: ApprovalView): string {
  const { agent, room } = namesOf(props, approval);
  return `${agent} in ${room} (${visibleText(approval.tool)})`;
}

/**
 * The approvals tray: a button with the count of the open requests, for the
 * header of the app, and the list of the requests below it.
 *
 * Each request shows its room, its agent, its tool, its exact input, the
 * working directory and the note of the driver as a warning. The actions
 * are Allow once, one button for each choice of Always allow that the core
 * offers (in its order, the proposal first, each with the exact words of its
 * rule; #499), and Deny with a reason. The
 * keys on a request: `A` allows once, `D` opens the reason field, `Enter`
 * in that field denies, the arrow keys move to the next or the previous
 * request. Always allow has no key: it is a wide action. A held key
 * (`repeat`) answers nothing, and after the focus moves by itself to
 * another request (the request with the focus left), `A` and `D` work on
 * that request only after a key release or a new focus by the human. So one
 * long press cannot answer a request that the human did not read.
 *
 * One request gets at most one answer at a time: the tray keeps the IDs of
 * the answers in flight, apart from the render.
 *
 * The tray shows the requests of `approvals` and nothing else: the core is
 * the source of truth. A request can close at any time (the end of its turn,
 * Stop turn, an exit), also while its reason field is open or its answer is
 * in flight. When the human was at work on such a request, the tray keeps a
 * note about it. When the core refuses an answer and the request is still in
 * `approvals`, the request stays with the error text, and the human can
 * answer again.
 *
 * The phone form (docs/design-phone.md, sections 14.2 and 16.2; phone issue
 * 3.2): the tray is a page, always open, with no button and no keys. The
 * whole input is there to read before the buttons. "Always allow" opens a
 * sheet with the choices of the core, in its order and with its words; the
 * UI makes no rule and sends only the ID of a choice.
 */
export function ApprovalsTray(props: ApprovalsTrayProps): JSX.Element {
  const { approvals, onAnswer } = props;
  const phone = platform.form === "phone";
  const [openState, setOpen] = useState(false);
  const open = phone || openState;
  const [rows, setRows] = useState<Record<string, RowState>>({});
  // The phone: an answer in flight keeps the tray mounted after Back, so the
  // row stays "Sending the answer…" and gets no second answer (PhoneShell).
  usePageBusy(
    Object.values(rows).some((row) => row.phase === "sending"),
    "Sending the answer…",
  );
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
  /** The IDs of the requests whose answer waits for the core. */
  const inFlight = useRef(new Set<string>());
  /** The request that got the focus by itself: its keys wait for a key release. */
  const keyGuard = useRef<string | null>(null);
  /** `true` while the tray moves the focus by itself. */
  const movingFocus = useRef(false);
  /** The keys that are down in the tray now. */
  const heldKeys = useRef(new Set<string>());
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
    if (next !== undefined && element !== undefined && heldKeys.current.size > 0) {
      // A key that is still down (the `A` of the last answer) must not
      // answer this request.
      keyGuard.current = next.id;
    }
    focusByItself(movingFocus, element ?? heading.current);
  }, [approvals]);

  const answer = useCallback(
    async (approval: ApprovalView, value: ApprovalAnswer) => {
      // One answer at a time for each request, also when two events come
      // before React renders the disabled buttons.
      if (inFlight.current.has(approval.id)) {
        return;
      }
      inFlight.current.add(approval.id);
      setRow(approval.id, (row) => ({ ...row, phase: "sending", error: null }));
      try {
        await onAnswer(approval.id, value);
        setRow(approval.id, (row) => ({ ...row, phase: "sent" }));
      } catch (reason: unknown) {
        // The effect above decides: the request is still open (show the
        // error on it) or it left (keep a note).
        setRow(approval.id, (row) => ({ ...row, phase: "failed", error: toCoreError(reason) }));
      } finally {
        inFlight.current.delete(approval.id);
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
  // The page of the phone opens at its top: the focus goes to the heading.
  const wasOpen = useRef(false);
  useEffect(() => {
    if (open && !wasOpen.current) {
      const first = phone ? undefined : approvals[0];
      const element = first === undefined ? null : items.current.get(first.id);
      focusByItself(movingFocus, element ?? heading.current);
    }
    wasOpen.current = open;
  }, [open, approvals, phone]);

  function close(): void {
    heldKeys.current.clear();
    keyGuard.current = null;
    setOpen(false);
    button.current?.focus();
  }

  const count = approvals.length;

  return (
    <div className={phone ? "approvals approvals-page" : "approvals"}>
      {!phone && (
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
      )}
      {open && (
        <section
          id={panelId}
          className="approvals-panel"
          aria-label="Approvals"
          onKeyDown={(event) => {
            heldKeys.current.add(event.code || event.key);
            if (event.key === "Escape" && !event.defaultPrevented) {
              event.preventDefault();
              close();
            }
          }}
          onKeyUp={(event) => {
            heldKeys.current.delete(event.code || event.key);
          }}
        >
          <div className="approvals-head">
            <h2 ref={heading} tabIndex={-1}>
              Open requests
            </h2>
            {!phone && (
              <button type="button" onClick={close}>
                Close
              </button>
            )}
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
              {!phone && (
                <p className="hint">
                  Keys on a request: A allows once, D opens the reason field and Enter denies, the
                  arrow keys move.
                </p>
              )}
              <ul className="approvals-list">
                {approvals.map((approval, index) => (
                  <li key={approval.id}>
                    <ApprovalItem
                      approval={approval}
                      names={namesOf(props, approval)}
                      provider={providerOf(props, approval)}
                      row={rows[approval.id] ?? IDLE}
                      keysWait={() => keyGuard.current === approval.id}
                      onKeyRelease={() => {
                        if (keyGuard.current === approval.id) {
                          keyGuard.current = null;
                        }
                      }}
                      register={(element) => {
                        if (element === null) {
                          items.current.delete(approval.id);
                        } else {
                          items.current.set(approval.id, element);
                        }
                      }}
                      onFocus={() => {
                        focused.current = { id: approval.id, index };
                        // A focus by the human (a click, Tab, an arrow key) ends the wait.
                        if (!movingFocus.current && keyGuard.current === approval.id) {
                          keyGuard.current = null;
                        }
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

/** The provider status of the agent of a request, when the state knows both. */
function providerOf(props: ApprovalsTrayProps, approval: ApprovalView): ProviderStatus | undefined {
  const provider = props.members(approval.memberId)?.provider ?? null;
  return provider === null ? undefined : props.providers?.find((item) => item.id === provider);
}

type ItemProps = {
  approval: ApprovalView;
  /** The provider of the agent, for the note of the catalog. */
  provider: ProviderStatus | undefined;
  names: { agent: string; room: string; agentKnown: boolean };
  row: RowState;
  /** `true`: the focus came by itself, and the keys wait for a key release. */
  keysWait: () => boolean;
  onKeyRelease: () => void;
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
  // Design 12 (issue #632): each answer is off with no connection.
  const actionsOff = useActionsOff();
  const off = busy || actionsOff.off;
  const { agent, room, agentKnown } = props.names;
  const tool = visibleText(approval.tool);
  const view = inputView(approval.input);
  const note = noteOf(approval, view.kind === "command", props.provider);
  const commandHint = alwaysAllowCommandHint(view.kind === "command", approval.input);
  const prefix = approval.choices.some((choice) => choice.kind === "prefix");
  const hints = [
    approval.choices.some((choice) => choice.kind === "exact")
      ? `The exact rule lets ${agent} use ${tool} again with no request when the input is the same as this one. The rule does not compare the description that the agent writes, the time limit of a Bash command, or the reason that the agent gives for a command. Each other change asks again.`
      : "",
    prefix ? prefixRuleHint(agent) : "",
    !prefix && view.kind === "command" ? NO_PREFIX_RULE_HINT : "",
  ].filter((text) => text.length > 0);

  // The reason field opens: it takes the focus.
  useEffect(() => {
    if (row.phase === "reason") {
      reasonField.current?.focus();
    }
  }, [row.phase]);

  function deny(): void {
    if (actionsOff.off) return;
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
    // A held key repeats: it answers nothing. A key that was down when the
    // focus came by itself answers nothing until it is released.
    if (!onItem || busy || event.repeat || props.keysWait()) {
      return;
    }
    // Design 12: D only opens the reason form, so it works with no connection.
    if ((event.key === "a" || event.key === "A") && !actionsOff.off) {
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
      onKeyUp={props.onKeyRelease}
    >
      <h3 id={`${id}-title`} className="approval-title">
        <span className="approval-agent">{agent}</span>
        <span className="approval-room">in {room}</span>
        <span className="approval-tool">wants to use {tool}</span>
      </h3>
      <InputBlock view={view} raw={approval.input} />
      <dl className="approval-facts">
        <dt>Working directory</dt>
        <dd>
          {approval.cwd === null ? (
            "not known"
          ) : (
            // A path can hide its real end with right-to-left letters: it shows
            // isolated and left to right (#293).
            <bdi className="approval-path" dir="ltr">
              {visibleText(shortenHome(approval.cwd))}
            </bdi>
          )}
        </dd>
      </dl>
      {note !== null && (
        <p className="approval-note">
          <strong>Warning:</strong> {visibleText(note)}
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
            <button
              type="button"
              disabled={actionsOff.off}
              aria-describedby={actionsOff.noteId}
              onClick={deny}
            >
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
            disabled={off}
            aria-describedby={actionsOff.noteId}
            onClick={() => props.onAnswer({ kind: "allow_once" })}
          >
            Allow once
          </button>
          {/* Design 12: it only opens the reason form, so it stays on; Deny in the form is off. */}
          <button type="button" disabled={busy} onClick={props.onOpenReason}>
            Deny…
          </button>
        </div>
      )}
      <ActionsOffNote state={actionsOff} />
      {platform.form === "phone" ? (
        <PhoneAlwaysAllow
          approval={approval}
          agent={agent}
          agentKnown={agentKnown}
          busy={busy}
          shown={row.phase !== "reason"}
          prefix={prefix}
          note={note}
          hint={`${hints.join(" ")}${commandHint}`}
          onAnswer={props.onAnswer}
        />
      ) : (
        <>
          {row.phase !== "reason" && approval.choices.length > 0 && (
            <fieldset className="approval-rules" aria-describedby={`${id}-always`}>
              <legend>Always allow for {agent}</legend>
              {approval.choices.map((choice) => (
                <button
                  key={choice.id}
                  type="button"
                  className={choice.proposal ? "approval-proposal" : undefined}
                  disabled={off || !agentKnown}
                  aria-label={choiceName(choice, approval.choices.length)}
                  aria-describedby={actionsOff.noteId}
                  onClick={() => props.onAnswer({ kind: "always_allow", choice: choice.id })}
                >
                  <ChoiceText choice={choice} />
                </button>
              ))}
            </fieldset>
          )}
          {agentKnown && prefix && approval.unsandboxed && (
            <p className="approval-note">
              <strong>Warning:</strong> {UNSANDBOXED_RULE_WARNING}
            </p>
          )}
          <p className="hint" id={`${id}-always`}>
            {agentKnown
              ? `${hints.join(" ")}${commandHint}`
              : "Always allow is off: the app does not know the name of this agent."}
          </p>
        </>
      )}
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

/** The phone: the mark of a choice that only the computer can send (PR #609, point 10). */
export const ONLY_AT_COMPUTER = " (only at the computer)";

/**
 * The phone: why (design 16.2). The text of `proof::NO_TEXT` of the phone
 * Rust, which refuses such a choice.
 */
export const PHONE_EXACT_TEXT =
  "The phone cannot show what this action does, so it does not send it. Do it at the computer.";

/**
 * The phone form of Always allow (docs/design-phone.md, section 16.2): one
 * button that opens a sheet with the choices of the core, in its order, with
 * the exact words of each rule, the proposal of the core marked, the warning
 * of a command with no sandbox, and the hints. The sheet sends the ID of the
 * choice, as the tray of the desktop does. The phone Rust asks for the proof
 * of the user after the tap (section 16.1): the webview writes no text of
 * that question.
 */
function PhoneAlwaysAllow(props: {
  approval: ApprovalView;
  agent: string;
  agentKnown: boolean;
  /** The answer of the row runs or ran. */
  busy: boolean;
  /** `false` while the reason field of Deny is open. */
  shown: boolean;
  prefix: boolean;
  /** The note of the core about this request (`noteOf`): the sheet covers the note of the row. */
  note: string | null;
  hint: string;
  onAnswer: (answer: ApprovalAnswer) => void;
}): JSX.Element | null {
  const { approval, agent } = props;
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  // The title takes the focus, so that the sheet opens at its top.
  const title = useRef<HTMLHeadingElement>(null);
  const id = useId();
  // Design 12 (issue #632): Always allow… only opens the sheet, so it stays
  // on; each choice in the sheet is off, with the sentence in the sheet.
  const actionsOff = useActionsOff();
  if (!props.agentKnown) {
    return (
      <p className="hint">Always allow is off: the app does not know the name of this agent.</p>
    );
  }
  if (approval.choices.length === 0) {
    return props.hint.trim().length === 0 ? null : <p className="hint">{props.hint.trim()}</p>;
  }
  return (
    <>
      {props.shown && (
        <div className="approval-actions">
          <button
            ref={button}
            type="button"
            aria-haspopup="dialog"
            disabled={props.busy}
            onClick={() => setOpen(true)}
          >
            Always allow…
          </button>
        </div>
      )}
      {open && (
        <Modal
          titleId={`${id}-title`}
          describedBy={`${id}-hint`}
          initialFocus={title}
          returnFocus={[button]}
          busy={false}
          onClose={() => setOpen(false)}
        >
          <h2 id={`${id}-title`} ref={title} tabIndex={-1}>
            Always allow for {agent}
          </h2>
          <fieldset className="approval-rules approval-sheet-rules">
            <legend className="approval-sr-only">The rules that the app offers</legend>
            {approval.choices.map((choice) => {
              // Phone issue 4.1 (PR #609, point 10): the phone refuses each
              // choice that is not a prefix rule (`proof::NO_TEXT`), so the
              // sheet shows it as a choice of the computer only.
              const atComputer = choice.kind !== "prefix";
              return (
                <button
                  key={choice.id}
                  type="button"
                  className={choice.proposal ? "approval-proposal" : undefined}
                  disabled={props.busy || atComputer || actionsOff.off}
                  aria-label={`${choiceName(choice, approval.choices.length)}${atComputer ? ONLY_AT_COMPUTER : ""}`}
                  aria-describedby={joinIds(atComputer && `${id}-computer`, actionsOff.noteId)}
                  onClick={() => {
                    if (actionsOff.off) return;
                    setOpen(false);
                    props.onAnswer({ kind: "always_allow", choice: choice.id });
                  }}
                >
                  <ChoiceText choice={choice} />
                  {atComputer && ONLY_AT_COMPUTER}
                </button>
              );
            })}
          </fieldset>
          <ActionsOffNote state={actionsOff} />
          {approval.choices.some((choice) => choice.kind !== "prefix") && (
            <p className="hint" id={`${id}-computer`}>
              {PHONE_EXACT_TEXT}
            </p>
          )}
          {props.note !== null && (
            <p className="approval-note">
              <strong>Warning:</strong> {visibleText(props.note)}
            </p>
          )}
          {props.prefix && approval.unsandboxed && (
            <p className="approval-note">
              <strong>Warning:</strong> {UNSANDBOXED_RULE_WARNING}
            </p>
          )}
          <p className="hint" id={`${id}-hint`}>
            {props.hint.trim()}
          </p>
          <div className="approval-sheet-buttons">
            <button type="button" onClick={() => setOpen(false)}>
              Cancel
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}

/** The rows that the box of a text shows with no scroll (about 14rem). */
export const BOX_ROWS = 12;

/** The characters of one row of the box, for the count of rows of a long line. */
const ROW_CHARS = 80;

/** The rows that a text takes in the box: each long line wraps. */
function rowCount(text: string): number {
  let rows = 0;
  for (const line of text.split("\n")) {
    rows += Math.max(1, Math.ceil(line.length / ROW_CHARS));
  }
  return rows;
}

/**
 * A text of the input, as text only, in a box with a limited height that
 * scrolls. Long runs of white space show as markers (`boxText`). Under the
 * box: the count of lines and, when the text does not fit, a mark that it
 * continues below and its last line, so that the end of a command cannot
 * hide below the box (review round 1 of PR #298).
 */
function TextBox(props: { label: string; text: string }): JSX.Element {
  const text = boxText(props.text);
  const lines = lineCount(props.text);
  const box = useRef<HTMLElement>(null);
  const [overflows, setOverflows] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: measure again when the text changes.
  useLayoutEffect(() => {
    const element = box.current;
    setOverflows(element !== null && element.scrollHeight > element.clientHeight + 1);
  }, [text]);
  const below = overflows || rowCount(text) > BOX_ROWS;
  const last = below ? lastLine(text) : null;
  return (
    <div className="approval-box">
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: a box that scrolls must take the keyboard focus. */}
      <section ref={box} className="approval-text" aria-label={props.label} tabIndex={0}>
        <pre>{text}</pre>
      </section>
      {(lines > 1 || below) && (
        <p className="approval-box-facts">
          {lines === 1 ? "1 line" : `${lines} lines`}
          {below && ". The text continues below: scroll the box to read the end."}
        </p>
      )}
      {last !== null && (
        <p className="approval-last">
          <span className="approval-last-label">Last line:</span>{" "}
          <code className="approval-plain">{last}</code>
        </p>
      )}
    </div>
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
                <bdi className="approval-path" dir="ltr">
                  {visibleText(file.path)}
                </bdi>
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
