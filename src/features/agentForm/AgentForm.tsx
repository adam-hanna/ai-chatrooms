// The agent form of the wizard, of Add agent and of the Edit dialog (PRD 11.6;
// docs/design-m2.md, sections 10 and 11.5; docs/design-m3.md, sections 9,
// 10.1, 12 and 13.4; docs/design-m4.md, sections 5.5 and 9: the texts of the
// catalog, the note of the fallback models, the role defaults).

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { CatchUp } from "../../bindings/CatchUp";
import type { Effort } from "../../bindings/Effort";
import type { ModelOption } from "../../bindings/ModelOption";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoleDefault } from "../../bindings/RoleDefault";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { BUILT_IN_DEFAULTS, THRESHOLD_MAX, THRESHOLD_MIN } from "../members/agentSettings";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";
import { FULL_AUTO_EDIT_NOTE, FULL_AUTO_NEW_AGENT_NOTE } from "../roomSettings/FullAutoSwitch";
import { POLICIES, POLICY_TEXT, PRESET_LABELS, PRESETS, policyFor } from "./context";
import { type AdoptDraft, ExistingSession, NO_ADOPT, type SessionsApi } from "./ExistingSession";
import {
  effortLevelsOf,
  moderatorStartEffort,
  moderatorStartModel,
  moderatorStartProvider,
} from "./moderatorStart";
import {
  PROMPT_SHARED_NOTE,
  ROOM_PROMPT_LIMIT_BYTES,
  roomPromptLine,
  textBytes,
} from "./promptSize";
import {
  presetHelpLines,
  providerReasons,
  providerShortStatus,
  settingsNotes,
} from "./providerText";
import { type RulesApi, RulesList } from "./RulesList";
import { AGENT_ROLE_PRESETS, aboutForRole, agentRolePreset, promptForRole } from "./rolePresets";
import {
  ABOUT_HINT,
  ABOUT_LABEL,
  ABOUT_NEXT_TURN,
  type AgentField,
  agentErrors,
  EFFORT_LABELS,
  EFFORTS,
  editErrors,
  MAX_NAME_LEN,
} from "./validate";
import "./agentForm.css";
import "./agentForm.phone.css";

export type { AdoptDraft, SessionsApi } from "./ExistingSession";
export { adoptError, adoptOf, NO_ADOPT } from "./ExistingSession";
export { effortLevelsOf } from "./moderatorStart";
export type { RulesApi } from "./RulesList";

/** The range of the count of `last_messages` (`CatchUp.count`). */
export const CATCH_UP_MIN = 1;
export const CATCH_UP_MAX = 50;
/** The count that the form proposes for Last N messages. */
export const CATCH_UP_DEFAULT = 20;

export type AgentFormProps = {
  value: NewAgent;
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  /**
   * M5 (docs/design-m5.md, section 15): the form has no Moderator check box
   * any more (the moderator has its own dialog), so it does not read this
   * prop. The callers still give it until their issues change them.
   */
  roomHasModerator: boolean;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  /** Add agent only. */
  catchUp?:
    | { value: CatchUp; moderatorPresent: boolean; onChange: (c: CatchUp) => void }
    | undefined;
  onChange: (value: NewAgent) => void;
  /**
   * The names that the agent cannot have: the other agents of the wizard, or
   * each member of the room for Add agent. Optional.
   */
  takenNames?: readonly string[] | undefined;
  /** Shows each error, also of a field that the user did not leave yet (after a submit). */
  showErrors?: boolean | undefined;
  // M3 (docs/design-m3.md, section 13.5).
  /**
   * The form of the wizard, of Add agent or of the Edit dialog. With no
   * value: `add` when `catchUp` is set, else `new`.
   */
  mode?: "new" | "add" | "edit" | undefined;
  /**
   * The defaults of the settings page (PRD 11.8). The form uses them for the
   * policy of the moderator toggle. With no value: the built-in defaults.
   */
  defaults?: AgentDefaults | undefined;
  /** Add agent only: the existing sessions. The tab shows with `adopt`. */
  sessions?: SessionsApi | undefined;
  /**
   * Add agent only: the choice of the "Existing session" tab. Add agent
   * keeps it, checks it with `adoptError` and sends `adoptOf` in
   * `NewMember.adopt`. `roomPath` is the folder of the room.
   */
  adopt?:
    | {
        roomId: string;
        roomPath: string | null;
        value: AdoptDraft;
        onChange: (value: AdoptDraft) => void;
      }
    | undefined;
  /** Edit only: the "Always allow" rules of the member. The list shows with `memberId`. */
  rules?: RulesApi | undefined;
  /** Edit only: the member of the dialog. */
  memberId?: string | undefined;
  // M5 (docs/design-m5.md, section 15.2).
  /**
   * `moderator`: the form of the moderator dialog. It has no role, no
   * worktree, no preset and no rules list, and it shows the line of the
   * permissions in their place. With no value: `agent`.
   */
  variant?: "agent" | "moderator" | undefined;
  /** The name cannot change (Replace moderator). The mode `edit` always locks it. */
  nameLocked?: boolean | undefined;
  /** One more hint under the name (Add moderator). */
  nameNote?: string | undefined;
  /**
   * The bytes of the prompts of the other active agents of the room. With a
   * value, the form shows the size line of the prompts under the prompt.
   */
  roomPromptBytes?: number | undefined;
  /**
   * The role default of the form. With no `startValues`: the form applies it
   * when it opens, with the rules of a role default (docs/design-m4.md,
   * section 9). With `startValues`: it is step 1 of the start values of a
   * moderator (design-m5 14), one rule with the row of the wizard.
   */
  fillOnOpen?: RoleDefault | undefined;
  // M5, issue 4.2 (docs/design-m5.md, section 14).
  /**
   * The start values of a new moderator (`moderatorStart.ts`: the role
   * default of `fillOnOpen`, the suggestion of the catalog, else the default
   * model of the CLI with the effort `low`), for each of the provider, the
   * model and the effort that the user did not set. They apply when the
   * model list of the provider comes. `open`: at the open (also the provider
   * of the role default) and after each change of the provider by the user.
   * `change`: only after a change of the provider by the user. With no
   * value: never.
   */
  startValues?: "open" | "change" | undefined;
  /** One more hint under the Model field (the moderator dialog). */
  modelHint?: string | undefined;
  /**
   * #500: the room switch "Full auto for every agent" of the room is on. The
   * preset field then says that the agent runs on Full auto: Add agent says
   * that the new agent also does, and Edit says that the switch overrides the
   * preset of the agent. The field keeps the own preset of the agent.
   */
  roomFullAuto?: boolean | undefined;
};

