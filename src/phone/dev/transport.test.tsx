// The phone build in a browser (docs/design-phone.md, section 21.2): with the
// fake core in place of the transport, the app shows the recorded room. The
// mock does what `pnpm dev:phone` does in the Vite configuration.

import { cleanup, render, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import { App } from "../../App";
import { flushPromises } from "../../state/testing";
import { failOnConsoleErrors, settledScreen } from "../../state/testingDom";
import { SAMPLE_MESSAGES, SAMPLE_ROOM } from "./fakeData";
import { transport } from "./transport";

vi.mock("../../core/transport", () => import("./transport"));

failOnConsoleErrors();

afterEach(async () => {
  cleanup();
  await flushPromises();
});

describe("the fake core of the phone build in a browser", () => {
  test("the app shows the recorded room with its messages", async () => {
    render(<App />);
    const view = await settledScreen();
    expect(view.getByRole("heading", { name: SAMPLE_ROOM.name })).toBeTruthy();
    const nav = within(view.getByRole("navigation", { name: "Rooms" }));
    expect(nav.getByRole("button", { name: new RegExp(`^${SAMPLE_ROOM.name}`) })).toBeTruthy();
    expect(view.getByRole("main").textContent).toContain("I make them optional now.");
    expect(SAMPLE_MESSAGES.length).toBeGreaterThan(3);
  });

  test("a post adds the message and sends its event", async () => {
    const seen: unknown[] = [];
    const stop = await transport.listen("message://appended", (payload) => seen.push(payload));
    const receipt = await transport.call<{ seq: number }>("post_message", {
      roomId: SAMPLE_ROOM.id,
      draft: { to: ["builder"], body: "Thanks.", kind: null, replyTo: null, urgent: false },
    });
    await flushPromises();
    stop();
    expect(receipt.seq).toBe((SAMPLE_MESSAGES.at(-1)?.seq ?? 0) + 1);
    expect(seen).toEqual([expect.objectContaining({ seq: receipt.seq, body: "Thanks." })]);
  });

  test("a command that the fake core does not know fails with the error shape of the core", async () => {
    await expect(transport.call("delete_room", { roomId: SAMPLE_ROOM.id })).rejects.toEqual({
      kind: "unavailable",
      message: expect.stringContaining("delete_room"),
    });
  });
});
