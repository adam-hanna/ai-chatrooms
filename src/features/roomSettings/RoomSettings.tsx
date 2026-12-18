// The room settings: the brief and the guardrails (PRD 7.5, PRD 11.4;
// docs/design-m2.md, sections 5.6, 11.4 and 11.5).

import { type FormEvent, type JSX, useEffect, useId, useRef, useState } from "react";
import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { settingsDraft } from "../wizard/draft";
import { checkSettings, patchOf, ROOM_SETTING_FIELDS } from "./form";
import { SETTINGS_LIMITS } from "./limits";
import "./roomSettings.css";

export type RoomSettingsProps = {
  room: RoomSummary;
  /** Saves the changes. Rejects with a `CoreError`. */
  onSave: (patch: RoomPatch) => Promise<void>;
  /** Closes the settings: after a save, and for Cancel and the Escape key. */
  onClose: () => void;
};

/** The note of a changed brief (docs/design-m2.md, 11.4). */
export const BRIEF_NOTE = "Agents get the new brief with their next turn.";

/**
 * The form of the room settings. It starts with the values of `room` and
 * sends only the parts that changed. A value out of the range of
 * `SETTINGS_LIMITS` shows its error and sends nothing.
 */
export function RoomSettings(props: RoomSettingsProps): JSX.Element {
  const { room } = props;
  const id = useId();
  const [brief, setBrief] = useState(room.brief);
  const [settings, setSettings] = useState(() => settingsDraft(room.settings));
  const [checked, setChecked] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<CoreError | null>(null);
  const briefField = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    briefField.current?.focus();
  }, []);

  const found = checkSettings(settings);
  const errors = checked ? found.errors : {};
  const briefChanged = brief.trim() !== room.brief.trim();

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (saving) return;
    setChecked(true);
    setError(null);
    if (found.settings === null) {
      const first = ROOM_SETTING_FIELDS.find((field) => found.errors[field.key] !== undefined);
      if (first !== undefined) {
        document.getElementById(`${id}-setting-${first.key}`)?.focus();
      }
      return;
    }
    const patch = patchOf(room, brief, found.settings);
    if (patch === null) {
      props.onClose();
      return;
    }
    setSaving(true);
    try {
      await props.onSave(patch);
      props.onClose();
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setSaving(false);
    }
  }

  return (
    <form
      className="room-settings"
      noValidate
      aria-labelledby={`${id}-title`}
      onSubmit={(event) => void submit(event)}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !saving) {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      <h2 id={`${id}-title`}>Room settings</h2>
      <fieldset className="room-settings-plain" disabled={saving}>
        <div className="room-settings-field room-settings-brief">
          <label htmlFor={`${id}-brief`}>Brief</label>
          <textarea
            id={`${id}-brief`}
            ref={briefField}
            rows={4}
            value={brief}
            aria-describedby={briefChanged ? `${id}-brief-note` : undefined}
            onChange={(event) => setBrief(event.target.value)}
          />
          {briefChanged && (
            <p className="hint" id={`${id}-brief-note`}>
              {BRIEF_NOTE}
            </p>
          )}
        </div>
        <h3>Guardrails</h3>
        <div className="room-settings-grid">
          {ROOM_SETTING_FIELDS.map((field) => {
            const fieldError = errors[field.key];
            const range = SETTINGS_LIMITS[field.key];
            const fieldId = `${id}-setting-${field.key}`;
            return (
              <div className="room-settings-field" key={field.key}>
                <label htmlFor={fieldId}>{field.label}</label>
                <input
                  id={fieldId}
                  // Text, not a number field: a number field gives an empty
                  // value for a typo ("5oo"), and an empty turn budget means
                  // "off". `checkSettings` refuses the text (review of PR #259).
                  type="text"
                  inputMode="numeric"
                  autoComplete="off"
                  value={settings[field.key]}
                  aria-invalid={fieldError !== undefined}
                  aria-describedby={`${fieldId}-hint${fieldError !== undefined ? ` ${fieldId}-error` : ""}`}
                  onChange={(event) => {
                    const value = event.target.value;
                    setSettings((current) => ({ ...current, [field.key]: value }));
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
        <div className="room-settings-actions">
          <button type="submit" className="primary">
            {saving ? "Saving…" : "Save"}
          </button>
          <button type="button" onClick={props.onClose}>
            Cancel
          </button>
        </div>
      </fieldset>
      {error !== null && (
        <p className="field-error" role="alert">
          The settings were not saved:{" "}
          <span className="room-settings-untrusted">{errorText(error)}</span>
        </p>
      )}
    </form>
  );
}
