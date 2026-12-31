// The Save as template dialog (PRD 11.4; docs/design-m2.md, sections 10 and
// 11.5). The New room wizard and the members panel use it. A name that
// exists asks to replace that template.
//
// The phone form (docs/design-phone.md, section 14.2, "Dialogs"; phone issue
// 3.3): the same dialog is a sheet (`Modal`). The save keeps its page and its
// sheet for at most 30 s (`usePageWrite`).

import { type FormEvent, type JSX, useEffect, useId, useRef, useState } from "react";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { Modal } from "../roomSettings/Modal";
import { PAGE_WRITE_LATE_TEXT, pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import "./templates.css";
import "./templates.phone.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

/** The phone: why Back waits while a template is saved. */
export const SAVE_TEMPLATE_REASON = pageWriteReason("Saving the template.");

export type SaveTemplateDialogProps = {
  /** The name that the field starts with, for example the room name. */
  initialName: string;
  /** The names of the templates that exist. */
  existingNames: readonly string[];
  /** Saves the template. Rejects with a `CoreError`. */
  onSave: (name: string, replace: boolean) => Promise<void>;
  /**
   * Closes the dialog. The dialog calls it after a save, and for Cancel and
   * the Escape key. The parent moves the focus back to the control that
   * opened the dialog.
   */
  onClose: () => void;
};

/**
 * The key of a template name: the fold of the core (`fold_case` in
 * `store/templates.rs`, upper case then lower case), so that "Maß" and
 * "MASS" are one name. The core is the authority.
 */
export function templateNameKey(name: string): string {
  return name.trim().toUpperCase().toLowerCase();
}

/** The name of the template that has the same key as `name`, or `undefined`. */
export function existingTemplateName(
  name: string,
  existingNames: readonly string[],
): string | undefined {
  const key = templateNameKey(name);
  return existingNames.find((other) => templateNameKey(other) === key);
}

export function SaveTemplateDialog(props: SaveTemplateDialogProps): JSX.Element {
  const id = useId();
  const [name, setName] = useState(props.initialName);
  const [replacing, setReplacing] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [checked, setChecked] = useState(false);
  const [error, setError] = useState<CoreError | null>(null);
  const nameField = useRef<HTMLInputElement>(null);
  const firstFocus = useRef(true);
  const replaceButton = useRef<HTMLButtonElement>(null);
  const write = usePageWrite(saving, SAVE_TEMPLATE_REASON, {
    key: `template-save:${templateNameKey(name)}`,
    what: `The template ${name.trim()} was not saved`,
  });

  useEffect(() => {
    nameField.current?.focus();
  }, []);
  useEffect(() => {
    if (replacing !== null) {
      replaceButton.current?.focus();
    } else if (!firstFocus.current) {
      // The Cancel of the replace question: back to the name.
      nameField.current?.focus();
    }
    firstFocus.current = false;
  }, [replacing]);

  const empty = name.trim().length === 0;
  const nameError = checked && empty ? "Enter a template name." : null;

  async function save(replace: boolean): Promise<void> {
    setSaving(true);
    setError(null);
    try {
      await props.onSave(name.trim(), replace);
      write.succeeded();
      // After the limit the user can close the sheet first (the phone).
      if (!write.gone()) props.onClose();
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setSaving(false);
      write.failed(reason);
    }
  }

  // Design 12 (issue #632): the write is off while the phone has no connection.
  const actionsOff = useActionsOff();
  function submit(event: FormEvent<HTMLFormElement>): void {
    event.preventDefault();
    if (saving || actionsOff.off) return;
    setChecked(true);
    if (empty) {
      nameField.current?.focus();
      return;
    }
    const existing = existingTemplateName(name, props.existingNames);
    if (existing !== undefined) {
      setReplacing(existing);
      return;
    }
    void save(false);
  }

  const content = (
    <>
      <h2 id={`${id}-title`}>Save as template</h2>
      <form noValidate onSubmit={submit}>
        <fieldset className="templates-plain" disabled={saving}>
          <label htmlFor={`${id}-name`}>Template name</label>
          <input
            id={`${id}-name`}
            ref={nameField}
            type="text"
            autoComplete="off"
            value={name}
            aria-invalid={nameError !== null}
            aria-describedby={nameError !== null ? `${id}-name-error` : undefined}
            onChange={(event) => {
              setName(event.target.value);
              setReplacing(null);
            }}
          />
          {nameError !== null && (
            <p className="field-error" id={`${id}-name-error`}>
              {nameError}
            </p>
          )}
        </fieldset>
        {/* Out of the fieldset: after the time limit of the save, Cancel
            closes the sheet (the phone; review of PR #608, P1-B). */}
        {replacing === null && (
          <>
            <div className="templates-dialog-actions">
              <button
                type="submit"
                className="primary"
                disabled={saving || actionsOff.off}
                aria-describedby={actionsOff.noteId}
              >
                {saving ? "Saving…" : "Save"}
              </button>
              <button type="button" disabled={write.holding} onClick={props.onClose}>
                Cancel
              </button>
            </div>
            <ActionsOffNote state={actionsOff} />
          </>
        )}
      </form>
      {replacing !== null && (
        <fieldset className="templates-confirm" aria-label="Replace the template">
          <p>
            A template with the name <span className="templates-untrusted">{replacing}</span>{" "}
            exists. Replace it?
          </p>
          <button
            type="button"
            ref={replaceButton}
            disabled={saving}
            // The focus stays on the answer when the link breaks.
            aria-disabled={actionsOff.off || undefined}
            aria-describedby={actionsOff.noteId}
            onClick={() => {
              if (!actionsOff.off) void save(true);
            }}
          >
            {saving ? "Saving…" : "Replace"}
          </button>{" "}
          {/* After the time limit (the phone), the Cancel of the question
              closes the sheet. */}
          <button
            type="button"
            disabled={write.holding}
            onClick={write.late ? props.onClose : () => setReplacing(null)}
          >
            Cancel
          </button>
          <ActionsOffNote state={actionsOff} />
        </fieldset>
      )}
      {error !== null && (
        <p className="field-error" role="alert">
          The template was not saved: {errorText(error)}
        </p>
      )}
      {write.late && (
        <p className="hint" role="status">
          {PAGE_WRITE_LATE_TEXT}
        </p>
      )}
    </>
  );

  if (platform.form === "phone") {
    // The parent moves the focus back to the control that opened the dialog.
    return (
      <Modal
        titleId={`${id}-title`}
        initialFocus={nameField}
        returnFocus={[]}
        busy={write.holding}
        className="templates-sheet"
        onClose={props.onClose}
      >
        {content}
      </Modal>
    );
  }
  return (
    // Not modal: the dialog is a part of the page, and the page stays usable.
    <section
      className="templates-dialog"
      role="dialog"
      aria-modal="false"
      aria-labelledby={`${id}-title`}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !saving) {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      {content}
    </section>
  );
}
