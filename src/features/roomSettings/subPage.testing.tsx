// Doubles for the tests of the sub page of the phone shell (phone issue
// 3.3): a part of a page that opens a sub page, with a write in it. Only
// tests import this file.

import { type JSX, type ReactNode, useMemo, useState } from "react";
import { ROOM_ID } from "../../state/testing";
import { LateLine } from "./LateLine";
import type { PageGuard } from "./Modal";
import { usePageWrite } from "./pageWrite";
import { SubPage, SubPageContext, type SubPageHost, useSubPageHost } from "./subPage";

/** The reason of the write of the double. */
export const DOUBLE_SAVE_REASON = "Saving the double. Back works when it ends.";

/** The answers of the writes that the doubles started, the oldest first. */
export const doubleWrites: { resolve: () => void; reject: (reason: unknown) => void }[] = [];

/** A button that opens the sub page `pageKey`, and the sub page with a write. */
export function SubPageOpener(props: {
  pageKey: string;
  title: string;
  roomId?: string | null;
}): JSX.Element {
  const host = useSubPageHost();
  return (
    <>
      <button type="button" onClick={() => host?.open(props.pageKey, props.title)}>
        Open {props.title}
      </button>
      <SubPage pageKey={props.pageKey}>
        <SubPageBody title={props.title} roomId={props.roomId ?? null} />
      </SubPage>
    </>
  );
}

function SubPageBody(props: { title: string; roomId: string | null }): JSX.Element {
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  // A field with a draft: a test checks that nothing takes the page away.
  const [note, setNote] = useState("");
  const write = usePageWrite(saving, DOUBLE_SAVE_REASON, {
    key: `double:${props.title}`,
    what: `The ${props.title} was not saved`,
    roomId: props.roomId,
  });
  return (
    <div data-testid="sub-body">
      <label>
        Note
        <input value={note} onChange={(event) => setNote(event.target.value)} />
      </label>
      <button
        type="button"
        disabled={saving}
        onClick={() => {
          setSaving(true);
          setFailed(false);
          new Promise<void>((resolve, reject) => doubleWrites.push({ resolve, reject })).then(
            () => {
              setSaving(false);
              write.succeeded();
            },
            (reason: unknown) => {
              setSaving(false);
              setFailed(true);
              write.failed(reason);
            },
          );
        }}
      >
        Save
      </button>
      {failed && <p role="alert">The double failed in its page.</p>}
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
  return <SubPageOpener pageKey="member:impl" title="impl" roomId={ROOM_ID} />;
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
