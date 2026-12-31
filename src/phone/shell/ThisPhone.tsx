// The settings group "This phone" (docs/design-phone.md, sections 7.5, 8.4,
// 16.1 and 17; phone issue 4.1): the computer, the app lock, the notices with
// their limit and "Show room and agent names", the other phones, remote
// access, the version, the log and the third-party notices (#611), and
// "Start again on this phone".
//
// It reads the state of the phone from the shell (`PhoneShellContext`): the
// UI holds no source of truth, and each switch shows what the phone Rust
// gave back.

import { type JSX, useEffect, useId, useState } from "react";
import { NOTIFICATION_TOGGLES } from "../../features/settings/NotificationsGroup";
import { NoticesButton } from "../../features/settings/ThirdPartyNotices";
import { type PhoneShell, useAction, usePhoneShell } from "./context";
import { StartAgain } from "./screens";
import {
  CHOOSE_ANOTHER,
  LOCK_OFF_HINT,
  NAMES_HINT,
  NEWER_PHONE_APP,
  NO_DEVICE_LOCK_TEXT,
  NOT_TOLD_TEXT,
  newerPhoneAppExists,
  OTHER_PHONE_HINT,
  OWN_KEY_TEXT,
  REMOVE_COMPUTER_QUESTION,
  REQUEST_SENT_TEXT,
  SHORT_KEY_FORM,
  TURN_OFF_QUESTION,
  TURN_OFF_SENT_TEXT,
} from "./texts";
import type { NoticeSwitches, PhoneSettings } from "./types";

/** The short key of a phone: the first 8 hex characters of its key (`pairing::short_key`). */
const SHORT_KEY = /^[0-9a-f]{8}$/;

export function ThisPhoneGroup(): JSX.Element {
  const shell = usePhoneShell();
  if (shell === null) {
    return <p className="hint">The settings of this phone are not ready yet.</p>;
  }
  return <ThisPhone shell={shell} />;
}

function ThisPhone(props: { shell: PhoneShell }): JSX.Element {
  const { view } = props.shell;
  const settings = view.settings;
  return (
    <div className="phone-this-phone">
      <ComputerPart shell={props.shell} />
      {settings !== null && <LockPart shell={props.shell} settings={settings} />}
      {settings !== null && <NoticesPart shell={props.shell} settings={settings} />}
      {view.settingsProblem !== null && (
        <p className="field-error" role="alert">
          {view.settingsProblem}
        </p>
      )}
      <OtherPhonePart shell={props.shell} />
      <TurnOffPart shell={props.shell} />
      <AboutPart shell={props.shell} />
      <section className="panel" aria-label="Start again">
        <h2>Start again</h2>
        <StartAgain api={props.shell.api} onDone={props.shell.refresh} />
      </section>
    </div>
  );
}

function ComputerPart(props: { shell: PhoneShell }): JSX.Element {
  const { view, api } = props.shell;
  const computer = view.computers.find((item) => item.key === view.open) ?? null;
  const [asking, setAsking] = useState(false);
  const [notTold, setNotTold] = useState(false);
  const remove = useAction();
  return (
    <section className="panel" aria-label="Computer">
      <h2>Computer</h2>
      <p>
        {computer === null ? (
          "No computer is open."
        ) : (
          <>
            Open: <strong>{computer.called}</strong>{" "}
            <span className="hint">{computer.shortKey}</span>
          </>
        )}
      </p>
      <button type="button" onClick={props.shell.chooseComputer}>
        {CHOOSE_ANOTHER}
      </button>
      {computer !== null &&
        (remove.busy ? (
          <p role="status">Removing this computer…</p>
        ) : asking ? (
          <fieldset className="phone-question">
            <legend>{REMOVE_COMPUTER_QUESTION}</legend>
            <div className="phone-shell-buttons">
              <button
                type="button"
                className="danger"
                onClick={() => {
                  setAsking(false);
                  remove.run(
                    () => api.removeComputer(computer.key),
                    (removed) => {
                      setNotTold(!removed.toldTheComputer);
                      props.shell.refresh();
                    },
                  );
                }}
              >
                Remove
              </button>
              <button type="button" onClick={() => setAsking(false)}>
                Cancel
              </button>
            </div>
          </fieldset>
        ) : (
          <button type="button" onClick={() => setAsking(true)}>
            Remove this computer…
          </button>
        ))}
      {notTold && <p role="status">{NOT_TOLD_TEXT}</p>}
      {remove.error !== null && (
        <p className="field-error" role="alert">
          {remove.error}
        </p>
      )}
    </section>
  );
}

