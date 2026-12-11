// The agent form of the wizard and of Add agent (PRD 11.6;
// docs/design-m2.md, sections 10 and 11.5).

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { AgentDefaults } from "../../bindings/AgentDefaults";
import type { ApprovalRuleView } from "../../bindings/ApprovalRuleView";
import type { CatchUp } from "../../bindings/CatchUp";
import type { Effort } from "../../bindings/Effort";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { SessionOption } from "../../bindings/SessionOption";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { FULL_AUTO_WARNING, PresetWarningBadge } from "../members/PresetWarningBadge";
import { providerReasons, providerShortStatus } from "./providerText";
import { promptForRole, ROLE_PRESETS } from "./rolePresets";
import { type AgentField, agentErrors, EFFORT_LABELS, EFFORTS, MAX_NAME_LEN } from "./validate";
import "./agentForm.css";

/** The range of the count of `last_messages` (`CatchUp.count`). */
export const CATCH_UP_MIN = 1;
export const CATCH_UP_MAX = 50;
/** The count that the form proposes for Last N messages. */
export const CATCH_UP_DEFAULT = 20;

/**
 * The session list of Add agent, "Existing session" (docs/design-m3.md,
 * section 13.5). Each call rejects with a `CoreError`.
 */
export type SessionsApi = {
  listSessions: (roomId: string, provider: string) => Promise<SessionOption[]>;
  describeSession: (provider: string, sessionId: string) => Promise<SessionOption>;
};

/** The "Always allow" rules of the Edit dialog (section 13.5). */
export type RulesApi = {
  listRules: (memberId: string) => Promise<ApprovalRuleView[]>;
  revokeRule: (ruleId: string) => Promise<void>;
};

export type AgentFormProps = {
  value: NewAgent;
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  /** The toggle asks before it moves the role. */
  roomHasModerator: boolean;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOption[]>;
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
  // M3 (docs/design-m3.md, section 13.5). Wave 0 (#270) adds the props with
  // no behaviour. Issue #283 uses them.
  /** The form of the wizard, of Add agent or of the Edit dialog. */
  mode?: "new" | "add" | "edit" | undefined;
  /** The defaults of the settings page (PRD 11.8). */
  defaults?: AgentDefaults | undefined;
  /** Add agent only: the existing sessions. */
  sessions?: SessionsApi | undefined;
  /** Edit only: the "Always allow" rules of the member. */
  rules?: RulesApi | undefined;
};

/** The state of the model list of the provider of the form. */
type Models =
  | { state: "none" }
  | { state: "loading"; provider: string }
  | { state: "loaded"; provider: string; models: ModelOption[] }
  | { state: "failed"; provider: string; error: CoreError };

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

/**
 * The effort levels of the chosen model. `null`: the form does not know them
 * (no model list, or a model that is not in the list), so it shows each level.
 * "Default of the CLI" uses the levels of the default model of the list.
 */
export function effortLevelsOf(
  models: ModelOption[] | null,
  model: string | null,
): Effort[] | null {
  if (models === null) {
    return null;
  }
  const chosen =
    model === null
      ? models.find((option) => option.isDefault)
      : models.find((option) => option.id === model);
  return chosen === undefined ? null : chosen.effortLevels;
}

