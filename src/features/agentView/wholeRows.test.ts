// @vitest-environment node
// The reads of the whole tool results (#490; docs/design-agent-view.md,
// section 4.6).

import { describe, expect, test, vi } from "vitest";
import type { TranscriptEvent } from "../../bindings/TranscriptEvent";
import { CoreError } from "../../core/errors";
import { flushPromises } from "../../state/testing";
import { row, textRow } from "./testing";
import { createWholeRows, MAX_LOADS, type RowId } from "./wholeRows";

const id = (idx: number): RowId => ({ turnId: "t1", idx });
const ids = (from: number, to: number): RowId[] =>
  Array.from({ length: to - from }, (_, index) => id(from + index));

function setup() {
  const calls: {
    idx: number;
    resolve: (event: TranscriptEvent) => void;
    reject: (reason: unknown) => void;
  }[] = [];
  const rows = createWholeRows(
    (item) =>
      new Promise((resolve, reject) => {
        calls.push({ idx: item.idx, resolve, reject });
      }),
  );
  const stop = rows.start();
  const asked = () => calls.map((call) => call.idx);
  const last = (idx: number) => calls.filter((call) => call.idx === idx).at(-1);
  const answer = async (idx: number, summary = `whole ${idx}`) => {
    last(idx)?.resolve(row(idx, "tool_result", { ok: true, summary }));
    await flushPromises();
  };
  const fail = async (idx: number) => {
    last(idx)?.reject(new CoreError("database", "no database"));
    await flushPromises();
  };
  const state = (idx: number) => rows.get(id(idx))?.state;
  return { rows, stop, asked, answer, fail, state };
}

describe("the reads of the whole results", () => {
  test("a bounded number runs at the same time, the nearest first, and each row one time", async () => {
    const { rows, asked, answer, state } = setup();
    rows.want(ids(10, 20));
    expect(asked()).toEqual(ids(10, 10 + MAX_LOADS).map((item) => item.idx));
    rows.want(ids(10, 20));
    expect(asked()).toHaveLength(MAX_LOADS);
    await answer(11);
    expect(state(11)).toBe("ready");
    expect(asked()).toHaveLength(MAX_LOADS + 1);
    expect(asked().at(-1)).toBe(10 + MAX_LOADS);
  });

  test("a row that waited and is not near any more is not read", async () => {
    const { rows, asked, answer } = setup();
    rows.want(ids(0, 100));
    rows.want(ids(200, 201));
    for (const idx of [0, 1, 2, 3, 200]) await answer(idx);
    expect(asked()).toEqual([0, 1, 2, 3, 200]);
  });

  test("a failure has the words of the error and waits for the retry", async () => {
    const { rows, asked, answer, fail, state } = setup();
    const changed = vi.fn();
    rows.subscribe(id(0), changed);
    rows.want([id(0)]);
    await fail(0);
    expect(rows.get(id(0))).toMatchObject({ state: "failed", error: /no database/ });
    rows.want([id(0)]);
    expect(asked()).toEqual([0]);
    rows.retry(id(0));
    expect(state(0)).toBe("loading");
    // A second click reads nothing more.
    rows.retry(id(0));
    expect(asked()).toEqual([0, 0]);
    await answer(0);
    expect(state(0)).toBe("ready");
    expect(changed).toHaveBeenCalledTimes(4);
  });

  test("an answer that is not a tool result is a failure", async () => {
    const rows = createWholeRows(() => Promise.resolve(textRow(0, "a")));
    rows.start();
    rows.want([id(0)]);
    await flushPromises();
    expect(rows.get(id(0))?.state).toBe("failed");
  });

  test("a late answer after the stop does nothing, and no other read starts", async () => {
    const { rows, stop, asked, answer, fail, state } = setup();
    const changed = vi.fn();
    rows.want(ids(0, 10));
    rows.subscribe(id(0), changed);
    stop();
    await answer(0);
    await fail(1);
    expect([state(0), state(1)]).toEqual([undefined, undefined]);
    expect(changed).not.toHaveBeenCalled();
    expect(asked()).toHaveLength(MAX_LOADS);
  });

  test("a row that left the page has no result, and its late answer does nothing", async () => {
    const { rows, asked, answer, state } = setup();
    rows.want(ids(0, 2));
    await answer(0);
    rows.retain((item) => item.idx > 5);
    expect(state(0)).toBeUndefined();
    await answer(1);
    expect(state(1)).toBeUndefined();
    // The row can come back.
    rows.want([id(0)]);
    expect(asked()).toEqual([0, 1, 0]);
  });
});
