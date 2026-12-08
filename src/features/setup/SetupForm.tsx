import { type FormEvent, type JSX, useEffect, useId, useRef, useState } from "react";
import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { FullAutoBadge, FullAutoWarning } from "./FullAuto";
import { providerReasons, providerShortStatus } from "./providerText";
import {
  type AgentDraft,
  EFFORT_LABELS,
  EFFORTS,
  type Field,
  type FieldError,
  MAX_NAME_LEN,
  type RoomDraft,
  sameField,
  validate,
} from "./validate";

/** The role presets of PRD 11.6. M1 has no moderator. */
const ROLE_PRESETS = ["implementer", "reviewer", "tester", "researcher"];

/** The form starts with this count of agents (one review and fix pair). */
const START_AGENTS = 2;

export type SetupFormProps = {
  providers: ProviderStatus[];
  /** The error of the last read of the providers, or `null`. */
  providersError: CoreError | null;
  /** Makes the room. Rejects with a `CoreError`. */
  onCreate: (spec: NewRoom) => Promise<unknown>;
  /** Finds and checks each CLI again. Rejects with a `CoreError`. */
  onRefreshProviders: () => Promise<void>;
};

function emptyAgent(key: number): AgentDraft {
  return { key, name: "", role: "", provider: "", model: "", effort: "", prompt: "" };
}

/** Gives each agent with no provider a usable provider, a different one for each row where possible. */
function withDefaultProviders(agents: AgentDraft[], providers: ProviderStatus[]): AgentDraft[] {
  const usable = providers.filter((status) => status.usable);
  if (usable.length === 0 || agents.every((agent) => agent.provider !== "")) {
    return agents;
  }
  return agents.map((agent, index) => {
    const choice = usable[index % usable.length];
    return agent.provider === "" && choice !== undefined
      ? { ...agent, provider: choice.id }
      : agent;
  });
}