export function AgentForm(props: AgentFormProps): JSX.Element {
  const { value, providers, repo, catchUp } = props;
  const id = useId();
  const [touched, setTouched] = useState<Partial<Record<AgentField, boolean>>>({});
  const [confirmModerator, setConfirmModerator] = useState(false);
  const [models, setModels] = useState<Models>({ state: "none" });
  const confirmButton = useRef<HTMLButtonElement>(null);
  const moderatorToggle = useRef<HTMLInputElement>(null);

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
      (list) => {
        if (request.current !== mine) return;
        setModels({ state: "loaded", provider, models: list });
        // An effort that the model does not have goes back to the default.
        const now = latest.current.value;
        const levels = effortLevelsOf(list, now.model);
        if (now.effort !== null && levels !== null && !levels.includes(now.effort)) {
          latest.current.onChange({ ...now, effort: null });
        }
      },
      (reason: unknown) => {
        if (request.current !== mine) return;
        setModels({ state: "failed", provider, error: toCoreError(reason) });
      },
    );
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

  useEffect(() => {
    if (confirmModerator) {
      confirmButton.current?.focus();
    }
  }, [confirmModerator]);

  const errors = agentErrors(value, providers, repo, props.takenNames);
  const shown = (field: AgentField): string | null => {
    const text = errors[field];
    return text !== undefined && (props.showErrors === true || touched[field] === true)
      ? text
      : null;
  };
  const touch = (field: AgentField) => setTouched((current) => ({ ...current, [field]: true }));
  const change = (patch: Partial<NewAgent>) => props.onChange({ ...value, ...patch });

  const list = models.state === "loaded" ? models.models : null;
  const levels = effortLevelsOf(list, value.model);
  const effortChoices = levels ?? EFFORTS;
  const noEffort = levels !== null && levels.length === 0;
  const modelKnown =
    value.model === null || (list?.some((option) => option.id === value.model) ?? false);

  const nameError = shown("name");
  const providerFieldError = shown("provider");
  const worktreeFieldError = shown("worktree");
  const reasons = selected === undefined ? null : providerReasons(selected);

  // Add agent cannot move the role in a running room (decision 5).
  const moderatorLocked = catchUp !== undefined && props.roomHasModerator && !value.isModerator;
  const worktreeLocked = (repo === null || !repo.isGit) && !value.worktree;

  return (
    <div className="agent-form">
      <div className="agent-form-grid">
        <div className="agent-form-field">
          <label htmlFor={`${id}-name`}>Name</label>
          <input
            id={`${id}-name`}
            type="text"
            autoComplete="off"
            spellCheck={false}
            value={value.name}
            aria-invalid={nameError !== null}
            aria-describedby={describedBy(
              `${id}-name-hint`,
              nameError !== null && `${id}-name-error`,
            )}
            onChange={(event) => change({ name: event.target.value })}
            onBlur={() => touch("name")}
          />
          <p className="hint" id={`${id}-name-hint`}>
            Lowercase letters, digits and hyphens. At most {MAX_NAME_LEN} characters. You cannot
            change it later.
          </p>
          {nameError !== null && (
            <p className="field-error" id={`${id}-name-error`}>
              {nameError}
            </p>
          )}
        </div>

        <div className="agent-form-field">
          <label htmlFor={`${id}-role`}>Role</label>
          <input
            id={`${id}-role`}
            type="text"
            autoComplete="off"
            list={`${id}-roles`}
            value={value.role}
            aria-describedby={`${id}-role-hint`}
            onChange={(event) => {
              const role = event.target.value;
              change({ role, prompt: promptForRole(role, value.prompt) });
            }}
          />
          <datalist id={`${id}-roles`}>
            {ROLE_PRESETS.map((preset) => (
              <option key={preset.role} value={preset.role} />
            ))}
          </datalist>
          <p className="hint" id={`${id}-role-hint`}>
            A preset role fills a default prompt.
          </p>
        </div>

        <div className="agent-form-field">
          <label htmlFor={`${id}-provider`}>Provider</label>
          <select
            id={`${id}-provider`}
            value={value.provider}
            aria-invalid={providerFieldError !== null}
            aria-describedby={describedBy(
              (providerFieldError !== null || reasons !== null) && `${id}-provider-error`,
            )}
            onChange={(event) => {
              touch("provider");
              change({ provider: event.target.value, model: null, effort: null });
            }}
          >
            <option value="" disabled>
              Choose a provider
            </option>
            {providers.map((status) => (
              <option key={status.id} value={status.id} disabled={!status.usable}>
                {status.displayName} ({providerShortStatus(status)})
              </option>
            ))}
          </select>
          {(providerFieldError !== null || reasons !== null) && (
            <div className="field-error" id={`${id}-provider-error`}>
              {providerFieldError !== null && <p>{providerFieldError}</p>}
              {reasons?.map((reason) => (
                <p key={reason}>{reason}</p>
              ))}
            </div>
          )}
        </div>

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
            value={value.model ?? ""}
            aria-describedby={describedBy(models.state === "failed" && `${id}-model-error`)}
            onChange={(event) => {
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
          {models.state === "failed" && (
            <p className="field-error" id={`${id}-model-error`} role="alert">
              The models could not be read: {errorText(models.error)}
            </p>
          )}
        </div>

        <fieldset className="agent-form-field agent-form-effort" disabled={noEffort}>
          <legend>Effort</legend>
          <div className="agent-form-segments">
            <EffortOption
              name={`${id}-effort`}
              label="Default"
              checked={value.effort === null}
              onSelect={() => change({ effort: null })}
            />
            {effortChoices.map((effort) => (
              <EffortOption
                key={effort}
                name={`${id}-effort`}
                label={EFFORT_LABELS[effort]}
                checked={value.effort === effort}
                onSelect={() => change({ effort })}
              />
            ))}
          </div>
          {noEffort && <p className="hint">This model has no effort setting.</p>}
        </fieldset>

        <div className="agent-form-field agent-form-wide">
          <label htmlFor={`${id}-prompt`}>Prompt</label>
          <textarea
            id={`${id}-prompt`}
            rows={4}
            value={value.prompt}
            aria-describedby={`${id}-prompt-hint`}
            onChange={(event) => change({ prompt: event.target.value })}
          />
          <p className="hint" id={`${id}-prompt-hint`}>
            The agent gets this text after the protocol card and the brief.
          </p>
        </div>

        <div className="agent-form-field">
          <label className="agent-form-check">
            <input
              type="checkbox"
              ref={moderatorToggle}
              checked={value.isModerator}
              disabled={moderatorLocked}
              aria-describedby={`${id}-moderator-hint`}
              onChange={(event) => {
                if (!event.target.checked) {
                  setConfirmModerator(false);
                  change({ isModerator: false });
                } else if (props.roomHasModerator) {
                  setConfirmModerator(true);
                } else {
                  change({ isModerator: true });
                }
              }}
            />
            Moderator
          </label>
          <p className="hint" id={`${id}-moderator-hint`}>
            {moderatorLocked
              ? "The room has a moderator. A room has at most one."
              : "The moderator decides where a message with no clear recipient goes. A room has at most one."}
          </p>
          {confirmModerator && (
            <fieldset className="agent-form-confirm" aria-label="Move the moderator role">
              <p>Another agent is the moderator. Make this agent the moderator instead?</p>
              <button
                type="button"
                ref={confirmButton}
                onClick={() => {
                  setConfirmModerator(false);
                  change({ isModerator: true });
                  moderatorToggle.current?.focus();
                }}
              >
                Make moderator
              </button>{" "}
              <button
                type="button"
                onClick={() => {
                  setConfirmModerator(false);
                  moderatorToggle.current?.focus();
                }}
              >
                Cancel
              </button>
            </fieldset>
          )}
        </div>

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
            {repo === null
              ? "Check the repository path first."
              : repo.isGit
                ? "The agent works on its own branch in its own folder."
                : "The repository path is not a git repository."}
          </p>
          {worktreeFieldError !== null && (
            <p className="field-error" id={`${id}-worktree-error`}>
              {worktreeFieldError}
            </p>
          )}
        </div>

        <div className="agent-form-field agent-form-wide">
          <label htmlFor={`${id}-preset`}>Permission preset</label>
          <div className="agent-form-preset">
            <select
              id={`${id}-preset`}
              value="full_auto"
              disabled
              aria-describedby={`${id}-preset-hint`}
            >
              <option value="full_auto">Full auto</option>
            </select>
            <PresetWarningBadge warning="full_auto" />
          </div>
          <p className="hint" id={`${id}-preset-hint`}>
            Each agent runs on Full auto in this version. {FULL_AUTO_WARNING}
          </p>
        </div>
      </div>

      {catchUp !== undefined && (
        <CatchUpFields id={id} catchUp={catchUp} showErrors={props.showErrors === true} />
      )}
    </div>
  );
}

function EffortOption(props: {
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
