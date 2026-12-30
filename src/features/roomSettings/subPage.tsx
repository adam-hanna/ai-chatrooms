// A page of the phone that a component in another page opens (docs/design-phone.md,
// section 14.2; phone issue 3.3): the card of an agent from the list of
// members, and one settings group from the list of groups.
//
// The shell (`PhoneShell` in App.tsx) owns the page: its value `sub` of
// `PhonePage`, its layer of the back stack (before its content), its slot
// and its guard. The component that opens it keeps the content and its state
// (the card needs the data of the members panel), and renders the content
// into the body of the slot with a portal (`SubPage`). The content gets the
// guard of the sub page, so that its writes hold that page.
//
// With no host (the desktop, and tests with no shell) nothing here renders.

import { createContext, type JSX, type ReactNode, useContext } from "react";
import { createPortal } from "react-dom";
import { type PageGuard, PageGuardContext } from "./Modal";

/** The host of the sub page: the shell of the phone. */
export type SubPageHost = {
  /**
   * Opens the sub page `key` over the page that shows, with this title. The
   * control that has the focus gets it back after Back.
   */
  open(key: string, title: string): void;
  /** Closes the sub page `key` with no question (its item went). No-op for another key. */
  close(key: string): void;
  /** The key of the sub page that is open, or `null`. */
  openKey: string | null;
  /** The sub page shows (it is the top page). */
  shown: boolean;
  /** The element that the content goes into, or `null` while the slot is not mounted. */
  body: HTMLElement | null;
  /** The guard of the sub page (`usePageBusy`). */
  guard: PageGuard | null;
};

/** The host of the phone shell, or `null` (the desktop, and most tests). */
export const SubPageContext = createContext<SubPageHost | null>(null);

/** The host of the sub pages, or `null`. */
export function useSubPageHost(): SubPageHost | null {
  return useContext(SubPageContext);
}

/**
 * Renders `children` into the sub page `pageKey` while it is open. The
 * content has the guard of the sub page.
 */
export function SubPage(props: { pageKey: string; children: ReactNode }): JSX.Element | null {
  const host = useSubPageHost();
  if (host === null || host.openKey !== props.pageKey || host.body === null) return null;
  return createPortal(
    <PageGuardContext.Provider value={host.guard}>{props.children}</PageGuardContext.Provider>,
    host.body,
  );
}
