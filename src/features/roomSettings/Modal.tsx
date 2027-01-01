// A modal dialog of the room actions (docs/design-m4.md, sections 6.5, 8.2
// and 8.3). The UI must not use `window.confirm`: a question to the user is
// a component. The test DOM has no `showModal`, so this component makes the
// modal itself:
//
// - It renders in a portal on `document.body`, and sets `inert` on each
//   other child of the body (the app) while it is open. So no click, no Tab
//   and no screen reader reaches the page behind it (design-m4 8.3: the
//   delete is safe from a Reopen and a Close only because the dialog is
//   modal).
// - A press on the dark layer does not move the focus.
// - When the focus leaves the dialog in another way (for example a control
//   that became disabled), it goes back into the dialog.
// - Tab and Shift+Tab go round in the dialog.
//
// M5 (docs/design-m5.md, section 15.2): the agent dialog uses it too, with
// its own class for a wider box.
//
// The phone form (docs/design-phone.md, section 14.2, "Dialogs"; phone issue
// 3.2): the same dialog is a sheet from the bottom, with the same buttons and
// the same focus rules. It needs no prop: `platform.form` decides, and
// `Modal.phone.css` has the layout. The back gesture of the phone closes the
// top dialog as Escape does (`onClose`, not while `busy`). The stack of the
// back gesture comes through `BackLayersContext`; the phone build gives it
// (`src/phone/boot.tsx`, `src/phone/nav.ts`).

