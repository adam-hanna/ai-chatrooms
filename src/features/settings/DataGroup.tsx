// The settings group "Data" (PRD 11.8, 12; docs/design-m4.md, sections 8, 9
// and 14.3). Issue 5.1 builds it: the database path and size, the log
// folder, "Show in Finder" for each, and Export room with the warning of
// section 8.2.

import type { JSX } from "react";
import type { DataInfo } from "../../bindings/DataInfo";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { NotBuiltGroup } from "./NotBuilt";

export type DataGroupProps = {
  info: DataInfo;
  rooms: RoomSummary[];
  onReveal(which: "database" | "logs"): Promise<void>;
  /** After the warning of design-m4 8.2. `null`: the user cancelled the save panel. */
  onExport(roomId: string, format: ExportFormat): Promise<ExportReceipt | null>;
};

export function DataGroup(_props: DataGroupProps): JSX.Element {
  return <NotBuiltGroup title="Data" />;
}
