// The room actions: Export and Delete room (PRD 11.8; docs/design-m4.md,
// sections 8.2, 8.3 and 14.3).

import { type JSX, type RefObject, useEffect, useId, useRef, useState } from "react";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { EXPORT_WARNING } from "../../core/exportWarning";
import { Modal } from "./Modal";
import "./roomSettings.css";

/**
 * The props of design-m4 14.3. `RoomView` mounts this component in the room
 * header for each room state, also for a closed room: Delete is only for a
 * closed room (8.3), and the room settings do not show for a closed room.
 */
export type RoomActionsProps = {
  /** The room. Its `state` tells which action shows. */
  room: RoomSummary;
  /**
   * Each member of the room, also a removed one. The confirmation of Delete
   * lists the worktree paths (`worktreePath`), which stay on disk (8.3).
   */
  members: MemberView[];
  /**
   * Exports the room after the warning of 8.2. The core opens the save
   * panel. `null`: the user cancelled. Rejects with a `CoreError`.
   */
  onExport(format: ExportFormat): Promise<ExportReceipt | null>;
  /** Deletes the closed room after the confirmation of 8.3. Rejects with a `CoreError`. */
  onDelete(): Promise<void>;
};

/** The labels of the export formats, in the order of the choice. */
export const FORMAT_LABELS: Record<ExportFormat, string> = {
  markdown: "Markdown",
  json: "JSON",
};

const FORMATS: readonly ExportFormat[] = ["markdown", "json"];

/**
 * What the delete does not reach (design-m4 8.3, "What the delete
 * guarantees"). The confirmation must not promise more than that list.
 */
export const DELETE_LIMITS_TEXT =
  "The delete does not reach backups of the data folder, exported files, the log files, or the session files of the CLIs.";

/** The status while the delete runs. It can take about 15 seconds. */
export const DELETING_TEXT = "Deleting the room. This can take some seconds.";

/** The worktree paths of the members, each one time, in the order of the members. */
export function worktreePaths(members: readonly MemberView[]): string[] {
  const paths: string[] = [];
  for (const member of members) {
    const path = member.worktreePath;
    if (path !== null && path.length > 0 && !paths.includes(path)) {
      paths.push(path);
    }
  }
  return paths;
}

/**
 * Export for each room state, and Delete room for a closed room. Each one
 * asks first in a modal dialog: Export shows the warning of 8.2 before the
 * core opens the save panel, and Delete lists the worktrees that stay on
 * disk (8.3). The core decides each step. `room://deleted` removes the room
 * from the state, and the room view with it.
 */
