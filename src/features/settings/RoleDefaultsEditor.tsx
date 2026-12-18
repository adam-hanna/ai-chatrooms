// The role defaults of the group "Defaults for new agents" (PRD 11.8,
// proposed; docs/design-m4.md, sections 3.1 and 9). For each role preset of
// the agent form: the provider, the model (from `list_models` of that
// provider) and the effort (the levels of the model). The agent form fills
// them at the choice of a role preset (issue 4.3). Pure editing: the group
// saves the map.

import { type JSX, useCallback, useEffect, useId, useRef, useState } from "react";
import type { Effort } from "../../bindings/Effort";
import type { ModelOption } from "../../bindings/ModelOption";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoleDefault } from "../../bindings/RoleDefault";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { MODERATOR_ROLE, ROLE_PRESETS } from "../agentForm/rolePresets";
import { effortLabel } from "../members/memberText";
import { isolated } from "./isolate";

export type Roles = { [role: string]: RoleDefault };

/** A role with no default: each field keeps the value of the form. */
export const NO_ROLE_DEFAULT: RoleDefault = { provider: null, model: null, effort: null };

/** The roles with at least one value, with their keys in order, for a compare and a save. */
export function normalRoles(roles: Roles): Roles {
  const out: Roles = {};
  for (const key of Object.keys(roles).sort()) {
    const value = roles[key];
    if (
      value !== undefined &&
      (value.provider !== null || value.model !== null || value.effort !== null)
    ) {
      out[key] = value;
    }
  }
  return out;
}

export function sameRoles(a: Roles, b: Roles): boolean {
  return JSON.stringify(normalRoles(a)) === JSON.stringify(normalRoles(b));
}

/** The models of one provider: a read that runs, its list, or its error. */
type ModelRead =
  | { state: "loading" }
  | { state: "done"; options: ModelOptions }
  | { state: "failed"; error: CoreError };

/** The effort levels of a model choice. `null` model: the default model of the list. */
export function effortLevels(models: readonly ModelOption[], model: string | null): Effort[] {
  const chosen =
    model === null
      ? models.find((item) => item.isDefault)
      : models.find((item) => item.id === model);
  return chosen?.effortLevels ?? [];
}

/** The role default after a change of the model: an effort that the new model lacks goes. */
export function withModel(
  value: RoleDefault,
  model: string | null,
  models: readonly ModelOption[] | null,
): RoleDefault {
  const keepEffort =
    value.effort !== null && models !== null && effortLevels(models, model).includes(value.effort);
  return { ...value, model, effort: keepEffort ? value.effort : null };
}

/** The label of the row of the moderator (design-m5 15.6). */
export const MODERATOR_ROW_LABEL = "Moderator (each new room)";

/** The hint of the row of the moderator (design-m5 15.6). */
export const MODERATOR_ROW_HINT =
  "The moderator decides each message between agents. A fast model keeps the wait short and costs less.";

/**
 * The roles in the order of the rows: the moderator first (design-m5 15.6),
 * then the other presets in the order of the agent form.
 */
const ROLE_ROWS = [
  ...ROLE_PRESETS.filter((preset) => preset.role === MODERATOR_ROLE),
  ...ROLE_PRESETS.filter((preset) => preset.role !== MODERATOR_ROLE),
];

export const ROLE_DEFAULTS_HINT =
  "When you choose a role preset in the agent form, the form sets the provider, model and effort of that role, but only each field that you did not change in the form, and one line says what it set. A model that the provider no longer offers gives the default model of the provider. An effort that the model does not have gives the default effort of the model.";

