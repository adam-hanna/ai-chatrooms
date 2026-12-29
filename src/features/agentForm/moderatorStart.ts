// The start values of a new moderator (docs/design-m5.md, sections 13.3 and
// 14). The first match of each field:
//
// 1. The role default of `moderator` in the settings, with the fill rules of
//    a role default (docs/design-m4.md, section 9): the provider only when it
//    is usable, the model only when the model list has it, the effort only
//    when the model has that level.
// 2. The suggestion of the catalog for the provider
//    (`ProviderStatus.moderatorDefault`), with the same two checks.
// 3. The default model of the CLI, and the effort `low` when the model has it.
//
// With no role default, the provider is the first usable provider in the
// order of the catalog. The values are data of the core and of the user: this
// file has no provider name and no model name.

import type { Effort } from "../../bindings/Effort";
import type { ModelOption } from "../../bindings/ModelOption";
import type { ModeratorDefault } from "../../bindings/ModeratorDefault";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RoleDefault } from "../../bindings/RoleDefault";

/** The effort of step 3, when the model has it. */
export const MODERATOR_START_EFFORT: Effort = "low";

/** The hint under the Model field of the moderator dialog (design-m5 14). */
export const MODERATOR_MODEL_HINT =
  "Each message between agents costs one turn of the moderator. A fast model keeps the wait short.";

/**
 * The effort levels of the chosen model. `null`: the form does not know them
 * (no model list, or a model that is not in the list), so it shows each level.
 * "Default of the CLI" uses the levels of the default model of the list.
 */
export function effortLevelsOf(
  models: readonly ModelOption[] | null,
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

/**
 * The provider of a new moderator: the provider of the role default when it
 * is usable, else the first usable provider in the order of the catalog.
 * `""`: no provider is usable.
 */
export function moderatorStartProvider(
  providers: readonly ProviderStatus[],
  role: RoleDefault | undefined,
): string {
  const chosen =
    role?.provider == null
      ? undefined
      : providers.find((status) => status.id === role.provider && status.usable);
  return chosen?.id ?? providers.find((status) => status.usable)?.id ?? "";
}

/**
 * The model of a new moderator: the model of the role default, else the
 * suggestion of the catalog, each only when the list has it, else `null`
 * (the default model of the CLI). With no list: `null`.
 */
export function moderatorStartModel(
  list: readonly ModelOption[] | null,
  suggestion: ModeratorDefault | null,
  roleModel: string | null = null,
): string | null {
  if (list === null) return null;
  const offered = (model: string | null): model is string =>
    model !== null && list.some((option) => option.id === model);
  if (offered(roleModel)) return roleModel;
  if (offered(suggestion?.model ?? null)) return suggestion?.model ?? null;
  return null;
}

/**
 * The effort of a new moderator for `model`: the effort of the role default,
 * else the effort of the suggestion (only for the model of the suggestion),
 * else `low`, each only when the model has the level. With no list, or a
 * model with no known levels: `null` (the default of the CLI).
 */
export function moderatorStartEffort(
  list: readonly ModelOption[] | null,
  model: string | null,
  suggestion: ModeratorDefault | null,
  roleEffort: Effort | null = null,
): Effort | null {
  const levels = effortLevelsOf(list, model);
  if (levels === null) return null;
  const candidates = [
    roleEffort,
    suggestion !== null && model !== null && model === suggestion.model ? suggestion.effort : null,
    MODERATOR_START_EFFORT,
  ];
  return (
    candidates.find((effort): effort is Effort => effort !== null && levels.includes(effort)) ??
    null
  );
}

/**
 * The model and the effort of a new moderator on `provider`, after the model
 * list came (`null`: the list could not be read). The role default applies
 * only when it names this provider or no provider.
 */
export function moderatorStartValues(
  status: ProviderStatus | undefined,
  list: readonly ModelOption[] | null,
  role: RoleDefault | undefined,
): { model: string | null; effort: Effort | null } {
  const suggestion = status?.moderatorDefault ?? null;
  const ownRole =
    role !== undefined && (role.provider === null || role.provider === status?.id)
      ? role
      : undefined;
  const model = moderatorStartModel(list, suggestion, ownRole?.model ?? null);
  return {
    model,
    effort: moderatorStartEffort(list, model, suggestion, ownRole?.effort ?? null),
  };
}