import {
  createContext,
  type FocusEvent,
  type JSX,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { platform } from "../../core/platform";
import "./Modal.phone.css";

/**
 * The layers that the back gesture of the phone closes, the top one first
 * (docs/design-phone.md, section 14.1). `push` adds a layer and returns the
 * function that removes it. The close function of a layer gives `false` when
 * the layer stays open (a dialog that is busy).
 */
export type BackLayers = {
  push(close: () => boolean | undefined): () => void;
};

/** The back stack of the phone build, or `null` (the desktop, and most tests). */
export const BackLayersContext = createContext<BackLayers | null>(null);

/**
 * Makes a page or a dialog one layer of the back stack while `open`. The back
 * gesture then calls `close`. With no stack (the desktop) it does nothing.
 *
 * The rules of a layer (docs/design-phone.md, section 14.1):
 *
 * - When `close` gives `true` (or nothing), the layer must really close: the
 *   stack removed it, so a layer that stays open has no layer, and the next
 *   gesture closes the layer under it.
 * - A layer with a write in flight gives `false`: it stays open, with its
 *   history entry. A dialog uses `busy`, a page `usePageBusy`.
 * - Back never traps the user. A page refuses Back only while a write with
 *   a time limit runs, and then shows why. A page whose write has no time
 *   limit leaves at once and stays mounted until the write ends.
 * - React runs the effects of a child before the effects of its parent. So
 *   the layer of a page comes before the content of the page in the tree (a
 *   sibling before it, not a parent of it). Else a dialog that mounts with
 *   the page is under the page in the stack.
 */
export function useBackLayer(open: boolean, close: () => boolean | undefined): void {
  const layers = useContext(BackLayersContext);
  const latest = useRef(close);
  latest.current = close;
  useEffect(() => {
    if (!open || layers === null) return;
    return layers.push(() => latest.current());
  }, [open, layers]);
}

/**
 * The guard of one page of the phone: `hold(reason)` says that a write runs,
 * and the function that it gives says that the write ended. The shell
 * decides what Back does on a page with a write in flight
 * (docs/design-phone.md, section 14.1):
 *
 * - The write has a time limit (a send of the composer: 30 s). The page
 *   refuses to close until the write ends, and the shell shows `reason`
 *   after each refused Back.
 * - The write has no time limit (an answer to an approval request). The page
 *   leaves at once, and stays mounted, not visible, until the write ends.
 *   So its state stays (no second answer), and the shell shows a failure
 *   that comes while the page does not show.
 */
export type PageGuard = { hold(reason: string): () => void };

/** The guard of the page that holds a component, or `null` (the desktop, a dialog test). */
export const PageGuardContext = createContext<PageGuard | null>(null);

/**
 * Says to the page of the phone that holds this component that a write runs
 * while `busy` (`PageGuard`). `reason` is the short text that the shell
 * shows when the page refuses Back, for example "Sending the message…".
 * With no page (the desktop) it does nothing.
 */
export function usePageBusy(busy: boolean, reason: string): void {
  const guard = useContext(PageGuardContext);
  useEffect(() => {
    if (!busy || guard === null) return;
    return guard.hold(reason);
  }, [busy, guard, reason]);
}

/** The class of the box of a dialog in the phone form: a sheet from the bottom. */
export const SHEET_CLASS = "room-actions-sheet";

export type ModalProps = {
  /** The ID of the title element. */
  titleId: string;
  /** The ID of the text that describes the dialog, if any. */
  describedBy?: string | undefined;
  /** The control that takes the focus when the dialog opens. */
  initialFocus: RefObject<HTMLElement | null>;
  /**
   * The controls that get the focus back when the dialog closes: the first
   * one that still is in the page. A click on a button in WebKit does not
   * focus the button, so the element that had the focus at the open is only
   * the last choice.
   */
  returnFocus: RefObject<HTMLElement | null>[];
  /** Escape closes the dialog, unless `busy`. */
  busy: boolean;
  /**
   * One more class of the dialog box, for a dialog with its own size (the
   * agent dialog of docs/design-m5.md, section 15.2: `agentForm/agentDialog.css`).
   */
  className?: string | undefined;
  /**
   * Closes the dialog: Escape, and the back gesture of the phone. It must
   * really close it (the rule of `useBackLayer`): the stack removed its
   * layer already.
   */
  onClose: () => void;
  children: ReactNode;
};

/** The elements that Tab can reach in the dialog. */
const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [href], [tabindex]:not([tabindex="-1"])';

/**
 * The attribute of a child of the body that a dialog leaves out of `inert`:
 * the live region of the phone shell (issue #616), so that a notice that
 * comes while a sheet is open is still read. The desktop has no such child.
 */
export const OUTSIDE_INERT = "data-outside-inert";

/** The class of the host of each open dialog: a child of the body. */
export const SHEET_HOST_CLASS = "room-actions-host";

/**
 * Sets `inert` on each child of the body but `host` and the children with
 * `OUTSIDE_INERT`, and returns the
 * function that gives each one its earlier value back.
 */
function makeOthersInert(host: HTMLElement): () => void {
  const changed: HTMLElement[] = [];
  for (const child of document.body.children) {
    if (
      child !== host &&
      child instanceof HTMLElement &&
      !child.hasAttribute("inert") &&
      !child.hasAttribute(OUTSIDE_INERT)
    ) {
      child.setAttribute("inert", "");
      changed.push(child);
    }
  }
  return () => {
    for (const child of changed) {
      child.removeAttribute("inert");
    }
  };
}

/**
 * A modal dialog: the focus goes to `initialFocus` when it opens, stays in
 * the dialog, and goes back to `returnFocus` when the dialog closes.
 */
export function Modal(props: ModalProps): JSX.Element {
  const box = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const focusTarget = props.initialFocus;
  const returnFocus = useRef(props.returnFocus);
  returnFocus.current = props.returnFocus;
  const phone = platform.form === "phone";
  // The back gesture of the phone: as Escape.
  useBackLayer(phone, () => {
    if (props.busy) return false;
    props.onClose();
    return true;
  });
  // The host of the portal: one element on the body for each open dialog.
  const [host] = useState(() => document.createElement("div"));

  // The layout effect runs before the focus effect below, so the page is
  // inert before the dialog takes the focus.
  useLayoutEffect(() => {
    host.className = SHEET_HOST_CLASS;
    document.body.appendChild(host);
    const restore = makeOthersInert(host);
    return () => {
      restore();
      host.remove();
    };
  }, [host]);

  useEffect(() => {
    const active = document.activeElement;
    opener.current = active instanceof HTMLElement && active !== document.body ? active : null;
    focusTarget.current?.focus();
    return () => {
      // Back to the control that opened the dialog, when it still exists.
      // The cleanup of the layout effect made the page usable again.
      const back = [...returnFocus.current.map((ref) => ref.current), opener.current].find(
        (element) => element?.isConnected === true,
      );
      back?.focus();
    };
  }, [focusTarget]);

  /** Puts the focus back into the dialog when it is not there. */
  function keepFocus(): void {
    const dialog = box.current;
    if (dialog === null || !dialog.isConnected || dialog.contains(document.activeElement)) {
      return;
    }
    const target = focusTarget.current ?? dialog.querySelector<HTMLElement>(FOCUSABLE);
    (target ?? dialog).focus();
  }

  function onFocusOut(event: FocusEvent<HTMLDivElement>): void {
    const next = event.relatedTarget;
    if (next instanceof Node && box.current?.contains(next) === true) {
      return;
    }
    // The focus went to the body or out of the dialog. Wait for the end of
    // the event: a close of the dialog also moves the focus.
    setTimeout(keepFocus, 0);
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
    if (event.key === "Escape") {
      event.preventDefault();
      if (!props.busy) props.onClose();
      return;
    }
    if (event.key !== "Tab" || box.current === null) {
      return;
    }
    const items = [...box.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
    const first = items[0];
    const last = items[items.length - 1];
    if (first === undefined || last === undefined) {
      event.preventDefault();
      return;
    }
    const active = document.activeElement;
    if (event.shiftKey && (active === first || !box.current.contains(active))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (active === last || !box.current.contains(active))) {
      event.preventDefault();
      first.focus();
    }
  }

  return createPortal(
    // biome-ignore lint/a11y/noStaticElementInteractions: the layer only keeps the focus in the dialog; it is no control.
    <div
      className="room-actions-layer"
      // A press on the layer does not move the focus out of the dialog.
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) event.preventDefault();
      }}
    >
      <div
        ref={box}
        className={["room-actions-dialog", phone ? SHEET_CLASS : null, props.className ?? null]
          .filter((name) => name !== null)
          .join(" ")}
        role="dialog"
        aria-modal="true"
        aria-labelledby={props.titleId}
        aria-describedby={props.describedBy}
        // The dialog itself can take the focus as the last choice.
        tabIndex={-1}
        onKeyDown={onKeyDown}
        onBlur={onFocusOut}
      >
        {props.children}
      </div>
    </div>,
    host,
  );
}