/** The line of the moderator dialog in place of the preset (design-m5 15.2). */
export const MODERATOR_PERMISSIONS_LINE =
  "Permissions: the most limited. The moderator gets no worktree, and the app denies each permission request.";

/** The hint of the provider of the moderator in its Edit dialog. */
export const MODERATOR_PROVIDER_NOTE = "To change the provider, replace the moderator.";

/** The state of the model list of the provider of the form. */
type Models =
  | { state: "none" }
  | { state: "loading"; provider: string }
  | { state: "loaded"; provider: string; models: ModelOption[]; fromFallback: boolean }
  | { state: "failed"; provider: string; error: CoreError };

/**
 * The note under the model select when the models come from the catalog of
 * the app (`ModelOptions.fromFallback`, docs/design-m4.md, section 5.2).
 */
export const FALLBACK_MODELS_NOTE =
  "The model list of the CLI could not be read. These models come from the app.";

/** The note when the model of a role default is not in the model list (section 9). */
export const ROLE_MODEL_GONE_NOTE = "The default model of this role is no longer offered.";

/** The note when the model list could not be read at the fill. */
export const ROLE_MODEL_UNREAD_NOTE =
  "The model list could not be read, so the form uses the default model of the CLI.";

/** The note when the provider of a role default cannot run an agent now. */
export const ROLE_PROVIDER_UNUSABLE_NOTE =
  "The default provider of this role is not usable now. The form keeps its provider.";

/** A field of the form that a role default can fill. */
export type FillField = "provider" | "model" | "effort";

/** What the last role default did: the parts that it set, and a note. */
export type FillStatus = { set: string[]; note: string | null };

/** The status line of a role default, or `null` when it set nothing and has no note. */
export function fillText(status: FillStatus | null): string | null {
  if (status === null) return null;
  const parts: string[] = [];
  if (status.set.length > 0) {
    parts.push(`The default of this role set ${status.set.join(", ")}.`);
  }
  if (status.note !== null) parts.push(status.note);
  return parts.length === 0 ? null : parts.join(" ");
}

/**
 * The model and the effort of a role default (docs/design-m4.md, section 9),
 * checked against the model list of its provider. `list` is `null` when the
 * list could not be read. `current` is the value of the form. `fill` has
 * `null` for each field that the default does not set (also a field that
 * the user changed in the form). A model that the list lacks, or a model
 * with no list, goes back to the default of the CLI with a note. An effort
 * stays only when the model has the level. `set` names the fields that the
 * default set.
 */
export function roleFill(
  list: ModelOption[] | null,
  fill: { model: string | null; effort: Effort | null },
  current: { model: string | null; effort: Effort | null },
): {
  model: string | null;
  effort: Effort | null;
  note: string | null;
  set: Exclude<FillField, "provider">[];
} {
  let model = current.model;
  let note: string | null = null;
  const set: Exclude<FillField, "provider">[] = [];
  if (fill.model !== null) {
    if (list === null) {
      model = null;
      note = ROLE_MODEL_UNREAD_NOTE;
    } else if (list.some((option) => option.id === fill.model)) {
      model = fill.model;
      set.push("model");
    } else {
      model = null;
      note = ROLE_MODEL_GONE_NOTE;
    }
  }
  const effort = fill.effort ?? current.effort;
  const levels = effortLevelsOf(list, model);
  const kept = effort !== null && levels !== null && !levels.includes(effort) ? null : effort;
  if (fill.effort !== null && kept === fill.effort) set.push("effort");
  return { model, effort: kept, note, set };
}

/** A role default that waits for the model list of its provider. */
type PendingFill = {
  provider: string;
  model: string | null;
  effort: Effort | null;
  /** The parts that the fill set before the list came. */
  set: string[];
};

/** Returns the error of a catch-up choice, or `null`. */
export function catchUpError(catchUp: CatchUp, moderatorPresent: boolean): string | null {
  if (catchUp.kind === "last_messages") {
    if (
      !Number.isInteger(catchUp.count) ||
      catchUp.count < CATCH_UP_MIN ||
      catchUp.count > CATCH_UP_MAX
    ) {
      return `Enter a count from ${CATCH_UP_MIN} to ${CATCH_UP_MAX}.`;
    }
  }
  if (catchUp.kind === "moderator_summary" && !moderatorPresent) {
    return "The room has no moderator to write a summary.";
  }
  return null;
}

