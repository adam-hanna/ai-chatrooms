// The trust of the settings of a repository (issue #370; docs/design-m4.md,
// section 20.6). The user decides it in the app, for each repository. The
// default is "not trusted". The record is in the core; this part shows it and
// sends the change. The core gives the list of the files that the CLIs load
// (with the name of each CLI), so no provider name is in this file.

import { type JSX, type RefObject, useEffect, useId, useRef, useState } from "react";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { LateLine } from "../roomSettings/LateLine";
import { Modal } from "../roomSettings/Modal";
import { pageWriteReason, usePageWrite } from "../roomSettings/pageWrite";
import "../roomSettings/roomSettings.css";
import "./trust.css";
import { useDataRevision } from "../../state/dataSignals";
import {
  type ActionsOff,
  ActionsOffNote,
  describedBy as joinIds,
  useActionsOff,
} from "../actionsOff/actionsOff";

/** The two calls of the trust. Each one rejects with a `CoreError`. */
export type TrustApi = {
  getRepoTrust: (path: string) => Promise<RepoTrustInfo>;
  setRepoTrust: (path: string, trusted: boolean) => Promise<RepoTrustInfo>;
};

export const TRUST_LABEL = "Trust the settings of this repository";

/** What the trust allows. */
export const TRUST_ALLOWS =
  "When you trust a repository, the CLIs of the agents load its settings files and instruction files. Its hooks can run programs on your computer. Its command rules can let matching commands run with no approval request and outside the sandbox, also on the presets Ask and Edit in worktree. Trust only a repository whose settings you know.";

/**
 * Which files load (review P2-5): the files of the working folder of each
 * agent at its start, not the files that this panel showed.
 */
export const TRUST_WHICH_FILES =
  "Each agent loads the files of its own working folder at each start. A worktree can hold another branch with other files, and an agent on Full auto can change these files.";

/** What "not trusted" costs. */
export const NOT_TRUSTED_COSTS =
  "Not trusted (the default): the agents start without the settings files, the instruction files and the skills of the repository. Your own settings of each CLI still apply; one CLI then also hides your own skills. The app tells each agent to read the instruction files of the repository with its file tools.";

/** When the wizard writes the trust (review recommendation 7). */
export const SAVED_AT_ONCE =
  "The app saves the trust at once. It stays when you cancel the New room wizard.";

/** When a change applies, for a room that exists. */
export const APPLIES_AT_START =
  "A change applies at the next start of each agent. A running agent keeps the settings that it started with.";

/** The quiet indicator of a room whose repository is not trusted. */
export const NOT_TRUSTED_INDICATOR = "Repository settings not trusted";

/**
 * Issue #444: the header text when the read of the trust failed. Without it,
 * the header shows nothing, as for a trusted repository.
 */
export const TRUST_UNKNOWN = "Repository trust unknown";

/** The explanation of `TRUST_UNKNOWN`. */
export const TRUST_UNKNOWN_EXPLAINED =
  "The app could not read the trust of the settings of the repository. Room settings shows the error and can read it again.";

/** Beside the indicator after a change in the room (review recommendation 5). */
export const TRUST_CHANGED = "Trust changed: it applies at the next start of each agent.";

/** The explanation of the indicator. */
export const NOT_TRUSTED_EXPLAINED =
  "The agents start without the settings files and the instruction files of the repository. Room settings has the switch. A change applies at the next start of each agent.";

type Load =
  | { state: "loading" }
  | { state: "loaded"; info: RepoTrustInfo }
  | { state: "failed"; error: CoreError };

export type RepoTrustPanelProps = {
  /** An absolute folder. The core finds the root of its repository. */
  path: string;
  api: TrustApi;
  /** The heading. Default: "Settings of the repository". */
  title?: string;
  /** Show that a change applies at the next start (a room that exists). */
  existing: boolean;
  /**
   * Called with each state that the core gave, after a read or a change.
   * `changed` is `true` after a change that this panel sent.
   */
  onChange?: (info: RepoTrustInfo, changed: boolean) => void;
  /**
   * A change of this number reads the trust again, with no "Checking" line
   * (review P2-6: another panel of the same root changed it).
   */
  version?: number;
};

/**
 * The trust of one repository: the files that the CLIs would load, the
 * switch, and what the switch allows and costs. A change to "trusted" asks
 * first in a dialog, with the focus on Cancel. A change to "not trusted"
 * needs no question.
 */
