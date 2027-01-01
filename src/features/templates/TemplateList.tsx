// The list of room templates (PRD 11.4; docs/design-m2.md, sections 10 and
// 11.5): start a room from a template, or delete a template. The New room
// wizard shows it. #665: the computer also writes a template to a file
// (Export template…, docs/design-template-files.md, section 11).
//
// The phone form (docs/design-phone.md, section 14.2, "Templates"; phone
// issue 3.3): a list with a menu for each template. The menu is a sheet with
// Use and Delete, and the question of Delete. A write keeps its page and its
// sheet for at most 30 s (`usePageWrite`).

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { Modal } from "../roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { pathText } from "../roomSettings/RoomActions";
import "./templates.css";
import "./templates.phone.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

/** The phone: why Back waits while a template is deleted. Use is a read: it keeps nothing. */
export const TEMPLATE_DELETE_REASON = pageWriteReason("Deleting the template.");

export type TemplateListProps = {
  templates: readonly TemplateSummary[];
  /** Fills the wizard from the template. Rejects with a `CoreError`. */
  onUse: (id: string) => Promise<void>;
  /** Deletes the template. Rejects with a `CoreError`. */
  onDelete: (id: string) => Promise<void>;
  /**
   * #665: writes the template to a file; the core opens the save panel.
   * `null`: the user cancelled. Absent: no Export button (the phone).
   */
  onExport?: ((id: string) => Promise<ExportReceipt | null>) | undefined;
};

export function TemplateList(props: TemplateListProps): JSX.Element {
  if (props.templates.length === 0) {
    return <p className="muted">No templates yet. Save a room as a template to use it again.</p>;
  }
  return (
    <ul className="templates-list">
      {props.templates.map((template) => (
        <TemplateRow
          key={template.id}
          template={template}
          onUse={props.onUse}
          onDelete={props.onDelete}
          onExport={props.onExport}
        />
      ))}
    </ul>
  );
}

type Action = "use" | "delete" | "export";

/** The start of the text of a failed action. */
const FAILED_TEXT: Record<Action, string> = {
  use: "The template could not be read: ",
  delete: "The template was not deleted: ",
  export: "The template was not exported: ",
};

