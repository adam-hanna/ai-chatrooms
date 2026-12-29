// A fake layout for the DOM tests of the timeline. jsdom computes no layout:
// each size and each scroll position is 0. This helper gives the scroll box
// of the timeline a height, a scroll position and a content height, and gives
// each row a position, so that a test can check the scroll rules. The app
// does not import this file.

import { fireEvent } from "@testing-library/react";

const SCROLL_CLASS = "timeline-scroll";
const ITEM_SELECTOR = ".timeline-item";
const OLDER_SELECTOR = ".timeline-older";
/** The height of the "Show older messages" box. */
export const OLDER_HEIGHT = 40;

export type FakeLayout = {
  /** The scroll box of the timeline. */
  box: () => HTMLElement;
  top: () => number;
  /** The largest scroll position. */
  maxTop: () => number;
  /** Scrolls as a user does: sets the position, then sends `scroll`. */
  scrollTo: (top: number) => void;
  /** The distance of a row from the top of the view. */
  offsetOf: (seq: number) => number;
  /** The height of each row from now on. */
  setRowHeight: (height: (seq: number) => number) => void;
  restore: () => void;
};

/**
 * Installs the fake layout on `Element.prototype`. Call `restore()` after the
 * test. Only the scroll box of the timeline and its rows get the fake values.
 */
export function installFakeLayout(viewHeight = 300, rowHeight = 100): FakeLayout {
  let top = 0;
  let heightOf = (_seq: number) => rowHeight;
  const descriptors = {
    clientHeight: Object.getOwnPropertyDescriptor(Element.prototype, "clientHeight"),
    scrollHeight: Object.getOwnPropertyDescriptor(Element.prototype, "scrollHeight"),
    scrollTop: Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop"),
    getBoundingClientRect: Object.getOwnPropertyDescriptor(
      Element.prototype,
      "getBoundingClientRect",
    ),
  };

  const box = (): HTMLElement => {
    const element = document.querySelector<HTMLElement>(`.${SCROLL_CLASS}`);
    if (element === null) {
      throw new Error("no timeline scroll box");
    }
    return element;
  };
  const rows = (element: Element) => [...element.querySelectorAll<HTMLElement>(ITEM_SELECTOR)];
  const seqOf = (row: HTMLElement) => Number(row.dataset.seq);
  const olderHeight = (element: Element) =>
    element.querySelector(OLDER_SELECTOR) === null ? 0 : OLDER_HEIGHT;
  const contentHeight = (element: Element) =>
    olderHeight(element) + rows(element).reduce((sum, row) => sum + heightOf(seqOf(row)), 0);
  const maxTopOf = (element: Element) => Math.max(0, contentHeight(element) - viewHeight);
  /** The top of a row in the content, from the top of the scroll box content. */
  const contentTop = (element: Element, target: HTMLElement): number => {
    let y = olderHeight(element);
    for (const row of rows(element)) {
      if (row === target) {
        return y;
      }
      y += heightOf(seqOf(row));
    }
    return y;
  };
  const isBox = (element: Element) => element.classList.contains(SCROLL_CLASS);

  Object.defineProperty(Element.prototype, "clientHeight", {
    configurable: true,
    get(this: Element) {
      return isBox(this) ? viewHeight : 0;
    },
  });
  Object.defineProperty(Element.prototype, "scrollHeight", {
    configurable: true,
    get(this: Element) {
      return isBox(this) ? contentHeight(this) : 0;
    },
  });
  Object.defineProperty(Element.prototype, "scrollTop", {
    configurable: true,
    get(this: Element) {
      return isBox(this) ? top : 0;
    },
    set(this: Element, value: number) {
      if (isBox(this)) {
        top = Math.max(0, Math.min(value, maxTopOf(this)));
      }
    },
  });
  Object.defineProperty(Element.prototype, "getBoundingClientRect", {
    configurable: true,
    value(this: Element): DOMRect {
      if (isBox(this)) {
        return rect(0, viewHeight);
      }
      const row = this.closest<HTMLElement>(ITEM_SELECTOR);
      const scroll = this.closest(`.${SCROLL_CLASS}`);
      if (row === null || scroll === null) {
        return rect(0, 0);
      }
      return rect(contentTop(scroll, row) - top, heightOf(seqOf(row)));
    },
  });

  return {
    box,
    top: () => top,
    maxTop: () => maxTopOf(box()),
    scrollTo(value: number) {
      const element = box();
      element.scrollTop = value;
      fireEvent.scroll(element);
    },
    offsetOf(seq: number) {
      const row = box().querySelector<HTMLElement>(`${ITEM_SELECTOR}[data-seq="${seq}"]`);
      if (row === null) {
        throw new Error(`no row #${seq}`);
      }
      return row.getBoundingClientRect().top;
    },
    setRowHeight(height: (seq: number) => number) {
      heightOf = height;
    },
    restore() {
      for (const [name, descriptor] of Object.entries(descriptors)) {
        if (descriptor === undefined) {
          Reflect.deleteProperty(Element.prototype, name);
        } else {
          Object.defineProperty(Element.prototype, name, descriptor);
        }
      }
    },
  };
}

function rect(y: number, height: number): DOMRect {
  return {
    x: 0,
    y,
    width: 600,
    height,
    top: y,
    bottom: y + height,
    left: 0,
    right: 600,
    toJSON: () => ({}),
  };
}
