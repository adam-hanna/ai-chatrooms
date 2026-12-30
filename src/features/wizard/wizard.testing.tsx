// A double of the wizard for the tests of the shell (review of PR #608,
// P1-A). It has a field and Start, and its create holds the page as the
// create of the real wizard does (`usePageWrite`, 30 s). It shows the line
// of the real wizard while a create of an earlier wizard waits, and its
// Start then asks first, as the real one does (P2-D).

import { type JSX, useState } from "react";
import type { NewRoom } from "../../bindings/NewRoom";
import { DEFAULT_ROOM_SETTINGS } from "../roomSettings/limits";
import { PAGE_WRITE_LATE_TEXT, pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import { CREATE_ANOTHER_QUESTION, CREATE_WAITING_TEXT, type WizardProps } from "./Wizard";

/** The reason of the double after a refused Back. */
export const WIZARD_DOUBLE_REASON = pageWriteReason("The double makes the room.");

/** The spec of the double: the name of its field. */
export function doubleSpec(name: string): NewRoom {
  return {
    fullAuto: false,
    name,
    brief: "",
    repoPath: "/work/repo",
    baseBranch: null,
    settings: DEFAULT_ROOM_SETTINGS,
    agents: [],
    moderator: null,
  };
}

export function WizardWithWrite(props: WizardProps): JSX.Element {
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const write = usePageWrite(busy, WIZARD_DOUBLE_REASON);
  const waiting = props.createWaiting === true;
  const create = (): void => {
    setAsking(false);
    setBusy(true);
    setError(null);
    props.onCreate(doubleSpec(name)).catch((reason: unknown) => {
      setError(String((reason as { message?: string }).message ?? reason));
      setBusy(false);
    });
  };
  return (
    <form aria-label="Wizard double" onSubmit={(event) => event.preventDefault()}>
      <label>
        Name
        <input value={name} disabled={busy} onChange={(event) => setName(event.target.value)} />
      </label>
      {waiting && <p role="status">{CREATE_WAITING_TEXT}</p>}
      {write.late && <p role="status">{PAGE_WRITE_LATE_TEXT}</p>}
      {error !== null && <p role="alert">{error}</p>}
      <button
        type="button"
        disabled={busy}
        onClick={() => {
          if (waiting) setAsking(true);
          else create();
        }}
      >
        Start
      </button>
      {asking && (
        <p>
          {CREATE_ANOTHER_QUESTION}{" "}
          <button type="button" onClick={create}>
            Start another room
          </button>
        </p>
      )}
    </form>
  );
}
