// The "Existing session" part of Add agent (PRD F3; docs/design-m3.md,
// sections 9 and 13.4): the session list of the provider, a pasted ID, and
// the confirmations.
//
// The first prompt of a session is the private text of the user. The part
// shows it only here, as the core cut it, and as text (never as markup). It
// never logs it.

import { type JSX, useEffect, useId, useRef, useState } from "react";
import type { AdoptSession } from "../../bindings/AdoptSession";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { SessionOption } from "../../bindings/SessionOption";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { RepoTrustPanel, type TrustApi } from "../trust/RepoTrust";

/**
 * The session list of Add agent, "Existing session" (docs/design-m3.md,
 * section 13.5). Each call rejects with a `CoreError`.
 */
export type SessionsApi = {
  listSessions: (roomId: string, provider: string) => Promise<SessionOption[]>;
  describeSession: (provider: string, sessionId: string) => Promise<SessionOption>;
  /**
   * Issue #370: the trust of the settings of the folder of a session that
   * works in another folder. Without it, the part shows no switch.
   */
  trust?: TrustApi;
};

/** The choice of the "Existing session" tab. Add agent keeps it. */
export type AdoptDraft = {
  /** The tab "Existing session" is open. */
  use: boolean;
  session: SessionOption | null;
  /** "I closed this session in the terminal". */
  terminalClosed: boolean;
  /** The user confirmed a working directory that is not the folder of the room. */
  otherFolder: boolean;
};

/** No adoption: the tab "New session". */
export const NO_ADOPT: AdoptDraft = {
  use: false,
  session: null,
  terminalClosed: false,
  otherFolder: false,
};

/** Returns the error of the choice, or `null`. `roomPath`: the folder of the room. */
export function adoptError(draft: AdoptDraft, roomPath: string | null): string | null {
  if (!draft.use) return null;
  if (draft.session === null) {
    return "Choose a session, or paste a session ID.";
  }
  if (draft.session.cwd !== roomPath && !draft.otherFolder) {
    return "Confirm the other working directory of the session.";
  }
  if (!draft.terminalClosed) {
    return "Confirm that you closed the session in the terminal.";
  }
  return null;
}

/** The `NewMember.adopt` of the choice. `null`: a new session. */
export function adoptOf(draft: AdoptDraft): AdoptSession | null {
  if (!draft.use || draft.session === null) return null;
  return {
    sessionId: draft.session.id,
    cwd: draft.session.cwd,
    terminalClosed: draft.terminalClosed,
  };
}

type List =
  | { state: "off" }
  | { state: "loading" }
  | { state: "loaded"; sessions: SessionOption[] }
  | { state: "failed"; error: CoreError };

export type ExistingSessionProps = {
  provider: ProviderStatus | undefined;
  roomId: string;
  roomPath: string | null;
  sessions: SessionsApi;
  value: AdoptDraft;
  onChange: (value: AdoptDraft) => void;
  showErrors: boolean;
};

