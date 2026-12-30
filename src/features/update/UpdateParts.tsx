// The places of the updater in the window (docs/design-updater.md, section
// 9.1): the line at the bottom of the sidebar, the line after a restart, and
// the page that covers the window during `Installing` and in `Broken`. The
// dialog is in `UpdateDialog.tsx`, the settings group in
// `src/features/settings/UpdatesGroup.tsx`.

import { type JSX, type RefObject, useCallback, useEffect, useId, useRef, useState } from "react";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { errorText, shortenHome } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import type { UpdateApi } from "./api";
import { coverView, earlierAppText, resultView, SWITCH_OFF_TEXT, sidebarText } from "./updateText";
import "./update.css";

/**
 * The open state of the dialog. The app opens no dialog by itself, except at
 * the end of a download that the user started (section 9.1): the step from
 * `Downloading` to `Confirm` opens it, and so does the step back to `Idle`
 * with an error or with a reason to open the release page. A cancel (no
 * error) does not open it. A status that the UI reads first in
 * `Confirm` (a new window) does not open it; the sidebar line does.
 */
export function useUpdateDialog(status: UpdateStatus | null): {
  open: boolean;
  /** The control that opened the dialog gets the focus back. */
  opener: RefObject<HTMLElement | null>;
  show: (from: HTMLElement | null) => void;
  close: () => void;
} {
  const [open, setOpen] = useState(false);
  const opener = useRef<HTMLElement | null>(null);
  const kind = status?.phase.kind ?? null;
  // A download that ends with an error or with a reason to open the release
  // page (rows 4 and 6 of section 7) is also an end of the download.
  const endsBadly =
    (kind === "idle" || kind === "checking") &&
    (status?.error != null || status?.offer?.action.kind === "open_page");
  const previous = useRef(kind);
  useEffect(() => {
    if (previous.current === "downloading" && (kind === "confirm" || endsBadly)) {
      // The focus goes back to the element that had it, as for each dialog.
      opener.current = null;
      setOpen(true);
    }
    previous.current = kind;
  }, [kind, endsBadly]);
  const show = useCallback((from: HTMLElement | null) => {
    opener.current = from;
    setOpen(true);
  }, []);
  const close = useCallback(() => setOpen(false), []);
  return { open, opener, show, close };
}

/** The line at the bottom of the sidebar (section 9.1). It is a button that opens the dialog. */
export function UpdateSidebarLine(props: {
  status: UpdateStatus | null;
  onOpen: (from: HTMLElement) => void;
}): JSX.Element | null {
  const text = sidebarText(props.status);
  if (text === null) return null;
  return (
    <div className="update-sidebar-dock">
      <button
        type="button"
        className="update-sidebar-line"
        onClick={(event) => props.onOpen(event.currentTarget)}
      >
        {text}
      </button>
    </div>
  );
}

/**
 * The line after a restart (section 9.1): "Updated to 0.3.0", or "The update
 * to 0.3.0 failed" with the error and "Try again". Close removes it in the
 * core (`dismiss_update_result`).
 */
export function UpdateResultLine(props: {
  status: UpdateStatus | null;
  api: UpdateApi;
  onOpen: (from: HTMLElement | null) => void;
}): JSX.Element | null {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<CoreError | null>(null);
  const view = resultView(props.status);
  if (view === null) return null;
  const status = props.status;

  async function run(step: () => Promise<void>): Promise<void> {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await step();
    } catch (reason: unknown) {
      setError(toCoreError(reason));
    } finally {
      setBusy(false);
    }
  }

  /**
   * "Try again": a download of the offer when the core has one that the app
   * can install, else a check (no offer is known after a restart until the
   * first check). The line goes only after that step started, so that a
   * refusal shows on the line.
   */
  async function tryAgain(): Promise<void> {
    if (status?.offer?.action.kind === "install") {
      await props.api.startUpdate();
      props.onOpen(null);
    } else {
      await props.api.checkForUpdate();
    }
    await props.api.dismissUpdateResult();
  }

  return (
    <div
      className={`notice update-result ${view.kind === "failed" ? "notice-error" : "update-result-ok"}`}
      role={view.kind === "failed" ? "alert" : "status"}
    >
      <span>{view.kind === "failed" ? `${view.text}: ${view.error}` : view.text}</span>
      <span className="update-result-buttons">
        {/* With the switch off the core refuses the check and the start (5.2). */}
        {view.kind === "failed" && status?.autoCheck === true && (
          <button type="button" aria-disabled={busy} onClick={() => void run(tryAgain)}>
            Try again
          </button>
        )}
        <button
          type="button"
          aria-disabled={busy}
          onClick={() => void run(() => props.api.dismissUpdateResult())}
        >
          Close
        </button>
      </span>
      {view.kind === "failed" && status?.autoCheck === false && <span>{SWITCH_OFF_TEXT}</span>}
      {error !== null && <span className="field-error">{errorText(error)}</span>}
    </div>
  );
}

/**
 * The page of `Installing` and `Broken` (sections 7.2 and 9.2). It covers
 * the window: during `Installing` it has no button, and the UI shows no error
 * of another command. `Broken` keeps the window open with the path of the
 * earlier app and the release page.
 */
export function UpdateCover(props: {
  status: UpdateStatus | null;
  api: UpdateApi;
}): JSX.Element | null {
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const [error, setError] = useState<CoreError | null>(null);
  const [opening, setOpening] = useState(false);
  const view = coverView(props.status);
  const kind = view?.kind ?? null;

  useEffect(() => {
    if (kind !== null) heading.current?.focus();
  }, [kind]);

  if (view === null) return null;

  async function openPage(): Promise<void> {
    if (opening) return;
    setOpening(true);
    setError(null);
    try {
      await props.api.openReleasePage();
    } catch (reason: unknown) {
      setError(toCoreError(reason));
    } finally {
      setOpening(false);
    }
  }

  return (
    <section className="update-cover" aria-labelledby={`${id}-title`}>
      <div className="update-cover-box">
        {view.kind === "installing" ? (
          <div role="status">
            <h1 id={`${id}-title`} ref={heading} tabIndex={-1}>
              {view.text}
            </h1>
          </div>
        ) : (
          <>
            <h1 id={`${id}-title`} ref={heading} tabIndex={-1}>
              The update failed
            </h1>
            <p role="alert">
              {view.text}
              {view.path !== null && <> {earlierAppTextParts(view.path)}</>}
            </p>
            <p>{view.quit}</p>
            <button
              type="button"
              className="primary"
              aria-disabled={opening}
              onClick={() => void openPage()}
            >
              Open release page
            </button>
            {error !== null && (
              <p className="field-error" role="alert">
                The release page did not open: {errorText(error)}
              </p>
            )}
          </>
        )}
      </div>
    </section>
  );
}

/** "The earlier app is at <path>." with the path in its own box. */
function earlierAppTextParts(path: string): JSX.Element {
  const shown = shortenHome(path);
  const [before, after] = earlierAppText("\u0000").split("\u0000");
  return (
    <>
      {before}
      <bdi className="update-path" dir="ltr">
        {shown}
      </bdi>
      {after}
    </>
  );
}
