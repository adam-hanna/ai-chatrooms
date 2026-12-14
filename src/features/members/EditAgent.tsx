// The Edit dialog of an agent (PRD 11.6; docs/design-m3.md, sections 10.1
// and 13.4): the agent form in edit mode, with the "Always allow" rules.
// The form itself (`AgentForm`, mode "edit") belongs to issue #283. This
// file reads the current settings, gives them to the form and sends
// `edit_member`.

import { type FormEvent, type JSX, useCallback, useEffect, useId, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { MemberView } from "../../bindings/MemberView";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { AgentForm, type RulesApi } from "../agentForm/AgentForm";
import { rolePreset } from "../agentForm/rolePresets";
import { agentOfMember, settingsOf, thresholdError } from "./agentSettings";
import { ERROR_TEXT_LIMIT, firstChars } from "./memberText";

export type EditAgentProps = {
  member: MemberView;
  /** Each member of the room: the names that the agent cannot take. */
  members: readonly MemberView[];
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  roomHasModerator: boolean;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  defaults: AgentDefaults | undefined;
  rules: RulesApi | undefined;
  /** The current settings of the agent (`get_member_settings`). Rejects with a `CoreError`. */
  readSettings: (memberId: string) => Promise<AgentSettings>;
  /** Rejects with a `CoreError`. */
  onEdit: (memberId: string, settings: AgentSettings) => Promise<void>;
  onClose: () => void;
};

type Read =
  | { state: "reading" }
  | { state: "failed"; text: string }
  | { state: "ready"; prompt: string };

/**
 * The Edit dialog. It reads the current prompt from the core first
 * (`get_member_settings`): the form shows, and Save is possible, only after
 * that read. `edit_member` replaces each setting, so the prompt of the form
 * is always the current prompt or a text that the user chose.
 */
export function EditAgent(props: EditAgentProps): JSX.Element {
  const { member, readSettings } = props;
  const id = useId();
  const [read, setRead] = useState<Read>({ state: "reading" });
  const heading = useRef<HTMLHeadingElement>(null);
  const reading = useRef(0);

  const load = useCallback(() => {
    reading.current += 1;
    const mine = reading.current;
    setRead({ state: "reading" });
    readSettings(member.id).then(
      (settings) => {
        if (reading.current === mine) setRead({ state: "ready", prompt: settings.prompt });
      },
      (reason: unknown) => {
        if (reading.current === mine) {
          setRead({
            state: "failed",
            text: firstChars(errorText(toCoreError(reason)), ERROR_TEXT_LIMIT),
          });
        }
      },
    );
  }, [member.id, readSettings]);

  useEffect(() => {
    heading.current?.focus();
  }, []);

  useEffect(() => {
    load();
    return () => {
      // An answer after the close changes nothing.
      reading.current += 1;
    };
  }, [load]);

  return (
    <section className="members-add members-edit" aria-labelledby={`${id}-title`}>
      <h2 id={`${id}-title`} ref={heading} tabIndex={-1}>
        Edit <span className="members-untrusted">{member.name}</span>
      </h2>
      {read.state === "reading" && <p className="muted">Reading the settings of the agent…</p>}
      {read.state === "failed" && (
        <div>
          <p className="field-error" role="alert">
            The settings of the agent could not be read:{" "}
            <span className="members-untrusted" dir="auto">
              {read.text}
            </span>
          </p>
          <div className="members-add-actions">
            <button type="button" onClick={load}>
              Try again
            </button>
            <button type="button" onClick={props.onClose}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {read.state === "ready" && <EditForm {...props} prompt={read.prompt} />}
    </section>
  );
}

/** The form, with the current prompt of the agent. */
function EditForm(props: EditAgentProps & { prompt: string }): JSX.Element {
  const { member } = props;
  const [agent, setAgent] = useState<NewAgent>(() => agentOfMember(member, props.prompt));
  // The prompt of the preset role that the user chose, when it differs from
  // the prompt of the form. The form never replaces the prompt by itself.
  const [offer, setOffer] = useState<{ role: string; prompt: string } | null>(null);
  const [showErrors, setShowErrors] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  const threshold = thresholdError(agent.compactThreshold);
  const blocked = threshold !== null;
  const taken = props.members.filter((item) => item.id !== member.id).map((item) => item.name);

  /**
   * A change of the role keeps the prompt: the agent form fills the prompt
   * of a preset role, but an Edit must not replace the prompt of the agent
   * unless the user asks. "Use the preset prompt" does that.
   */
  function change(next: NewAgent): void {
    if (next.role !== agent.role) {
      const preset = rolePreset(next.role);
      setOffer(
        preset !== undefined && preset.prompt !== agent.prompt
          ? { role: preset.role, prompt: preset.prompt }
          : null,
      );
      setAgent({ ...next, prompt: agent.prompt });
      return;
    }
    if (next.prompt !== agent.prompt) {
      setOffer(null);
    }
    setAgent(next);
  }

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
    <>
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
          <AgentForm
            mode="edit"
            value={agent}
            providers={props.providers}
            repo={props.repo}
            roomHasModerator={props.roomHasModerator}
            listModels={props.listModels}
            onChange={change}
            takenNames={taken}
            showErrors={showErrors}
            defaults={props.defaults}
            rules={props.rules}
            memberId={member.id}
          />
          {offer !== null && (
            <p className="hint members-edit-offer">
              The prompt stays as it is.{" "}
              <button
                type="button"
                onClick={() => {
                  setAgent({ ...agent, prompt: offer.prompt });
                  setOffer(null);
                }}
              >
                Use the preset prompt of {offer.role}
              </button>
            </p>
          )}
          {showErrors && threshold !== null && (
            <p className="field-error" role="alert">
              {threshold}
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
    </>
  );
}