export function ExistingSession(props: ExistingSessionProps): JSX.Element {
  const { provider, value } = props;
  const id = useId();
  const [list, setList] = useState<List>({ state: "off" });
  const [pasted, setPasted] = useState("");
  const [finding, setFinding] = useState(false);
  const findingRef = useRef(false);
  const [findError, setFindError] = useState<CoreError | string | null>(null);
  const latest = useRef(props);
  latest.current = props;
  const request = useRef(0);

  const usable = provider?.usable === true;
  const adoptNote = provider?.texts.adoptNote?.trim() ?? "";
  const canList = usable && provider?.capabilities.listSessions === true;
  const providerId = provider?.id ?? "";

  function load(): void {
    request.current += 1;
    const mine = request.current;
    if (!canList) {
      setList({ state: "off" });
      return;
    }
    setList({ state: "loading" });
    latest.current.sessions.listSessions(latest.current.roomId, providerId).then(
      (sessions) => {
        if (request.current === mine) setList({ state: "loaded", sessions });
      },
      (reason: unknown) => {
        if (request.current === mine) setList({ state: "failed", error: toCoreError(reason) });
      },
    );
  }

  // Read the list of each provider that the user chooses.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `load` reads the latest props through a ref.
  useEffect(() => {
    load();
    setFindError(null);
  }, [providerId, canList]);

  async function find(): Promise<void> {
    // One lookup at a time: Enter in the field can come while one runs.
    if (findingRef.current) return;
    const sessionId = pasted.trim();
    if (sessionId.length === 0) {
      setFindError("Enter a session ID.");
      return;
    }
    findingRef.current = true;
    setFinding(true);
    setFindError(null);
    const mine = request.current;
    try {
      const session = await latest.current.sessions.describeSession(providerId, sessionId);
      // A change of the provider makes the answer stale.
      if (request.current !== mine) return;
      // The confirmation is for one session: a new session needs it again.
      latest.current.onChange({
        ...latest.current.value,
        session,
        otherFolder: false,
        terminalClosed: false,
      });
    } catch (reason: unknown) {
      if (request.current === mine) setFindError(toCoreError(reason));
    } finally {
      findingRef.current = false;
      setFinding(false);
    }
  }

  const choose = (session: SessionOption) =>
    props.onChange({ ...value, session, otherFolder: false, terminalClosed: false });

  const chosen = value.session;
  const otherFolder = chosen !== null && chosen.cwd !== props.roomPath;
  const error = props.showErrors ? adoptError(value, props.roomPath) : null;

  if (!usable) {
    return (
      <div className="agent-form-adopt">
        <p className="hint">Choose a usable provider to see its sessions.</p>
      </div>
    );
  }

  return (
    <div className="agent-form-adopt">
      {canList ? (
        <fieldset className="agent-form-sessions">
          <legend>Sessions in the folder of the room</legend>
          <SessionList
            list={list}
            name={`${id}-session`}
            chosen={chosen?.id ?? null}
            onChoose={choose}
            onReload={load}
          />
        </fieldset>
      ) : (
        <p className="hint">This provider cannot list its sessions. Paste a session ID.</p>
      )}

      <div className="agent-form-paste">
        <label htmlFor={`${id}-paste`}>Paste a session ID</label>
        <div className="agent-form-row">
          <input
            id={`${id}-paste`}
            type="text"
            autoComplete="off"
            spellCheck={false}
            value={pasted}
            aria-describedby={describedBy(findError !== null && `${id}-paste-error`)}
            onChange={(event) => setPasted(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                void find();
              }
            }}
          />
          <button type="button" disabled={finding} onClick={() => void find()}>
            {finding ? "Finding…" : "Find session"}
          </button>
        </div>
        {findError !== null && (
          <p className="field-error" id={`${id}-paste-error`} role="alert">
            {typeof findError === "string"
              ? findError
              : findError.kind === "not_found"
                ? `The session was not found: ${errorText(findError)}`
                : `The session could not be read: ${errorText(findError)}`}
          </p>
        )}
      </div>

      {chosen !== null && (
        <section className="agent-form-chosen" aria-label="Chosen session">
          <SessionDetails session={chosen} />
          {otherFolder && (
            <div className="agent-form-confirm">
              <p>
                This session works in another folder:{" "}
                <span className="agent-form-untrusted">{shortenHome(chosen.cwd)}</span>. The agent
                works in that folder, not in the folder of the room.
              </p>
              <label className="agent-form-check">
                <input
                  type="checkbox"
                  checked={value.otherFolder}
                  onChange={(event) =>
                    props.onChange({ ...value, otherFolder: event.target.checked })
                  }
                />
                Use this folder
              </label>
              {props.sessions.trust !== undefined && (
                <RepoTrustPanel
                  path={chosen.cwd}
                  api={props.sessions.trust}
                  title="Settings of the folder of the session"
                  existing={false}
                />
              )}
            </div>
          )}
        </section>
      )}

      <label className="agent-form-check">
        <input
          type="checkbox"
          checked={value.terminalClosed}
          aria-describedby={`${id}-closed-hint`}
          onChange={(event) => props.onChange({ ...value, terminalClosed: event.target.checked })}
        />
        I closed this session in the terminal
      </label>
      <p className="hint" id={`${id}-closed-hint`}>
        Two programs must not use one session at the same time. The app cannot check this.
      </p>
      <p className="hint">The agent works with no worktree, in the folder of the session.</p>
      {/* The note of the provider about an adopted session, from the catalog
          (docs/design-m4.md, section 5.5). */}
      {adoptNote.length > 0 && <p className="hint">{adoptNote}</p>}
      {error !== null && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

function SessionList(props: {
  list: List;
  name: string;
  chosen: string | null;
  onChoose: (session: SessionOption) => void;
  onReload: () => void;
}): JSX.Element | null {
  const { list } = props;
  switch (list.state) {
    case "off":
      return null;
    case "loading":
      return <p className="hint">Reading the sessions…</p>;
    case "failed":
      return (
        <div>
          <p className="field-error" role="alert">
            The sessions could not be read: {errorText(list.error)}
          </p>
          <button type="button" onClick={props.onReload}>
            Read again
          </button>
        </div>
      );
    case "loaded":
      if (list.sessions.length === 0) {
        return (
          <p className="hint">
            No session of this provider that the app does not know works in the folder of the room.
            Paste an ID to use a session of another folder.
          </p>
        );
      }
      return (
        <ul className="agent-form-session-list">
          {list.sessions.map((session) => (
            <li key={session.id}>
              <label className="agent-form-session">
                <input
                  type="radio"
                  name={props.name}
                  checked={props.chosen === session.id}
                  onChange={() => props.onChoose(session)}
                />
                <SessionDetails session={session} />
              </label>
            </li>
          ))}
        </ul>
      );
  }
}

/** The first prompt, the working directory and the last activity of a session. */
function SessionDetails(props: { session: SessionOption }): JSX.Element {
  const { session } = props;
  const prompt = session.firstPrompt.trim();
  return (
    <span className="agent-form-session-text">
      <span className="agent-form-session-prompt agent-form-untrusted" dir="auto">
        {prompt.length > 0 ? prompt : "(no first prompt)"}
      </span>
      <span className="muted agent-form-untrusted">{shortenHome(session.cwd)}</span>
      <span className="muted">
        Last active {new Date(session.lastActive).toLocaleString()}. ID{" "}
        <span className="agent-form-untrusted">{session.id}</span>
      </span>
    </span>
  );
}

function describedBy(...ids: (string | false)[]): string | undefined {
  const list = ids.filter((item): item is string => item !== false);
  return list.length > 0 ? list.join(" ") : undefined;
}
