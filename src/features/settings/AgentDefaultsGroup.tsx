// The settings group "Defaults for new agents" (PRD 6.4, 11.8, #52;
// docs/design-m3.md, sections 12 and 13.5, decision 3; docs/design-m4.md,
// sections 9 and 14.3). The core keeps the defaults. A change does not change
// an agent that exists. Issue 5.1 adds the role defaults (`roles`), with
// `providers` and `loadModels`, and takes the help of each preset from the
// catalog texts of each provider (`ProviderStatus.texts`, section 5.5).
//
// Two screens (docs/design-phone.md, section 11.2; phone issue 1.3): the form
// keeps the values that it loaded (`base`). New defaults from the core replace
// a form with no change. A form with a change keeps its text and shows "This
// changed while this form was open.". A save sends the preset of `base`: the core
// refuses it with `conflict` when another screen changed the preset.

import { type FormEvent, type JSX, useId, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { PermissionPreset } from "../../bindings/PermissionPreset";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { POLICIES, POLICY_TEXT, PRESET_LABELS, PRESETS } from "../agentForm/context";
import { THRESHOLD_MAX, THRESHOLD_MIN, thresholdError } from "../members/agentSettings";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";
import { LateLine } from "../roomSettings/LateLine";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { ChangedLine } from "./ChangedLine";
import { normalRoles, RoleDefaultsEditor, sameRoles } from "./RoleDefaultsEditor";
import "./settings.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

/** The phone: why Back waits while the group saves. */
export const AGENT_DEFAULTS_REASON = pageWriteReason("Saving the defaults for new agents.");

/** The note under "Permission preset" (design-m5 15.6). */
export const MODERATOR_PRESET_NOTE =
  "Permissions: the most limited. The moderator gets no worktree, and the app denies each permission request.";

/** The note under "Own git worktree" (design-m5 15.6). */
export const MODERATOR_WORKTREE_NOTE = "Not for the moderator.";

/** The props of design-m4 14.3: the M3 group, plus the data of the role defaults. */
export type AgentDefaultsGroupProps = {
  defaults: AgentDefaults;
  providers: ProviderStatus[];
  loadModels(provider: string): Promise<ModelOptions>;
  /**
   * Rejects with a `CoreError`. `expectedPreset` is the preset of the
   * defaults that the form loaded (phone issue 1.3).
   */
  onSave(next: AgentDefaults, expectedPreset: PermissionPreset): Promise<void>;
};

/** The form keeps the threshold as text, so that the user can clear it and type. */
type Draft = Omit<AgentDefaults, "compactThreshold"> & { threshold: string };

function draftOf(defaults: AgentDefaults): Draft {
  const { compactThreshold, ...rest } = defaults;
  return { ...rest, threshold: String(compactThreshold) };
}

function thresholdOf(text: string): number {
  return text.trim().length === 0 ? Number.NaN : Number(text.trim());
}

function sameDraft(a: Draft, b: Draft): boolean {
  return (
    a.permissionPreset === b.permissionPreset &&
    a.workerPolicy === b.workerPolicy &&
    a.moderatorPolicy === b.moderatorPolicy &&
    a.worktree === b.worktree &&
    thresholdOf(a.threshold) === thresholdOf(b.threshold) &&
    sameRoles(a.roles, b.roles)
  );
}

export function AgentDefaultsGroup(props: AgentDefaultsGroupProps): JSX.Element {
  const id = useId();
  const current = draftOf(props.defaults);
  const [draft, setDraft] = useState<Draft>(current);
  /** The values that the form loaded: the save compares its preset. */
  const [base, setBase] = useState<Draft>(current);
  const [busy, setBusy] = useState(false);
  const write = usePageWrite(busy, AGENT_DEFAULTS_REASON, {
    key: "settings:agent-defaults",
    what: "The defaults for new agents were not saved",
  });
  const [failure, setFailure] = useState<CoreError | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [checked, setChecked] = useState(false);
  const dirty = !sameDraft(draft, base);

  // New defaults from the core (a save of this form, another screen, a
  // resync) replace a form with no change, and a form that has the same
  // values. A form with another change keeps its text.
  const [seen, setSeen] = useState(props.defaults);
  if (seen !== props.defaults) {
    setSeen(props.defaults);
    if (sameDraft(draft, base)) setDraft(current);
    if (sameDraft(draft, base) || sameDraft(draft, current)) setBase(current);
  }
  const changedElsewhere = dirty && !sameDraft(base, current);
  const takeNewValues = () => {
    setDraft(current);
    setBase(current);
    setChecked(false);
    setFailure(null);
    setStatus(null);
  };

  const threshold = thresholdOf(draft.threshold);
  const thresholdProblem = thresholdError(threshold);
  const shownThreshold = checked ? thresholdProblem : null;
  const change = (patch: Partial<Draft>) => {
    setDraft((current) => ({ ...current, ...patch }));
    setStatus(null);
  };

  // Design 12 (issue #632): the write is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (busy || actionsOff.off) return;
    setChecked(true);
    setFailure(null);
    setStatus(null);
    if (thresholdProblem !== null) return;
    const { threshold: _text, ...rest } = draft;
    setBusy(true);
    try {
      await props.onSave(
        { ...rest, roles: normalRoles(rest.roles), compactThreshold: threshold },
        base.permissionPreset,
      );
      write.succeeded();
      setStatus("The defaults are saved. They apply to each new agent.");
      setChecked(false);
    } catch (reason: unknown) {
      setFailure(toCoreError(reason));
      write.failed(reason);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <form noValidate onSubmit={(event) => void submit(event)}>
        <fieldset className="settings-group" disabled={busy}>
          <legend>Defaults for new agents</legend>
          <p className="hint">
            The New room wizard and Add agent fill each new agent with these values. You can change
            each value for one agent. A change here does not change an agent that exists.
          </p>

          <div className="settings-field">
            <label htmlFor={`${id}-preset`}>Permission preset</label>
            <div className="settings-preset">
              <select
                id={`${id}-preset`}
                value={draft.permissionPreset}
                aria-describedby={`${id}-preset-hint`}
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
              {draft.permissionPreset === "full_auto" && <PresetWarningBadge warning="full_auto" />}
            </div>
            <div className="hint" id={`${id}-preset-hint`}>
              {draft.permissionPreset === "full_auto" ? (
                <p className="settings-warning" role="note">
                  Each new agent runs on Full auto. {FULL_AUTO_WARNING}
                </p>
              ) : (
                <PresetHelp providers={props.providers} preset={draft.permissionPreset} />
              )}
              <p>{MODERATOR_PRESET_NOTE}</p>
            </div>
          </div>

          <div className="settings-field">
            <label htmlFor={`${id}-worker`}>When the context is full: agents</label>
            <select
              id={`${id}-worker`}
              value={draft.workerPolicy}
              aria-describedby={`${id}-worker-hint`}
              onChange={(event) => {
                const policy = POLICIES.find((item) => item === event.target.value);
                if (policy !== undefined) change({ workerPolicy: policy });
              }}
            >
              {POLICIES.map((policy) => (
                <option key={policy} value={policy}>
                  {POLICY_TEXT[policy].label}
                </option>
              ))}
            </select>
            <p className="hint" id={`${id}-worker-hint`}>
              {POLICY_TEXT[draft.workerPolicy].hint}
            </p>
          </div>

          <div className="settings-field">
            <label htmlFor={`${id}-moderator`}>When the context is full: the moderator</label>
            <select
              id={`${id}-moderator`}
              value={draft.moderatorPolicy}
              aria-describedby={`${id}-moderator-hint`}
              onChange={(event) => {
                const policy = POLICIES.find((item) => item === event.target.value);
                if (policy !== undefined) change({ moderatorPolicy: policy });
              }}
            >
              {POLICIES.map((policy) => (
                <option key={policy} value={policy}>
                  {POLICY_TEXT[policy].label}
                </option>
              ))}
            </select>
            <p className="hint" id={`${id}-moderator-hint`}>
              {POLICY_TEXT[draft.moderatorPolicy].hint}
            </p>
          </div>

          <div className="settings-field">
            <label htmlFor={`${id}-threshold`}>Threshold (percent)</label>
            <input
              id={`${id}-threshold`}
              type="text"
              inputMode="numeric"
              autoComplete="off"
              value={draft.threshold}
              aria-invalid={shownThreshold !== null}
              aria-describedby={`${id}-threshold-hint${shownThreshold !== null ? ` ${id}-threshold-error` : ""}`}
              onChange={(event) => change({ threshold: event.target.value })}
              onBlur={() => setChecked(true)}
            />
            <p className="hint" id={`${id}-threshold-hint`}>
              The share of the context window that starts the policy. {THRESHOLD_MIN} to{" "}
              {THRESHOLD_MAX}.
            </p>
            {shownThreshold !== null && (
              <p className="field-error" id={`${id}-threshold-error`}>
                {shownThreshold}
              </p>
            )}
          </div>

          <div className="settings-field">
            <label className="settings-check">
              <input
                type="checkbox"
                checked={draft.worktree}
                aria-describedby={`${id}-worktree-hint`}
                onChange={(event) => change({ worktree: event.target.checked })}
              />
              Own git worktree
            </label>
            <div className="hint" id={`${id}-worktree-hint`}>
              <p>
                Only when the room has a git repository. An agent that uses an existing session has
                no worktree.
              </p>
              <p>{MODERATOR_WORKTREE_NOTE}</p>
            </div>
          </div>

          <RoleDefaultsEditor
            roles={draft.roles}
            providers={props.providers}
            loadModels={props.loadModels}
            onChange={(roles) => change({ roles })}
          />

          {changedElsewhere && <ChangedLine onUse={takeNewValues} />}

          <div className="settings-actions">
            <button
              type="submit"
              className="primary"
              disabled={!dirty || actionsOff.off}
              aria-describedby={actionsOff.noteId}
            >
              {busy ? "Saving…" : "Save"}
            </button>
            <button type="button" disabled={!dirty} onClick={takeNewValues}>
              Undo changes
            </button>
          </div>
          <ActionsOffNote state={actionsOff} />
        </fieldset>
      </form>
      <LateLine late={write.late} />
      <div aria-live="polite">{status !== null && <p className="hint">{status}</p>}</div>
      {failure !== null && (
        <p className="field-error" role="alert">
          The defaults were not saved: {errorText(failure)}
        </p>
      )}
    </>
  );
}

/**
 * The help of a preset on each provider, from the catalog texts
 * (`texts.presetHelp`, `texts.settingsNote`). The same line of several
 * providers shows one time. A line gets the provider names before it only
 * when it does not start with the one name (review of PR #354, P3-3). A
 * provider with no text shows nothing.
 */
function PresetHelp(props: { providers: ProviderStatus[]; preset: PermissionPreset }): JSX.Element {
  const lines: { text: string; names: string[] }[] = [];
  for (const status of props.providers) {
    const help = status.texts.presetHelp[props.preset];
    if (help === undefined || help.trim().length === 0) continue;
    const line = lines.find((item) => item.text === help);
    if (line === undefined) lines.push({ text: help, names: [status.displayName] });
    else line.names.push(status.displayName);
  }
  const withHelp = lines.reduce((count, line) => count + line.names.length, 0);
  // A note that several providers share shows one time (review of PR #354, round 2, P3-2).
  const notes = [
    ...new Set(
      props.providers
        .map((status) => status.texts.settingsNote)
        .filter((note): note is string => note !== null && note.trim().length > 0),
    ),
  ];
  return (
    <>
      {lines.map((line) => {
        const plain =
          (line.names.length > 1 && line.names.length === withHelp) ||
          (line.names.length === 1 && line.text.startsWith(line.names[0] ?? "\u0000"));
        return (
          <p key={line.text}>
            {!plain && (
              <>
                {line.names.map((name, index) => (
                  <span key={name}>
                    {index > 0 && ", "}
                    <bdi>{name}</bdi>
                  </span>
                ))}
                {": "}
              </>
            )}
            {line.text}
          </p>
        );
      })}
      {notes.map((note) => (
        <p key={`note-${note}`}>{note}</p>
      ))}
    </>
  );
}