function LockPart(props: { shell: PhoneShell; settings: PhoneSettings }): JSX.Element {
  const { view, api } = props.shell;
  const change = useAction();
  const lockNow = useAction();
  const id = useId();
  return (
    <section className="panel" aria-label="App lock">
      <h2>App lock</h2>
      <label className="settings-check">
        <input
          type="checkbox"
          checked={props.settings.lock}
          disabled={change.busy}
          aria-describedby={`${id}-hint`}
          onChange={(event) => {
            const on = event.target.checked;
            change.run(() => api.setLock(on), props.shell.refresh);
          }}
        />
        Lock the app after 5 minutes in the background
      </label>
      <p className="hint" id={`${id}-hint`}>
        {LOCK_OFF_HINT}
      </p>
      {/* Point 6 of PR #609: only a hint. The prompt of the phone decides. */}
      {view.deviceLock === "none" && <p className="hint">{NO_DEVICE_LOCK_TEXT}</p>}
      {change.busy && <p role="status">Waiting for your confirmation…</p>}
      {change.error !== null && (
        <p className="field-error" role="alert">
          {change.error}
        </p>
      )}
      <button type="button" disabled={lockNow.busy} onClick={() => lockNow.run(() => api.lock())}>
        Lock now
      </button>
      {lockNow.error !== null && (
        <p className="field-error" role="alert">
          {lockNow.error}
        </p>
      )}
    </section>
  );
}

function NoticesPart(props: { shell: PhoneShell; settings: PhoneSettings }): JSX.Element {
  const { view, api } = props.shell;
  const change = useAction();
  const { settings } = props;
  function setSwitch(key: keyof NoticeSwitches, on: boolean): void {
    const notices: NoticeSwitches = { ...settings.notices, [key]: on };
    change.run(() => api.setSettings({ notices }), props.shell.refresh);
  }
  return (
    <section className="panel" aria-label="Notifications">
      <h2>Notifications</h2>
      <p>{view.noticeLimit}</p>
      {NOTIFICATION_TOGGLES.map((toggle) => (
        <label key={toggle.key} className="settings-check">
          <input
            type="checkbox"
            checked={settings.notices[toggle.key]}
            disabled={change.busy}
            onChange={(event) => setSwitch(toggle.key, event.target.checked)}
          />
          {toggle.label}
        </label>
      ))}
      <p className="hint">{NAMES_HINT}</p>
      <label className="settings-check">
        <input
          type="checkbox"
          checked={settings.showNames}
          disabled={change.busy}
          onChange={(event) => {
            const showNames = event.target.checked;
            change.run(() => api.setSettings({ showNames }), props.shell.refresh);
          }}
        />
        Show room and agent names
      </label>
      <p className="hint">
        Other people can see a locked phone. With this switch off, a notification says only what
        happened, with no room and no agent name.
      </p>
      {change.error !== null && (
        <p className="field-error" role="alert">
          {change.error}
        </p>
      )}
    </section>
  );
}

