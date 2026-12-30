// The worktree status of the members of the panel (docs/design-m2.md,
// sections 9 and 11.4). The core stores none of it: the panel reads it with
// `worktree_status`.

import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { WorktreeStatus } from "../../bindings/WorktreeStatus";
import { type CoreError, toCoreError } from "../../core/errors";
import { useDataRevision } from "../../state/dataSignals";

/** The shortest time between two reads of the status of one member. */
export const WORKTREE_READ_INTERVAL_MS = 10_000;

/** The last answer for one member. */
export type WorktreeRead = { status: WorktreeStatus } | { error: CoreError };

/** The reads of one member. */
type Reads = {
  /** The time at which the last read started, or `null` before the first one. */
  last: number | null;
  /** A read runs. */
  running: boolean;
  /** One more read is wanted after the read that runs. */
  again: boolean;
  timer: ReturnType<typeof setTimeout> | null;
};

/**
 * Reads the worktree status of each member with a worktree
 * (`worktreePath`), also a removed one:
 *
 * - when the member shows in the panel (also after a new mount),
 * - when a start of the member ends: the member leaves `starting` (the
 *   start runs `ensure`, which can make the worktree again),
 * - when a turn of the member ends: the member leaves `running`,
 * - when `refresh` asks for it (for example after Delete worktree).
 *
 * At most one read starts each `WORKTREE_READ_INTERVAL_MS` for each member. A
 * read that comes too soon waits for a timer, and the reads that wait for one
 * timer are one read. A read never runs at the same time as another read of
 * the same member. The panel gets `member://changed` with the state, not the
 * `turn_completed` activity event, so the end of `running` marks the end of a
 * turn.
 */
export function useWorktreeStatus(
  members: readonly MemberView[],
  worktreeStatus: (memberId: string) => Promise<WorktreeStatus>,
): { reads: Record<string, WorktreeRead>; refresh: (memberId: string) => void } {
  const [reads, setReads] = useState<Record<string, WorktreeRead>>({});
  // The latest function: a new function object does not read again.
  const read = useRef(worktreeStatus);
  useLayoutEffect(() => {
    read.current = worktreeStatus;
  }, [worktreeStatus]);
  const states = useRef(new Map<string, MemberView["state"]>());
  // One reader for the life of the panel, so that `refresh` is stable.
  const reader = useRef<Reader | null>(null);
  if (reader.current === null) {
    reader.current = makeReader(
      (memberId) => read.current(memberId),
      (memberId, result) => setReads((current) => ({ ...current, [memberId]: result })),
    );
  }
  const { request, open, close } = reader.current;

  useEffect(() => {
    open();
    return close;
  }, [open, close]);

  useEffect(() => {
    const before = states.current;
    const now = new Map<string, MemberView["state"]>();
    for (const member of members) {
      if (member.worktreePath === null) {
        continue;
      }
      now.set(member.id, member.state);
      const old = before.get(member.id);
      const ended = (old === "running" || old === "starting") && member.state !== old;
      if (old === undefined || ended) {
        request(member.id);
      }
    }
    states.current = now;
  }, [members, request]);

  // Phone issue 1.3 (docs/design-phone.md, section 11.1): `data://changed`
  // with `worktrees`, or a resync, reads each worktree again while the panel
  // shows.
  const changes = useDataRevision("worktrees");
  const firstChanges = useRef(changes);
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new count reads again.
  useEffect(() => {
    if (changes === firstChanges.current) return;
    firstChanges.current = changes;
    for (const memberId of states.current.keys()) request(memberId);
  }, [changes]);

  return { reads, refresh: request };
}

type Reader = {
  request: (memberId: string) => void;
  open: () => void;
  close: () => void;
};

function makeReader(
  read: (memberId: string) => Promise<WorktreeStatus>,
  store: (memberId: string, result: WorktreeRead) => void,
): Reader {
  const book = new Map<string, Reads>();
  let live = true;

  function start(memberId: string, entry: Reads): void {
    entry.last = Date.now();
    entry.running = true;
    entry.again = false;
    const done = (result: WorktreeRead): void => {
      entry.running = false;
      if (!live) {
        return;
      }
      store(memberId, result);
      if (entry.again) {
        request(memberId);
      }
    };
    read(memberId).then(
      (status) => done({ status }),
      (reason: unknown) => done({ error: toCoreError(reason) }),
    );
  }

  function request(memberId: string): void {
    if (!live) {
      return;
    }
    let entry = book.get(memberId);
    if (entry === undefined) {
      entry = { last: null, running: false, again: false, timer: null };
      book.set(memberId, entry);
    }
    if (entry.running) {
      entry.again = true;
      return;
    }
    if (entry.timer !== null) {
      return;
    }
    const wait = entry.last === null ? 0 : entry.last + WORKTREE_READ_INTERVAL_MS - Date.now();
    if (wait <= 0) {
      start(memberId, entry);
      return;
    }
    const waiting = entry;
    waiting.timer = setTimeout(() => {
      waiting.timer = null;
      request(memberId);
    }, wait);
  }

  return {
    request,
    open: () => {
      live = true;
    },
    close: () => {
      live = false;
      for (const entry of book.values()) {
        if (entry.timer !== null) {
          clearTimeout(entry.timer);
          entry.timer = null;
        }
        entry.again = false;
      }
    },
  };
}
