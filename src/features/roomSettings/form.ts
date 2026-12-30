// The checks of the room settings form (PRD 7.5; docs/design-m2.md, sections
// 3.2, 5.6 and 11.4). The hub does the same checks (`InvalidSettings`) and is
// the authority. These checks refuse a value out of range before the call.

import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { SettingRange } from "../../bindings/SettingRange";
import type { LimitKey, SettingKey, SettingsDraft } from "../wizard/draft";
import { DEFAULT_ROOM_SETTINGS, SETTINGS_LIMITS } from "./limits";

export type SettingsErrors = Partial<Record<SettingKey, string>>;

/** One field of the guardrails, in the order of the form. */
export type SettingField = { key: SettingKey; label: string; hint: string };

/**
 * Issue #447: the count limits on the work of the agents. Each one can be
 * "no limit" (`null` in `RoomSettings`). The two time limits cannot.
 */
export const LIMIT_KEYS: readonly LimitKey[] = [
  "depthCap",
  "turnsPerAgentPerHour",
  "concurrentTurns",
  "turnBudget",
  "moderatorTurnsPerHour",
  "waitingPerAgent",
];

/** `true` for a setting that can be "no limit". */
export function isLimitKey(key: SettingKey): key is LimitKey {
  return (LIMIT_KEYS as readonly SettingKey[]).includes(key);
}

/** The text of the check box of a limit. */
export const NO_LIMIT_LABEL = "No limit";
/** The value that a field with no limit shows. */
export const UNLIMITED_TEXT = "Unlimited";
/** The help text of a limit that is set to no limit. */
export const NO_LIMIT_HINT =
  "With no limit, agents can use your subscription with no stop from this guardrail.";
/**
 * The text that the user can type for "no limit" (the request of issue
 * #447). The core never gets it: the form sends `null`.
 */
export const NO_LIMIT_TYPED = "-1";

/** The text of the field of `key` when it has no value: the default, else empty. */
export function defaultText(key: SettingKey): string {
  const value = DEFAULT_ROOM_SETTINGS[key];
  return value === null ? "" : String(value);
}

/** The label of `routingTimeoutSecs` from M5 (design-m5 15.6). */
export const ROUTING_TIMEOUT_LABEL = "Time until a waiting message asks for you (seconds)";
export const ROUTING_TIMEOUT_HINT =
  "A message that the moderator does not decide in this time shows for you. The moderator can still decide it.";

/**
 * The two limits of M5 (design-m5 6.2 and 15.6). The labels are those of the
 * design. The hints are texts of issue 3.3: the design gives none.
 */
export const M5_SETTING_FIELDS: readonly SettingField[] = [
  {
    key: "moderatorTurnsPerHour",
    label: "Moderator turns in one hour",
    hint: "The moderator waits after this count of turns.",
  },
  {
    key: "waitingPerAgent",
    label: "Waiting messages for each agent",
    hint: "An agent with this count of messages that wait for a decision cannot send one more.",
  },
];

/**
 * The fields of the guardrails: the M2 fields with the M5 label of the time
 * limit, then the two M5 limits. Each key of `RoomSettings` has one field,
 * so the checks and the patch cover each setting. The one list of each label
 * and hint: the room settings dialog, the New room wizard and the settings
 * group "Defaults for new rooms" use it (issue 4.2).
 */
export const ROOM_SETTING_FIELDS: readonly SettingField[] = [
  {
    key: "depthCap",
    label: "Depth cap",
    hint: "A message deeper than this in a chain of replies waits for you.",
  },
  {
    key: "turnsPerAgentPerHour",
    label: "Turns for each agent in one hour",
    hint: "An agent over this count waits.",
  },
  {
    key: "concurrentTurns",
    label: "Concurrent turns",
    hint: "The most agents that work at the same time.",
  },
  {
    key: "turnBudget",
    label: "Turn budget",
    hint: "The room pauses after this count of turns.",
  },
  {
    key: "duplicateWindowSecs",
    label: "Duplicate window (seconds)",
    hint: "The same message in this time is refused. 0: no check.",
  },
  { key: "routingTimeoutSecs", label: ROUTING_TIMEOUT_LABEL, hint: ROUTING_TIMEOUT_HINT },
  ...M5_SETTING_FIELDS,
];

/** The error of the text of one setting, or `null`. */
export function settingError(text: string, range: SettingRange): string | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) {
    return "Enter a number.";
  }
  const value = Number(trimmed);
  if (
    !/^\d+$/.test(trimmed) ||
    !Number.isSafeInteger(value) ||
    value < range.min ||
    value > range.max
  ) {
    return `Enter a whole number from ${range.min} to ${range.max}.`;
  }
  return null;
}

