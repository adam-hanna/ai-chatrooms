// The settings group "Data" (PRD 11.8, 12; docs/design-m4.md, sections 8, 9
// and 14.3; decision 5): the database path and size, the log folder, "Show
// in file manager" for each, the database copies of the updater with
// "Delete" (docs/design-updater.md, section 8.3), and Export room with the
// warning of section 8.2. The core opens the save panel: the group sends no
// path, and the delete of the copies sends no name. #541: the label of the
// reveal is the same on each system (Finder, Explorer, the file manager of
// Linux), because the core opens the file manager of each system
// (`reveal_item_in_dir`) and the UI does not know the system.

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { DatabaseCopy } from "../../bindings/DatabaseCopy";
import type { DataInfo } from "../../bindings/DataInfo";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { COMMANDS } from "../../core/commands";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { EXPORT_WARNING } from "../../core/exportWarning";
import { platform } from "../../core/platform";
import { isolated } from "./isolate";
import "./settings.css";

/** The phone (phone issue 3.3): the actions of this group that only the computer has. */
export const AT_THE_COMPUTER =
  "At the computer, this group also shows the folders in the file manager, deletes the database copies and exports a room.";

export type DataGroupProps = {
  info: DataInfo;
  rooms: RoomSummary[];
  /** Rejects with a `CoreError`; `not_found` when the item does not exist. */
  onReveal(which: "database" | "logs"): Promise<void>;
  /** After the warning of design-m4 8.2. `null`: the user cancelled the save panel. */
  onExport(roomId: string, format: ExportFormat): Promise<ExportReceipt | null>;
  /**
   * Deletes each database copy (design-updater 8.3), after the confirmation.
   * The controller reads `info` again, also after an error. Rejects with a
   * `CoreError`.
   */
  onDeleteCopies(): Promise<void>;
};

const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

/** A time (Unix milliseconds) as a local date, "Dec 29, 2026". */
export function dateText(at: number): string {
  const time = new Date(at);
  if (Number.isNaN(time.getTime())) return "an unknown date";
  return `${MONTHS[time.getMonth()]} ${time.getDate()}, ${time.getFullYear()}`;
}

/**
 * One line of the list of the copies (design-updater 8.3, issue #574): the
 * update that the copy came before, and the version that opens the copy (its
 * base version). With no base version (a copy of `v0.1.0`, a copy that the
 * core cannot read, or a copy from an older core with no such field) the line
 * names no version: a damaged copy opens with no version.
 */
export function copyText(copy: DatabaseCopy): string {
  const line = `Before the update to ${copy.targetVersion}, made ${dateText(copy.madeAt)} (${sizeText(copy.bytes)}).`;
  // `== null`: an older core sends no field at all (review of PR #580, P3-5).
  return copy.baseVersion == null ? line : `${line} Version ${copy.baseVersion} opens this copy.`;
}

/** What a copy is for (design-updater 8, 8.3 and 8.4). */
export const COPIES_HINT =
  "Before a new version of the app changes the database, the app makes a copy of it. With the copy, you can go back to the earlier version of the app. After the first complete start of a new version, the app usually keeps only the copy with the state of the last version that started completely. It deletes each copy at the first complete start 30 days or more after the copy was made. Each copy holds the text of your rooms.";

/** The question before the delete. */
export const DELETE_COPIES_QUESTION =
  "Delete each database copy? Then you cannot go back to the earlier version of the app with a copy.";

type Which = "database" | "logs";

const FORMATS: readonly { value: ExportFormat; label: string }[] = [
  { value: "markdown", label: "Markdown" },
  { value: "json", label: "JSON" },
];