/** The form that makes the room of M1 (PRD 4 F1, PRD 11.6 with the M1 fields). */
export function SetupForm(props: SetupFormProps): JSX.Element {
  const { providers } = props;
  const id = useId();
  const nextKey = useRef(START_AGENTS);
  const [draft, setDraft] = useState<RoomDraft>(() => ({
    name: "",
    brief: "",
    repoPath: "",
    agents: withDefaultProviders(
      Array.from({ length: START_AGENTS }, (_, index) => emptyAgent(index)),
      providers,
    ),
  }));
  const [checked, setChecked] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState<CoreError | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshError, setRefreshError] = useState<CoreError | null>(null);
  const focusTarget = useRef<string | null>(null);

  // The providers can arrive after the form. Give each agent with no provider a default.
  useEffect(() => {
    setDraft((current) => {
      const agents = withDefaultProviders(current.agents, providers);
      return agents === current.agents ? current : { ...current, agents };
    });
  }, [providers]);

  useEffect(() => {
    if (focusTarget.current !== null) {
      document.getElementById(focusTarget.current)?.focus();
      focusTarget.current = null;
    }
  });

  // After the first submit, the errors follow each change.
  const errors = checked ? validate(draft, providers).errors : [];

  const fieldId = (field: Field): string => {
    switch (field.kind) {
      case "roomName":
        return `${id}-room-name`;
      case "repoPath":
        return `${id}-repo-path`;
      case "agents":
        return `${id}-add-agent`;
      case "agentName":
        return `${id}-agent-${field.key}-name`;
      case "agentProvider":
        return `${id}-agent-${field.key}-provider`;
    }
  };
  const errorOf = (field: Field): FieldError | undefined =>
    errors.find((error) => sameField(error.field, field));

  function updateAgent(key: number, change: Partial<AgentDraft>): void {
    setDraft((current) => ({
      ...current,
      agents: current.agents.map((agent) => (agent.key === key ? { ...agent, ...change } : agent)),
    }));
  }

  function addAgent(): void {
    const key = nextKey.current;
    nextKey.current += 1;
    setDraft((current) => ({
      ...current,
      agents: [...current.agents, ...withDefaultProviders([emptyAgent(key)], providers)],
    }));
    focusTarget.current = fieldId({ kind: "agentName", key });
  }

  function removeAgent(key: number): void {
    setDraft((current) => ({
      ...current,
      agents: current.agents.filter((agent) => agent.key !== key),
    }));
    focusTarget.current = `${id}-add-agent`;
  }

  async function refresh(): Promise<void> {
    setRefreshing(true);
    setRefreshError(null);
    try {
      await props.onRefreshProviders();
    } catch (reason: unknown) {
      setRefreshError(toCoreError(reason));
    } finally {
      setRefreshing(false);
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (submitting) {
      return;
    }
    setChecked(true);
    setSubmitError(null);
    const result = validate(draft, providers);
    const first = result.errors[0];
    if (result.spec === null || first !== undefined) {
      focusTarget.current = first === undefined ? null : fieldId(first.field);
      return;
    }
    setSubmitting(true);
    try {
      await props.onCreate(result.spec);
      // The app shows the room. This form goes away.
    } catch (reason: unknown) {
      setSubmitError(toCoreError(reason));
      focusTarget.current = `${id}-submit-error`;
      setSubmitting(false);
    }
  }

  const describedBy = (...ids: (string | false)[]): string | undefined => {
    const list = ids.filter((value): value is string => value !== false);
    return list.length > 0 ? list.join(" ") : undefined;
  };

  const roomNameError = errorOf({ kind: "roomName" });
  const repoPathError = errorOf({ kind: "repoPath" });
  const agentsError = errorOf({ kind: "agents" });

  return (
    <form className="setup" noValidate aria-labelledby={`${id}-title`} onSubmit={submit}>
      <h1 id={`${id}-title`}>New room</h1>
      <p className="muted">Name the room, give the agents a brief, and choose the agents.</p>

      {errors.length > 0 && (
        // Not an alert: the list changes at each key press. At the submit, the
        // focus moves to the first field with an error, and a screen reader
        // reads its error text (aria-describedby).
        <section className="error-summary" aria-labelledby={`${id}-errors-title`}>
          <p id={`${id}-errors-title`}>Correct these fields:</p>
          <ul>
            {errors.map((error) => (
              <li key={`${fieldId(error.field)}-${error.text}`}>{error.text}</li>
            ))}
          </ul>
        </section>
      )}

      <fieldset className="setup-body" disabled={submitting}>
        <section className="card" aria-labelledby={`${id}-room-title`}>
          <h2 id={`${id}-room-title`}>Room</h2>
          <div className="field">
            <label htmlFor={`${id}-room-name`}>Room name</label>
            <input
              id={`${id}-room-name`}
              type="text"
              autoComplete="off"
              value={draft.name}
              aria-invalid={roomNameError !== undefined}
              aria-describedby={describedBy(roomNameError !== undefined && `${id}-room-name-error`)}
              onChange={(event) => {
                const value = event.target.value;
                setDraft((current) => ({ ...current, name: value }));
              }}
            />
            {roomNameError !== undefined && (
              <p className="field-error" id={`${id}-room-name-error`}>
                {roomNameError.text}
              </p>
            )}
          </div>
          <div className="field">
            <label htmlFor={`${id}-brief`}>Brief</label>
            <textarea
              id={`${id}-brief`}
              rows={3}
              value={draft.brief}
              aria-describedby={`${id}-brief-hint`}
              onChange={(event) => {
                const value = event.target.value;
                setDraft((current) => ({ ...current, brief: value }));
              }}
            />
            <p className="hint" id={`${id}-brief-hint`}>
              Each agent gets the brief at the start of its session.
            </p>
          </div>
          <div className="field">
            <label htmlFor={`${id}-repo-path`}>Repository path</label>
            <input
              id={`${id}-repo-path`}
              type="text"
              autoComplete="off"
              spellCheck={false}
              placeholder="/path/to/repository"
              value={draft.repoPath}
              aria-invalid={repoPathError !== undefined}
              aria-describedby={describedBy(
                `${id}-repo-path-hint`,
                repoPathError !== undefined && `${id}-repo-path-error`,
              )}
              onChange={(event) => {
                const value = event.target.value;
                setDraft((current) => ({ ...current, repoPath: value }));
              }}
            />
            <p className="hint" id={`${id}-repo-path-hint`}>
              An absolute path. Each agent works in this directory.
            </p>
            {repoPathError !== undefined && (
              <p className="field-error" id={`${id}-repo-path-error`}>
                {repoPathError.text}
              </p>
            )}
          </div>
        </section>

        <FullAutoWarning />

        <section className="card" aria-labelledby={`${id}-providers-title`}>
          <div className="card-header">
            <h2 id={`${id}-providers-title`}>Providers</h2>
            <button type="button" onClick={refresh} disabled={refreshing}>
              {refreshing ? "Refreshing…" : "Refresh"}
            </button>
          </div>
          {props.providersError !== null && (
            <p className="field-error" role="alert">
              The providers could not be read: {errorText(props.providersError)}
            </p>
          )}
          {refreshError !== null && (
            <p className="field-error" role="alert">
              The refresh failed: {errorText(refreshError)}
            </p>
          )}
          {providers.length === 0 && props.providersError === null && (
            <p className="muted">Reading the providers…</p>
          )}
          <ul className="providers">
            {providers.map((status) => (
              <ProviderRow key={status.id} status={status} />
            ))}
          </ul>
        </section>

        <section aria-labelledby={`${id}-agents-title`}>
          <h2 id={`${id}-agents-title`}>Agents</h2>
          {draft.agents.map((agent, index) => (
            <AgentFields
              key={agent.key}
              agent={agent}
              index={index}
              idPrefix={`${id}-agent-${agent.key}`}
              providers={providers}
              nameError={errorOf({ kind: "agentName", key: agent.key })?.text ?? null}
              providerError={errorOf({ kind: "agentProvider", key: agent.key })?.text ?? null}
              canRemove={draft.agents.length > 1}
              onChange={(change) => updateAgent(agent.key, change)}
              onRemove={() => removeAgent(agent.key)}
            />
          ))}
          <button
            type="button"
            id={`${id}-add-agent`}
            aria-describedby={describedBy(agentsError !== undefined && `${id}-agents-error`)}
            onClick={addAgent}
          >
            Add agent
          </button>
          {agentsError !== undefined && (
            <p className="field-error" id={`${id}-agents-error`}>
              {agentsError.text}
            </p>
          )}
        </section>
      </fieldset>

      <div className="form-actions">
        {submitError !== null && (
          <div className="submit-error" id={`${id}-submit-error`} role="alert" tabIndex={-1}>
            {submitError.kind === "invalid"
              ? "The core refused the room: "
              : "The room was not created: "}
            {errorText(submitError)}
          </div>
        )}
        <button type="submit" className="primary" disabled={submitting}>
          {submitting ? "Creating the room…" : "Create room"}
        </button>
      </div>
    </form>
  );
}