/**
 * Checks the settings draft against `SETTINGS_LIMITS`. Returns the settings
 * when each field is correct, else `null` and the errors. A limit with
 * "No limit" on is `null` and has no error (issue #447).
 */
export function checkSettings(draft: SettingsDraft): {
  errors: SettingsErrors;
  settings: RoomSettings | null;
} {
  const errors: SettingsErrors = {};
  for (const field of ROOM_SETTING_FIELDS) {
    if (isLimitKey(field.key) && draft.noLimit[field.key]) continue;
    const error = settingError(draft.text[field.key], SETTINGS_LIMITS[field.key]);
    if (error !== null) {
      errors[field.key] = error;
    }
  }
  if (Object.keys(errors).length > 0) {
    return { errors, settings: null };
  }
  const value = (key: SettingKey): number => Number(draft.text[key].trim());
  const limit = (key: LimitKey): number | null => (draft.noLimit[key] ? null : value(key));
  return {
    errors,
    settings: {
      depthCap: limit("depthCap"),
      turnsPerAgentPerHour: limit("turnsPerAgentPerHour"),
      concurrentTurns: limit("concurrentTurns"),
      turnBudget: limit("turnBudget"),
      duplicateWindowSecs: value("duplicateWindowSecs"),
      routingTimeoutSecs: value("routingTimeoutSecs"),
      moderatorTurnsPerHour: limit("moderatorTurnsPerHour"),
      waitingPerAgent: limit("waitingPerAgent"),
    },
  };
}

/** The draft of `settings`. A limit with no value shows the default number under "No limit". */
export function settingsDraft(settings: RoomSettings): SettingsDraft {
  const text = {} as Record<SettingKey, string>;
  for (const field of ROOM_SETTING_FIELDS) {
    const value = settings[field.key];
    text[field.key] = value === null ? defaultText(field.key) : String(value);
  }
  const noLimit = {} as Record<LimitKey, boolean>;
  for (const key of LIMIT_KEYS) {
    noLimit[key] = settings[key] === null;
  }
  return { text, noLimit };
}

/** `true` when two drafts give the same form: the same text (trimmed) and the same "No limit" boxes. */
export function sameDraft(a: SettingsDraft, b: SettingsDraft): boolean {
  return (
    ROOM_SETTING_FIELDS.every((field) => a.text[field.key].trim() === b.text[field.key].trim()) &&
    LIMIT_KEYS.every((key) => a.noLimit[key] === b.noLimit[key])
  );
}

/**
 * The draft after the user typed `text` in the field of `key`. For a limit,
 * the text "-1" sets "No limit" and puts back the default number.
 */
export function withText(draft: SettingsDraft, key: SettingKey, text: string): SettingsDraft {
  if (isLimitKey(key) && text.trim() === NO_LIMIT_TYPED) {
    return withNoLimit({ ...draft, text: { ...draft.text, [key]: defaultText(key) } }, key, true);
  }
  return { ...draft, text: { ...draft.text, [key]: text } };
}

/** The draft with "No limit" of `key` on or off. The number of the field stays for off. */
export function withNoLimit(draft: SettingsDraft, key: LimitKey, on: boolean): SettingsDraft {
  return { ...draft, noLimit: { ...draft.noLimit, [key]: on } };
}

function sameSettings(a: RoomSettings, b: RoomSettings): boolean {
  return ROOM_SETTING_FIELDS.every((field) => a[field.key] === b[field.key]);
}

/**
 * The guardrails that a form sends when the room changed while it was open
 * (phone issue 1.3; docs/design-phone.md, section 11.2): the current values
 * of the room, with only the fields that the user changed from the values
 * that the form loaded (`loaded`). `update_room` takes all the guardrails
 * together, so a field that the user did not change keeps the value of the
 * other screen. With no change of the user: `loaded` as it is.
 */
export function mergedSettings(
  loaded: RoomSettings,
  current: RoomSettings,
  edited: RoomSettings,
): RoomSettings {
  if (sameSettings(loaded, edited)) {
    return loaded;
  }
  const merged: RoomSettings = { ...current };
  for (const field of ROOM_SETTING_FIELDS) {
    if (edited[field.key] !== loaded[field.key]) {
      Object.assign(merged, { [field.key]: edited[field.key] });
    }
  }
  return merged;
}

/**
 * The patch for `update_room`: only the parts that changed (`null`: no
 * change). `null` when nothing changed.
 */
export function patchOf(
  current: { brief: string; settings: RoomSettings },
  brief: string,
  settings: RoomSettings,
): RoomPatch | null {
  const newBrief = brief.trim() === current.brief.trim() ? null : brief.trim();
  const newSettings = sameSettings(current.settings, settings) ? null : settings;
  return newBrief === null && newSettings === null
    ? null
    : { brief: newBrief, settings: newSettings };
}
