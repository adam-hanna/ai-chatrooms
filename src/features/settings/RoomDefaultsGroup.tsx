// The settings group "Defaults for new rooms" (PRD 7.5, 11.8;
// docs/design-m4.md, sections 9 and 14.3). Issue 5.1 builds it: the
// guardrail limits with the ranges of the room settings dialog.

import type { JSX } from "react";
import type { RoomSettings } from "../../bindings/RoomSettings";
import { NotBuiltGroup } from "./NotBuilt";

export type RoomDefaultsGroupProps = {
  defaults: RoomSettings;
  onSave(next: RoomSettings): Promise<void>;
};

export function RoomDefaultsGroup(_props: RoomDefaultsGroupProps): JSX.Element {
  return <NotBuiltGroup title="Defaults for new rooms" />;
}