function OtherPhonePart(props: { shell: PhoneShell }): JSX.Element {
  const { api, view } = props.shell;
  const [key, setKey] = useState("");
  const [sent, setSent] = useState(false);
  // The field was left once: from then on a sentence says what is wrong.
  const [left, setLeft] = useState(false);
  const remove = useAction();
  const id = useId();
  const shortKey = key.trim().toLowerCase();
  const own = view.shortKey !== null && shortKey === view.shortKey;
  const valid = SHORT_KEY.test(shortKey) && !own;
  // Why the button is off: only at 8 characters or after the user left the
  // field, so that no error shows while a correct key is typed.
  const judge = shortKey !== "" && (shortKey.length >= 8 || left);
  const problem = !judge
    ? null
    : own
      ? OWN_KEY_TEXT
      : SHORT_KEY.test(shortKey)
        ? null
        : SHORT_KEY_FORM;
  return (
    <section className="panel" aria-label="Other phones">
      <h2>Remove another phone</h2>
      <p>
        {view.shortKey === null ? (
          "The short key of this phone is not known yet."
        ) : (
          <>
            Short key of this phone: <code className="phone-short-key">{view.shortKey}</code>
          </>
        )}
      </p>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (!valid) return;
          setSent(false);
          // The prompt of the phone names the phone by its short key: the
          // phone app cannot read the list of phones of the computer.
          remove.run(
            () => api.removePhone(shortKey, shortKey),
            () => {
              setSent(true);
              setKey("");
              setLeft(false);
            },
          );
        }}
      >
        <label htmlFor={`${id}-key`}>Short key of the other phone</label>
        <input
          id={`${id}-key`}
          className="phone-key-field"
          value={key}
          maxLength={8}
          autoCapitalize="off"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          aria-describedby={`${id}-hint${problem === null ? "" : ` ${id}-problem`}`}
          aria-invalid={problem !== null}
          onChange={(event) => {
            setKey(event.target.value);
            setSent(false);
          }}
          onBlur={() => setLeft(true)}
        />
        <p className="hint" id={`${id}-hint`}>
          {OTHER_PHONE_HINT}
        </p>
        {problem !== null && (
          <p className="field-error" id={`${id}-problem`}>
            {problem}
          </p>
        )}
        <button type="submit" disabled={!valid || remove.busy}>
          Remove the phone
        </button>
      </form>
      {remove.busy && <p role="status">Waiting for your confirmation and the computer…</p>}
      {sent && <p role="status">{REQUEST_SENT_TEXT}</p>}
      {remove.error !== null && (
        <p className="field-error" role="alert">
          {remove.error}
        </p>
      )}
    </section>
  );
}

function TurnOffPart(props: { shell: PhoneShell }): JSX.Element {
  const { api } = props.shell;
  const [asking, setAsking] = useState(false);
  const [done, setDone] = useState(false);
  const turnOff = useAction();
  return (
    <section className="panel" aria-label="Remote access">
      <h2>Remote access</h2>
      {turnOff.busy ? (
        <p role="status">Waiting for your confirmation and the computer…</p>
      ) : asking ? (
        <fieldset className="phone-question">
          <legend>{TURN_OFF_QUESTION}</legend>
          <div className="phone-shell-buttons">
            <button
              type="button"
              className="danger"
              onClick={() => {
                setAsking(false);
                turnOff.run(
                  () => api.turnOff(),
                  () => setDone(true),
                );
              }}
            >
              Turn off
            </button>
            <button type="button" onClick={() => setAsking(false)}>
              Cancel
            </button>
          </div>
        </fieldset>
      ) : (
        <button type="button" onClick={() => setAsking(true)}>
          Turn off remote access…
        </button>
      )}
      {done && <p role="status">{TURN_OFF_SENT_TEXT}</p>}
      {turnOff.error !== null && (
        <p className="field-error" role="alert">
          {turnOff.error}
        </p>
      )}
    </section>
  );
}

function AboutPart(props: { shell: PhoneShell }): JSX.Element {
  const { view, api } = props.shell;
  const [computerVersion, setComputerVersion] = useState<string | null>(null);
  const [lines, setLines] = useState<string[] | null>(null);
  const log = useAction();
  const connected = view.link?.kind === "connected";
  useEffect(() => {
    if (!connected) return;
    let live = true;
    api.appInfo().then(
      (info) => {
        if (live) setComputerVersion(info.version);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [api, connected]);
  return (
    <section className="panel" aria-label="About">
      <h2>About</h2>
      <p>Version of the phone app: {view.version}</p>
      {/* The notices of the phone app (#611): the text that its build put in
          the program, from the phone Rust. No file permission. */}
      <NoticesButton load={api.thirdPartyNotices} />
      {computerVersion !== null && newerPhoneAppExists(view.version, computerVersion) && (
        <p>{NEWER_PHONE_APP}</p>
      )}
      <button type="button" disabled={log.busy} onClick={() => log.run(() => api.log(), setLines)}>
        {lines === null ? "Show the log" : "Read the log again"}
      </button>
      {log.error !== null && (
        <p className="field-error" role="alert">
          {log.error}
        </p>
      )}
      {lines !== null && (
        <pre className="phone-log">
          {lines.length === 0 ? "The log is empty." : lines.join("\n")}
        </pre>
      )}
    </section>
  );
}
