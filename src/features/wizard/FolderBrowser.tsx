// The folder browser of the wizard on the phone (docs/design-phone.md,
// section 15; phone issue 3.3). Nobody types a long path on a phone: the
// browser lists the folders that the core gives (`list_folders`), and "Use
// this folder" puts the path in the field of the wizard. The wizard then
// checks it with `inspect_repo`, as a typed path.
//
// The core decides each rule: the roots (the home folder and the folders of
// the rooms), folders only, at most 500, and a time limit of 5 s. The
// browser only shows the page and the sentence of a refusal. It is a read:
// the sheet never refuses to close.

import { type JSX, type RefObject, useEffect, useId, useRef, useState } from "react";
import type { FolderPage } from "../../bindings/FolderPage";
import { errorText } from "../../core/coreText";
import { type CoreError, toCoreError } from "../../core/errors";
import { visibleText } from "../approvals/inputView";
import { Modal } from "../roomSettings/Modal";
import type { FolderApi } from "./folderApi";

/** The note of a folder with more than 500 folders. */
export const MORE_FOLDERS_TEXT =
  "This folder has more than 500 folders. The list shows the first 500 by name. To choose another one, type its path in the field.";

/** The name of the list of the roots. */
export const ROOTS_TITLE = "Places";

export function FolderBrowser(props: {
  api: FolderApi;
  /** The folder to open first: the path of the field when it is absolute, else the roots. */
  start: string | null;
  onChoose: (path: string) => void;
  onClose: () => void;
  returnFocus: RefObject<HTMLElement | null>[];
}): JSX.Element {
  const id = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const [page, setPage] = useState<FolderPage | null>(null);
  const [reading, setReading] = useState<string | null | undefined>(props.start);
  const [error, setError] = useState<{ path: string | null; error: CoreError } | null>(null);
  const request = useRef(0);
  const first = useRef(true);
  const { api } = props;

  // One read for each folder that the user opens. An older answer changes nothing.
  useEffect(() => {
    if (reading === undefined) return;
    request.current += 1;
    const mine = request.current;
    const path = reading;
    const fromStart = first.current;
    first.current = false;
    api.listFolders({ path }).then(
      (answer) => {
        if (request.current !== mine) return;
        setPage(answer);
        setError(null);
        setReading(undefined);
      },
      (reason: unknown) => {
        if (request.current !== mine) return;
        // The path of the field is not a folder that the core lists: open
        // the roots in its place, with no error.
        if (fromStart && path !== null) {
          setReading(null);
          return;
        }
        setError({ path, error: toCoreError(reason) });
        setReading(undefined);
      },
    );
  }, [api, reading]);

  // After each new page the heading takes the focus: the list changed, and
  // the button of the tap went away.
  useEffect(() => {
    if (page !== null) heading.current?.focus();
  }, [page]);

  const busy = reading !== undefined;
  const path = page?.path ?? null;
  // A name or a path shows each invisible character as `[U+XXXX]`, as the
  // approvals tray does: the user picks the folder that the agents work in
  // (review of PR #608, P3 8).
  const title = path === null ? ROOTS_TITLE : visibleText(path);
  return (
    <Modal
      titleId={`${id}-title`}
      describedBy={`${id}-path`}
      initialFocus={heading}
      returnFocus={props.returnFocus}
      busy={false}
      className="folder-browser"
      onClose={props.onClose}
    >
      <h2 id={`${id}-title`} className="folder-browser-title" ref={heading} tabIndex={-1}>
        Choose a folder
      </h2>
      {/* The full path is text, not a hover title (design 14.1). */}
      <p id={`${id}-path`} className="folder-browser-path" dir="auto">
        {title}
      </p>
      {/* The mark of the folder that shows. The page of the home folder has
          no mark on its folders (design-phone 15): the mark comes when the
          user opens one. */}
      {page?.isGitRepo === true && (
        <p className="folder-browser-page-git">
          <span className="badge folder-browser-git">Git repository</span>
        </p>
      )}
      <div className="folder-browser-nav">
        {page !== null && page.path !== null && (
          <button type="button" disabled={busy} onClick={() => setReading(page.parent ?? null)}>
            {page.parent === null ? `Up to ${ROOTS_TITLE}` : "Up one folder"}
          </button>
        )}
      </div>
      <p className="folder-browser-status" role="status">
        {busy ? "Reading the folders…" : ""}
      </p>
      {error !== null && (
        <div className="field-error folder-browser-error" role="alert">
          <p>The folders could not be read: {errorText(error.error)}</p>
          <button type="button" onClick={() => setReading(error.path)}>
            Try again
          </button>{" "}
          {error.path !== null && (
            <button type="button" onClick={() => setReading(null)}>
              Show the {ROOTS_TITLE.toLowerCase()}
            </button>
          )}
        </div>
      )}
      {page !== null && page.folders.length === 0 && !busy && (
        <p className="muted">
          {page.path === null ? "No place to show." : "This folder has no folders."}
        </p>
      )}
      {page !== null && page.folders.length > 0 && (
        // biome-ignore lint/a11y/noRedundantRoles: VoiceOver does not read a ul with list-style none as a list.
        <ul className="folder-browser-list" role="list" aria-label={`Folders in ${title}`}>
          {page.folders.map((folder) => (
            <li key={folder.path}>
              <button
                type="button"
                className="folder-browser-item"
                disabled={busy}
                onClick={() => setReading(folder.path)}
              >
                <span className="folder-browser-name" dir="auto">
                  {visibleText(folder.name)}
                </span>
                {folder.isGitRepo && " "}
                {folder.isGitRepo && (
                  <span className="badge folder-browser-git">Git repository</span>
                )}
              </button>
            </li>
          ))}
        </ul>
      )}
      {page?.more === true && <p className="hint">{MORE_FOLDERS_TEXT}</p>}
      <div className="folder-browser-actions">
        <button type="button" onClick={props.onClose}>
          Cancel
        </button>
        <button
          type="button"
          className="primary"
          disabled={busy || path === null}
          onClick={() => {
            if (path !== null) props.onChoose(path);
          }}
        >
          Use this folder
        </button>
      </div>
    </Modal>
  );
}