function ProviderRow(props: { status: ProviderStatus }): JSX.Element {
  const { status } = props;
  const reasons = providerReasons(status);
  return (
    <li className={status.usable ? "provider" : "provider unusable"}>
      <span className="provider-name">{status.displayName}</span>{" "}
      <span className="muted">({providerShortStatus(status)})</span>
      {reasons !== null && (
        <ul className="reasons">
          {reasons.map((reason) => (
            <li key={reason}>{reason}</li>
          ))}
        </ul>
      )}
      {status.probeFailed && (
        <p className="hint">
          The login shell could not be read. The app uses its own environment for this CLI.
        </p>
      )}
    </li>
  );
}

function AgentFields(props: {
  agent: AgentDraft;
  index: number;
  idPrefix: string;
  providers: ProviderStatus[];
  nameError: string | null;
  providerError: string | null;
  canRemove: boolean;
  onChange: (change: Partial<AgentDraft>) => void;
  onRemove: () => void;
}): JSX.Element {
  const { agent, idPrefix: p } = props;
  const label = `Agent ${props.index + 1}`;
  const selected = props.providers.find((status) => status.id === agent.provider);
  const selectedReasons = selected === undefined ? null : providerReasons(selected);
  return (
    <fieldset className="card agent">
      <legend>
        {label} <FullAutoBadge />
      </legend>
      <div className="agent-grid">
        <div className="field">
          <label htmlFor={`${p}-name`}>Name</label>
          <input
            id={`${p}-name`}
            type="text"
            autoComplete="off"
            spellCheck={false}
            value={agent.name}
            aria-invalid={props.nameError !== null}
            aria-describedby={[`${p}-name-hint`, props.nameError !== null ? `${p}-name-error` : ""]
              .filter((value) => value.length > 0)
              .join(" ")}
            onChange={(event) => props.onChange({ name: event.target.value })}
          />
          <p className="hint" id={`${p}-name-hint`}>
            Lowercase letters, digits and hyphens. At most {MAX_NAME_LEN} characters.
          </p>
          {props.nameError !== null && (
            <p className="field-error" id={`${p}-name-error`}>
              {props.nameError}
            </p>
          )}
        </div>
        <div className="field">
          <label htmlFor={`${p}-role`}>Role</label>
          <input
            id={`${p}-role`}
            type="text"
            autoComplete="off"
            list={`${p}-roles`}
            value={agent.role}
            onChange={(event) => props.onChange({ role: event.target.value })}
          />
          <datalist id={`${p}-roles`}>
            {ROLE_PRESETS.map((role) => (
              <option key={role} value={role} />
            ))}
          </datalist>
        </div>
        <div className="field">
          <label htmlFor={`${p}-provider`}>Provider</label>
          <select
            id={`${p}-provider`}
            value={agent.provider}
            aria-invalid={props.providerError !== null}
            aria-describedby={
              props.providerError !== null || selectedReasons !== null
                ? `${p}-provider-error`
                : undefined
            }
            onChange={(event) => props.onChange({ provider: event.target.value })}
          >
            <option value="" disabled>
              Choose a provider
            </option>
            {props.providers.map((status) => (
              <option key={status.id} value={status.id} disabled={!status.usable}>
                {status.displayName} ({providerShortStatus(status)})
              </option>
            ))}
          </select>
          {(props.providerError !== null || selectedReasons !== null) && (
            <div className="field-error" id={`${p}-provider-error`}>
              {props.providerError !== null && <p>{props.providerError}</p>}
              {selectedReasons?.map((reason) => (
                <p key={reason}>{reason}</p>
              ))}
            </div>
          )}
        </div>
        <div className="field">
          <label htmlFor={`${p}-model`}>Model</label>
          <input
            id={`${p}-model`}
            type="text"
            autoComplete="off"
            spellCheck={false}
            placeholder="Default of the CLI"
            value={agent.model}
            onChange={(event) => props.onChange({ model: event.target.value })}
          />
        </div>
        <div className="field">
          <label htmlFor={`${p}-effort`}>Effort</label>
          <select
            id={`${p}-effort`}
            value={agent.effort}
            onChange={(event) => {
              const value = EFFORTS.find((effort) => effort === event.target.value);
              props.onChange({ effort: value ?? "" });
            }}
          >
            <option value="">Default of the CLI</option>
            {EFFORTS.map((effort) => (
              <option key={effort} value={effort}>
                {EFFORT_LABELS[effort]}
              </option>
            ))}
          </select>
        </div>
        <div className="field field-wide">
          <label htmlFor={`${p}-prompt`}>Prompt</label>
          <textarea
            id={`${p}-prompt`}
            rows={3}
            value={agent.prompt}
            aria-describedby={`${p}-prompt-hint`}
            onChange={(event) => props.onChange({ prompt: event.target.value })}
          />
          <p className="hint" id={`${p}-prompt-hint`}>
            The agent gets this text after the protocol card and the brief.
          </p>
        </div>
      </div>
      <div className="agent-actions">
        <button
          type="button"
          onClick={props.onRemove}
          disabled={!props.canRemove}
          aria-label={`Remove ${label.toLowerCase()}`}
        >
          Remove
        </button>
      </div>
    </fieldset>
  );
}