export function RoleDefaultsEditor(props: {
  roles: Roles;
  providers: ProviderStatus[];
  loadModels(provider: string): Promise<ModelOptions>;
  onChange(roles: Roles): void;
}): JSX.Element {
  const id = useId();
  const [reads, setReads] = useState<{ [provider: string]: ModelRead }>({});
  const started = useRef(new Set<string>());
  const alive = useRef(true);
  const loadRef = useRef(props.loadModels);
  loadRef.current = props.loadModels;

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  /** Reads the models of a provider, when no read of it ran or the last one failed. */
  const startRead = useCallback((provider: string): void => {
    if (started.current.has(provider)) return;
    started.current.add(provider);
    setReads((current) => ({ ...current, [provider]: { state: "loading" } }));
    loadRef.current(provider).then(
      (options) => {
        if (alive.current) {
          setReads((current) => ({ ...current, [provider]: { state: "done", options } }));
        }
      },
      (reason: unknown) => {
        if (alive.current) {
          // "Read the models again" or a later choice of the provider reads again.
          started.current.delete(provider);
          setReads((current) => ({
            ...current,
            [provider]: { state: "failed", error: toCoreError(reason) },
          }));
        }
      },
    );
  }, []);

  // Read the models of each provider that a role names, one time each.
  const wantedKey = [
    ...new Set(
      ROLE_PRESETS.map((preset) => props.roles[preset.role]?.provider ?? null).filter(
        (provider): provider is string => provider !== null,
      ),
    ),
  ]
    .sort()
    .join("\u0000");
  useEffect(() => {
    if (wantedKey.length === 0) return;
    for (const provider of wantedKey.split("\u0000")) startRead(provider);
  }, [wantedKey, startRead]);

  function set(role: string, value: RoleDefault): void {
    props.onChange({ ...props.roles, [role]: value });
  }

  return (
    <fieldset className="settings-plain settings-field" aria-describedby={`${id}-hint`}>
      <legend>Defaults for each role</legend>
      <p className="hint" id={`${id}-hint`}>
        {ROLE_DEFAULTS_HINT}
      </p>
      {ROLE_ROWS.map((preset) => {
        const role = preset.role;
        const moderator = role === MODERATOR_ROLE;
        const value = props.roles[role] ?? NO_ROLE_DEFAULT;
        const read = value.provider === null ? null : (reads[value.provider] ?? null);
        const models = read?.state === "done" ? read.options.models : null;
        const known = props.providers.some((status) => status.id === value.provider);
        const modelKnown =
          value.model === null || models === null || models.some((item) => item.id === value.model);
        const levels = models === null ? [] : effortLevels(models, value.model);
        const rowId = `${id}-${role}`;
        return (
          <fieldset
            className="settings-plain settings-role"
            key={role}
            aria-describedby={moderator ? `${rowId}-hint` : undefined}
          >
            <legend
              className={
                moderator ? "settings-role-name settings-role-label" : "settings-role-name"
              }
            >
              {moderator ? MODERATOR_ROW_LABEL : role}
            </legend>
            {moderator && (
              <p className="hint" id={`${rowId}-hint`}>
                {MODERATOR_ROW_HINT}
              </p>
            )}
            <div className="settings-role-fields">
              <label>
                <span>Provider</span>
                <select
                  aria-label={`Provider for ${role}`}
                  value={value.provider ?? ""}
                  onChange={(event) => {
                    const provider = event.target.value === "" ? null : event.target.value;
                    set(role, { provider, model: null, effort: null });
                  }}
                >
                  <option value="">No default</option>
                  {props.providers.map((status) => (
                    <option key={status.id} value={status.id}>
                      {isolated(status.displayName)}
                    </option>
                  ))}
                  {value.provider !== null && !known && (
                    <option value={value.provider}>{isolated(value.provider)} (not found)</option>
                  )}
                </select>
              </label>
              <label>
                <span>Model</span>
                <select
                  aria-label={`Model for ${role}`}
                  value={value.model ?? ""}
                  disabled={value.provider === null}
                  aria-describedby={read !== null ? `${rowId}-models` : undefined}
                  onChange={(event) => {
                    const model = event.target.value === "" ? null : event.target.value;
                    set(role, withModel(value, model, models));
                  }}
                >
                  <option value="">Provider default</option>
                  {(models ?? []).map((model) => (
                    <option key={model.id} value={model.id}>
                      {isolated(model.displayName)}
                      {model.isDefault ? " (default)" : ""}
                    </option>
                  ))}
                  {value.model !== null && (models === null || !modelKnown) && (
                    <option value={value.model}>
                      {isolated(value.model)}
                      {models !== null ? " (no longer offered)" : ""}
                    </option>
                  )}
                </select>
              </label>
              <label>
                <span>Effort</span>
                <select
                  aria-label={`Effort for ${role}`}
                  value={value.effort ?? ""}
                  disabled={value.provider === null}
                  onChange={(event) => {
                    const effort = levels.find((level) => level === event.target.value) ?? null;
                    set(role, { ...value, effort });
                  }}
                >
                  <option value="">Model default</option>
                  {levels.map((level) => (
                    <option key={level} value={level}>
                      {effortLabel(level)}
                    </option>
                  ))}
                  {value.effort !== null && !levels.includes(value.effort) && (
                    <option value={value.effort}>
                      {effortLabel(value.effort)}
                      {models !== null ? " (not offered)" : ""}
                    </option>
                  )}
                </select>
              </label>
            </div>
            <div id={`${rowId}-models`}>
              {read?.state === "loading" && <p className="hint">Reading the models…</p>}
              {read?.state === "failed" && (
                <div className="field-error">
                  <p>The models could not be read: {errorText(read.error)}</p>
                  <button
                    type="button"
                    onClick={() => {
                      if (value.provider !== null) startRead(value.provider);
                    }}
                  >
                    Read the models again
                  </button>
                </div>
              )}
              {read?.state === "done" && read.options.fromFallback && (
                <p className="hint">
                  The CLI did not give its list of models. The list comes from the app.
                </p>
              )}
              {read?.state === "done" && !modelKnown && (
                <p className="hint">
                  The provider no longer offers the saved model. A new agent gets the default model.
                </p>
              )}
            </div>
          </fieldset>
        );
      })}
    </fieldset>
  );
}
