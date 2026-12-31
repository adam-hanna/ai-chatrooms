// The button "Third-party notices" next to the version, and its dialog
// (#605). The core reads the notices file in the package of the app
// (`third_party_notices`); the dialog shows its text. The command takes no
// argument, and the webview gets no file permission. A build that cannot run
// the command (the phone) shows no button here. The phone app shows the
// same button and dialog (`NoticesButton`) in the screen "This phone", with
// the text of the phone Rust (#611).

import { type JSX, useId, useRef, useState } from "react";
import { thirdPartyNotices } from "../../core/commands";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { platform } from "../../core/platform";
import { Modal } from "../roomSettings/Modal";
import "../roomSettings/roomSettings.css";
import "./settings.css";

export type ThirdPartyNoticesProps = {
  /** Reads the text of the notices file. Rejects with a `CoreError`. The tests give a fake. */
  load?: () => Promise<string>;
};

type Shown =
  | { kind: "closed" }
  | { kind: "loading" }
  | { kind: "text"; text: string }
  | { kind: "error"; error: CoreError };

export function ThirdPartyNotices(props: ThirdPartyNoticesProps): JSX.Element | null {
  if (!platform.canRun("third_party_notices")) {
    return null;
  }
  return <NoticesButton load={props.load ?? thirdPartyNotices} />;
}

export type NoticesButtonProps = {
  /** Reads the whole text of the notices. Rejects with a `CoreError` or its fields. */
  load: () => Promise<string>;
};

/** The button "Third-party notices" and its dialog with the whole text. */
export function NoticesButton(props: NoticesButtonProps): JSX.Element {
  const id = useId();
  const opener = useRef<HTMLButtonElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const [shown, setShown] = useState<Shown>({ kind: "closed" });

  async function open(): Promise<void> {
    setShown({ kind: "loading" });
    try {
      const text = await props.load();
      setShown((now) => (now.kind === "loading" ? { kind: "text", text } : now));
    } catch (reason: unknown) {
      const error = toCoreError(reason);
      setShown((now) => (now.kind === "loading" ? { kind: "error", error } : now));
    }
  }

  return (
    <>
      <div className="settings-actions settings-actions-top">
        <button ref={opener} type="button" onClick={() => void open()}>
          Third-party notices
        </button>
      </div>
      {shown.kind !== "closed" && (
        <Modal
          titleId={`${id}-title`}
          initialFocus={close}
          returnFocus={[opener]}
          busy={false}
          className="settings-notices-dialog"
          onClose={() => setShown({ kind: "closed" })}
        >
          <h2 id={`${id}-title`}>Third-party notices</h2>
          <p>
            The app contains code of other projects. These are their names, versions, licences and
            licence texts. Where the notices do not copy the text of some terms, they give its link.
          </p>
          {shown.kind === "loading" && <p aria-live="polite">Reading the notices…</p>}
          {shown.kind === "error" && (
            <p className="field-error" role="alert">
              The notices could not be read: {errorText(shown.error)}
            </p>
          )}
          {shown.kind === "text" && (
            // biome-ignore lint/a11y/noNoninteractiveTabindex: the text scrolls, and a keyboard user must reach it.
            <section className="settings-notices" aria-label="Notices" tabIndex={0}>
              <pre>{shown.text}</pre>
            </section>
          )}
          <div className="room-actions-dialog-buttons">
            <button ref={close} type="button" onClick={() => setShown({ kind: "closed" })}>
              Close
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}
