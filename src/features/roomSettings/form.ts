// The checks of the room settings form (PRD 7.5; docs/design-m2.md, sections
// 3.2, 5.6 and 11.4). The hub does the same checks (`InvalidSettings`) and is
// the authority. These checks refuse a value out of range before the call.

import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSettings } from "../../bindings/RoomSettings";
import type { SettingRange } from "../../bindings/SettingRange";
import { SETTING_FIELDS, type SettingKey, type SettingsDraft } from "../wizard/draft";
import { SETTINGS_LIMITS } from "./limits";

export type SettingsErrors = Partial<Record<SettingKey, string>>;

/** The error of the text of one setting, or `null`. An optional setting may be empty (off). */
export function settingError(text: string, range: SettingRange, optional: boolean): string | null {
  const trimmed = text.trim();
  if (trimmed.length === 0) {
    return optional ? null : "Enter a number.";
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
 * when each field is correct, else `null` and the errors.
 */
export function checkSettings(draft: SettingsDraft): {
  errors: SettingsErrors;
  settings: RoomSettings | null;
} {
  const errors: SettingsErrors = {};
  for (const field of SETTING_FIELDS) {
    const error = settingError(
      draft[field.key],
      SETTINGS_LIMITS[field.key],
      field.key === "turnBudget",
    );
    if (error !== null) {
      errors[field.key] = error;
    }
  }
  if (Object.keys(errors).length > 0) {
    return { errors, settings: null };
  }
  const budget = draft.turnBudget.trim();
  return {
    errors,
    settings: {
      depthCap: Number(draft.depthCap.trim()),
      turnsPerAgentPerHour: Number(draft.turnsPerAgentPerHour.trim()),
      concurrentTurns: Number(draft.concurrentTurns.trim()),
      turnBudget: budget.length === 0 ? null : Number(budget),
      duplicateWindowSecs: Number(draft.duplicateWindowSecs.trim()),
      routingTimeoutSecs: Number(draft.routingTimeoutSecs.trim()),
      // M5: the form has no field for them yet (issue 3.3). The draft keeps
      // the values of the room.
      moderatorTurnsPerHour: Number(draft.moderatorTurnsPerHour.trim()),
      waitingPerAgent: Number(draft.waitingPerAgent.trim()),
    },
  };
}

function sameSettings(a: RoomSettings, b: RoomSettings): boolean {
  return SETTING_FIELDS.every((field) => a[field.key] === b[field.key]);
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
