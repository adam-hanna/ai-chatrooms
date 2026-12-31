// The settings group "Notifications" (PRD 7.5, 11.8; docs/design-m4.md,
// sections 9, 10 and 14.3; decision 6): five toggles and "Send a test
// notification". Each toggle saves at once. The core reads the toggles at
// each notice, so a change applies to the next notice.

import { type JSX, useId, useState } from "react";
import type { NotificationSettings } from "../../bindings/NotificationSettings";
import { COMMANDS } from "../../core/commands";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { LateLine } from "../roomSettings/LateLine";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import "./settings.css";
import { ActionsOffNote, describedBy as joinIds, useActionsOff } from "../actionsOff/actionsOff";

/** The phone: why Back waits while a switch saves. */
export const NOTIFICATIONS_REASON = pageWriteReason("Saving the setting.");

export type NotificationsGroupProps = {
  settings: NotificationSettings;
  /** Rejects with a `CoreError`. */
  onSave(next: NotificationSettings): Promise<void>;
  /** Rejects with a `CoreError`. */
  onTest(): Promise<void>;
};

type Toggle = keyof NotificationSettings;

/** The toggles in the order of the group, with their labels (design-m4 10). */
export const NOTIFICATION_TOGGLES: readonly { key: Toggle; label: string; hint: string }[] = [
  {
    key: "approval",
    label: "An agent needs approval",
    hint: "A permission request waits in the approvals tray.",
  },
  {
    key: "agentError",
    label: "An agent stops with an error",
    hint: "An agent goes to the error state.",
  },
  {
    key: "guardrail",
    label: "A guardrail holds a message",
    hint: "The depth cap, the turn limit or the turn budget held work, or a message waits for your decision.",
  },
  {
    key: "quiet",
    label: "A room is quiet",
    hint: "No agent works and no message waits. Off by default.",
  },
  {
    key: "apiKeyRoute",
    label: "An agent now uses your API key",
    hint: "An agent moved to your API key because the subscription login is not found.",
  },
];

/**
 * What the group tells about the notices (design-m4 10.1 and 10.2). #541:
 * the text of a notice is `notify::rules::text` of the core: the room name
 * and the kind, and for some kinds the name of one agent, a count, or the
 * names of the guardrails.
 */
export const NOTIFICATIONS_HINT =
  "The app shows a notice only when its window is not in front. A notice comes about 10 seconds after the event, and the events of a room in that time give one notice. A notice holds the room name and the kind of the event. For some kinds it also holds the name of one agent, a count of requests, agents or messages, or the names of the guardrails that held work. A notice holds no message, path or tool input.";

/**
 * The answer of a sent test notice. The core cannot see each denial of the
 * system (a denial of macOS is silent). #541: the text names no system,
 * because the UI does not know the system.
 */
export const TEST_SENT =
  "The app sent a test notification. If nothing shows, turn on notifications for the app in the notification settings of your system.";

export function NotificationsGroup(props: NotificationsGroupProps): JSX.Element {
  const id = useId();
  const [saving, setSaving] = useState<Toggle | null>(null);
  const write = usePageWrite(saving !== null, NOTIFICATIONS_REASON, {
    key: "settings:notifications",
    what: "The notification settings were not saved",
  });
  const [saveError, setSaveError] = useState<CoreError | null>(null);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<
    { kind: "sent" } | { kind: "failed"; error: CoreError } | null
  >(null);

  // Design 12 (issue #632): each switch is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function change(key: Toggle, on: boolean): Promise<void> {
    if (saving !== null || actionsOff.off) return;
    setSaving(key);
    setSaveError(null);
    try {
      await props.onSave({ ...props.settings, [key]: on });
      write.succeeded();
    } catch (reason: unknown) {
      setSaveError(toCoreError(reason));
      write.failed(reason);
    } finally {
      setSaving(null);
    }
  }

  async function test(): Promise<void> {
    if (testing) return;
    setTesting(true);
    setTestResult(null);
    try {
      await props.onTest();
      setTestResult({ kind: "sent" });
    } catch (reason: unknown) {
      setTestResult({ kind: "failed", error: toCoreError(reason) });
    } finally {
      setTesting(false);
    }
  }

  const testError = testResult?.kind === "failed" ? testResult.error : null;

  return (
    <fieldset className="settings-group" aria-describedby={`${id}-hint`}>
      <legend>Notifications</legend>
      <p className="hint" id={`${id}-hint`}>
        {NOTIFICATIONS_HINT}
      </p>
      {NOTIFICATION_TOGGLES.map((toggle) => (
        <div className="settings-field" key={toggle.key}>
          <label className="settings-check">
            <input
              type="checkbox"
              checked={props.settings[toggle.key]}
              aria-disabled={saving !== null || actionsOff.off}
              aria-describedby={joinIds(`${id}-${toggle.key}-hint`, actionsOff.noteId)}
              onChange={(event) => void change(toggle.key, event.target.checked)}
            />
            {toggle.label}
          </label>
          <p className="hint" id={`${id}-${toggle.key}-hint`}>
            {toggle.hint}
          </p>
        </div>
      ))}
      <ActionsOffNote state={actionsOff} />
      <div aria-live="polite">{saving !== null && <p className="hint">Saving…</p>}</div>
      <LateLine late={write.late} />
      {saveError !== null && (
        <p className="field-error" role="alert">
          The setting was not saved: {errorText(saveError)}
        </p>
      )}
      {/* The phone (phone issue 3.3): the test shows a notification of the computer. */}
      {platform.canRun(COMMANDS.sendTestNotification) && (
        <div className="settings-actions">
          <button type="button" aria-disabled={testing} onClick={() => void test()}>
            {testing ? "Sending…" : "Send a test notification"}
          </button>
        </div>
      )}
      <div aria-live="polite">
        {testResult?.kind === "sent" && <p className="hint">{TEST_SENT}</p>}
      </div>
      {testError !== null && (
        <p className="field-error" role="alert">
          {testError.kind === "invalid" || testError.kind === "unavailable"
            ? errorText(testError)
            : `The test notification was not sent: ${errorText(testError)}`}
        </p>
      )}
    </fieldset>
  );
}
