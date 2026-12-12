// The Edit dialog of an agent (PRD 11.6; docs/design-m3.md, sections 10.1
// and 13.4): the agent form in edit mode, with the "Always allow" rules.
// The form itself (`AgentForm`, mode "edit") belongs to issue #283. This
// file gives it the value of the member and sends `edit_member`.

import { type FormEvent, type JSX, useEffect, useId, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { MemberView } from "../../bindings/MemberView";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { AgentForm, type RulesApi } from "../agentForm/AgentForm";
import { ERROR_TEXT_LIMIT, firstChars } from "./memberText";

/** The range of the compaction threshold (`COMPACT_THRESHOLD_RANGE`, section 3.2). */
export const THRESHOLD_MIN = 50;
export const THRESHOLD_MAX = 95;

/**
 * The prompt of the member, or `null` when the core does not send it.
 * `MemberView` has no `prompt` field in the contract of design-m3 3.5, so
 * the Edit dialog cannot show the current prompt (see the PR description).
 * When the core sends the field, this function gives it.
 */
export function memberPrompt(member: MemberView): string | null {
  const value: unknown = Reflect.get(member, "prompt");
  return typeof value === "string" ? value : null;
}

/** The value of the agent form for a member. */
export function agentOfMember(member: MemberView): NewAgent {
  return {
    name: member.name,
    role: member.role,
    provider: member.provider ?? "",
    model: member.model,
    effort: member.effort,
    prompt: memberPrompt(member) ?? "",
    isModerator: member.isModerator,
    worktree: member.worktreePath !== null,
    // An unknown preset shows as Ask, the preset with the most checks: a
    // save then never turns the checks off by itself.
    permissionPreset: member.permissionPreset ?? "ask",
    contextPolicy: member.contextPolicy,
    compactThreshold: member.compactThreshold,
  };
}

/** The settings that `edit_member` gets from the value of the form (it replaces all of them). */
export function settingsOf(agent: NewAgent, member: MemberView): AgentSettings {
  const model = agent.model?.trim() ?? "";
  return {
    role: agent.role,
    prompt: agent.prompt,
    model: model.length === 0 ? null : model,
    effort: agent.effort,
    permissionPreset: agent.permissionPreset,
    contextPolicy: agent.contextPolicy ?? member.contextPolicy,
    compactThreshold: agent.compactThreshold ?? member.compactThreshold,
  };
}

/** The error of the threshold, or `null`. */
export function thresholdError(threshold: number | null): string | null {
  if (threshold === null) {
    return null;
  }
  return Number.isInteger(threshold) && threshold >= THRESHOLD_MIN && threshold <= THRESHOLD_MAX
    ? null
    : `Enter a threshold from ${THRESHOLD_MIN} to ${THRESHOLD_MAX} percent.`;
}

export function EditAgent(props: {
  member: MemberView;
  /** Each member of the room: the names that the agent cannot take. */
  members: readonly MemberView[];
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  roomHasModerator: boolean;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOption[]>;
  defaults: AgentDefaults | undefined;
  rules: RulesApi | undefined;
  /** Rejects with a `CoreError`. */
  onEdit: (memberId: string, settings: AgentSettings) => Promise<void>;
  onClose: () => void;
}): JSX.Element {
  const { member } = props;
  const id = useId();
  const [agent, setAgent] = useState<NewAgent>(() => agentOfMember(member));
  const [showErrors, setShowErrors] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const promptKnown = memberPrompt(member) !== null;

  useEffect(() => {
    heading.current?.focus();
  }, []);

  const threshold = thresholdError(agent.compactThreshold);
  // With no current prompt, a save would replace the prompt with the text of
  // the field. Ask for the full prompt, so that an Edit of another field
  // cannot clear it.
  const promptMissing = !promptKnown && agent.prompt.trim().length === 0;
  const blocked = threshold !== null || promptMissing;
  const taken = props.members.filter((item) => item.id !== member.id).map((item) => item.name);

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (busy) return;
    setShowErrors(true);
    setFailure(null);
    if (blocked) {
      return;
    }
    setBusy(true);
    try {
      await props.onEdit(member.id, settingsOf(agent, member));
      props.onClose();
    } catch (reason: unknown) {
      setFailure(firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT));
      setBusy(false);
    }
  }

  return (
    <section className="members-add members-edit" aria-labelledby={`${id}-title`}>
      <h2 id={`${id}-title`} ref={heading} tabIndex={-1}>
        Edit <span className="members-untrusted">{member.name}</span>
      </h2>
      <form
        noValidate
        onSubmit={(event) => void submit(event)}
        onKeyDown={(event) => {
          if (event.key === "Escape" && !busy) {
            event.preventDefault();
            props.onClose();
          }
        }}
      >
        <fieldset className="members-plain" disabled={busy}>
          {!promptKnown && (
            <p className="hint" id={`${id}-prompt`}>
              The app cannot show the current prompt of this agent. A save replaces the prompt, so
              enter the full prompt.
            </p>
          )}
          <AgentForm
            mode="edit"
            value={agent}
            providers={props.providers}
            repo={props.repo}
            roomHasModerator={props.roomHasModerator}
            listModels={props.listModels}
            onChange={setAgent}
            takenNames={taken}
            showErrors={showErrors}
            defaults={props.defaults}
            rules={props.rules}
          />
          {showErrors && threshold !== null && <p className="field-error">{threshold}</p>}
          {showErrors && promptMissing && (
            <p className="field-error">Enter the prompt of the agent.</p>
          )}
          {showErrors && blocked && (
            <p className="field-error" role="alert">
              Correct the fields above, then click Save again.
            </p>
          )}
          <div className="members-add-actions">
            <button type="submit" className="primary" aria-disabled={blocked && showErrors}>
              {busy ? "Saving…" : "Save"}
            </button>
            <button type="button" onClick={props.onClose}>
              Cancel
            </button>
          </div>
        </fieldset>
      </form>
      {failure !== null && (
        <p className="field-error" role="alert">
          The agent was not changed:{" "}
          <span className="members-untrusted" dir="auto">
            {failure}
          </span>
        </p>
      )}
    </section>
  );
}
