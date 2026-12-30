// The pages of the view "Agents" on the phone (docs/design-phone.md, section
// 6.5; phone issue 3.2): 5 turns, each tool result up to 2 KiB, and fewer
// turns when the answer is too large for the phone.

import { describe, expect, test } from "vitest";
import { CoreError } from "../../core/errors";
import { activity, flushPromises, turn } from "../../state/testing";
import { createHistoryController, PHONE_PAGING, TOO_LARGE_AT_ONE } from "./controller";
import { FakeAgentCore, header, MEMBER_ID, textRow } from "./testing";

const TOO_LARGE = new CoreError("invalid", "The answer is too large for the phone.");

async function started() {
  const core = new FakeAgentCore();
  const controller = createHistoryController(MEMBER_ID, core.api, PHONE_PAGING);
  controller.start();
  core.listen();
  await flushPromises();
  core.answer("getAgent", header());
  await flushPromises();
  return { core, controller };
}

describe("the phone paging", () => {
  test("reads 5 turns with a preview of 2048 bytes of each tool result", async () => {
    const { core } = await started();
    expect(PHONE_PAGING).toMatchObject({ page: 5, previewBytes: 2048 });
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, null, 5, 2048] }]);
  });

  test("an answer that is too large asks again with half the turns, down to 1", async () => {
    const { core, controller } = await started();
    core.fail("readTranscript", TOO_LARGE);
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, null, 2, 2048] }]);
    core.fail("readTranscript", TOO_LARGE);
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, null, 1, 2048] }]);
    core.answer("readTranscript", [turn("t1", { events: [textRow(0, "a")] })]);
    await flushPromises();
    expect(controller.getState().turns.map((item) => item.id)).toEqual(["t1"]);
  });

  test("one turn that is still too large ends with the error and no more reads (M8)", async () => {
    const { core, controller } = await started();
    for (const limit of [5, 2, 1]) {
      expect(core.waiting).toEqual([
        { name: "readTranscript", args: [MEMBER_ID, null, limit, 2048] },
      ]);
      core.fail("readTranscript", TOO_LARGE);
      await flushPromises();
    }
    // The halving ended: no read of 1 turn again.
    expect(core.waiting).toEqual([]);
    const error = controller.getState().readError;
    expect(error?.kind).toBe("invalid");
    // The text of the core, and where the agent can be read (P3-9).
    expect(error?.message).toBe(`${TOO_LARGE.message} ${TOO_LARGE_AT_ONE}`);
  });

  test("the follow read does not ask for the same 5 turns two times (P3-8)", async () => {
    const { core, controller } = await started();
    core.answer(
      "readTranscript",
      ["t1", "t2", "t3", "t4", "t5"].map((id) => turn(id)),
    );
    await flushPromises();
    // A turn that the page does not have: the controller reads the newest page.
    core.emit({
      name: "member://activity",
      payload: activity(MEMBER_ID, "turn_started", { turnId: "t20" }),
    });
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, null, 5, 2048] }]);
    const newest = ["t16", "t17", "t18", "t19", "t20"].map((id) => turn(id));
    core.answer("readTranscript", newest);
    await flushPromises();
    // The page does not join the history: it replaces it, with no second read.
    expect(core.waiting.filter((call) => call.name === "readTranscript")).toEqual([]);
    expect(controller.getState().turns.map((item) => item.id)).toEqual(
      newest.map((item) => item.id),
    );
  });

  test("another error kind does not shrink the page", async () => {
    const { core } = await started();
    core.fail("readTranscript", new CoreError("internal", "The store failed."));
    await flushPromises();
    for (const call of core.waiting) {
      expect(call).not.toEqual({ name: "readTranscript", args: [MEMBER_ID, null, 2, 2048] });
    }
  });

  test("Load older turns asks for 5 turns before the first one, with the preview", async () => {
    const { core, controller } = await started();
    const page = ["t2", "t3", "t4", "t5", "t6"].map((id) => turn(id));
    core.answer("readTranscript", page);
    await flushPromises();
    const older = controller.loadOlder();
    await flushPromises();
    expect(core.waiting).toEqual([{ name: "readTranscript", args: [MEMBER_ID, "t2", 5, 2048] }]);
    core.answer("readTranscript", [turn("t1")]);
    await older;
    expect(controller.getState().turns.map((item) => item.id)).toEqual([
      "t1",
      "t2",
      "t3",
      "t4",
      "t5",
      "t6",
    ]);
  });
});