export function RoomActions(props: RoomActionsProps): JSX.Element {
  const { room } = props;
  const [dialog, setDialog] = useState<"export" | "delete" | null>(null);
  const [receipt, setReceipt] = useState<ExportReceipt | null>(null);
  const closed = room.state === "closed";
  const exportButton = useRef<HTMLButtonElement>(null);
  const deleteButton = useRef<HTMLButtonElement>(null);

  // A room that is not closed any more (Reopen) has no delete question.
  useEffect(() => {
    if (!closed) {
      setDialog((current) => (current === "delete" ? null : current));
    }
  }, [closed]);

  return (
    <div className="room-actions">
      {/* biome-ignore lint/a11y/useSemanticElements: a group of buttons with a name, not a form. */}
      <div className="room-actions-buttons" role="group" aria-label="Room actions">
        <button
          ref={exportButton}
          type="button"
          aria-haspopup="dialog"
          onClick={() => {
            setReceipt(null);
            setDialog("export");
          }}
        >
          Export
        </button>
        {closed && (
          <button
            ref={deleteButton}
            type="button"
            aria-haspopup="dialog"
            onClick={() => setDialog("delete")}
          >
            Delete room
          </button>
        )}
      </div>
      {receipt !== null && (
        <p className="room-actions-status" role="status">
          The room was exported to{" "}
          <bdi className="room-settings-untrusted" dir="ltr">
            {shortenHome(receipt.path)}
          </bdi>
          .
        </p>
      )}
      {dialog === "export" && (
        <ExportDialog
          returnFocus={[exportButton]}
          onExport={props.onExport}
          onDone={(result) => {
            setDialog(null);
            setReceipt(result);
          }}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog === "delete" && closed && (
        <DeleteDialog
          returnFocus={[deleteButton, exportButton]}
          room={room}
          members={props.members}
          onDelete={props.onDelete}
          onClose={() => setDialog(null)}
        />
      )}
    </div>
  );
}

/** The warning of 8.2 and the choice of the format, before the save panel. */
function ExportDialog(props: {
  returnFocus: RefObject<HTMLElement | null>[];
  onExport: RoomActionsProps["onExport"];
  onDone: (receipt: ExportReceipt | null) => void;
  onClose: () => void;
}): JSX.Element {
  const id = useId();
  const [format, setFormat] = useState<ExportFormat>("markdown");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<CoreError | null>(null);
  const running = useRef(false);
  const exportButton = useRef<HTMLButtonElement>(null);

  async function run(): Promise<void> {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setError(null);
    try {
      // `null`: the user cancelled the save panel. That is not an error.
      props.onDone(await props.onExport(format));
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setBusy(false);
      running.current = false;
    }
  }

  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-warning`}
      initialFocus={exportButton}
      returnFocus={props.returnFocus}
      busy={busy}
      onClose={props.onClose}
    >
      <h2 id={`${id}-title`}>Export the room</h2>
      <p id={`${id}-warning`} className="room-actions-warning">
        {EXPORT_WARNING}
      </p>
      <fieldset className="room-actions-formats" disabled={busy}>
        <legend>Format</legend>
        {FORMATS.map((value) => (
          <label key={value} className="room-actions-format">
            <input
              type="radio"
              name={`${id}-format`}
              checked={format === value}
              onChange={() => setFormat(value)}
            />
            {FORMAT_LABELS[value]}
          </label>
        ))}
      </fieldset>
      {busy && (
        <p className="muted" role="status">
          Choose the file in the save panel…
        </p>
      )}
      {error !== null && (
        <p className="field-error" role="alert">
          The room was not exported: {errorText(error)}
        </p>
      )}
      <div className="room-actions-dialog-buttons">
        <button
          ref={exportButton}
          type="button"
          className="primary"
          aria-disabled={busy}
          onClick={() => void run()}
        >
          {busy ? "Exporting…" : "Export…"}
        </button>
        <button type="button" disabled={busy} onClick={props.onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}

/** The confirmation of 8.3, with the worktree paths that stay on disk. */
function DeleteDialog(props: {
  returnFocus: RefObject<HTMLElement | null>[];
  room: RoomSummary;
  members: MemberView[];
  onDelete: RoomActionsProps["onDelete"];
  onClose: () => void;
}): JSX.Element {
  const id = useId();
  const [phase, setPhase] = useState<"ask" | "deleting" | "deleted">("ask");
  const [error, setError] = useState<CoreError | null>(null);
  const running = useRef(false);
  // A delete loses data: the focus starts on Cancel, so that a second Enter
  // on the button that opened the dialog cannot confirm it.
  const cancelButton = useRef<HTMLButtonElement>(null);
  const paths = worktreePaths(props.members);
  const busy = phase === "deleting";

  async function run(): Promise<void> {
    // The delete can take about 15 s. A second click does nothing: a second
    // delete would return `not_found`.
    if (running.current) return;
    running.current = true;
    setPhase("deleting");
    setError(null);
    try {
      await props.onDelete();
      // `room://deleted` removes the room view. Until it comes, say so.
      setPhase("deleted");
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setPhase("ask");
      running.current = false;
    }
  }

  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-question`}
      initialFocus={cancelButton}
      returnFocus={props.returnFocus}
      busy={busy}
      onClose={props.onClose}
    >
      <h2 id={`${id}-title`}>Delete the room</h2>
      <p id={`${id}-question`}>
        Delete the room "<bdi className="room-settings-untrusted">{props.room.name}</bdi>"? The app
        removes its messages, transcripts and approvals.
      </p>
      {paths.length === 0 ? (
        <p>No agent of this room has a worktree.</p>
      ) : (
        <>
          <p>The worktrees stay on disk:</p>
          <ul className="room-actions-paths" aria-label="Worktrees that stay on disk">
            {paths.map((path) => (
              <li key={path}>
                <bdi className="room-settings-untrusted room-actions-path" dir="ltr">
                  {shortenHome(path)}
                </bdi>
              </li>
            ))}
          </ul>
        </>
      )}
      <p className="hint">{DELETE_LIMITS_TEXT}</p>
      {busy && (
        <p className="muted" role="status">
          {DELETING_TEXT}
        </p>
      )}
      {phase === "deleted" && (
        <p className="muted" role="status">
          The room was deleted.
        </p>
      )}
      {error !== null && (
        <p className="field-error" role="alert">
          The room was not deleted: {errorText(error)}
        </p>
      )}
      <div className="room-actions-dialog-buttons">
        {phase !== "deleted" && (
          <button
            type="button"
            className="room-actions-danger"
            aria-disabled={busy}
            onClick={() => void run()}
          >
            {busy ? "Deleting…" : "Delete room"}
          </button>
        )}
        <button ref={cancelButton} type="button" disabled={busy} onClick={props.onClose}>
          {phase === "deleted" ? "Close" : "Cancel"}
        </button>
      </div>
    </Modal>
  );
}