function TemplateRow(props: {
  template: TemplateSummary;
  onUse: (id: string) => Promise<void>;
  onDelete: (id: string) => Promise<void>;
  onExport?: ((id: string) => Promise<ExportReceipt | null>) | undefined;
}): JSX.Element {
  const { template } = props;
  const id = useId();
  const [busy, setBusy] = useState<Action | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<{ action: Action; error: CoreError } | null>(null);
  const [exported, setExported] = useState<ExportReceipt | null>(null);
  const confirmButton = useRef<HTMLButtonElement>(null);
  const deleteButton = useRef<HTMLButtonElement>(null);
  // Design 12 (issue #632): the delete is off while the phone has no connection.
  const actionsOff = useActionsOff();
  const opened = useRef(false);
  const phone = platform.form === "phone";
  const [menuOpen, setMenuOpen] = useState(false);
  const menuButton = useRef<HTMLButtonElement>(null);
  const useButton = useRef<HTMLButtonElement>(null);
  const write = usePageWrite(busy === "delete", TEMPLATE_DELETE_REASON, {
    key: `template-delete:${template.id}`,
    what: `The template ${template.name} was not deleted`,
  });
  const closeMenu = (): void => {
    // After the time limit of the delete: the user leaves the sheet, and the delete goes on.
    if (write.late) write.leave();
    setMenuOpen(false);
    setConfirming(false);
  };

  useEffect(() => {
    if (confirming) {
      opened.current = true;
      confirmButton.current?.focus();
    } else if (opened.current) {
      // The Cancel of the question: back to Delete.
      opened.current = false;
      deleteButton.current?.focus();
    }
  }, [confirming]);

  async function exportFile(
    onExport: (id: string) => Promise<ExportReceipt | null>,
  ): Promise<void> {
    setBusy("export");
    setError(null);
    setExported(null);
    try {
      setExported(await onExport(template.id));
    } catch (reason: unknown) {
      setError({ action: "export", error: toCoreError(reason) });
    } finally {
      setBusy(null);
    }
  }

  async function run(action: "use" | "delete"): Promise<void> {
    setBusy(action);
    setError(null);
    try {
      await (action === "use" ? props.onUse(template.id) : props.onDelete(template.id));
      if (action === "delete") write.succeeded();
      // A sheet that the user opened again after the limit stays (review of PR #608, P1-C).
      if (action === "delete" && write.gone()) return;
      setConfirming(false);
      setMenuOpen(false);
    } catch (reason: unknown) {
      setError({ action, error: toCoreError(reason) });
      if (action === "delete") write.failed(reason);
    } finally {
      setBusy(null);
    }
  }

  const agents = template.agentCount === 1 ? "1 agent" : `${template.agentCount} agents`;
  const errorLine = error !== null && (
    <p className="field-error templates-error" role="alert">
      {FAILED_TEXT[error.action]}
      {errorText(error.error)}
    </p>
  );
  if (phone) {
    return (
      <li className="templates-row" aria-labelledby={`${id}-name`}>
        <div className="templates-row-main">
          <span className="templates-name templates-untrusted" id={`${id}-name`}>
            {template.name}
          </span>{" "}
          <span className="muted">({agents})</span>
          {template.brief.length > 0 && (
            <p className="templates-brief muted templates-untrusted">{template.brief}</p>
          )}
        </div>
        <button
          type="button"
          ref={menuButton}
          className="templates-menu-button"
          aria-haspopup="dialog"
          aria-describedby={`${id}-name`}
          onClick={() => {
            setError(null);
            setConfirming(false);
            setMenuOpen(true);
          }}
        >
          Menu
        </button>
        {!menuOpen && errorLine}
        {menuOpen && (
          <Modal
            titleId={`${id}-menu-title`}
            initialFocus={useButton}
            returnFocus={[menuButton]}
            busy={write.holding}
            className="templates-menu"
            onClose={closeMenu}
          >
            <h2 id={`${id}-menu-title`} className="templates-untrusted">
              {template.name}
            </h2>
            {confirming ? (
              <fieldset
                className="templates-confirm"
                aria-label={`Delete the template ${template.name}`}
              >
                <p>
                  Delete the template <span className="templates-untrusted">{template.name}</span>?
                  You cannot undo this.
                </p>
                <button
                  type="button"
                  ref={confirmButton}
                  disabled={busy !== null || actionsOff.off}
                  aria-describedby={actionsOff.noteId}
                  onClick={() => void run("delete")}
                >
                  {busy === "delete" ? "Deleting…" : "Delete the template"}
                </button>{" "}
                {/* After the time limit of the delete, Cancel closes the sheet
                    (review of PR #608, P1-B: iOS has no back gesture). */}
                <button
                  type="button"
                  disabled={write.holding}
                  onClick={write.late ? closeMenu : () => setConfirming(false)}
                >
                  Cancel
                </button>
                <ActionsOffNote state={actionsOff} />
              </fieldset>
            ) : (
              <div className="templates-menu-actions">
                <button
                  type="button"
                  ref={useButton}
                  disabled={busy !== null}
                  onClick={() => {
                    // A read: the sheet closes first, and the row shows a failure.
                    setMenuOpen(false);
                    void run("use");
                  }}
                >
                  {busy === "use" ? "Reading…" : "Use"}
                </button>
                <button
                  type="button"
                  ref={deleteButton}
                  disabled={busy !== null}
                  onClick={() => setConfirming(true)}
                >
                  Delete
                </button>
                <button type="button" disabled={write.holding} onClick={closeMenu}>
                  Close
                </button>
              </div>
            )}
            {errorLine}
            {write.late && (
              <p className="hint" role="status">
                {PAGE_WRITE_LATE_TEXT}
              </p>
            )}
          </Modal>
        )}
      </li>
    );
  }
  return (
    <li className="templates-row" aria-labelledby={`${id}-name`}>
      <div className="templates-row-main">
        <span className="templates-name templates-untrusted" id={`${id}-name`}>
          {template.name}
        </span>{" "}
        <span className="muted">({agents})</span>
        {template.brief.length > 0 && (
          <p className="templates-brief muted templates-untrusted">{template.brief}</p>
        )}
      </div>
      <div className="templates-actions">
        <button
          type="button"
          disabled={busy !== null}
          aria-describedby={`${id}-name`}
          onClick={() => void run("use")}
        >
          {busy === "use" ? "Reading…" : "Use"}
        </button>
        {props.onExport !== undefined && (
          <button
            type="button"
            disabled={busy !== null}
            aria-describedby={`${id}-name`}
            onClick={() => {
              const onExport = props.onExport;
              if (onExport !== undefined) void exportFile(onExport);
            }}
          >
            {busy === "export" ? "Exporting…" : "Export template…"}
          </button>
        )}
        <button
          type="button"
          ref={deleteButton}
          disabled={busy !== null || confirming}
          aria-describedby={`${id}-name`}
          onClick={() => setConfirming(true)}
        >
          Delete
        </button>
      </div>
      {exported !== null && (
        <p className="hint" role="status">
          The template was exported to{" "}
          <bdi className="templates-untrusted" dir="ltr">
            {pathText(exported.path)}
          </bdi>
          .
        </p>
      )}
      {confirming && (
        <fieldset className="templates-confirm" aria-label={`Delete the template ${template.name}`}>
          <p>
            Delete the template <span className="templates-untrusted">{template.name}</span>? You
            cannot undo this.
          </p>
          <button
            type="button"
            ref={confirmButton}
            disabled={busy !== null}
            onClick={() => void run("delete")}
          >
            {busy === "delete" ? "Deleting…" : "Delete the template"}
          </button>{" "}
          <button type="button" disabled={busy !== null} onClick={() => setConfirming(false)}>
            Cancel
          </button>
        </fieldset>
      )}
      {errorLine}
    </li>
  );
}
