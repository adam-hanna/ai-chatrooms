// Doubles for the tests of the sub page of the phone shell (phone issue
// 3.3): a part of a page that opens a sub page, with a write in it. Only
// tests import this file.

import { type JSX, type ReactNode, useMemo, useState } from "react";
import { LateLine } from "./LateLine";
import type { PageGuard } from "./Modal";
import { usePageWrite } from "./pageWrite";
import { SubPage, SubPageContext, type SubPageHost, useSubPageHost } from "./subPage";

/** The reason of the write of the double. */
export const DOUBLE_SAVE_REASON = "Saving the double. Back works when it ends.";

/** The answers of the writes that the doubles started, the oldest first. */
export const doubleWrites: { resolve: () => void }[] = [];

/** A button that opens the sub page `pageKey`, and the sub page with a write. */
export function SubPageOpener(props: { pageKey: string; title: string }): JSX.Element {
  const host = useSubPageHost();
  return (
    <>
      <button type="button" onClick={() => host?.open(props.pageKey, props.title)}>
        Open {props.title}
      </button>
      <SubPage pageKey={props.pageKey}>
        <SubPageBody />
      </SubPage>
    </>
  );
}

function SubPageBody(): JSX.Element {
  const [saving, setSaving] = useState(false);
  const write = usePageWrite(saving, DOUBLE_SAVE_REASON);
  return (
    <div data-testid="sub-body">
      <button
        type="button"
        disabled={saving}
        onClick={() => {
          setSaving(true);
          new Promise<void>((resolve) => doubleWrites.push({ resolve })).then(() =>
            setSaving(false),
          );
        }}
      >
        Save
      </button>
      <LateLine late={write.late} />
    </div>
  );
}

/** The settings page: one group that opens as a sub page. */
export function SettingsPageWithGroup(): JSX.Element {
  return <SubPageOpener pageKey="settings:double" title="Double group" />;
}

/** The members panel: the card of one agent as a sub page. */
export function MembersPanelWithCard(): JSX.Element {
  return <SubPageOpener pageKey="member:impl" title="impl" />;
}

/**
 * A host of sub pages for a test of one part with no shell: the body of the
 * open sub page renders under the part, in an element with the test ID
 * `sub-page`. `guard` records the holds.
 */
export function SubPageHarness(props: {
  guard?: PageGuard | undefined;
  children: ReactNode;
}): JSX.Element {
  const [open, setOpen] = useState<{ key: string; title: string } | null>(null);
  const [body, setBody] = useState<HTMLElement | null>(null);
  const host = useMemo<SubPageHost>(
    () => ({
      open: (key, title) => setOpen({ key, title }),
      close: (key) => setOpen((current) => (current?.key === key ? null : current)),
      openKey: open?.key ?? null,
      shown: open !== null,
      body,
      guard: props.guard ?? NO_GUARD,
    }),
    [open, body, props.guard],
  );
  return (
    <SubPageContext.Provider value={host}>
      {props.children}
      <section data-testid="sub-page" aria-label={open?.title ?? "No sub page"} ref={setBody} />
    </SubPageContext.Provider>
  );
}

const NO_GUARD: PageGuard = { hold: () => () => undefined };
