// A modal dialog of the room actions (docs/design-m4.md, sections 6.5, 8.2
// and 8.3). The UI must not use `window.confirm`: a question to the user is
// a component. The page has no `<dialog>` element with `showModal` in the
// test DOM, so this component makes the modal itself: a layer over the page
// takes the clicks, and Tab and Shift+Tab stay in the dialog.

import {
  type JSX,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useRef,
} from "react";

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
  onClose: () => void;
  children: ReactNode;
};

/** The elements that Tab can reach in the dialog. */
const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [href], [tabindex]:not([tabindex="-1"])';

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

  useEffect(() => {
    const active = document.activeElement;
    opener.current = active instanceof HTMLElement && active !== document.body ? active : null;
    focusTarget.current?.focus();
    return () => {
      // Back to the control that opened the dialog, when it still exists.
      const back = [...returnFocus.current.map((ref) => ref.current), opener.current].find(
        (element) => element?.isConnected === true,
      );
      back?.focus();
    };
  }, [focusTarget]);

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

  return (
    <div className="room-actions-layer">
      <div
        ref={box}
        className="room-actions-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={props.titleId}
        aria-describedby={props.describedBy}
        onKeyDown={onKeyDown}
      >
        {props.children}
      </div>
    </div>
  );
}