/** A size in bytes as a short text (1024 bytes are 1 KB). */
export function sizeText(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "Unknown";
  if (bytes < 1024) return `${bytes} bytes`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

/** The text of a failed "Show in file manager". `not_found` is a plain fact, not an error. */
function revealErrorText(which: Which, error: CoreError): string {
  if (error.kind === "not_found") {
    return which === "logs"
      ? "The log folder does not exist yet."
      : "The database file was not found.";
  }
  return `The ${which === "logs" ? "log folder" : "database"} could not be shown: ${errorText(error)}`;
}

export function DataGroup(props: DataGroupProps): JSX.Element {
  const id = useId();
  const [revealing, setRevealing] = useState<Which | null>(null);
  const [revealError, setRevealError] = useState<{ which: Which; error: CoreError } | null>(null);
  const rooms = [...props.rooms].sort(
    (a, b) => a.name.localeCompare(b.name) || a.createdAt - b.createdAt,
  );
  const [chosen, setChosen] = useState<string | null>(null);
  // A room that went (a delete) gives its place to the first room.
  const roomId = rooms.some((room) => room.id === chosen) ? chosen : (rooms[0]?.id ?? null);
  const [format, setFormat] = useState<ExportFormat>("markdown");
  const [copiesPhase, setCopiesPhase] = useState<"idle" | "asking" | "deleting" | "deleted">(
    "idle",
  );
  const [copiesError, setCopiesError] = useState<CoreError | null>(null);
  const copies = props.info.copies;
  const askButton = useRef<HTMLButtonElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const asked = useRef(false);
  // The delete loses the way back: the question puts the focus on Cancel,
  // so that a second Enter deletes nothing. A Cancel gives the focus back.
  useEffect(() => {
    if (copiesPhase === "asking") {
      asked.current = true;
      cancelButton.current?.focus();
    } else if (copiesPhase === "idle" && asked.current) {
      asked.current = false;
      askButton.current?.focus();
    }
  }, [copiesPhase]);
  const [exporting, setExporting] = useState(false);
  const [exportResult, setExportResult] = useState<
    | { kind: "written"; receipt: ExportReceipt }
    | { kind: "cancelled" }
    | { kind: "failed"; error: CoreError }
    | null
  >(null);

  async function reveal(which: Which): Promise<void> {
    if (revealing !== null) return;
    setRevealing(which);
    setRevealError(null);
    try {
      await props.onReveal(which);
    } catch (reason: unknown) {
      setRevealError({ which, error: toCoreError(reason) });
    } finally {
      setRevealing(null);
    }
  }

  async function deleteCopies(): Promise<void> {
    if (copiesPhase === "deleting") return;
    setCopiesPhase("deleting");
    setCopiesError(null);
    try {
      await props.onDeleteCopies();
      setCopiesPhase("deleted");
    } catch (reason: unknown) {
      setCopiesError(toCoreError(reason));
      setCopiesPhase("idle");
    }
  }

  async function exportRoom(): Promise<void> {
    if (exporting || roomId === null) return;
    setExporting(true);
    setExportResult(null);
    try {
      const receipt = await props.onExport(roomId, format);
      setExportResult(receipt === null ? { kind: "cancelled" } : { kind: "written", receipt });
    } catch (reason: unknown) {
      setExportResult({ kind: "failed", error: toCoreError(reason) });
    } finally {
      setExporting(false);
    }
  }

  function revealButton(which: Which, what: string): JSX.Element | null {
    // The phone (phone issue 3.3): the file manager is at the computer.
    if (!platform.canRun(COMMANDS.revealDataDir)) return null;
    return (
      <button
        type="button"
        aria-label={`Show the ${what} in the file manager`}
        aria-disabled={revealing !== null}
        onClick={() => void reveal(which)}
      >
        {revealing === which ? "Opening…" : "Show in file manager"}
      </button>
    );
  }

  return (
    <fieldset className="settings-group">
      <legend>Data</legend>
      <dl className="settings-facts">
        <div>
          <dt>Database</dt>
          <dd>
            <bdi className="settings-path" dir="ltr">
              {shortenHome(props.info.databasePath)}
            </bdi>{" "}
            <span className="muted">({sizeText(props.info.databaseBytes)})</span>{" "}
            {revealButton("database", "database")}
          </dd>
        </div>
        <div>
          <dt>Log folder</dt>
          <dd>
            <bdi className="settings-path" dir="ltr">
              {shortenHome(props.info.logDir)}
            </bdi>{" "}
            {revealButton("logs", "log folder")}
          </dd>
        </div>
      </dl>
      {revealError !== null && (
        <p className={revealError.error.kind === "not_found" ? "hint" : "field-error"} role="alert">
          {revealErrorText(revealError.which, revealError.error)}
        </p>
      )}

      <h3 className="settings-subheading">Database copies</h3>
      <p className="hint" id={`${id}-copies-hint`}>
        {COPIES_HINT}
      </p>
      {props.info.copiesError != null ? (
        <p className="field-error" role="alert">
          The database copies could not be read: {props.info.copiesError}
        </p>
      ) : copies.length === 0 ? (
        <p className="hint">No database copy.</p>
      ) : (
        <>
          <ul aria-label="Database copies" aria-describedby={`${id}-copies-hint`}>
            {copies.map((copy) => (
              <li key={`${copy.targetVersion}-${copy.madeAt}`}>{copyText(copy)}</li>
            ))}
          </ul>
          {!platform.canRun(COMMANDS.deleteDatabaseCopies) ? null : copiesPhase === "asking" ||
            copiesPhase === "deleting" ? (
            <div className="settings-actions">
              <p className="settings-warning" id={`${id}-copies-question`} role="note">
                {DELETE_COPIES_QUESTION}
              </p>
              <button
                type="button"
                aria-disabled={copiesPhase === "deleting"}
                aria-describedby={`${id}-copies-question`}
                onClick={() => void deleteCopies()}
              >
                {copiesPhase === "deleting" ? "Deleting…" : "Delete the copies"}
              </button>
              <button
                type="button"
                ref={cancelButton}
                aria-disabled={copiesPhase === "deleting"}
                onClick={() => {
                  if (copiesPhase !== "deleting") setCopiesPhase("idle");
                }}
              >
                Cancel
              </button>
            </div>
          ) : (
            <div className="settings-actions">
              <button
                type="button"
                ref={askButton}
                onClick={() => {
                  setCopiesError(null);
                  setCopiesPhase("asking");
                }}
              >
                Delete…
              </button>
            </div>
          )}
        </>
      )}
      <div aria-live="polite">
        {copiesPhase === "deleted" && copies.length === 0 && (
          <p className="hint">The database copies are deleted.</p>
        )}
      </div>
      {copiesError !== null && (
        <p className="field-error" role="alert">
          A database copy was not deleted: {errorText(copiesError)}
        </p>
      )}

      {platform.canRun(COMMANDS.exportRoom) ? (
        <>
          <h3 className="settings-subheading">Export a room</h3>
          {rooms.length === 0 ? (
            <p className="hint">No room to export.</p>
          ) : (
            <>
              <div className="settings-field">
                <label htmlFor={`${id}-room`}>Room</label>
                <select
                  id={`${id}-room`}
                  value={roomId ?? ""}
                  onChange={(event) => {
                    setChosen(event.target.value);
                    setExportResult(null);
                  }}
                >
                  {rooms.map((room) => (
                    <option key={room.id} value={room.id}>
                      {isolated(room.name)}
                    </option>
                  ))}
                </select>
              </div>
              <fieldset className="settings-plain settings-field">
                <legend>Format</legend>
                {FORMATS.map((item) => (
                  <label className="settings-check" key={item.value}>
                    <input
                      type="radio"
                      name={`${id}-format`}
                      value={item.value}
                      checked={format === item.value}
                      onChange={() => {
                        setFormat(item.value);
                        setExportResult(null);
                      }}
                    />
                    {item.label}
                  </label>
                ))}
              </fieldset>
              <p className="settings-warning" id={`${id}-warning`} role="note">
                {EXPORT_WARNING}
              </p>
              <div className="settings-actions">
                <button
                  type="button"
                  aria-disabled={exporting}
                  aria-describedby={`${id}-warning`}
                  onClick={() => void exportRoom()}
                >
                  {exporting ? "Exporting…" : "Export room…"}
                </button>
              </div>
              <p className="hint">The app opens a save panel. You choose the file there.</p>
            </>
          )}
          <div aria-live="polite">
            {exportResult?.kind === "written" && (
              <p className="hint">
                The room is exported to{" "}
                <bdi className="settings-path" dir="ltr">
                  {shortenHome(exportResult.receipt.path)}
                </bdi>{" "}
                ({sizeText(exportResult.receipt.bytes)}).
              </p>
            )}
            {exportResult?.kind === "cancelled" && (
              <p className="hint">The export is cancelled. No file was written.</p>
            )}
          </div>
          {exportResult?.kind === "failed" && (
            <p className="field-error" role="alert">
              The room was not exported: {errorText(exportResult.error)}
            </p>
          )}
        </>
      ) : (
        <p className="hint">{AT_THE_COMPUTER}</p>
      )}
    </fieldset>
  );
}
