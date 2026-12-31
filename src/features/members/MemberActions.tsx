// The worktree facts and the actions of one member: Remove and Delete
// worktree (PRD 11.4, PRD 8.7; docs/design-m2.md, sections 9 and 11.4).

import {
  type JSX,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";
import { LateLine } from "../roomSettings/LateLine";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { ERROR_TEXT_LIMIT, firstChars } from "./memberText";
import type { WorktreeRead } from "./useWorktreeStatus";

/** The fact and the question when the core cannot tell if a worktree has changes. */
export const UNKNOWN_CHANGES = "Changes not known (files with a content filter)";

/** The fact for the filters of the repository that the app does not run. */
export function unconvertedText(names: string[]): string {
  const quoted = names.map((name) => `"${name}"`).join(", ");
  return names.length === 1
    ? `Files that use the filter ${quoted} are not converted in this worktree`
    : `Files that use the filters ${quoted} are not converted in this worktree`;
}

/** One row of the facts of a member. */
export type Fact = { term: string; value: string; untrusted?: boolean };

/**
 * The worktree facts of a member with a worktree: the branch, the commits
 * ahead of the base, and the state of the folder. An empty list for a member
 * with no worktree.
 */
export function worktreeFacts(member: MemberView, read: WorktreeRead | undefined): Fact[] {
  if (member.worktreePath === null) {
    return [];
  }
  const facts: Fact[] = [];
  const status = read !== undefined && "status" in read ? read.status : null;
  const branch = member.branch ?? status?.branch ?? null;
  if (branch !== null && branch.length > 0) {
    facts.push({ term: "Branch", value: branch, untrusted: true });
  }
  if (read === undefined) {
    facts.push({ term: "Commits ahead", value: "Reading…" });
  } else if (status === null) {
    facts.push({ term: "Commits ahead", value: "Not known: the status could not be read" });
  } else {
    facts.push({
      term: "Commits ahead",
      value: status.ahead === null ? "Not known" : String(status.ahead),
    });
    if (!status.exists) {
      facts.push({ term: "Worktree", value: "Not on disk" });
    } else if (status.dirty === true) {
      facts.push({ term: "Worktree", value: "Uncommitted changes" });
    } else if (status.dirty === null) {
      // Issue #360: only files with a content filter differ, and the app
      // runs no filter program (docs/design-m4.md, section 12.1).
      facts.push({ term: "Worktree", value: UNKNOWN_CHANGES });
    }
    if (status.exists && status.unconvertedFilters.length > 0) {
      // Issue #360: the app runs no filter that the repository configuration
      // defines. The names come from the repository.
      facts.push({
        term: "Filters",
        value: unconvertedText(status.unconvertedFilters),
        untrusted: true,
      });
    }
  }
  return facts;
}

/** The facts as the rows of a `dl`. */
export function FactRows(props: { facts: Fact[] }): JSX.Element {
  return (
    <>
      {props.facts.map((fact) => (
        <div key={fact.term}>
          <dt>{fact.term}</dt>
          <dd className={fact.untrusted === true ? "members-untrusted" : undefined} dir="auto">
            {fact.value}
          </dd>
        </div>
      ))}
    </>
  );
}

/**
 * Tells if the panel offers Delete worktree for a member: it has a worktree,
 * it is removed or its room is closed (else the core answers `InUse`), and
 * the last status does not say that the folder is gone.
 */
export function canDeleteWorktree(
  member: MemberView,
  roomClosed: boolean,
  read: WorktreeRead | undefined,
): boolean {
  if (member.worktreePath === null || !(member.removed || roomClosed)) {
    return false;
  }
  return !(read !== undefined && "status" in read && !read.status.exists);
}

/**
 * An inline question with a confirm button and Cancel. It takes the focus
 * when it shows: on the confirm button, or on Cancel with `focusCancel`.
 * Use `focusCancel` for an action that loses work, so that a held or a
 * second Enter on the button that opened the question cannot confirm it.
 */
export function Confirm(props: {
  label: string;
  question: ReactNode;
  confirmLabel: string;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
  focusCancel?: boolean;
  /**
   * The phone: the write passed its time limit (`usePageWrite`). Cancel works
   * again, and the confirm button stays off: no second write (review of PR
   * #608, P1-B).
   */
  late?: boolean | undefined;
}): JSX.Element {
  const button = useRef<HTMLButtonElement>(null);
  const off = props.busy || props.late === true;
  // Design 12 (issue #632): the confirm button is off with no connection.
  const actionsOff = useActionsOff();
  const cancel = useRef<HTMLButtonElement>(null);
  const focusCancel = props.focusCancel === true;
  useEffect(() => {
    (focusCancel ? cancel : button).current?.focus();
  }, [focusCancel]);
  return (
    <fieldset className="member-confirm" aria-label={props.label}>
      <p className="member-confirm-question">{props.question}</p>
      <button
        type="button"
        ref={button}
        className="member-confirm-yes"
        aria-disabled={off || actionsOff.off}
        aria-describedby={actionsOff.noteId}
        onClick={() => {
          if (!off && !actionsOff.off) props.onConfirm();
        }}
      >
        {off ? "Working…" : props.confirmLabel}
      </button>{" "}
      <button type="button" ref={cancel} disabled={props.busy} onClick={props.onCancel}>
        Cancel
      </button>
      <ActionsOffNote state={actionsOff} />
    </fieldset>
  );
}

/**
 * Moves the focus back to the trigger button when the question closes, so
 * that the keyboard focus is not lost. Returns the function that asks for it.
 */
export function useBackFocus(
  shown: boolean,
  trigger: RefObject<HTMLButtonElement | null>,
): () => void {
  const wanted = useRef(false);
  useEffect(() => {
    if (shown && wanted.current) {
      wanted.current = false;
      trigger.current?.focus();
    }
  }, [shown, trigger]);
  return () => {
    wanted.current = true;
  };
}

/** The steps of an action with a confirmation. */
type Step = "idle" | "confirm" | "confirmDirty";

/**
 * Runs `run` and gives its error as text, or `null`. The text comes from
 * the core: the caller shows it as text only.
 */
export async function attempt(run: () => Promise<void>): Promise<string | null> {
  try {
    await run();
    return null;
  } catch (reason: unknown) {
    return firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT);
  }
}

