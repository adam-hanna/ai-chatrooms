// The defaults and the ranges of the room settings (PRD 7.5). They mirror
// `RoomSettings::default` and `SETTINGS_LIMITS` in
// src-tauri/src/model/settings.rs. A test reads that file and compares.

import type { RoomSettings } from "../../bindings/RoomSettings";
import type { SettingsLimits } from "../../bindings/SettingsLimits";

/** The defaults of a new room (PRD 7.5). */
export const DEFAULT_ROOM_SETTINGS: RoomSettings = {
  depthCap: 12,
  turnsPerAgentPerHour: 30,
  concurrentTurns: 3,
  turnBudget: null,
  duplicateWindowSecs: 60,
  routingTimeoutSecs: 300,
  moderatorTurnsPerHour: 120,
  waitingPerAgent: 5,
};

/** The range of each setting. The hub refuses a value outside it. */
export const SETTINGS_LIMITS: SettingsLimits = {
  depthCap: { min: 1, max: 100 },
  turnsPerAgentPerHour: { min: 1, max: 600 },
  concurrentTurns: { min: 1, max: 16 },
  turnBudget: { min: 1, max: 100_000 },
  duplicateWindowSecs: { min: 0, max: 3600 },
  routingTimeoutSecs: { min: 30, max: 86_400 },
  moderatorTurnsPerHour: { min: 1, max: 600 },
  waitingPerAgent: { min: 1, max: 50 },
};
