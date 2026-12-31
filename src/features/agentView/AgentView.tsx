// The view "Agents" of a room (PRD 11.5; docs/design-agent-view.md, section
// 3): the output of one agent in the space of the chat, with a select that
// lists each agent of the room, and the two actions "Message this agent" and
// "Stop turn".

import {
  type JSX,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../../bindings/MemberView";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { isRemoved, memberOrder } from "../../state/members";
import { visibleText } from "../approvals/inputView";
import { ERROR_TEXT_LIMIT, firstChars, stateLabel } from "../members/memberText";
import { AgentHistory } from "./AgentHistory";
import type { AgentViewApi } from "./controller";
import "./agentView.css";
import "./agentView.phone.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

/**
 * The agents of the select, in the order of the members panel: the moderator,
 * the other agents, then the removed ones. A removed agent shows only when it
 * has turns (`removedWithTurns`) or when it is `selected`.
 */
export function listedAgents(
  members: readonly MemberView[],
  removedWithTurns: ReadonlySet<string>,
  selected: string | null,
): MemberView[] {
  return memberOrder(members).filter(
    (member) =>
      member.kind === "agent" &&
      (!isRemoved(member) || removedWithTurns.has(member.id) || member.id === selected),
  );
}

/** The text of an agent in the select: its name, its role in the room and its state. */
export function agentOptionText(member: MemberView): string {
  const name = visibleText(member.name);
  if (isRemoved(member)) return `${name} (removed)`;
  return `${name}${member.isModerator ? " (moderator)" : ""} · ${stateLabel(member.state)}`;
}

/**
 * The removed agents that have turns. `MemberView` does not say it, so the
 * view reads the newest turn of each removed agent one time. An agent whose
 * read failed is in the list: its history then shows the error.
 */
function useRemovedWithTurns(
  members: readonly MemberView[],
  api: AgentViewApi,
): ReadonlySet<string> {
  const [found, setFound] = useState<ReadonlySet<string>>(() => new Set());
  const asked = useRef(new Set<string>());
  useEffect(() => {
    for (const member of members) {
      if (member.kind !== "agent" || !isRemoved(member) || asked.current.has(member.id)) continue;
      asked.current.add(member.id);
      const add = () => setFound((before) => new Set([...before, member.id]));
      api.readTranscript(member.id, null, 1).then((turns) => {
        if (turns.length > 0) add();
      }, add);
    }
  }, [members, api]);
  return found;
}

export function AgentView(props: {
  /** Each member of the room, also a removed one. */
  members: readonly MemberView[];
  /** The view shows. `false`: the room shows the chat, and the view keeps its place. */
  active: boolean;
  /** The ID of the selected agent, or `null`: the first agent of the list. */
  selected: string | null;
  onSelect: (memberId: string) => void;
  /** Changes when the human opens the view from a member card: the select then takes the focus. */
  focusKey: number;
  api: AgentViewApi;
  /** Puts `@name` into the composer of the chat. */
  onMessage: (name: string) => void;
  /** Stops the turn of the agent. Rejects with a `CoreError`. */
  onStopTurn: (memberId: string) => Promise<void>;
}): JSX.Element {
  const { members, selected, focusKey } = props;
  const [api] = useState(() => props.api);
  const removed = useRemovedWithTurns(members, api);
  const agents = useMemo(
    () => listedAgents(members, removed, selected),
    [members, removed, selected],
  );
  const agent = agents.find((member) => member.id === selected) ?? agents[0] ?? null;
  const select = useRef<HTMLSelectElement>(null);
  // Each new key asks for the focus.
  useEffect(() => {
    if (focusKey > 0) select.current?.focus();
  }, [focusKey]);
  // The list can get an agent before the shown one (the human adds a
  // moderator). The shown agent stays: it becomes the selection.
  const { onSelect } = props;
  const shown = agent?.id ?? null;
  useEffect(() => {
    if (selected === null && shown !== null) onSelect(shown);
  }, [selected, shown, onSelect]);
  if (agent === null) {
    return <p className="muted agent-view-none">This room has no agents.</p>;
  }
  return (
    <div className="agent-view">
      <div className="agent-view-head">
        <label className="agent-view-select">
          <span>Agent</span>
          <select
            ref={select}
            value={agent.id}
            onChange={(event) => onSelect(event.currentTarget.value)}
          >
            {agents.map((member) => (
              <option key={member.id} value={member.id}>
                {agentOptionText(member)}
              </option>
            ))}
          </select>
        </label>
        {isRemoved(agent) ? (
          <span className="muted">This agent was removed.</span>
        ) : (
          // A new agent starts with no old error.
          <AgentActions
            key={agent.id}
            member={agent}
            onMessage={props.onMessage}
            onStopTurn={props.onStopTurn}
          />
        )}
      </div>
      <AgentHistory key={agent.id} member={agent} active={props.active} api={api} />
    </div>
  );
}

/** "Message this agent", and "Stop turn" while a turn runs. */
function AgentActions(props: {
  member: MemberView;
  onMessage: (name: string) => void;
  onStopTurn: (memberId: string) => Promise<void>;
}): JSX.Element {
  const { member, onStopTurn } = props;
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const running = member.state === "running" || member.state === "needs_approval";
  // Design 12 (issue #632): Stop turn is off with no connection.
  const actionsOff = useActionsOff();
  const messageButton = useRef<HTMLButtonElement>(null);
  // "Stop turn" goes away at the end of the turn. When it has the focus, the
  // focus moves to the button that stays, and not to the page.
  const stopFocused = useRef(false);
  useLayoutEffect(() => {
    if (!running && stopFocused.current) {
      stopFocused.current = false;
      messageButton.current?.focus();
    }
  }, [running]);
  const stop = useCallback(async () => {
    setBusy(true);
    setFailure(null);
    try {
      await onStopTurn(member.id);
    } catch (reason: unknown) {
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
    } finally {
      setBusy(false);
    }
  }, [onStopTurn, member.id]);
  return (
    <div className="agent-view-actions">
      {running && (
        <button
          type="button"
          onFocus={() => {
            stopFocused.current = true;
          }}
          onBlur={() => {
            stopFocused.current = false;
          }}
          aria-disabled={busy || actionsOff.off}
          aria-describedby={actionsOff.noteId}
          onClick={() => {
            if (!busy && !actionsOff.off) void stop();
          }}
        >
          Stop turn
        </button>
      )}
      {running && <ActionsOffNote state={actionsOff} />}
      <button ref={messageButton} type="button" onClick={() => props.onMessage(member.name)}>
        Message this agent
      </button>
      {failure !== null && (
        <span className="field-error" role="alert">
          The turn could not stop: {failure}
        </span>
      )}
    </div>
  );
}
