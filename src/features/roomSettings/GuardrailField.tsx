// One field of the guardrails (PRD 7.5): the label, the number, the "No
// limit" box of a count limit (issue #447), the hint and the error. The room
// settings dialog, the New room wizard and the settings group "Defaults for
// new rooms" use it, each with its own class for the field.

import { type JSX, useRef } from "react";
import type { SettingsDraft } from "../wizard/draft";
import {
  isLimitKey,
  NO_LIMIT_HINT,
  NO_LIMIT_LABEL,
  NO_LIMIT_TYPED,
  type SettingField,
  UNLIMITED_TEXT,
  withNoLimit,
  withText,
} from "./form";
import { SETTINGS_LIMITS } from "./limits";
import "./guardrailField.css";

export type GuardrailFieldProps = {
  field: SettingField;
  /** The ID of the number field. The hint and the error IDs start with it. */
  fieldId: string;
  /** The class of the field: each form has its own grid. */
  className: string;
  draft: SettingsDraft;
  error: string | undefined;
  onChange: (next: (current: SettingsDraft) => SettingsDraft) => void;
};

export function GuardrailField(props: GuardrailFieldProps): JSX.Element {
  const { field, fieldId, draft, error } = props;
  const range = SETTINGS_LIMITS[field.key];
  const key = field.key;
  const limit = isLimitKey(key);
  const noLimit = limit && draft.noLimit[key];
  const box = useRef<HTMLInputElement>(null);
  const describedBy = `${fieldId}-hint${error !== undefined ? ` ${fieldId}-error` : ""}`;
  return (
    <div className={props.className}>
      <label htmlFor={fieldId}>{field.label}</label>
      <div className="guardrail-input">
        <input
          id={fieldId}
          // Text, not a number field: a number field gives an empty value
          // for a typo ("5oo"). The check refuses the text (review of PR
          // #259).
          type="text"
          inputMode="numeric"
          autoComplete="off"
          // With no limit, the field shows "Unlimited" and keeps the number
          // in the draft, so that the box off gives it back.
          value={noLimit ? UNLIMITED_TEXT : draft.text[key]}
          disabled={noLimit}
          aria-invalid={error !== undefined}
          aria-describedby={describedBy}
          onChange={(event) => {
            const value = event.target.value;
            props.onChange((current) => withText(current, key, value));
            // "-1" turns the box on and disables the field: the focus goes to
            // the box, so that it stays in the form.
            if (limit && value.trim() === NO_LIMIT_TYPED) box.current?.focus();
          }}
        />
        {limit && (
          <label className="guardrail-no-limit">
            <input
              ref={box}
              type="checkbox"
              checked={noLimit}
              aria-label={`${field.label}: ${NO_LIMIT_LABEL.toLowerCase()}`}
              aria-describedby={`${fieldId}-hint`}
              onChange={(event) => {
                const on = event.target.checked;
                props.onChange((current) => withNoLimit(current, key, on));
              }}
            />
            {NO_LIMIT_LABEL}
          </label>
        )}
      </div>
      <p className="hint" id={`${fieldId}-hint`}>
        {noLimit ? NO_LIMIT_HINT : `${field.hint} ${range.min} to ${range.max}.`}
      </p>
      {error !== undefined && (
        <p className="field-error" id={`${fieldId}-error`}>
          {error}
        </p>
      )}
    </div>
  );
}
