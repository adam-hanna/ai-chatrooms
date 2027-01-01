// The Edit dialog of an agent (PRD 11.6; docs/design-m3.md, sections 10.1
// and 13.4): the agent form in edit mode, with the "Always allow" rules.
// This file reads the current settings, gives them to the form and sends
// `edit_member`.
//
// M5 (docs/design-m5.md, sections 13.4, 13.7 and 15.2): the form shows in
// the agent dialog. The same file holds the two dialogs of the moderator
// that start from its current settings: "Edit moderator" (`edit_member`, no
// rules list, the provider read-only) and "Replace moderator"
// (`set_moderator`).
//
// Two screens (docs/design-phone.md, section 11.2; phone issue 1.3): the form
// starts from the settings that `get_member_settings` read, and `edit_member`
// sends the preset of that read (`expectedPreset`). The core refuses a stale
// form with `conflict`. When another screen changes the agent while the
// dialog shows, a form with no change reads the settings again. A form with a
// change keeps its text and shows "This changed while this form was open.".

import { type JSX, type RefObject, useCallback, useEffect, useId, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { AgentSettings } from "../../bindings/AgentSettings";
import type { MemberView } from "../../bindings/MemberView";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { NewModerator } from "../../bindings/NewModerator";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import { errorText } from "../../core/coreText";
import { toCoreError } from "../../core/errors";
import { AgentDialog } from "../agentForm/AgentDialog";
import type { RulesApi } from "../agentForm/AgentForm";
import { otherPromptBytes } from "../agentForm/promptSize";
import { agentRolePreset } from "../agentForm/rolePresets";
import { trimAbout } from "../agentForm/validate";
import { Modal } from "../roomSettings/Modal";
import { ChangedLine } from "../settings/ChangedLine";
import { agentOfMember, BUILT_IN_DEFAULTS, settingsOf, thresholdError } from "./agentSettings";
import { ERROR_TEXT_LIMIT, firstChars } from "./memberText";

export type EditAgentProps = {
  member: MemberView;
  /** Each member of the room: the names that the agent cannot take, and the size of the prompts. */
  members: readonly MemberView[];
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  roomHasModerator: boolean;
  /** #500: the room switch "Full auto for every agent" is on. */
  roomFullAuto?: boolean | undefined;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  defaults: AgentDefaults | undefined;
  rules: RulesApi | undefined;
  /** The current settings of the agent (`get_member_settings`). Rejects with a `CoreError`. */
  readSettings: (memberId: string) => Promise<AgentSettings>;
  /**
   * Rejects with a `CoreError`. `expectedPreset` is the preset of the
   * settings that the dialog read (phone issue 1.3).
   */
  onEdit: (
    memberId: string,
    settings: AgentSettings,
    expectedPreset: PermissionPreset,
  ) => Promise<void>;
  onClose: () => void;
  /** The controls that get the focus back at the close (the button that opened the dialog). */
  returnFocus: RefObject<HTMLElement | null>[];
  /**
   * `replace`: "Replace moderator" (only for the moderator), with
   * `onSetModerator`. With no value: Edit.
   */
  use?: "edit" | "replace" | undefined;
  /** Replace moderator. Rejects with a `CoreError`. */
  onSetModerator?: ((moderator: NewModerator) => Promise<void>) | undefined;
};

type Read =
  | { state: "reading" }
  | { state: "failed"; text: string }
  | {
      state: "ready";
      settings: AgentSettings;
      /** A new number at each new form: a new form starts from `settings`. */
      count: number;
    };

/** Tells if two reads of the settings hold the same values (phone issue 1.3: values, not sizes). */
export function sameSettings(a: AgentSettings, b: AgentSettings): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

/** The props of a form of the dialog, after the read. */
type FormProps = EditAgentProps & {
  settings: AgentSettings;
  /** Another screen changed the agent after the read: a new read has other values. */
  stale: boolean;
  /** Gives the form the new values (the last read, or a new read). */
  onReload: () => void;
  /** Reads the settings again to compare them, for example after a `conflict`. */
  onCheck: () => void;
};

/** The title of the dialog of each use (design-m5 15.2). */
function titleOf(props: EditAgentProps): string {
  if (props.use === "replace") return "Replace moderator";
  return props.member.isModerator ? "Edit moderator" : `Edit ${props.member.name}`;
}

/**
 * The Edit dialog. It reads the current prompt from the core first
 * (`get_member_settings`): the form shows, and Save is possible, only after
 * that read. `edit_member` replaces each setting, so the prompt of the form
 * is always the current prompt or a text that the user chose. While the
 * read runs, or after it failed, a small modal dialog with the same title
 * shows; the agent dialog replaces it when the settings came.
 *
 * Phone issue 1.3: each new view of the member while the form shows (an
 * event of the core) reads the settings again and compares the values with
 * the read of the form. Other values make the form stale.
 */
export function EditAgent(props: EditAgentProps): JSX.Element {
  const { member, readSettings } = props;
  const [read, setRead] = useState<Read>({ state: "reading" });
  /** A read with other values than the read of the form, or `null`. */
  const [latest, setLatest] = useState<AgentSettings | null>(null);
  const reading = useRef(0);
  /** A new view of the member came while the read of the form ran (review of PR #583, P3-A). */
  const viewDuringRead = useRef(false);
  const shown = useRef<AgentSettings | null>(null);
  shown.current = read.state === "ready" ? read.settings : null;

  const load = useCallback(() => {
    reading.current += 1;
    const mine = reading.current;
    viewDuringRead.current = false;
    setRead({ state: "reading" });
    setLatest(null);
    readSettings(member.id).then(
      (settings) => {
        if (reading.current === mine) setRead({ state: "ready", settings, count: mine });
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

  // A read that only compares: the form stays. A failed compare changes nothing.
  const check = useCallback(() => {
    reading.current += 1;
    const mine = reading.current;
    readSettings(member.id).then(
      (settings) => {
        if (reading.current !== mine || shown.current === null) return;
        setLatest(sameSettings(settings, shown.current) ? null : settings);
      },
      () => undefined,
    );
  }, [member.id, readSettings]);

  useEffect(() => {
    load();
    return () => {
      // An answer after the close changes nothing.
      reading.current += 1;
    };
  }, [load]);

  // Each new view of the member after the first read: compare again. A view
  // that comes while the read of the form runs is kept, and the compare runs
  // when the read answers: the answer can hold the values from before it.
  const firstView = useRef(member);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new view object compares again; `check` reads the latest call.
  useEffect(() => {
    if (member === firstView.current) return;
    if (shown.current === null) {
      viewDuringRead.current = true;
      return;
    }
    check();
  }, [member]);
  useEffect(() => {
    if (read.state === "ready" && viewDuringRead.current) {
      viewDuringRead.current = false;
      check();
    }
  }, [read, check]);

  const reload = useCallback(() => {
    if (latest === null) {
      check();
      return;
    }
    reading.current += 1;
    setRead({ state: "ready", settings: latest, count: reading.current });
    setLatest(null);
  }, [latest, check]);

  if (read.state !== "ready") {
    return <ReadDialog {...props} read={read} onRetry={load} />;
  }
  const form: FormProps = {
    ...props,
    settings: read.settings,
    stale: latest !== null,
    onReload: reload,
    onCheck: check,
  };
  if (member.isModerator) {
    return <ModeratorForm key={read.count} {...form} />;
  }
  return <EditForm key={read.count} {...form} />;
}

/**
 * The step of a form when another screen changed the agent: a form with no
 * change takes the new values. A form with a change keeps its text and
 * shows the line.
 */
function useStale(stale: boolean, dirty: boolean, onReload: () => void): boolean {
  useEffect(() => {
    if (stale && !dirty) onReload();
  }, [stale, dirty, onReload]);
  return stale && dirty;
}

/** A refusal with `conflict`: the form compares the settings again, then shows the error. */
async function withCheck(send: () => Promise<void>, onCheck: () => void): Promise<void> {
  try {
    await send();
  } catch (reason: unknown) {
    if (toCoreError(reason).kind === "conflict") onCheck();
    throw reason;
  }
}

/** The dialog while the settings are read, or after the read failed. */
function ReadDialog(
  props: EditAgentProps & { read: Exclude<Read, { state: "ready" }>; onRetry: () => void },
): JSX.Element {
  const id = useId();
  const cancel = useRef<HTMLButtonElement>(null);
  const { read } = props;
  const what = props.member.isModerator ? "moderator" : "agent";
  return (
    <Modal
      titleId={`${id}-title`}
      initialFocus={cancel}
      returnFocus={props.returnFocus}
      busy={false}
      onClose={props.onClose}
    >
      <h2 id={`${id}-title`} className="agent-dialog-title">
        <span className="members-untrusted">{titleOf(props)}</span>
      </h2>
      {read.state === "reading" && <p className="muted">Reading the settings of the {what}…</p>}
      {read.state === "failed" && (
        <p className="field-error" role="alert">
          The settings of the {what} could not be read:{" "}
          <span className="members-untrusted" dir="auto">
            {read.text}
          </span>
        </p>
      )}
      <div className="agent-dialog-buttons">
        {read.state === "failed" && (
          <button type="button" onClick={props.onRetry}>
            Try again
          </button>
        )}
        <button type="button" ref={cancel} onClick={props.onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}

/** The form of an agent, with the current settings of the agent. */
function EditForm(props: FormProps): JSX.Element {
  const { member, settings } = props;
  // The preset of the read, not of the view (phone issue 1.3): the core
  // compares the preset of the read.
  const [initial] = useState<NewAgent>(() => ({
    ...agentOfMember(member, settings.prompt),
    permissionPreset: settings.permissionPreset,
  }));
  const [agent, setAgent] = useState<NewAgent>(initial);
  // The prompt of the preset role that the user chose, when it differs from
  // the prompt of the form. The form never replaces the prompt by itself.
  const [offer, setOffer] = useState<{ role: string; prompt: string } | null>(null);
  const [showErrors, setShowErrors] = useState(false);

  const threshold = thresholdError(agent.compactThreshold);
  const blocked = threshold !== null;
  const taken = props.members.filter((item) => item.id !== member.id).map((item) => item.name);
  const changedElsewhere = useStale(
    props.stale,
    JSON.stringify(agent) !== JSON.stringify(initial),
    props.onReload,
  );

  /**
   * A change of the role keeps the prompt: the agent form fills the prompt
   * of a preset role, but an Edit must not replace the prompt of the agent
   * unless the user asks. "Use the preset prompt" does that.
   */
  function change(next: NewAgent): void {
    if (next.role !== agent.role) {
      const preset = agentRolePreset(next.role);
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

  async function submit(close: () => void): Promise<void> {
    setShowErrors(true);
    if (blocked) {
      return;
    }
    await withCheck(
      () => props.onEdit(member.id, settingsOf(agent, member), settings.permissionPreset),
      props.onCheck,
    );
    close();
  }

  return (
    <AgentDialog
      kind="agent"
      mode="edit"
      title={titleOf(props)}
      roomPromptBytes={otherPromptBytes(props.members, member.id)}
      onSubmit={submit}
      onClose={props.onClose}
      item={{ key: `agent-dialog:${member.id}`, roomId: member.roomId }}
      returnFocus={props.returnFocus}
      failurePrefix="The agent was not changed:"
      submitBlocked={blocked && showErrors}
      form={{
        mode: "edit",
        value: agent,
        providers: props.providers,
        repo: props.repo,
        roomHasModerator: props.roomHasModerator,
        roomFullAuto: props.roomFullAuto,
        listModels: props.listModels,
        onChange: change,
        takenNames: taken,
        showErrors,
        defaults: props.defaults,
        rules: props.rules,
        memberId: member.id,
      }}
    >
      {changedElsewhere && <ChangedLine onUse={props.onReload} />}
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
    </AgentDialog>
  );
}

/** The moderator as a member, with its current prompt. */
export function moderatorOfMember(member: MemberView, prompt: string): NewModerator {
  return {
    name: member.name,
    settings: {
      provider: member.provider ?? "",
      model: member.model,
      effort: member.effort,
      about: member.about,
      prompt,
      contextPolicy: member.contextPolicy,
      compactThreshold: member.compactThreshold,
    },
  };
}

/** The text as typed, or `""` when it is white space only (as `settingsOf`). */
function blankToEmpty(text: string): string {
  return text.trim().length === 0 ? "" : text;
}

/** The model as the core gets it: no empty model. */
function modelOf(model: string | null): string | null {
  const text = model?.trim() ?? "";
  return text.length === 0 ? null : text;
}

/** "Edit moderator" and "Replace moderator": the form of the moderator, from its current settings. */
function ModeratorForm(props: FormProps): JSX.Element {
  const { member, settings: loaded } = props;
  const replace = props.use === "replace";
  const [initial] = useState<NewModerator>(() => moderatorOfMember(member, loaded.prompt));
  const [value, setValue] = useState<NewModerator>(initial);
  const changedElsewhere = useStale(
    props.stale,
    JSON.stringify(value) !== JSON.stringify(initial),
    props.onReload,
  );

  async function submit(close: () => void): Promise<void> {
    const { settings } = value;
    if (replace) {
      if (props.onSetModerator === undefined) return;
      await props.onSetModerator({
        name: member.name,
        settings: {
          ...settings,
          model: modelOf(settings.model),
          about: trimAbout(settings.about),
          prompt: blankToEmpty(settings.prompt),
        },
      });
    } else {
      // The role and the preset of the moderator do not change (section 13.7).
      // A moderator runs on Ask (design-m5 13.2): the form sends the
      // preset that it read, and the hub keeps it (section 13.7). It is also
      // the preset that the core compares (phone issue 1.3).
      const edit = () =>
        props.onEdit(
          member.id,
          {
            role: member.role,
            about: trimAbout(settings.about),
            prompt: blankToEmpty(settings.prompt),
            model: modelOf(settings.model),
            effort: settings.effort,
            permissionPreset: loaded.permissionPreset,
            contextPolicy: settings.contextPolicy ?? member.contextPolicy,
            compactThreshold: settings.compactThreshold ?? member.compactThreshold,
          },
          loaded.permissionPreset,
        );
      await withCheck(edit, props.onCheck);
    }
    close();
  }

  return (
    <AgentDialog
      kind="moderator"
      mode={replace ? "replace" : "edit"}
      title={titleOf(props)}
      value={value}
      providers={props.providers}
      defaults={props.defaults ?? BUILT_IN_DEFAULTS}
      listModels={props.listModels}
      roomPromptBytes={otherPromptBytes(props.members, member.id)}
      onChange={setValue}
      onSubmit={submit}
      onClose={props.onClose}
      item={{ key: `agent-dialog:${member.id}`, roomId: member.roomId }}
      returnFocus={props.returnFocus}
      failurePrefix={replace ? "The moderator was not replaced:" : "The moderator was not changed:"}
    >
      {changedElsewhere && <ChangedLine onUse={props.onReload} />}
    </AgentDialog>
  );
}
