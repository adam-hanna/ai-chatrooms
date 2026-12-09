// The room settings: the brief and the guardrails (PRD 7.5;
// docs/design-m2.md, section 11.5). M2 wave 0 (#213) gives the contract only.

import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSummary } from "../../bindings/RoomSummary";

export type RoomSettingsProps = {
  room: RoomSummary;
  onSave: (patch: RoomPatch) => Promise<void>;
  onClose: () => void;
};

export function RoomSettings(_props: RoomSettingsProps) {
  return <p>The room settings are not built yet.</p>;
}
