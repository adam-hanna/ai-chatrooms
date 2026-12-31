// A notice under a sheet (issue #616). A sheet or a dialog (`Modal`) makes
// each other child of the body `inert`, so a notice (role `alert` or
// `status`) that comes while the sheet is open is out of the accessibility
// tree: a screen reader does not read it, and does not read it after the
// sheet closes either, because it is not new then.
//
// Fix 1 of the issue: one live region that is a child of the body, a sibling
// of the host of each sheet, which `Modal` leaves out of `inert`
// (`OUTSIDE_INERT`). While a sheet is open, the text of each new notice of
// the shell and of the app goes into it. With no sheet, the notice itself
// is in the tree and is read, so the region stays empty (no second reading).
// A notice whose text changes in place (the same element) is read again.
// Under the cover (the app in the background, or the lock) nothing is read,
// and the region goes empty, so that no old text stays in the tree.

import { type JSX, type RefObject, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { OUTSIDE_INERT, SHEET_HOST_CLASS } from "../../features/roomSettings/Modal";

/** The class of each notice that the region reads. */
const NOTICE = ".notice";

/** The text of a notice, with no text of its buttons ("OK", "Open"). */
export function noticeText(notice: Element): string {
  const copy = notice.cloneNode(true) as Element;
  for (const button of copy.querySelectorAll("button")) button.remove();
  return (copy.textContent ?? "").replace(/\s+/g, " ").trim();
}

/** A sheet is open: the host of a `Modal` is in the body. */
function sheetOpen(): boolean {
  return document.body.querySelector(`:scope > .${SHEET_HOST_CLASS}`) !== null;
}

type Said = { id: number; text: string };

/**
 * The live region. `root`: the part of the shell that holds the notices.
 * `cover`: the cover is on, so nothing is read.
 */
export function SheetAnnouncer(props: {
  root: RefObject<HTMLElement | null>;
  cover: boolean;
}): JSX.Element {
  const [said, setSaid] = useState<Said | null>(null);
  const next = useRef(0);
  const cover = useRef(props.cover);
  cover.current = props.cover;
  const { root } = props;

  useEffect(() => {
    const element = root.current;
    if (element === null) return;
    const observer = new MutationObserver((records) => {
      if (cover.current || !sheetOpen()) return;
      // Each notice once, in the order of the records.
      const notices = new Set<Element>();
      for (const record of records) {
        // A change inside a notice: its text changed in place.
        const target =
          record.target instanceof Element ? record.target : record.target.parentElement;
        const changed = target?.closest(NOTICE);
        if (changed !== null && changed !== undefined && element.contains(changed)) {
          notices.add(changed);
        }
        for (const node of record.addedNodes) {
          if (!(node instanceof Element)) continue;
          const found = node.matches(NOTICE) ? [node] : [...node.querySelectorAll(NOTICE)];
          for (const notice of found) notices.add(notice);
        }
      }
      const texts: string[] = [];
      for (const notice of notices) {
        if (!notice.isConnected) continue;
        const text = noticeText(notice);
        if (text.length > 0) texts.push(text);
      }
      if (texts.length === 0) return;
      next.current += 1;
      setSaid({ id: next.current, text: texts.join(" ") });
    });
    observer.observe(element, { childList: true, subtree: true, characterData: true });
    return () => observer.disconnect();
  }, [root]);

  // The cover (also the lock): the region goes empty at once.
  useEffect(() => {
    if (props.cover) setSaid(null);
  }, [props.cover]);

  // The region goes empty when the sheet closes, so that an old text is not
  // read again by a screen reader that moves through the page.
  useEffect(() => {
    if (said === null) return;
    const observer = new MutationObserver(() => {
      if (!sheetOpen()) setSaid(null);
    });
    observer.observe(document.body, { childList: true });
    return () => observer.disconnect();
  }, [said]);

  return createPortal(
    <div
      className="phone-sr-only phone-announcer"
      // A live region with no role: the screens keep one element with the
      // role "status" (the line of the link), and this one only speaks.
      aria-live="polite"
      {...{ [OUTSIDE_INERT]: "" }}
    >
      {said !== null && !props.cover && <p key={said.id}>{said.text}</p>}
    </div>,
    document.body,
  );
}
