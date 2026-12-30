// The pages of the view "Agents" on the phone (docs/design-phone.md, section
// 6.5; phone issue 3.2): 5 turns, each tool result up to 2 KiB, and fewer
// turns when the answer is too large for the phone.

import { describe, expect, test } from "vitest";
import { CoreError } from "../../core/errors";
import { flushPromises, turn } from "../../state/testing";
import { createHistoryController, PHONE_PAGING } from "./controller";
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
