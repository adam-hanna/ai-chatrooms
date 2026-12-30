// Add agent (PRD F2, PRD 11.4; docs/design-m2.md, sections 5.7, 10 and 11.4):
// the agent form with its catch-up part. M5 (docs/design-m5.md, section
// 15.2): the form shows in the agent dialog, not inline.

import { type JSX, type RefObject, useEffect, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { CatchUp } from "../../bindings/CatchUp";
import type { MemberView } from "../../bindings/MemberView";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewMember } from "../../bindings/NewMember";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { isRemoved } from "../../state/members";
import { AgentDialog } from "../agentForm/AgentDialog";
import {
  type AdoptDraft,
  adoptError,
  adoptOf,
  CATCH_UP_DEFAULT,
  catchUpError,
  NO_ADOPT,
  type SessionsApi,
} from "../agentForm/AgentForm";
import { otherPromptBytes } from "../agentForm/promptSize";
import { agentErrors, hasErrors, trimAbout } from "../agentForm/validate";
import { ChangedLine, usePresetChange } from "../settings/ChangedLine";
import { emptyAgent, MAX_AGENTS } from "../wizard/draft";
import { BUILT_IN_DEFAULTS, type ChangedDefaults, withDefaults, withPolicy } from "./agentSettings";

export type AddAgentProps = {
  room: RoomSummary;
  /** Each member of the room, also the human and a removed member. */
  members: readonly MemberView[];
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  /** Adds the member. Rejects with a `CoreError`. */
  onAddAgent: (member: NewMember) => Promise<void>;
  /** Closes the dialog: after an add, and for Cancel. */
  onClose: () => void;
  /** The controls that get the focus back at the close (the button Add agent). */
  returnFocus: RefObject<HTMLElement | null>[];
  /** M3: the defaults for new agents (PRD 11.8), or `undefined` before the first read. */
  defaults?: AgentDefaults | undefined;
  /** M3: the last read of the defaults failed. */
  defaultsFailed?: boolean | undefined;
  /** M3: the existing sessions of a provider (section 13.5). */
  sessions?: SessionsApi | undefined;
};

/**
 * A new agent with the defaults of the settings page (docs/design-m3.md,
 * section 12): the preset, the threshold, and the worktree when the room
 * has a git repository. With no defaults (before the read, or after a
 * failed read), the built-in defaults: never Full auto. The context policy
 * stays `null` until the add (`withPolicy`), because it depends on the
 * moderator toggle.
 */
export function newAgent(
  provider: string,
  defaults: AgentDefaults | undefined,
  hasGit = false,
): NewAgent {
  return emptyAgent(provider, defaults ?? BUILT_IN_DEFAULTS, hasGit);
}

/**
 * The names that a new agent cannot have: each member of the room, also the
 * human and a removed member. The core keeps the name of a removed member
 * (`UNIQUE (room_id, name)`, decision 11).
 */
export function takenNames(members: readonly MemberView[]): string[] {
  return members.map((member) => member.name);
}

/** The count of active agents of the room. */
function activeAgents(members: readonly MemberView[]): number {
  return members.filter((member) => member.kind === "agent" && !isRemoved(member)).length;
}

/** The agent as the core gets it: the text fields trimmed, no empty model. */
function trimmed(agent: NewAgent): NewAgent {
  const model = agent.model?.trim() ?? "";
  return {
    ...agent,
    name: agent.name.trim(),
    role: agent.role.trim(),
    about: trimAbout(agent.about),
    prompt: agent.prompt.trim(),
    model: model.length === 0 ? null : model,
  };
}

/** The catch-up as the core gets it: a count only for `last_messages`. */
function catchUpOf(catchUp: CatchUp): CatchUp {
  return catchUp.kind === "last_messages" ? catchUp : { kind: catchUp.kind, count: 0 };
}

