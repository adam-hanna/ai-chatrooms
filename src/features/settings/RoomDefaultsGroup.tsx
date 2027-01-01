// The settings group "Defaults for new rooms" (PRD 7.5, 11.8;
// docs/design-m4.md, sections 9 and 14.3; docs/design-m5.md, section 15.6):
// the guardrail limits with the ranges of the room settings dialog, and the
// fields, labels and hints of that dialog (`ROOM_SETTING_FIELDS`), with the
// two M5 limits. The New room wizard fills the
// guardrails of a new room with them. A change does not change a room that
// exists.
//
// Two screens (docs/design-phone.md, section 11.2; phone issue 1.3): new
// defaults from the core replace a form with no change. A form with a change
// keeps its text and shows "This changed while this form was open.".

import { type FormEvent, type JSX, useId, useState } from "react";
import type { RoomSettings } from "../../bindings/RoomSettings";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { checkSettings, ROOM_SETTING_FIELDS, sameDraft, settingsDraft } from "../roomSettings/form";
import { GuardrailField } from "../roomSettings/GuardrailField";
import { LateLine } from "../roomSettings/LateLine";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import type { SettingsDraft } from "../wizard/draft";
import { ChangedLine } from "./ChangedLine";
import "./settings.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";

/** The phone: why Back waits while the group saves. */
export const ROOM_DEFAULTS_REASON = pageWriteReason("Saving the defaults for new rooms.");

export type RoomDefaultsGroupProps = {
  defaults: RoomSettings;
  /** Rejects with a `CoreError`. */
  onSave(next: RoomSettings): Promise<void>;
};

export function RoomDefaultsGroup(props: RoomDefaultsGroupProps): JSX.Element {
  const id = useId();
  const current = settingsDraft(props.defaults);
  const [draft, setDraft] = useState<SettingsDraft>(current);
  /** The values that the form loaded. */
  const [base, setBase] = useState<SettingsDraft>(current);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const write = usePageWrite(busy, ROOM_DEFAULTS_REASON, {
    key: "settings:room-defaults",
    what: "The defaults for new rooms were not saved",
  });
  const [failure, setFailure] = useState<CoreError | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const dirty = !sameDraft(draft, base);

  // New defaults from the core (a save, another screen, a resync) replace a
  // form with no change, and a form that has the same values. A form with
  // another change keeps its text.
  const [seen, setSeen] = useState(props.defaults);
  if (seen !== props.defaults) {
    setSeen(props.defaults);
    if (sameDraft(draft, base)) setDraft(current);
    if (sameDraft(draft, base) || sameDraft(draft, current)) setBase(current);
  }
  const changedElsewhere = dirty && !sameDraft(base, current);
  const takeNewValues = () => {
    setDraft(current);
    setBase(current);
    setChecked(false);
    setFailure(null);
    setStatus(null);
  };

  const found = checkSettings(draft);
  const errors = checked ? found.errors : {};

  // Design 12 (issue #632): the write is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (busy || actionsOff.off) return;
    setChecked(true);
    setFailure(null);
    setStatus(null);
    if (found.settings === null) {
      const first = ROOM_SETTING_FIELDS.find((field) => found.errors[field.key] !== undefined);
      if (first !== undefined) document.getElementById(`${id}-${first.key}`)?.focus();
      return;
    }
    setBusy(true);
    try {
      await props.onSave(found.settings);
      write.succeeded();
      setStatus("The defaults are saved. They apply to each new room.");
      setChecked(false);
    } catch (reason: unknown) {
      setFailure(toCoreError(reason));
      write.failed(reason);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <form noValidate onSubmit={(event) => void submit(event)}>
        <fieldset className="settings-group" disabled={busy}>
          <legend>Defaults for new rooms</legend>
          <p className="hint">
            The New room wizard fills the guardrails of each new room with these values. You can
            change them for one room. A change here does not change a room that exists.
          </p>
          <div className="settings-grid">
            {ROOM_SETTING_FIELDS.map((field) => (
              <GuardrailField
                key={field.key}
                field={field}
                fieldId={`${id}-${field.key}`}
                className="settings-field"
                draft={draft}
                error={errors[field.key]}
                onChange={(next) => {
                  setDraft(next);
                  setStatus(null);
                }}
              />
            ))}
          </div>
          {changedElsewhere && <ChangedLine onUse={takeNewValues} />}
          <div className="settings-actions">
            <button
              type="submit"
              className="primary"
              disabled={!dirty || actionsOff.off}
              aria-describedby={actionsOff.noteId}
            >
              {busy ? "Saving…" : "Save"}
            </button>
            <button type="button" disabled={!dirty} onClick={takeNewValues}>
              Undo changes
            </button>
          </div>
          <ActionsOffNote state={actionsOff} />
        </fieldset>
      </form>
      <LateLine late={write.late} />
      <div aria-live="polite">{status !== null && <p className="hint">{status}</p>}</div>
      {failure !== null && (
        <p className="field-error" role="alert">
          The defaults were not saved: {errorText(failure)}
        </p>
      )}
    </>
  );
}
