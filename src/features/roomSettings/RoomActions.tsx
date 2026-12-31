// The room actions: Export and Delete room (PRD 11.8; docs/design-m4.md,
// sections 8.2, 8.3 and 14.3).

import { type JSX, type RefObject, useCallback, useEffect, useId, useRef, useState } from "react";
import type { ExportFormat } from "../../bindings/ExportFormat";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { MemberView } from "../../bindings/MemberView";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { COMMANDS } from "../../core/commands";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { EXPORT_WARNING } from "../../core/exportWarning";
import { platform } from "../../core/platform";
import { visibleText } from "../approvals/inputView";
import { LateLine } from "./LateLine";
import { Modal } from "./Modal";
import { pageWriteReason, usePageWrite } from "./pageWrite";

/** The phone: why Back waits while the room is deleted. */
export const DELETE_ROOM_REASON = pageWriteReason("Deleting the room.");

import "./roomSettings.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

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
 * What the delete does not remove: the list of the documentation site
 * (site/guide/templates-export-delete.md, "Delete a room")
 * and of design-m4 8.3, "What the delete guarantees". The confirmation must
 * not promise more, so it gives each item of that list.
 */
export const DELETE_LIMITS: readonly string[] = [
  "the worktrees of the agents and their branches (they stay on disk),",
  "the files that you exported,",
  "backups of the data folder (for example Time Machine), and copies that the file system keeps after an overwrite,",
  "the log files (at the debug level they hold message bodies and tool inputs),",
  "the session files of the CLIs, which the app never writes.",
];

/**
 * The updater (design-updater 8.3): Delete room deletes each database copy
 * first, because a copy holds the text of the room. The confirmation says it.
 */
export const DELETE_COPIES_TEXT =
  "The app also deletes each database copy (Settings, Data) before the room, because a copy holds the text of the room. Then you cannot go back to an earlier version of the app with a copy.";

/** The status while the delete runs. It can take about 15 seconds. */
export const DELETING_TEXT = "Deleting the room. This can take some seconds.";

/**
 * A path as the dialogs show it: the home folder as `~`, and each hidden or
 * direction character as `[U+XXXX]` (`visibleText` of the tray), so that a
 * path cannot hide its real end.
 */
export function pathText(path: string): string {
  return visibleText(shortenHome(path));
}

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
  const closeDialog = useCallback(() => setDialog(null), []);
  // The phone (phone issue 3.3): the save panel of an export is at the computer.
  const canExport = platform.canRun(COMMANDS.exportRoom);

  return (
    <div className="room-actions">
      {/* biome-ignore lint/a11y/useSemanticElements: a group of buttons with a name, not a form. */}
      <div
        className="room-actions-buttons"
        role="group"
        aria-label="Room actions"
        hidden={!canExport && !closed}
      >
        {canExport && (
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
        )}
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
            {pathText(receipt.path)}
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
          onClose={closeDialog}
        />
      )}
      {dialog === "delete" && (
        <DeleteDialog
          returnFocus={[deleteButton, exportButton]}
          room={room}
          members={props.members}
          onDelete={props.onDelete}
          onClose={closeDialog}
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
        {/* Not `disabled` while busy: a disabled control loses the focus. */}
        <button
          type="button"
          aria-disabled={busy}
          onClick={() => {
            if (!busy) props.onClose();
          }}
        >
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
  const deleting = phase === "deleting";
  // The phone: the dialog and its page wait at most 30 s; then Cancel and
  // Back work, and the delete goes on in the core.
  const write = usePageWrite(deleting, DELETE_ROOM_REASON, {
    key: `room-delete:${props.room.id}`,
    what: `The room ${props.room.name} was not deleted`,
    roomId: props.room.id,
  });
  const busy = write.holding;
  const closed = props.room.state === "closed";
  const { onClose } = props;
  // Design 12 (issue #632): the delete is off while the phone has no connection.
  const actionsOff = useActionsOff();

  // A Reopen closes a question that has no call and no error. A delete that
  // runs, or its result, stays: the user must see it.
  useEffect(() => {
    if (!closed && phase === "ask" && error === null) onClose();
  }, [closed, phase, error, onClose]);

  // The delete button goes at the end: the focus goes to Close.
  useEffect(() => {
    if (phase === "deleted") cancelButton.current?.focus();
  }, [phase]);

  async function run(): Promise<void> {
    // The delete can take about 15 s. A second click does nothing: a second
    // delete would return `not_found`.
    if (running.current || actionsOff.off) return;
    running.current = true;
    setPhase("deleting");
    setError(null);
    try {
      await props.onDelete();
      write.succeeded();
      // `room://deleted` removes the room view. Until it comes, say so.
      setPhase("deleted");
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setPhase("ask");
      running.current = false;
      write.failed(reason);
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
      <p>{DELETE_COPIES_TEXT}</p>
      {paths.length === 0 ? (
        <p>No agent of this room has a worktree.</p>
      ) : (
        <>
          <p>The worktrees stay on disk:</p>
          <ul className="room-actions-paths" aria-label="Worktrees that stay on disk">
            {paths.map((path) => (
              <li key={path}>
                <bdi className="room-settings-untrusted room-actions-path" dir="ltr">
                  {pathText(path)}
                </bdi>
              </li>
            ))}
          </ul>
        </>
      )}
      <div className="hint">
        <p>The delete does not remove:</p>
        <ul className="room-actions-limits" aria-label="What the delete does not remove">
          {DELETE_LIMITS.map((item) => (
            <li key={item}>{item}</li>
          ))}
        </ul>
      </div>
      {deleting && (
        <p className="muted" role="status">
          {DELETING_TEXT}
        </p>
      )}
      <LateLine late={write.late} />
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
        {phase !== "deleted" && closed && (
          <button
            type="button"
            className="room-actions-danger"
            aria-disabled={deleting || actionsOff.off}
            aria-describedby={actionsOff.noteId}
            onClick={() => void run()}
          >
            {deleting ? "Deleting…" : "Delete room"}
          </button>
        )}
        {/* Not `disabled` while busy: a disabled control loses the focus. */}
        <button
          ref={cancelButton}
          type="button"
          aria-disabled={busy}
          onClick={() => {
            if (!busy) onClose();
          }}
        >
          {phase === "deleted" ? "Close" : "Cancel"}
        </button>
      </div>
      {phase !== "deleted" && closed && <ActionsOffNote state={actionsOff} />}
    </Modal>
  );
}