export function AddAgent(props: AddAgentProps): JSX.Element {
  const { room, members, providers, repo } = props;
  const hasGit = repo?.isGit === true;
  const [agent, setAgent] = useState<NewAgent>(() =>
    newAgent(providers.find((status) => status.usable)?.id ?? "", props.defaults, hasGit),
  );
  const [catchUp, setCatchUp] = useState<CatchUp>({
    kind: "last_messages",
    count: CATCH_UP_DEFAULT,
  });
  // The tab "Existing session" (PRD F3; docs/design-m3.md, section 9).
  const [adopt, setAdoptState] = useState<AdoptDraft>(NO_ADOPT);
  // The tab of the current change, before React renders it.
  const adopting = useRef(false);
  const setAdopt = (next: AdoptDraft) => {
    adopting.current = next.use;
    setAdoptState(next);
  };
  // The user set the worktree toggle. Else it follows the default.
  const worktreeSet = useRef(false);
  const [showErrors, setShowErrors] = useState(false);
  // The default fields that the user changed. The defaults that come after
  // the form opened apply to the other ones.
  const changed = useRef<ChangedDefaults>({ permissionPreset: false, compactThreshold: false });
  // Phone issue 1.3: a new default preset while the form is open shows the
  // line, also when the user changed nothing.
  const presetChange = usePresetChange(props.defaults);
  const takeNewDefaults = () => {
    changed.current = { permissionPreset: false, compactThreshold: false };
    setAgent((current) => withDefaults(current, props.defaults, changed.current));
    presetChange.seen();
  };

  // The defaults or the git state of the room came (or changed) while the
  // form is open. The worktree follows the default only when the user did
  // not set it and no existing session is chosen (it has no worktree).
  useEffect(() => {
    setAgent((current) => {
      const next = withDefaults(current, props.defaults, changed.current);
      if (worktreeSet.current || adopting.current) return next;
      const worktree = hasGit && (props.defaults ?? BUILT_IN_DEFAULTS).worktree;
      return next.worktree === worktree ? next : { ...next, worktree };
    });
  }, [props.defaults, hasGit]);

  function change(next: NewAgent): void {
    if (next.permissionPreset !== agent.permissionPreset) {
      changed.current.permissionPreset = true;
    }
    if (next.compactThreshold !== agent.compactThreshold) {
      changed.current.compactThreshold = true;
    }
    // The Existing session tab turns the worktree off: that is no choice of the user.
    if (next.worktree !== agent.worktree && !adopting.current) {
      worktreeSet.current = true;
    }
    setAgent(next);
  }

  const taken = takenNames(members);
  const errors = agentErrors(agent, providers, repo, taken);
  const catchUpProblem = catchUpError(catchUp, room.hasModerator);
  const full = activeAgents(members) >= MAX_AGENTS;
  const adoptProblem = props.sessions === undefined ? null : adoptError(adopt, room.repoPath);
  const blocked = hasErrors(errors) || catchUpProblem !== null || adoptProblem !== null || full;

  async function submit(): Promise<void> {
    setShowErrors(true);
    if (blocked) {
      return;
    }
    // A rejection shows in the dialog.
    await props.onAddAgent({
      agent: withPolicy(trimmed(agent), props.defaults),
      catchUp: catchUpOf(catchUp),
      adopt: props.sessions === undefined ? null : adoptOf(adopt),
    });
    props.onClose();
  }

  return (
    <AgentDialog
      kind="agent"
      mode="add"
      title="Add agent"
      roomPromptBytes={otherPromptBytes(members)}
      onSubmit={submit}
      onClose={props.onClose}
      returnFocus={props.returnFocus}
      failurePrefix="The agent was not added:"
      submitBlocked={blocked && showErrors}
      form={{
        value: agent,
        providers,
        repo,
        roomHasModerator: room.hasModerator,
        // #500: the new agent also runs on Full auto.
        roomFullAuto: room.fullAuto,
        listModels: props.listModels,
        catchUp: { value: catchUp, moderatorPresent: room.hasModerator, onChange: setCatchUp },
        onChange: change,
        takenNames: taken,
        showErrors,
        mode: "add",
        defaults: props.defaults,
        sessions: props.sessions,
        adopt: {
          roomId: room.id,
          roomPath: room.repoPath,
          value: adopt,
          onChange: setAdopt,
        },
      }}
    >
      {presetChange.changed && <ChangedLine onUse={takeNewDefaults} />}
      {props.defaults === undefined && props.defaultsFailed === true && (
        <p className="hint">
          The defaults for new agents could not be read. The form uses the built-in defaults (Edit
          in worktree).
        </p>
      )}
      {full && (
        <p className="field-error">
          A room has at most {MAX_AGENTS} agents. Remove an agent before you add one.
        </p>
      )}
      {showErrors && blocked && (
        <p className="field-error" role="alert">
          Correct the fields above, then click Add agent again.
        </p>
      )}
    </AgentDialog>
  );
}