/** How long Remove stays busy after a reply, when the removed member value does not come. */
export const REMOVE_WAIT_MS = 15_000;

/** The phone: why Back waits while an agent is removed or a worktree is deleted. */
export const REMOVE_REASON = pageWriteReason("Removing the agent.");
export const DELETE_WORKTREE_REASON = pageWriteReason("Deleting the worktree.");

/**
 * Remove, with a confirmation (PRD F2, docs/design-m2.md 5.7). After a reply
 * with no error, the question stays busy until the card goes away (the core
 * sends the removed member), at most `REMOVE_WAIT_MS`. When the card goes
 * away with the focus in this control, `onFocusLost` moves the focus.
 */
export function RemoveControl(props: {
  member: MemberView;
  onRemove: (memberId: string) => Promise<void>;
  onFocusLost: () => void;
}): JSX.Element {
  const { member } = props;
  const [step, setStep] = useState<Step>("idle");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const write = usePageWrite(busy, REMOVE_REASON, {
    key: `member-remove:${member.id}`,
    what: `The agent ${member.name} was not removed`,
    roomId: member.roomId,
  });
  const [failure, setFailure] = useState<string | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const id = useId();
  const focusLost = useRef(props.onFocusLost);
  focusLost.current = props.onFocusLost;

  // A layout effect cleans up before React removes the elements, so the
  // check can see the focus.
  useLayoutEffect(() => {
    const element = root.current;
    return () => {
      if (element?.contains(document.activeElement) === true) {
        focusLost.current();
      }
    };
  }, []);

  useEffect(() => {
    if (!done) {
      return;
    }
    const timer = setTimeout(() => {
      setDone(false);
      setStep("idle");
    }, REMOVE_WAIT_MS);
    return () => clearTimeout(timer);
  }, [done]);

  const refocus = useBackFocus(step === "idle", trigger);

  function cancel(): void {
    // After the time limit: the user leaves the question, and the write goes on.
    if (write.late) write.leave();
    refocus();
    setStep("idle");
  }

  async function remove(): Promise<void> {
    setBusy(true);
    setFailure(null);
    const error = await attempt(() => props.onRemove(member.id));
    setBusy(false);
    if (error !== null) {
      write.failed(error);
      setFailure(error);
      // A question that the user opened again after the limit stays, and the
      // focus stays where the user put it (review of PR #608, P1-C).
      if (write.gone()) return;
      refocus();
      setStep("idle");
    } else {
      write.succeeded();
      setDone(true);
    }
  }

  return (
    <div className="member-action" ref={root}>
      {step === "idle" ? (
        <button
          type="button"
          ref={trigger}
          aria-label={`Remove ${member.name}`}
          aria-describedby={failure !== null ? `${id}-error` : undefined}
          onClick={() => {
            setFailure(null);
            setStep("confirm");
          }}
        >
          Remove
        </button>
      ) : (
        <Confirm
          label={`Remove ${member.name}`}
          question={
            <>
              Remove <span className="members-untrusted">{member.name}</span> from the room? Its
              session ends and its pending messages fail. Its messages and its worktree stay.
            </>
          }
          confirmLabel="Remove"
          busy={write.holding || done}
          late={write.late}
          onConfirm={() => void remove()}
          onCancel={cancel}
        />
      )}
      <LateLine late={write.late} />
      {failure !== null && (
        <p className="field-error" id={`${id}-error`} role="alert">
          The agent was not removed:{" "}
          <span className="members-untrusted" dir="auto">
            {failure}
          </span>
        </p>
      )}
    </div>
  );
}

