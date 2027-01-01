import { type JSX, useEffect, useRef, useState } from "react";
import type { RoomAction } from "../../bindings/RoomAction";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

export type RoomControlsProps = {
  room: RoomSummary;
  settingsOpen: boolean;
  /** Pauses, resumes, closes or reopens the room. Rejects with a `CoreError`. */
  onAction: (action: RoomAction) => Promise<void>;
  onToggleSettings: () => void;
};

/** The text of the confirmation of Close (PRD F7: Close keeps each session; Reopen resumes it). */
export const CLOSE_CONFIRM_TEXT =
  "Close this room? Each agent stops. Its session stays, and Reopen resumes it.";

/**
 * The controls of the room header (PRD F7; docs/design-m2.md, sections 5.6
 * and 11.4): Pause or Resume, Close with a confirmation, Reopen for a closed
 * room, and Room settings. Each action shows its error near the controls.
 * The core decides each state change and sends it as `room://changed`.
 */
export function RoomControls(props: RoomControlsProps): JSX.Element {
  const { room } = props;
  const [busy, setBusy] = useState<RoomAction | null>(null);
  const [error, setError] = useState<CoreError | null>(null);
  const [confirming, setConfirming] = useState(false);
  const confirmButton = useRef<HTMLButtonElement>(null);
  // Design 12 (issue #632): each state change is off with no connection. Close
  // only opens the question, so it stays on; "Close the room" is off.
  const actionsOff = useActionsOff();

  // A closed room has no question: the core can close the room meanwhile (an
  // accepted close proposal). Then Reopen does not bring the question back.
  useEffect(() => {
    if (room.state === "closed") {
      setConfirming(false);
    }
  }, [room.state]);

  // The question replaces the click on Close: move the focus to its answer.
  useEffect(() => {
    if (confirming) {
      confirmButton.current?.focus();
    }
  }, [confirming]);

  async function run(action: RoomAction): Promise<void> {
    if (actionsOff.off) return;
    setBusy(action);
    setError(null);
    try {
      await props.onAction(action);
      setConfirming(false);
    } catch (reason: unknown) {
      setError(toCoreError(reason));
    } finally {
      setBusy(null);
    }
  }

  const disabled = busy !== null;
  const open = room.state !== "closed";

  return (
    <div className="room-controls">
      {/* biome-ignore lint/a11y/useSemanticElements: a group of buttons with a name, not a form. */}
      <div className="room-controls-buttons" role="group" aria-label="Room controls">
        {room.state === "running" && (
          <button
            type="button"
            disabled={disabled || actionsOff.off}
            aria-describedby={actionsOff.noteId}
            onClick={() => void run("pause")}
          >
            Pause
          </button>
        )}
        {room.state === "paused" && (
          <button
            type="button"
            disabled={disabled || actionsOff.off}
            aria-describedby={actionsOff.noteId}
            onClick={() => void run("resume")}
          >
            Resume
          </button>
        )}
        {open && (
          <button
            type="button"
            disabled={disabled || confirming}
            onClick={() => {
              setError(null);
              setConfirming(true);
            }}
          >
            Close
          </button>
        )}
        {room.state === "closed" && (
          <button
            type="button"
            disabled={disabled || actionsOff.off}
            aria-describedby={actionsOff.noteId}
            onClick={() => void run("reopen")}
          >
            Reopen
          </button>
        )}
        {open && (
          <button type="button" aria-expanded={props.settingsOpen} onClick={props.onToggleSettings}>
            Room settings
          </button>
        )}
      </div>
      {/* One sentence: under the buttons, or in the question while it shows. */}
      {!(open && confirming) && <ActionsOffNote state={actionsOff} />}
      {open && confirming && (
        <section className="room-close-confirm" aria-label="Close the room">
          <p>{CLOSE_CONFIRM_TEXT}</p>
          <button
            ref={confirmButton}
            type="button"
            disabled={disabled}
            // The focus stays on the answer when the link breaks; `run` checks it.
            aria-disabled={actionsOff.off || undefined}
            aria-describedby={actionsOff.noteId}
            onClick={() => void run("close")}
          >
            Close the room
          </button>{" "}
          <button type="button" disabled={disabled} onClick={() => setConfirming(false)}>
            Cancel
          </button>
          <ActionsOffNote state={actionsOff} />
        </section>
      )}
      {error !== null && (
        <p className="field-error room-controls-error" role="alert">
          {errorText(error)}
        </p>
      )}
    </div>
  );
}
