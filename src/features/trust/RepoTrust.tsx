// The trust of the settings of a repository (issue #370; docs/design-m4.md,
// section 20.6). The user decides it in the app, for each repository. The
// default is "not trusted". The record is in the core; this part shows it and
// sends the change. The core gives the list of the files that the CLIs load
// (with the name of each CLI), so no provider name is in this file.

import { type JSX, type RefObject, useEffect, useId, useRef, useState } from "react";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { Modal } from "../roomSettings/Modal";
import "../roomSettings/roomSettings.css";
import "./trust.css";

/** The two calls of the trust. Each one rejects with a `CoreError`. */
export type TrustApi = {
  getRepoTrust: (path: string) => Promise<RepoTrustInfo>;
  setRepoTrust: (path: string, trusted: boolean) => Promise<RepoTrustInfo>;
};

export const TRUST_LABEL = "Trust the settings of this repository";

/** What the trust allows. */
export const TRUST_ALLOWS =
  "When you trust a repository, the CLIs of the agents load its settings files. These files can run programs on your computer and change what an agent does with no approval request, also on the presets Ask and Edit in worktree. Trust only a repository whose settings you know.";

/** What "not trusted" costs. */
export const NOT_TRUSTED_COSTS =
  "Not trusted (the default): the agents start without the settings files and the instruction files of the repository. Your own settings of each CLI still apply. The app tells each agent to read the instruction files of the repository with its file tools.";

/** When a change applies, for a room that exists. */
export const APPLIES_AT_START =
  "A change applies at the next start of each agent. A running agent keeps the settings that it started with.";

/** The quiet indicator of a room whose repository is not trusted. */
export const NOT_TRUSTED_INDICATOR = "Repository settings not trusted";

/** The explanation of the indicator. */
export const NOT_TRUSTED_EXPLAINED =
  "The agents start without the settings files and the instruction files of the repository. Room settings has the switch.";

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
  /** Called with each state that the core gave, after a read or a change. */
  onChange?: (info: RepoTrustInfo) => void;
};

/**
 * The trust of one repository: the files that the CLIs would load, the
 * switch, and what the switch allows and costs. A change to "trusted" asks
 * first in a dialog, with the focus on Cancel. A change to "not trusted"
 * needs no question.
 */
export function RepoTrustPanel(props: RepoTrustPanelProps): JSX.Element {
  const { path, api } = props;
  const id = useId();
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<CoreError | null>(null);
  const [asking, setAsking] = useState(false);
  const request = useRef(0);
  const switchRef = useRef<HTMLInputElement>(null);
  const onChange = useRef(props.onChange);
  onChange.current = props.onChange;
  const read = useRef(api.getRepoTrust);
  read.current = api.getRepoTrust;

  function show(info: RepoTrustInfo): void {
    setLoad({ state: "loaded", info });
    onChange.current?.(info);
  }

  function reload(target: string): void {
    request.current += 1;
    const mine = request.current;
    setLoad({ state: "loading" });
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

  async function change(trusted: boolean): Promise<void> {
    if (busy) return;
    setBusy(true);
    setError(null);
    request.current += 1;
    const mine = request.current;
    try {
      const info = await api.setRepoTrust(path, trusted);
      if (request.current === mine) show(info);
    } catch (reason: unknown) {
      if (request.current === mine) setError(toCoreError(reason));
    } finally {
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
      {asking && load.state === "loaded" && (
        <TrustQuestion
          root={load.info.root ?? path}
          busy={busy}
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
          The root of this repository has no settings files of the CLIs now. A trust also applies to
          settings files that come later.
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
          disabled={props.busy}
          aria-describedby={`${id}-allows ${id}-costs${props.existing ? ` ${id}-applies` : ""}`}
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
      <p className="hint" id={`${id}-allows`}>
        {TRUST_ALLOWS}
      </p>
      <p className="hint" id={`${id}-costs`}>
        {NOT_TRUSTED_COSTS}
      </p>
      {props.existing && (
        <p className="hint" id={`${id}-applies`}>
          {APPLIES_AT_START}
        </p>
      )}
      <p className="muted" role="status">
        {info.trusted ? "Trusted in this app." : "Not trusted."}
      </p>
    </>
  );
}

function TrustQuestion(props: {
  root: string;
  busy: boolean;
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
      <p id={`${id}-text`}>{TRUST_ALLOWS}</p>
      <div className="room-actions-dialog-buttons">
        <button type="button" aria-disabled={props.busy} onClick={props.onTrust}>
          {props.busy ? "Saving…" : "Trust"}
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
    </Modal>
  );
}
