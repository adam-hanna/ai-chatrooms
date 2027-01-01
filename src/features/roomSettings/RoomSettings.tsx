// The room settings: the brief and the guardrails (PRD 7.5, PRD 11.4;
// docs/design-m2.md, sections 5.6, 11.4 and 11.5).
//
// Two screens (docs/design-phone.md, section 11.2; phone issue 1.3): the form
// keeps the values that it loaded (`base`). It sends the brief only when the
// user changed it, and the guardrails only when the user changed one: then
// the current guardrails of the room with the fields that the user changed
// (`mergedSettings`). New values of the room replace a form with no change.
// A form with a change keeps its text and shows "This changed while this form
// was open.".

import { type FormEvent, type JSX, useEffect, useId, useRef, useState } from "react";
import type { RoomPatch } from "../../bindings/RoomPatch";
import type { RoomSettings as Settings } from "../../bindings/RoomSettings";
import type { RoomSummary } from "../../bindings/RoomSummary";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { ChangedLine } from "../settings/ChangedLine";
import {
  checkSettings,
  mergedSettings,
  patchOf,
  ROOM_SETTING_FIELDS,
  sameDraft,
  settingsDraft,
} from "./form";
import { GuardrailField } from "./GuardrailField";
import "./roomSettings.css";
import "./roomSettings.phone.css";
import { ActionsOffNote, useActionsOff } from "../actionsOff/actionsOff";
import { LateLine } from "./LateLine";
import { pageWriteReason, usePageWrite } from "./pageWrite";

/** The phone: why Back waits while the room settings save. */
export const ROOM_SETTINGS_REASON = pageWriteReason("Saving the room settings.");

export type RoomSettingsProps = {
  room: RoomSummary;
  /** Saves the changes. Rejects with a `CoreError`. */
  onSave: (patch: RoomPatch) => Promise<void>;
  /** Closes the settings: after a save, and for Cancel and the Escape key. */
  onClose: () => void;
};

/** The note of a changed brief (docs/design-m2.md, 11.4). */
export const BRIEF_NOTE = "Agents get the new brief with their next turn.";

/** The brief and the guardrails of a room. */
type Loaded = { brief: string; settings: Settings };

function loadedOf(room: RoomSummary): Loaded {
  return { brief: room.brief, settings: room.settings };
}

/** The values of `Loaded` as one text: a new room object with the same values is no change. */
function keyOf(loaded: Loaded): string {
  return JSON.stringify([loaded.brief, loaded.settings]);
}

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
  /** The values that the form loaded: the save sends only the parts that differ from them. */
  const [base, setBase] = useState<Loaded>(() => loadedOf(room));
  const [checked, setChecked] = useState(false);
  const [saving, setSaving] = useState(false);
  // The phone: the page of the room waits for the save, at most 30 s.
  const write = usePageWrite(saving, ROOM_SETTINGS_REASON, {
    key: `room-settings:${room.id}`,
    what: `The settings of the room ${room.name} were not saved`,
    roomId: room.id,
  });
  const [error, setError] = useState<CoreError | null>(null);
  const briefField = useRef<HTMLTextAreaElement>(null);

  const current = loadedOf(room);
  const same = (a: Loaded) =>
    brief.trim() === a.brief.trim() && sameDraft(settings, settingsDraft(a.settings));
  const dirty = !same(base);
  // New values of the room (another screen, a resync) replace a form with no
  // change, and a form that has the same values.
  const [seen, setSeen] = useState(() => keyOf(current));
  if (seen !== keyOf(current)) {
    setSeen(keyOf(current));
    if (!dirty) {
      setBrief(current.brief);
      setSettings(settingsDraft(current.settings));
    }
    if (!dirty || same(current)) setBase(current);
  }
  const changedElsewhere = dirty && keyOf(base) !== keyOf(current);
  const takeNewValues = () => {
    setBrief(current.brief);
    setSettings(settingsDraft(current.settings));
    setBase(current);
    setChecked(false);
    setError(null);
  };

  useEffect(() => {
    // The phone: the form is a page, and its heading takes the focus (the
    // shell). A field with the focus would open the keyboard at once.
    if (platform.form === "phone") return;
    briefField.current?.focus();
  }, []);

  const found = checkSettings(settings);
  const errors = checked ? found.errors : {};
  const briefChanged = brief.trim() !== base.brief.trim();

  // Design 12 (issue #632): the write is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (saving || actionsOff.off) return;
    setChecked(true);
    setError(null);
    if (found.settings === null) {
      const first = ROOM_SETTING_FIELDS.find((field) => found.errors[field.key] !== undefined);
      if (first !== undefined) {
        document.getElementById(`${id}-setting-${first.key}`)?.focus();
      }
      return;
    }
    const patch = patchOf(
      base,
      brief,
      mergedSettings(base.settings, current.settings, found.settings),
    );
    if (patch === null) {
      props.onClose();
      return;
    }
    setSaving(true);
    try {
      await props.onSave(patch);
      write.succeeded();
      // The form ends its hold of the page also when the caller keeps it.
      setSaving(false);
      if (!write.gone()) props.onClose();
    } catch (reason: unknown) {
      setError(toCoreError(reason));
      setSaving(false);
      write.failed(reason);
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
          {ROOM_SETTING_FIELDS.map((field) => (
            <GuardrailField
              key={field.key}
              field={field}
              fieldId={`${id}-setting-${field.key}`}
              className="room-settings-field"
              draft={settings}
              error={errors[field.key]}
              onChange={setSettings}
            />
          ))}
        </div>
        {changedElsewhere && <ChangedLine onUse={takeNewValues} />}
        <div className="room-settings-actions">
          <button
            type="submit"
            className="primary"
            disabled={actionsOff.off}
            aria-describedby={actionsOff.noteId}
          >
            {saving ? "Saving…" : "Save"}
          </button>
          <button type="button" onClick={props.onClose}>
            Cancel
          </button>
        </div>
        <ActionsOffNote state={actionsOff} />
      </fieldset>
      {error !== null && (
        <p className="field-error" role="alert">
          The settings were not saved:{" "}
          <span className="room-settings-untrusted">{errorText(error)}</span>
        </p>
      )}
      <LateLine late={write.late} />
    </form>
  );
}
