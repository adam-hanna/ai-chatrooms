// The dialog "Update" (docs/design-updater.md, sections 9.1 and 9.2). It
// shows the state of the core (`UpdateStatus`) with the texts and the
// buttons of `updateText.ts`, and sends the action of each button. It uses
// the modal of the room actions: the focus stays in the dialog, Escape
// closes it, and the focus goes back to the control that opened it.

import { type JSX, type RefObject, useEffect, useId, useRef, useState } from "react";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { Modal } from "../roomSettings/Modal";
import type { UpdateApi } from "./api";
import type { UpdateFacts } from "./facts";
import {
  type DialogView,
  dialogView,
  type UpdateButton,
  type UpdateButtonAction,
  type UpdateLine,
  WAITS_FOR_APPROVAL,
} from "./updateText";
import "../roomSettings/roomSettings.css";
import "./update.css";

export type UpdateDialogProps = {
  status: UpdateStatus;
  facts: UpdateFacts;
  api: UpdateApi;
  /** The controls that get the focus back when the dialog closes. */
  returnFocus: RefObject<HTMLElement | null>[];
  onClose: () => void;
};

/** The buttons that close the dialog after their call succeeds. */
const CLOSE_AFTER: ReadonlySet<UpdateButtonAction> = new Set(["skip", "cancel"]);

/**
 * The button that takes the focus: the first button of the row (in bold in
 * section 9.2), else Close or Later. So Enter never restarts the app or
 * cancels a step when the row has no first button.
 */
function focusTarget(view: DialogView): UpdateButton | undefined {
  return (
    view.buttons.find((item) => item.primary) ??
    view.buttons.find((item) => item.action === "close" || item.action === "later") ??
    view.buttons[0]
  );
}

export function UpdateDialog(props: UpdateDialogProps): JSX.Element | null {
  const id = useId();
  const content = useRef<HTMLDivElement>(null);
  const initial = useRef<HTMLButtonElement>(null);
  const [running, setRunning] = useState<UpdateButtonAction | null>(null);
  const [error, setError] = useState<CoreError | null>(null);
  const view = dialogView(props.status, props.facts);
  const row = view?.row ?? null;

  // A new row can remove the button with the focus: give the focus to the
  // button of the new row.
  useEffect(() => {
    if (row === null) return;
    const box = content.current?.closest('[role="dialog"]');
    if (box instanceof HTMLElement && !box.contains(document.activeElement)) {
      initial.current?.focus();
    }
    setError(null);
  }, [row]);

  if (view === null) {
    // `Installing` and `Broken` show a page that covers the window.
    return null;
  }
  const target = focusTarget(view);

  async function act(action: UpdateButtonAction): Promise<void> {
    if (running !== null) return;
    if (action === "close" || action === "later") {
      props.onClose();
      return;
    }
    setRunning(action);
    setError(null);
    try {
      await call(action);
      if (CLOSE_AFTER.has(action)) {
        props.onClose();
      }
    } catch (reason: unknown) {
      setError(toCoreError(reason));
    } finally {
      setRunning(null);
    }
  }

  function call(action: UpdateButtonAction): Promise<void> {
    const api = props.api;
    switch (action) {
      case "update":
      case "try_again":
        return api.startUpdate();
      case "release_page":
        return api.openReleasePage();
      case "skip":
        return props.status.offer === null
          ? Promise.resolve()
          : api.skipUpdate(props.status.offer.version);
      case "cancel":
        return api.cancelUpdate();
      case "restart_now":
        return api.confirmUpdate("now");
      case "restart_when_idle":
        return api.confirmUpdate("when_idle");
      case "later":
      case "close":
        return Promise.resolve();
    }
  }

  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-text`}
      initialFocus={initial}
      returnFocus={props.returnFocus}
      busy={running !== null}
      className="update-dialog"
      onClose={props.onClose}
    >
      <div ref={content} className="update-dialog-content" data-row={view.row}>
        <h2 id={`${id}-title`}>{view.title}</h2>
        {view.date !== null && <p className="muted">{view.date}</p>}
        <div id={`${id}-text`} className="update-lines">
          {view.lines.map((line) => (
            <Line key={lineKey(line)} line={line} />
          ))}
        </div>
        {view.notes !== null && (
          // biome-ignore lint/a11y/noNoninteractiveTabindex: the notes scroll, and a keyboard user must reach them.
          <section className="update-notes" aria-label="Release notes" tabIndex={0}>
            {view.notes}
          </section>
        )}
        {view.working !== null && (
          <ul className="update-working">
            {view.working.map((item) => (
              <li key={item.key}>
                <bdi>{item.member}</bdi> in <bdi>{item.room}</bdi>
                {item.waitsForApproval && `, ${WAITS_FOR_APPROVAL}`}
              </li>
            ))}
          </ul>
        )}
        {view.after.length > 0 && (
          <div className="update-lines">
            {view.after.map((line) => (
              <Line key={lineKey(line)} line={line} />
            ))}
          </div>
        )}
        {error !== null && (
          <p className="field-error" role="alert">
            The action failed: {errorText(error)}
          </p>
        )}
        <div className="room-actions-dialog-buttons">
          {view.buttons.map((item) => (
            <button
              key={item.action}
              ref={item === target ? initial : undefined}
              type="button"
              className={item.primary ? "primary" : undefined}
              aria-disabled={running !== null}
              onClick={() => void act(item.action)}
            >
              {running === item.action ? `${item.label}…` : item.label}
            </button>
          ))}
        </div>
      </div>
    </Modal>
  );
}

/** The lines of one row differ from each other, so the text is the key. */
function lineKey(line: UpdateLine): string {
  return line.kind === "text" ? `text:${line.text}` : `path:${line.path}`;
}

function Line(props: { line: UpdateLine }): JSX.Element {
  const line = props.line;
  if (line.kind === "path") {
    return (
      <p>
        <bdi className="update-path" dir="ltr">
          {shortenHome(line.path)}
        </bdi>
      </p>
    );
  }
  return <p>{line.text}</p>;
}