export function AgentForm(props: AgentFormProps): JSX.Element {
  const { value, providers, repo, catchUp } = props;
  const mode = props.mode ?? (catchUp !== undefined ? "add" : "new");
  const editing = mode === "edit";
  const moderator = props.variant === "moderator";
  const nameLocked = editing || props.nameLocked === true;
  const defaults = props.defaults ?? BUILT_IN_DEFAULTS;
  const adopt = mode === "add" && props.sessions !== undefined ? props.adopt : undefined;
  const adopting = adopt?.value.use === true;
  const id = useId();
  // Edit: the preset of the member, for the note of a change to or from Full auto.
  const [startPreset] = useState(value.permissionPreset);
  const [touched, setTouched] = useState<Partial<Record<AgentField, boolean>>>({});
  const [models, setModels] = useState<Models>({ state: "none" });
  // What the last role default set, or `null`.
  const [fillStatus, setFillStatus] = useState<FillStatus | null>(null);
  const pendingFill = useRef<PendingFill | null>(null);
  // A moderator form: the provider whose model list gives the start values
  // (`startValues`), or `null`.
  const startFor = useRef<string | null>(null);
  // The role default of the start values (step 1 of design-m5 14).
  const startRole = useRef(props.fillOnOpen);
  // The fields that the user changed in this form. A role default never
  // sets them (docs/design-m4.md, section 9).
  const userSet = useRef(new Set<FillField>());

  // The latest props for the answers of `listModels`, which come later.
  const latest = useRef(props);
  latest.current = props;
  const request = useRef(0);

  const selected = providers.find((status) => status.id === value.provider);
  const usable = selected?.usable === true;

  function load(provider: string, refresh: boolean): void {
    request.current += 1;
    const mine = request.current;
    setModels({ state: "loading", provider });
    latest.current.listModels(provider, refresh).then(
      (answer) => {
        if (request.current !== mine) return;
        const list = answer.models;
        setModels({ state: "loaded", provider, models: list, fromFallback: answer.fromFallback });
        if (applyFills(provider, list)) return;
        // An effort that the model does not have goes back to the default.
        // Edit keeps the stored effort: only a user action changes it.
        if (latest.current.mode === "edit") return;
        const now = latest.current.value;
        const levels = effortLevelsOf(list, now.model);
        if (now.effort !== null && levels !== null && !levels.includes(now.effort)) {
          latest.current.onChange({ ...now, effort: null });
        }
      },
      (reason: unknown) => {
        if (request.current !== mine) return;
        setModels({ state: "failed", provider, error: toCoreError(reason) });
        applyFills(provider, null);
      },
    );
  }

  /** The part of a role default that the user did not change in the form. */
  function openFill(model: string | null, effort: Effort | null) {
    return {
      model: userSet.current.has("model") ? null : model,
      effort: userSet.current.has("effort") ? null : effort,
    };
  }

  /** The names of the fields that a fill set, for the status line. */
  function setNames(
    set: readonly Exclude<FillField, "provider">[],
    list: ModelOption[] | null,
    result: { model: string | null; effort: Effort | null },
  ): string[] {
    return set.map((field) =>
      field === "model"
        ? `the model ${list?.find((option) => option.id === result.model)?.displayName ?? result.model ?? ""}`
        : `the effort ${result.effort === null ? "" : EFFORT_LABELS[result.effort]}`,
    );
  }

  /**
   * Applies the role default and the start values of a moderator that wait
   * for the model list of `provider`. Returns `true` when one waited. A field
   * that the user changed while the list loaded stays as the user set it.
   */
  function applyFills(provider: string, list: ModelOption[] | null): boolean {
    const pending = pendingFill.current;
    const role = pending !== null && pending.provider === provider ? pending : null;
    const start = startFor.current === provider;
    if (role === null && !start) return false;
    if (role !== null) pendingFill.current = null;
    if (start) startFor.current = null;
    const now = latest.current.value;
    if (now.provider !== provider) return true;
    let next = now;
    // The fields that the role default set: the start values keep them.
    const roleSet = new Set<FillField>();
    if (role !== null) {
      const result = roleFill(list, openFill(role.model, role.effort), now);
      setFillStatus({
        set: [...role.set, ...setNames(result.set, list, result)],
        note: result.note,
      });
      for (const field of result.set) roleSet.add(field);
      next = { ...next, model: result.model, effort: result.effort };
    }
    if (start) {
      const suggestion =
        latest.current.providers.find((status) => status.id === provider)?.moderatorDefault ?? null;
      const keep = (field: FillField) => userSet.current.has(field) || roleSet.has(field);
      // The role default applies only to its own provider (or to each, with no provider).
      const own = startRole.current;
      const fromRole =
        own !== undefined && (own.provider === null || own.provider === provider) ? own : null;
      const model = keep("model")
        ? next.model
        : moderatorStartModel(list, suggestion, fromRole?.model ?? null);
      const effort = keep("effort")
        ? next.effort
        : moderatorStartEffort(list, model, suggestion, fromRole?.effort ?? null);
      next = { ...next, model, effort };
    }
    if (next.model !== now.model || next.effort !== now.effort) {
      latest.current.onChange(next);
    }
    return true;
  }

  /**
   * The fields of a role default at the choice of a role preset (section 9).
   * The default sets only the fields that the user did not change in this
   * form. The model waits for the model list of the provider.
   */
  function startFill(role: RoleDefault): Partial<NewAgent> {
    pendingFill.current = null;
    let provider = value.provider;
    const patch: Partial<NewAgent> = {};
    const set: string[] = [];
    if (role.provider !== null && role.provider !== value.provider) {
      // A provider or a model that the user chose stays. The model and the
      // effort of the default belong to its provider, so they do not apply.
      if (userSet.current.has("provider") || userSet.current.has("model")) {
        setFillStatus(null);
        return patch;
      }
      const status = providers.find((item) => item.id === role.provider);
      if (status === undefined || !status.usable) {
        setFillStatus({ set: [], note: ROLE_PROVIDER_UNUSABLE_NOTE });
        return patch;
      }
      provider = role.provider;
      patch.provider = provider;
      patch.model = null;
      patch.effort = userSet.current.has("effort") ? value.effort : null;
      set.push(`the provider ${status.displayName}`);
      resetAdoptSession();
    }
    const fill = openFill(role.model, role.effort);
    if (fill.model === null && fill.effort === null) {
      setFillStatus(set.length > 0 ? { set, note: null } : null);
      return patch;
    }
    const current = {
      model: patch.model !== undefined ? patch.model : value.model,
      effort: patch.effort !== undefined ? patch.effort : value.effort,
    };
    const ready =
      provider === value.provider &&
      (models.state === "loaded" || models.state === "failed") &&
      models.provider === provider;
    if (ready) {
      const list = models.state === "loaded" ? models.models : null;
      const result = roleFill(list, fill, current);
      setFillStatus({ set: [...set, ...setNames(result.set, list, result)], note: result.note });
      return { ...patch, model: result.model, effort: result.effort };
    }
    // The list of the provider comes later (a new provider, or a read that runs).
    pendingFill.current = { provider, ...fill, set };
    setFillStatus(set.length > 0 ? { set, note: null } : null);
    return patch;
  }

  /** A session belongs to one provider: a change of the provider drops it. */
  function resetAdoptSession(): void {
    // The confirmation is for one session: a new session needs it again.
    if (adopt !== undefined && adopt.value.session !== null) {
      adopt.onChange({
        ...adopt.value,
        session: null,
        otherFolder: false,
        terminalClosed: false,
      });
    }
  }

  // Read the models of each usable provider that the user chooses.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `load` reads the latest props through a ref.
  useEffect(() => {
    if (value.provider === "" || !usable) {
      request.current += 1;
      setModels({ state: "none" });
      return;
    }
    load(value.provider, false);
  }, [value.provider, usable]);

  // A role default for the form as it opens (Add moderator). It runs one
  // time, after the first read of the models started.
  const fillOnOpen = useRef(props.fillOnOpen);
  // biome-ignore lint/correctness/useExhaustiveDependencies: it runs one time, at the open.
  useEffect(() => {
    const role = fillOnOpen.current;
    fillOnOpen.current = undefined;
    if (editing) return;
    if (props.startValues !== undefined) {
      // A moderator: the role default is step 1 of the start values, not the
      // fill of design-m4 9, so the dialog and the row of the wizard give the
      // same answer.
      if (props.startValues !== "open") return;
      const provider = moderatorStartProvider(providers, role) || value.provider;
      startFor.current = provider;
      if (provider !== value.provider) change({ provider, model: null, effort: null });
      return;
    }
    const patch = role === undefined ? {} : startFill(role);
    if (Object.keys(patch).length > 0) change(patch);
  }, []);

  const errors = editing
    ? editErrors(value)
    : agentErrors(value, providers, repo, props.takenNames);
  const shown = (field: AgentField): string | null => {
    const text = errors[field];
    return text !== undefined && (props.showErrors === true || touched[field] === true)
      ? text
      : null;
  };
  const touch = (field: AgentField) => setTouched((current) => ({ ...current, [field]: true }));
  const change = (patch: Partial<NewAgent>) => props.onChange({ ...value, ...patch });

  const list = models.state === "loaded" ? models.models : null;
  const fromFallback = models.state === "loaded" && models.fromFallback;
  const fillLine = fillText(fillStatus);
  /** An effort that the user chose: a role default does not change it. */
  const chooseEffort = (effort: Effort | null) => {
    userSet.current.add("effort");
    setFillStatus(null);
    change({ effort });
  };
  // The texts of the catalog: of the chosen provider, or of each provider
  // before the choice (docs/design-m4.md, section 5.5).
  const textSources = selected !== undefined ? [selected] : providers;
  // Full auto always shows the warning of the app (PRD 6.4), also when the
  // catalog has no text for it.
  const fullAuto = value.permissionPreset === "full_auto";
  const presetHelp = [
    ...new Set([
      ...(fullAuto ? [FULL_AUTO_WARNING] : []),
      ...presetHelpLines(textSources, value.permissionPreset),
      ...(fullAuto ? [] : settingsNotes(textSources)),
    ]),
  ];
  const levels = effortLevelsOf(list, value.model);
  const effortChoices = levels ?? EFFORTS;
  // A stored effort that the model does not list (Edit): keep and show it.
  const effortUnknown = value.effort !== null && !effortChoices.includes(value.effort);
  const noEffort = levels !== null && levels.length === 0 && !effortUnknown;
  const modelKnown =
    value.model === null || (list?.some((option) => option.id === value.model) ?? false);

  const nameError = nameLocked ? null : shown("name");
  const providerFieldError = editing ? null : shown("provider");
  const worktreeFieldError = editing ? null : shown("worktree");
  const thresholdFieldError = shown("threshold");
  // Issue #428: the limit of the description shows at once, as the size
  // line of the prompts does.
  const aboutFieldError = errors.about ?? null;
  const reasons = editing || selected === undefined ? null : providerReasons(selected);

  // An adopted session works in its own folder (section 9.2). Edit cannot
  // change the worktree.
  const worktreeLocked = editing || adopting || ((repo === null || !repo.isGit) && !value.worktree);
  const policy = value.contextPolicy ?? policyFor(value.isModerator, defaults);
  const roomFullAuto = props.roomFullAuto === true;
  // With the room switch on, a change of the own preset changes nothing now.
  const presetRestart =
    editing &&
    !roomFullAuto &&
    (startPreset === "full_auto") !== (value.permissionPreset === "full_auto");
  const nextTurn = editing ? <p className="hint">Applies at the next turn.</p> : null;

  const providerField = (
    <div className="agent-form-field">
      <label htmlFor={`${id}-provider`}>Provider</label>
      <select
        id={`${id}-provider`}
        data-field="provider"
        value={value.provider}
        disabled={editing}
        aria-invalid={providerFieldError !== null}
        aria-describedby={describedBy(
          editing && `${id}-provider-note`,
          (providerFieldError !== null || reasons !== null) && `${id}-provider-error`,
        )}
        onChange={(event) => {
          touch("provider");
          userSet.current.add("provider");
          pendingFill.current = null;
          setFillStatus(null);
          // A moderator form: the start values of the new provider replace
          // the model and the effort of the old one.
          if (props.startValues !== undefined) {
            userSet.current.delete("model");
            userSet.current.delete("effort");
            startFor.current = event.target.value;
          }
          change({ provider: event.target.value, model: null, effort: null });
          resetAdoptSession();
        }}
      >
        <option value="" disabled>
          Choose a provider
        </option>
        {providers.map((status) => (
          <option key={status.id} value={status.id} disabled={!status.usable && !editing}>
            {status.displayName} ({providerShortStatus(status)})
          </option>
        ))}
        {editing && selected === undefined && value.provider !== "" && (
          <option value={value.provider}>{value.provider}</option>
        )}
      </select>
      {editing && (
        <p className="hint" id={`${id}-provider-note`}>
          {moderator ? MODERATOR_PROVIDER_NOTE : "The provider cannot change."}
        </p>
      )}
      {(providerFieldError !== null || reasons !== null) && (
        <div className="field-error" id={`${id}-provider-error`}>
          {providerFieldError !== null && <p>{providerFieldError}</p>}
          {reasons?.map((reason) => (
            <p key={reason}>{reason}</p>
          ))}
        </div>
      )}
    </div>
  );

  return (
    <div className="agent-form">
      {adopt !== undefined && props.sessions !== undefined && (
        <fieldset className="agent-form-field agent-form-session-mode" data-field="session">
          <legend>Session</legend>
          <div className="agent-form-segments">
            <SegmentOption
              name={`${id}-session-mode`}
              label="New session"
              checked={!adopting}
              onSelect={() => adopt.onChange(NO_ADOPT)}
            />
            <SegmentOption
              name={`${id}-session-mode`}
              label="Existing session"
              checked={adopting}
              onSelect={() => {
                adopt.onChange({ ...NO_ADOPT, use: true });
                if (value.worktree) change({ worktree: false });
              }}
            />
          </div>
        </fieldset>
      )}
      {adopt !== undefined && props.sessions !== undefined && adopting && (
        <div className="agent-form-grid agent-form-adopt-grid">
          {providerField}
          <div className="agent-form-field agent-form-wide">
            <ExistingSession
              provider={selected}
              roomId={adopt.roomId}
              roomPath={adopt.roomPath}
              sessions={props.sessions}
              value={adopt.value}
              onChange={adopt.onChange}
              showErrors={props.showErrors === true}
            />
          </div>
        </div>
      )}
      <div className="agent-form-grid">
        <div className="agent-form-field">
          <label htmlFor={`${id}-name`}>Name</label>
          <input
            id={`${id}-name`}
            data-field="name"
            type="text"
            autoComplete="off"
            spellCheck={false}
            readOnly={nameLocked}
            value={value.name}
            aria-invalid={nameError !== null}
            aria-describedby={describedBy(
              `${id}-name-hint`,
              props.nameNote !== undefined && !nameLocked && `${id}-name-note`,
              nameError !== null && `${id}-name-error`,
            )}
            onChange={(event) => change({ name: event.target.value })}
            onBlur={() => touch("name")}
          />
          <p className="hint" id={`${id}-name-hint`}>
            {nameLocked
              ? "The name cannot change."
              : `Lowercase letters, digits and hyphens. At most ${MAX_NAME_LEN} characters. You cannot change it later.`}
          </p>
          {props.nameNote !== undefined && !nameLocked && (
            <p className="hint" id={`${id}-name-note`}>
              {props.nameNote}
            </p>
          )}
          {nameError !== null && (
            <p className="field-error" id={`${id}-name-error`}>
              {nameError}
            </p>
          )}
        </div>

        {!moderator && (
          <div className="agent-form-field">
            <label htmlFor={`${id}-role`}>Role</label>
            <input
              id={`${id}-role`}
              data-field="role"
              type="text"
              autoComplete="off"
              list={`${id}-roles`}
              value={value.role}
              aria-describedby={`${id}-role-hint`}
              onChange={(event) => {
                const role = event.target.value;
                const patch: Partial<NewAgent> = {
                  role,
                  about: aboutForRole(role, value.about),
                  prompt: promptForRole(role, value.prompt),
                };
                // The choice of a role preset fills its default (section 9). Edit
                // cannot change the provider, so it gets no fill.
                const preset = agentRolePreset(role)?.role;
                const roleDefault =
                  preset === undefined
                    ? undefined
                    : Object.hasOwn(defaults.roles, preset)
                      ? defaults.roles[preset]
                      : undefined;
                if (
                  !editing &&
                  preset !== undefined &&
                  preset !== agentRolePreset(value.role)?.role
                ) {
                  setFillStatus(null);
                  pendingFill.current = null;
                  if (roleDefault !== undefined) Object.assign(patch, startFill(roleDefault));
                }
                change(patch);
              }}
            />
            <datalist id={`${id}-roles`}>
              {AGENT_ROLE_PRESETS.map((preset) => (
                <option key={preset.role} value={preset.role} />
              ))}
            </datalist>
            <p className="hint" id={`${id}-role-hint`}>
              A preset role fills a default description and prompt.
            </p>
            {nextTurn}
          </div>
        )}

        {!adopting && providerField}

        <div className="agent-form-field">
          <div className="agent-form-label-row">
            <label htmlFor={`${id}-model`}>Model</label>
            <button
              type="button"
              className="agent-form-small"
              disabled={!usable || models.state === "loading"}
              onClick={() => load(value.provider, true)}
            >
              {models.state === "loading" ? "Reading…" : "Refresh models"}
            </button>
          </div>
          <select
            id={`${id}-model`}
            data-field="model"
            value={value.model ?? ""}
            aria-describedby={describedBy(
              props.modelHint !== undefined && `${id}-model-hint`,
              models.state === "failed" && `${id}-model-error`,
              fromFallback && `${id}-model-fallback`,
              fillLine !== null && `${id}-model-fill`,
            )}
            onChange={(event) => {
              userSet.current.add("model");
              setFillStatus(null);
              const model = event.target.value === "" ? null : event.target.value;
              const next = effortLevelsOf(list, model);
              const effort =
                value.effort !== null && next !== null && !next.includes(value.effort)
                  ? null
                  : value.effort;
              change({ model, effort });
            }}
          >
            <option value="">Default of the CLI</option>
            {list?.map((option) => (
              <option key={option.id} value={option.id}>
                {option.displayName}
                {option.isDefault ? " (default)" : ""}
              </option>
            ))}
            {!modelKnown && value.model !== null && (
              <option value={value.model}>{value.model} (not in the list)</option>
            )}
          </select>
          {props.modelHint !== undefined && (
            <p className="hint" id={`${id}-model-hint`}>
              {props.modelHint}
            </p>
          )}
          {models.state === "failed" && (
            <p className="field-error" id={`${id}-model-error`} role="alert">
              The models could not be read: {errorText(models.error)}
            </p>
          )}
          {fromFallback && (
            <p className="hint" id={`${id}-model-fallback`}>
              {FALLBACK_MODELS_NOTE}
            </p>
          )}
          {fillLine !== null && (
            <p className="hint" id={`${id}-model-fill`} role="status">
              {fillLine}
            </p>
          )}
          {nextTurn}
        </div>

        <div className="agent-form-field">
          <label htmlFor={`${id}-effort`}>Effort</label>
          <select
            id={`${id}-effort`}
            value={value.effort ?? ""}
            disabled={noEffort}
            aria-describedby={describedBy(noEffort && `${id}-effort-none`)}
            onChange={(event) => {
              const chosen = EFFORTS.find((effort) => effort === event.target.value) ?? null;
              chooseEffort(chosen);
            }}
          >
            <option value="">Default</option>
            {effortChoices.map((effort) => (
              <option key={effort} value={effort}>
                {EFFORT_LABELS[effort]}
              </option>
            ))}
            {effortUnknown && value.effort !== null && (
              <option value={value.effort}>{EFFORT_LABELS[value.effort]} (not in the list)</option>
            )}
          </select>
          {noEffort && (
            <p className="hint" id={`${id}-effort-none`}>
              This model has no effort setting.
            </p>
          )}
          {nextTurn}
        </div>

        <div className="agent-form-field agent-form-wide">
          <label htmlFor={`${id}-about`}>{ABOUT_LABEL}</label>
          <textarea
            id={`${id}-about`}
            data-field="about"
            rows={2}
            value={value.about}
            aria-invalid={aboutFieldError !== null}
            aria-describedby={describedBy(
              `${id}-about-hint`,
              aboutFieldError !== null && `${id}-about-error`,
            )}
            onChange={(event) => change({ about: event.target.value })}
          />
          <p className="hint" id={`${id}-about-hint`}>
            {ABOUT_HINT}
          </p>
          {aboutFieldError !== null && (
            <p className="field-error" id={`${id}-about-error`}>
              {aboutFieldError}
            </p>
          )}
          {editing ? <p className="hint">{ABOUT_NEXT_TURN}</p> : null}
        </div>

        <div className="agent-form-field agent-form-wide">
          <label htmlFor={`${id}-prompt`}>Prompt</label>
          <textarea
            id={`${id}-prompt`}
            rows={4}
            value={value.prompt}
            aria-describedby={describedBy(
              `${id}-prompt-hint`,
              props.roomPromptBytes !== undefined && `${id}-prompt-size`,
            )}
            onChange={(event) => change({ prompt: event.target.value })}
          />
          <div className="hint" id={`${id}-prompt-hint`}>
            <p>The agent gets this text after the protocol card and the brief.</p>
            {props.roomPromptBytes !== undefined && <p>{PROMPT_SHARED_NOTE}</p>}
          </div>
          {props.roomPromptBytes !== undefined && (
            <PromptSizeLine
              id={`${id}-prompt-size`}
              bytes={props.roomPromptBytes + textBytes(value.prompt)}
            />
          )}
          {nextTurn}
        </div>

        {moderator && (
          <p className="hint agent-form-field agent-form-wide">{MODERATOR_PERMISSIONS_LINE}</p>
        )}

        {!moderator && (
          <div className="agent-form-field">
            <label className="agent-form-check">
              <input
                type="checkbox"
                checked={value.worktree}
                disabled={worktreeLocked}
                aria-invalid={worktreeFieldError !== null}
                aria-describedby={describedBy(
                  `${id}-worktree-hint`,
                  worktreeFieldError !== null && `${id}-worktree-error`,
                )}
                onChange={(event) => {
                  touch("worktree");
                  change({ worktree: event.target.checked });
                }}
              />
              Own git worktree
            </label>
            <p className="hint" id={`${id}-worktree-hint`}>
              {editing
                ? "The worktree cannot change in Edit."
                : adopting
                  ? "An existing session works in its own folder, with no worktree."
                  : repo === null
                    ? "Check the repository path first."
                    : repo.isGit
                      ? "The agent works on its own branch in its own folder."
                      : repo.missing
                        ? "The folder of the repository path does not exist."
                        : "The repository path is not a git repository."}
            </p>
            {worktreeFieldError !== null && (
              <p className="field-error" id={`${id}-worktree-error`}>
                {worktreeFieldError}
              </p>
            )}
          </div>
        )}

        {!moderator && (
          <div className="agent-form-field agent-form-wide">
            <label htmlFor={`${id}-preset`}>Permission preset</label>
            <div className="agent-form-preset">
              <select
                id={`${id}-preset`}
                value={value.permissionPreset}
                aria-describedby={
                  roomFullAuto ? `${id}-preset-hint ${id}-room-full-auto` : `${id}-preset-hint`
                }
                onChange={(event) => {
                  const preset = PRESETS.find((item) => item === event.target.value);
                  if (preset !== undefined) change({ permissionPreset: preset });
                }}
              >
                {PRESETS.map((preset) => (
                  <option key={preset} value={preset}>
                    {PRESET_LABELS[preset]}
                  </option>
                ))}
              </select>
              {value.permissionPreset === "full_auto" && <PresetWarningBadge warning="full_auto" />}
            </div>
            {roomFullAuto && (
              <p
                className="agent-form-room-full-auto"
                id={`${id}-room-full-auto`}
                data-testid="room-full-auto-note"
              >
                <PresetWarningBadge warning="room" />{" "}
                {editing ? FULL_AUTO_EDIT_NOTE : FULL_AUTO_NEW_AGENT_NOTE}
              </p>
            )}
            <div className="hint" id={`${id}-preset-hint`}>
              {presetHelp.map((line) => (
                <p key={line}>{line}</p>
              ))}
            </div>
            {nextTurn}
            {presetRestart && (
              <p className="hint">
                A change to or from Full auto can restart the process of the agent. Its context
                stays.
              </p>
            )}
          </div>
        )}

        <div className="agent-form-field">
          <label htmlFor={`${id}-policy`}>When the context is full</label>
          <select
            id={`${id}-policy`}
            value={policy}
            aria-describedby={`${id}-policy-hint`}
            onChange={(event) => {
              const next = POLICIES.find((item) => item === event.target.value);
              if (next !== undefined) change({ contextPolicy: next });
            }}
          >
            {POLICIES.map((item) => (
              <option key={item} value={item}>
                {POLICY_TEXT[item].label}
              </option>
            ))}
          </select>
          <p className="hint" id={`${id}-policy-hint`}>
            {POLICY_TEXT[policy].hint}
          </p>
          {editing && <p className="hint">Applies at once.</p>}
        </div>

        <ThresholdField
          id={`${id}-threshold`}
          value={value.compactThreshold ?? defaults.compactThreshold}
          error={thresholdFieldError}
          editing={editing}
          onChange={(compactThreshold) => change({ compactThreshold })}
          onBlur={() => touch("threshold")}
        />
      </div>

      {editing && !moderator && props.rules !== undefined && props.memberId !== undefined && (
        <RulesList memberId={props.memberId} rules={props.rules} />
      )}

      {catchUp !== undefined && (
        <CatchUpFields id={id} catchUp={catchUp} showErrors={props.showErrors === true} />
      )}
    </div>
  );
}