/** The phone: why Back waits while the trust changes. */
export const TRUST_REASON = pageWriteReason("Saving the trust of the repository.");

export function RepoTrustPanel(props: RepoTrustPanelProps): JSX.Element {
  const { path, api } = props;
  const id = useId();
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const [busy, setBusy] = useState(false);
  // The phone: the page and the question wait for the change, at most 30 s.
  const write = usePageWrite(busy, TRUST_REASON, {
    key: `trust:${path}`,
    what: `The trust of the repository ${path} was not changed`,
  });
  const [error, setError] = useState<CoreError | null>(null);
  const [asking, setAsking] = useState(false);
  const request = useRef(0);
  // A second click before React shows `busy` (a double click) does nothing.
  const sending = useRef(false);
  const switchRef = useRef<HTMLInputElement>(null);
  const onChange = useRef(props.onChange);
  onChange.current = props.onChange;
  const read = useRef(api.getRepoTrust);
  read.current = api.getRepoTrust;

  function show(info: RepoTrustInfo, changed = false): void {
    setLoad({ state: "loaded", info });
    onChange.current?.(info, changed);
  }

  function reload(target: string, quiet = false): void {
    request.current += 1;
    const mine = request.current;
    if (!quiet) setLoad({ state: "loading" });
    setError(null);
    read.current(target).then(
      (info) => {
        if (request.current === mine) show(info);
      },
      (reason: unknown) => {
        if (request.current === mine) setLoad({ state: "failed", error: toCoreError(reason) });
      },
    );
  }

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new path reads again; `reload` reads the latest call.
  useEffect(() => {
    reload(path);
    return () => {
      request.current += 1;
    };
  }, [path]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new version reads again.
  useEffect(() => {
    if (props.version !== undefined && props.version > 0) reload(path, true);
  }, [props.version]);

  // Phone issue 1.3 (docs/design-phone.md, section 11.1): `data://changed`
  // with `repo_trust`, or a resync, reads again while the panel shows.
  const changes = useDataRevision("repo_trust");
  const firstChanges = useRef(changes);
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new count reads again.
  useEffect(() => {
    if (changes === firstChanges.current) return;
    firstChanges.current = changes;
    reload(path, true);
  }, [changes]);

  // Design 12 (issue #632): the trust is off while the phone has no connection.
  const actionsOff = useActionsOff();
  async function change(trusted: boolean): Promise<void> {
    if (sending.current || actionsOff.off) return;
    sending.current = true;
    setBusy(true);
    setError(null);
    request.current += 1;
    const mine = request.current;
    try {
      const info = await api.setRepoTrust(path, trusted);
      write.succeeded();
      if (request.current === mine) show(info, true);
    } catch (reason: unknown) {
      if (request.current === mine) setError(toCoreError(reason));
      write.failed(reason);
    } finally {
      sending.current = false;
      setBusy(false);
      setAsking(false);
    }
  }

  const title = props.title ?? "Settings of the repository";
  return (
    <section className="repo-trust" aria-labelledby={`${id}-title`}>
      <h3 id={`${id}-title`}>{title}</h3>
      {load.state === "loading" && <p className="hint">Checking the settings of the repository…</p>}
      {load.state === "failed" && (
        <div className="field-error" role="alert">
          The trust of the repository could not be read:{" "}
          <span className="repo-trust-text">{errorText(load.error)}</span>{" "}
          <button type="button" onClick={() => reload(path)}>
            Read again
          </button>
        </div>
      )}
      {load.state === "loaded" && (
        <TrustBody
          id={id}
          info={load.info}
          busy={busy}
          off={actionsOff}
          existing={props.existing}
          switchRef={switchRef}
          onTrust={() => setAsking(true)}
          onDistrust={() => void change(false)}
        />
      )}
      {error !== null && (
        <p className="field-error" role="alert">
          The trust was not changed: <span className="repo-trust-text">{errorText(error)}</span>
        </p>
      )}
      {!asking && <LateLine late={write.late} />}
      {asking && load.state === "loaded" && (
        <TrustQuestion
          root={load.info.root ?? path}
          busy={write.holding}
          late={write.late}
          off={actionsOff}
          returnFocus={[switchRef]}
          onTrust={() => void change(true)}
          onClose={() => setAsking(false)}
        />
      )}
    </section>
  );
}

function TrustBody(props: {
  id: string;
  info: RepoTrustInfo;
  busy: boolean;
  off: ActionsOff;
  existing: boolean;
  switchRef: RefObject<HTMLInputElement | null>;
  onTrust: () => void;
  onDistrust: () => void;
}): JSX.Element {
  const { id, info } = props;
  if (info.root === null) {
    return <p className="hint">The folder does not exist, so the app cannot trust its settings.</p>;
  }
  return (
    <>
      <p className="hint">
        Repository:{" "}
        <bdi className="repo-trust-text" dir="ltr">
          {shortenHome(info.root)}
        </bdi>
      </p>
      {info.settings.length > 0 ? (
        <div>
          <p>This repository has settings files that the CLIs load when you trust it:</p>
          <ul className="repo-trust-files" aria-label="Settings files of the repository">
            {info.settings.map((line) => (
              <li key={line}>
                <bdi className="repo-trust-text">{line}</bdi>
              </li>
            ))}
          </ul>
        </div>
      ) : (
        <p className="hint">
          The repository has no settings files of the CLIs now, in its root or in the folders down
          to this folder. A trust also applies to settings files that come later.
        </p>
      )}
      {info.instructions.length > 0 && (
        <div>
          <p>Instruction files that the CLIs load only when you trust the repository:</p>
          <ul className="repo-trust-files" aria-label="Instruction files of the repository">
            {info.instructions.map((line) => (
              <li key={line}>
                <bdi className="repo-trust-text">{line}</bdi>
              </li>
            ))}
          </ul>
        </div>
      )}
      <label className="repo-trust-switch">
        <input
          ref={props.switchRef}
          type="checkbox"
          checked={info.trusted}
          disabled={props.busy || props.off.off}
          aria-describedby={joinIds(`${id}-allows ${id}-costs ${id}-applies`, props.off.noteId)}
          onChange={(event) => {
            if (event.target.checked) {
              props.onTrust();
            } else {
              props.onDistrust();
            }
          }}
        />
        {TRUST_LABEL}
      </label>
      <ActionsOffNote state={props.off} />
      <p className="hint" id={`${id}-allows`}>
        {TRUST_ALLOWS} {TRUST_WHICH_FILES}
      </p>
      <p className="hint" id={`${id}-costs`}>
        {NOT_TRUSTED_COSTS}
      </p>
      <p className="hint" id={`${id}-applies`}>
        {props.existing ? APPLIES_AT_START : SAVED_AT_ONCE}
      </p>
      <p className="muted" role="status">
        {info.trusted ? "Trusted in this app." : "Not trusted."}
      </p>
    </>
  );
}

/**
 * The question of Trust. After the time limit of the change (`late`), Trust
 * stays off by itself, also with no other guard (exported for its test).
 */
export function TrustQuestion(props: {
  root: string;
  busy: boolean;
  late: boolean;
  /** Design 12 (issue #632): the phone has no connection. */
  off?: ActionsOff | undefined;
  returnFocus: RefObject<HTMLElement | null>[];
  onTrust: () => void;
  onClose: () => void;
}): JSX.Element {
  const id = useId();
  const cancel = useRef<HTMLButtonElement>(null);
  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-text`}
      initialFocus={cancel}
      returnFocus={props.returnFocus}
      busy={props.busy}
      onClose={props.onClose}
    >
      <h2 id={`${id}-title`}>Trust the settings of this repository?</h2>
      <p>
        <bdi className="repo-trust-text" dir="ltr">
          {shortenHome(props.root)}
        </bdi>
      </p>
      <p id={`${id}-text`}>
        {TRUST_ALLOWS} {TRUST_WHICH_FILES}
      </p>
      <LateLine late={props.late} />
      <div className="room-actions-dialog-buttons">
        {/* The second click of a double click on the switch can land here
            when the dialog opens under the pointer: it does not trust. */}
        <button
          type="button"
          aria-disabled={props.busy || props.late || props.off?.off === true}
          aria-describedby={props.off?.noteId}
          onClick={(event) => {
            if (event.detail < 2 && !props.late && props.off?.off !== true) props.onTrust();
          }}
        >
          {props.busy || props.late ? "Saving…" : "Trust"}
        </button>
        {/* Not `disabled` while busy: a disabled control loses the focus. */}
        <button
          ref={cancel}
          type="button"
          className="primary"
          aria-disabled={props.busy}
          onClick={() => {
            if (!props.busy) props.onClose();
          }}
        >
          Cancel
        </button>
      </div>
      {props.off !== undefined && <ActionsOffNote state={props.off} />}
    </Modal>
  );
}
