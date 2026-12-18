// The settings group "Defaults for new rooms" (PRD 7.5, 11.8;
// docs/design-m4.md, sections 9 and 14.3; docs/design-m5.md, section 15.6):
// the guardrail limits with the ranges of the room settings dialog, and the
// fields, labels and hints of that dialog (`ROOM_SETTING_FIELDS`), with the
// two M5 limits. The New room wizard fills the
// guardrails of a new room with them. A change does not change a room that
// exists.

import { type FormEvent, type JSX, useId, useState } from "react";
import type { RoomSettings } from "../../bindings/RoomSettings";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { checkSettings, ROOM_SETTING_FIELDS } from "../roomSettings/form";
import { SETTINGS_LIMITS } from "../roomSettings/limits";
import { type SettingsDraft, settingsDraft } from "../wizard/draft";
import "./settings.css";

export type RoomDefaultsGroupProps = {
  defaults: RoomSettings;
  /** Rejects with a `CoreError`. */
  onSave(next: RoomSettings): Promise<void>;
};

function sameDraft(a: SettingsDraft, b: SettingsDraft): boolean {
  return ROOM_SETTING_FIELDS.every((field) => a[field.key].trim() === b[field.key].trim());
}

export function RoomDefaultsGroup(props: RoomDefaultsGroupProps): JSX.Element {
  const id = useId();
  const saved = settingsDraft(props.defaults);
  const [draft, setDraft] = useState<SettingsDraft>(saved);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<CoreError | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const dirty = !sameDraft(draft, saved);

  // New defaults from the core (a save, a resync) replace a form with no change.
  const [seen, setSeen] = useState(props.defaults);
  if (seen !== props.defaults) {
    setSeen(props.defaults);
    if (sameDraft(draft, settingsDraft(seen))) setDraft(settingsDraft(props.defaults));
  }

  const found = checkSettings(draft);
  const errors = checked ? found.errors : {};

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (busy) return;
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
      setStatus("The defaults are saved. They apply to each new room.");
      setChecked(false);
    } catch (reason: unknown) {
      setFailure(toCoreError(reason));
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
            {ROOM_SETTING_FIELDS.map((field) => {
              const fieldError = errors[field.key];
              const range = SETTINGS_LIMITS[field.key];
              const fieldId = `${id}-${field.key}`;
              return (
                <div className="settings-field" key={field.key}>
                  <label htmlFor={fieldId}>{field.label}</label>
                  <input
                    id={fieldId}
                    // Text, as in the room settings dialog: an empty turn
                    // budget means "no budget", and the check refuses a typo.
                    type="text"
                    inputMode="numeric"
                    autoComplete="off"
                    value={draft[field.key]}
                    aria-invalid={fieldError !== undefined}
                    aria-describedby={`${fieldId}-hint${fieldError !== undefined ? ` ${fieldId}-error` : ""}`}
                    onChange={(event) => {
                      const value = event.target.value;
                      setDraft((current) => ({ ...current, [field.key]: value }));
                      setStatus(null);
                    }}
                  />
                  <p className="hint" id={`${fieldId}-hint`}>
                    {field.hint} {range.min} to {range.max}.
                  </p>
                  {fieldError !== undefined && (
                    <p className="field-error" id={`${fieldId}-error`}>
                      {fieldError}
                    </p>
                  )}
                </div>
              );
            })}
          </div>
          <div className="settings-actions">
            <button type="submit" className="primary" disabled={!dirty}>
              {busy ? "Saving…" : "Save"}
            </button>
            <button
              type="button"
              disabled={!dirty}
              onClick={() => {
                setDraft(saved);
                setChecked(false);
                setFailure(null);
              }}
            >
              Undo changes
            </button>
          </div>
        </fieldset>
      </form>
      <div aria-live="polite">{status !== null && <p className="hint">{status}</p>}</div>
      {failure !== null && (
        <p className="field-error" role="alert">
          The defaults were not saved: {errorText(failure)}
        </p>
      )}
    </>
  );
}
