// The settings group "Updates" (docs/design-updater.md, sections 5.2 and
// 9.1): the version of the app with the button "Third-party notices"
// (#605), the switch "Check for updates", "Check now"
// with the time and the result of the last check, and the offer, also a
// skipped one. A build with no public key shows "Updates are not set up in
// this build". The core keeps each value; the group shows `UpdateStatus`
// and sends the actions.

import { type JSX, useId, useState } from "react";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import {
  availableText,
  CHECK_SENDS_TEXT,
  checkTime,
  lastCheckText,
  NOT_SET_UP_TEXT,
} from "../update/updateText";
import { ThirdPartyNotices } from "./ThirdPartyNotices";
import "./settings.css";
import "../update/update.css";

export type UpdatesGroupProps = {
  status: UpdateStatus;
  /** The switch (`set_update_settings`). Rejects with a `CoreError`. */
  onSetAutoCheck(on: boolean): Promise<void>;
  /** `check_for_update`. Rejects with a `CoreError`. */
  onCheck(): Promise<void>;
  /** Opens the dialog "Update" for the offer. */
  onOpen(from: HTMLElement): void;
  /** The time of a check as text. The tests give a fixed one. */
  formatTime?: (at: number) => string;
};

export function UpdatesGroup(props: UpdatesGroupProps): JSX.Element {
  const id = useId();
  const status = props.status;
  const [saving, setSaving] = useState(false);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<{ what: string; error: CoreError } | null>(null);

  async function run(what: string, step: () => Promise<void>, flag: (on: boolean) => void) {
    flag(true);
    setError(null);
    try {
      await step();
    } catch (reason: unknown) {
      setError({ what, error: toCoreError(reason) });
    } finally {
      flag(false);
    }
  }

  const offer = status.offer;
  // A check runs only in `Idle` and only with the switch on (section 5.2).
  const canCheck = status.autoCheck && status.phase.kind === "idle" && !checking;

  return (
    <fieldset className="settings-group">
      <legend>Updates</legend>
      <dl className="settings-facts">
        <div>
          <dt>Version</dt>
          <dd>{status.currentVersion}</dd>
        </div>
      </dl>
      <ThirdPartyNotices />
      {!status.configured ? (
        <p className="hint">{NOT_SET_UP_TEXT}.</p>
      ) : (
        <>
          <div className="settings-field">
            <label className="settings-check">
              <input
                type="checkbox"
                checked={status.autoCheck}
                aria-disabled={saving}
                aria-describedby={`${id}-sends`}
                onChange={(event) => {
                  if (saving) return;
                  const on = event.target.checked;
                  void run("The setting was not saved", () => props.onSetAutoCheck(on), setSaving);
                }}
              />
              Check for updates
            </label>
            <p className="hint" id={`${id}-sends`}>
              {CHECK_SENDS_TEXT}
            </p>
          </div>
          <div className="settings-actions settings-actions-top">
            <button
              type="button"
              aria-disabled={!canCheck}
              aria-describedby={`${id}-last`}
              onClick={() => {
                if (!canCheck) return;
                void run("The check did not start", props.onCheck, setChecking);
              }}
            >
              Check now
            </button>
          </div>
          <p className="hint" id={`${id}-last`} aria-live="polite">
            {checking && status.phase.kind !== "checking"
              ? "Checking…"
              : lastCheckText(status, props.formatTime ?? checkTime)}
            {!status.autoCheck && " Turn on “Check for updates” to check."}
          </p>
          {offer !== null && (
            <div className="update-group-offer">
              <span>
                {availableText(offer.version)}
                {offer.skipped ? ". You skipped this version." : "."}
              </span>
              <button type="button" onClick={(event) => props.onOpen(event.currentTarget)}>
                Show update
              </button>
            </div>
          )}
        </>
      )}
      {error !== null && (
        <p className="field-error" role="alert">
          {error.what}: {errorText(error.error)}
        </p>
      )}
    </fieldset>
  );
}