/**
 * Delete worktree, with a confirmation, and a second one when the last
 * status says that the worktree has uncommitted changes, or that the core
 * cannot tell (issue #360). Only the second one sends `force: true` (PRD
 * 8.7). When the core refuses a delete, the control shows the error and
 * reads the status again, and the next Delete asks the second question.
 */
export function DeleteWorktreeControl(props: {
  member: MemberView;
  read: WorktreeRead | undefined;
  onDeleteWorktree: (memberId: string, force: boolean) => Promise<void>;
  onDone: (memberId: string) => void;
}): JSX.Element {
  const { member, read } = props;
  const [step, setStep] = useState<Step>("idle");
  const [busy, setBusy] = useState(false);
  const write = usePageWrite(busy, DELETE_WORKTREE_REASON, {
    key: `worktree-delete:${member.id}`,
    what: `The worktree of ${member.name} was not deleted`,
    roomId: member.roomId,
  });
  const [failure, setFailure] = useState<string | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  const status = read !== undefined && "status" in read ? read.status : null;
  const dirty = status?.dirty === true;
  const unknown = status?.exists === true && status.dirty === null;
  // A delete with no force that the core refused: the next one asks first.
  const [refused, setRefused] = useState(false);

  const refocus = useBackFocus(step === "idle", trigger);

  function cancel(): void {
    // After the time limit: the user leaves the question, and the write goes on.
    if (write.late) write.leave();
    refocus();
    setStep("idle");
  }

  async function remove(force: boolean): Promise<void> {
    setBusy(true);
    setFailure(null);
    const error = await attempt(() => props.onDeleteWorktree(member.id, force));
    setBusy(false);
    // A question that the user opened again after the limit stays, and the
    // focus stays where the user put it (review of PR #608, P1-C).
    if (!write.gone()) {
      refocus();
      setStep("idle");
    }
    if (error !== null) {
      write.failed(error);
      setFailure(error);
      if (!force) {
        setRefused(true);
      }
    } else {
      write.succeeded();
      setRefused(false);
    }
    // The status changed, or it was old: read it again.
    props.onDone(member.id);
  }

  return (
    <div className="member-action">
      {step === "idle" && (
        <button
          type="button"
          ref={trigger}
          aria-label={`Delete the worktree of ${member.name}`}
          aria-describedby={failure !== null ? `${id}-error` : undefined}
          onClick={() => {
            setFailure(null);
            setStep("confirm");
          }}
        >
          Delete worktree
        </button>
      )}
      {step === "confirm" && (
        <Confirm
          label={`Delete the worktree of ${member.name}`}
          question={
            <>
              Delete the worktree of <span className="members-untrusted">{member.name}</span>? The
              branch stays, so no commit is lost.
            </>
          }
          confirmLabel="Delete"
          busy={write.holding}
          late={write.late}
          onConfirm={() => {
            if (dirty || unknown || refused) {
              setStep("confirmDirty");
            } else {
              void remove(false);
            }
          }}
          onCancel={cancel}
        />
      )}
      {step === "confirmDirty" && (
        <Confirm
          // A new key: the second question takes the focus again.
          key="dirty"
          label={`Delete the uncommitted changes of ${member.name}`}
          question={
            dirty
              ? "The worktree has uncommitted changes. Delete removes them for ever. Delete the worktree and its changes?"
              : "The app cannot tell whether the worktree has uncommitted changes. Delete removes any changes for ever. Delete the worktree and its changes?"
          }
          confirmLabel="Delete with the changes"
          busy={write.holding}
          late={write.late}
          onConfirm={() => void remove(true)}
          onCancel={cancel}
        />
      )}
      <LateLine late={write.late} />
      {failure !== null && (
        <p className="field-error" id={`${id}-error`} role="alert">
          The worktree was not deleted:{" "}
          <span className="members-untrusted" dir="auto">
            {failure}
          </span>
        </p>
      )}
    </div>
  );
}