/**
 * The compaction threshold, in percent. The field keeps the text, so that the
 * user can clear it and type. A text that is not a number gives `NaN`, which
 * the check refuses.
 */
function ThresholdField(props: {
  id: string;
  value: number;
  error: string | null;
  editing: boolean;
  onChange: (value: number) => void;
  onBlur: () => void;
}): JSX.Element {
  const { id, value } = props;
  const [text, setText] = useState(String(value));
  const [seen, setSeen] = useState(value);
  // A new value from outside (a template, a reset) replaces the text.
  if (!Object.is(seen, value)) {
    setSeen(value);
    if (!Number.isNaN(value) && Number(text) !== value) setText(String(value));
  }
  return (
    <div className="agent-form-field">
      <label htmlFor={id}>Threshold (percent)</label>
      <input
        id={id}
        type="text"
        inputMode="numeric"
        autoComplete="off"
        value={text}
        aria-invalid={props.error !== null}
        aria-describedby={describedBy(`${id}-hint`, props.error !== null && `${id}-error`)}
        onChange={(event) => {
          setText(event.target.value);
          props.onChange(isNumber(event.target.value) ? Number(event.target.value) : Number.NaN);
        }}
        onBlur={props.onBlur}
      />
      <p className="hint" id={`${id}-hint`}>
        The share of the context window that starts the policy. {THRESHOLD_MIN} to {THRESHOLD_MAX}.
      </p>
      {props.editing && <p className="hint">Applies at once.</p>}
      {props.error !== null && (
        <p className="field-error" id={`${id}-error`}>
          {props.error}
        </p>
      )}
    </div>
  );
}

/**
 * The size line of the prompts of the room. Over the limit it is an error:
 * the hub refuses the save (`RosterTooLarge`).
 */
function PromptSizeLine(props: { id: string; bytes: number }): JSX.Element {
  const over = props.bytes > ROOM_PROMPT_LIMIT_BYTES;
  return (
    <p id={props.id} className={over ? "field-error" : "hint"}>
      {roomPromptLine(props.bytes)}
    </p>
  );
}

function isNumber(text: string): boolean {
  return text.trim().length > 0 && Number.isFinite(Number(text));
}

function SegmentOption(props: {
  name: string;
  label: string;
  checked: boolean;
  onSelect: () => void;
}): JSX.Element {
  return (
    <label className={props.checked ? "agent-form-segment selected" : "agent-form-segment"}>
      <input type="radio" name={props.name} checked={props.checked} onChange={props.onSelect} />
      {props.label}
    </label>
  );
}

function CatchUpFields(props: {
  id: string;
  catchUp: NonNullable<AgentFormProps["catchUp"]>;
  showErrors: boolean;
}): JSX.Element {
  const { id } = props;
  const { value, moderatorPresent, onChange } = props.catchUp;
  // The count field keeps the text, so that the user can clear it and type.
  const [countText, setCountText] = useState(
    value.kind === "last_messages" ? String(value.count) : String(CATCH_UP_DEFAULT),
  );
  const [touched, setTouched] = useState(false);
  const error = catchUpError(value, moderatorPresent);
  const shownError = error !== null && (props.showErrors || touched) ? error : null;
  const name = `${id}-catch-up`;

  function countOf(text: string): number {
    const count = Number(text);
    return text.trim().length === 0 || !Number.isFinite(count) ? Number.NaN : count;
  }

  return (
    <fieldset className="agent-form-catch-up">
      <legend>Catch-up</legend>
      <p className="hint">What the agent reads before its first turn.</p>
      <label className="agent-form-check">
        <input
          type="radio"
          name={name}
          checked={value.kind === "none"}
          onChange={() => onChange({ kind: "none", count: 0 })}
        />
        Nothing
      </label>
      <label className="agent-form-check">
        <input
          type="radio"
          name={name}
          checked={value.kind === "last_messages"}
          onChange={() => onChange({ kind: "last_messages", count: countOf(countText) })}
        />
        The last messages
      </label>
      <div className="agent-form-count">
        <label htmlFor={`${id}-catch-up-count`}>Count of messages</label>
        <input
          id={`${id}-catch-up-count`}
          type="number"
          inputMode="numeric"
          min={CATCH_UP_MIN}
          max={CATCH_UP_MAX}
          value={countText}
          disabled={value.kind !== "last_messages"}
          aria-invalid={shownError !== null && value.kind === "last_messages"}
          aria-describedby={describedBy(shownError !== null && `${id}-catch-up-error`)}
          onChange={(event) => {
            setCountText(event.target.value);
            onChange({ kind: "last_messages", count: countOf(event.target.value) });
          }}
          onBlur={() => setTouched(true)}
        />
      </div>
      <label className="agent-form-check">
        <input
          type="radio"
          name={name}
          checked={value.kind === "moderator_summary"}
          disabled={!moderatorPresent}
          onChange={() => onChange({ kind: "moderator_summary", count: 0 })}
        />
        A summary from the moderator
      </label>
      {!moderatorPresent && <p className="hint">The room has no moderator to write a summary.</p>}
      {shownError !== null && (
        <p className="field-error" id={`${id}-catch-up-error`}>
          {shownError}
        </p>
      )}
    </fieldset>
  );
}

function describedBy(...ids: (string | false)[]): string | undefined {
  const list = ids.filter((item): item is string => item !== false);
  return list.length > 0 ? list.join(" ") : undefined;
}
