// The render count of the cards, and the panel in the whole app on the fake
// core. A card calls `modelLabel` one time for each render with its own model,
// so a spy on `modelLabel` counts the renders of each card.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { App } from "../../App";
import { FakeCore, INFO } from "../../state/fakeCore";
import type { MemberActivity } from "../../state/reducer";
import {
  activity,
  activityEvent,
  flushPromises,
  HUMAN,
  member,
  memberChanged,
  provider,
  snapshot,
  summary,
} from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { MembersPanel } from "./MembersPanel";
import { credentialLabel, modelLabel } from "./memberText";
import { ROOM_PROPS } from "./testing";

vi.mock("./memberText", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./memberText")>();
  return {
    ...actual,
    modelLabel: vi.fn(actual.modelLabel),
    credentialLabel: vi.fn(actual.credentialLabel),
  };
});

// The shell parts that this issue does not own. The tests look only at the members panel.
vi.mock("../timeline/Timeline", async () => ({
  Timeline: (await import("../room/testDoubles")).TimelineDouble,
}));
vi.mock("../composer/Composer", async () => ({
  Composer: (await import("../room/testDoubles")).ComposerDouble,
}));

failOnConsoleErrors();

beforeEach(() => {
  vi.mocked(modelLabel).mockClear();
  vi.mocked(credentialLabel).mockClear();
});

afterEach(async () => {
  cleanup();
  await flushPromises();
});

/** The count of renders of the card whose model is `model`. */
function renders(model: string): number {
  return vi.mocked(modelLabel).mock.calls.filter(([value]) => value === model).length;
}

const IMPL = member("impl", { model: "model-impl", state: "running" });
const REV = member("rev", { model: "model-rev", state: "idle" });
const TESTER = member("tester", { model: "model-tester", state: "idle" });

describe("the render count of the cards", () => {
  test("an activity event renders only the card of its member again", () => {
    const members = [HUMAN, IMPL, REV, TESTER];
    const providers = [provider("provider-a")];
    const onRetry = vi.fn(() => Promise.resolve());
    let current: Record<string, MemberActivity> = {
      rev: { turnId: "r", text: "old", tool: null },
    };
    const view = render(
      <MembersPanel
        members={members}
        providers={providers}
        activity={current}
        onRetry={onRetry}
        {...ROOM_PROPS}
      />,
    );
    expect([renders("model-impl"), renders("model-rev"), renders("model-tester")]).toEqual([
      1, 1, 1,
    ]);
    // The reducer makes a new `activity` object and keeps the entries of the
    // other members. `members`, `providers` and `onRetry` keep their reference.
    for (let index = 1; index <= 20; index += 1) {
      current = { ...current, impl: { turnId: "t", text: `line ${index}`, tool: null } };
      view.rerender(
        <MembersPanel
          members={members}
          providers={providers}
          activity={current}
          onRetry={onRetry}
          {...ROOM_PROPS}
        />,
      );
    }
    expect(renders("model-impl")).toBe(21);
    expect(renders("model-rev")).toBe(1);
    expect(renders("model-tester")).toBe(1);
    expect(within(screen.getByRole("article", { name: "impl" })).getByText("line 20")).toBeTruthy();
  });

  test("an activity event does not render the provider list again", () => {
    const members = [HUMAN, IMPL];
    const providers = [provider("provider-a"), provider("provider-b")];
    const onRetry = vi.fn(() => Promise.resolve());
    const view = render(
      <MembersPanel
        members={members}
        providers={providers}
        activity={{}}
        onRetry={onRetry}
        {...ROOM_PROPS}
      />,
    );
    // `credentialLabel` runs one time for each provider row.
    expect(vi.mocked(credentialLabel)).toHaveBeenCalledTimes(2);
    for (let index = 1; index <= 5; index += 1) {
      view.rerender(
        <MembersPanel
          members={members}
          providers={providers}
          activity={{ impl: { turnId: "t", text: `line ${index}`, tool: null } }}
          onRetry={onRetry}
          {...ROOM_PROPS}
        />,
      );
    }
    expect(vi.mocked(credentialLabel)).toHaveBeenCalledTimes(2);
  });

  test("a change of one member renders only its card again", () => {
    const providers = [provider("provider-a")];
    const onRetry = vi.fn(() => Promise.resolve());
    const view = render(
      <MembersPanel
        members={[IMPL, REV]}
        providers={providers}
        activity={{}}
        onRetry={onRetry}
        {...ROOM_PROPS}
      />,
    );
    view.rerender(
      <MembersPanel
        members={[IMPL, { ...REV, pendingDeliveries: 2 }]}
        providers={providers}
        activity={{}}
        onRetry={onRetry}
        {...ROOM_PROPS}
      />,
    );
    expect(renders("model-impl")).toBe(1);
    expect(renders("model-rev")).toBe(2);
  });
});

describe("the panel in the app", () => {
  async function startRoom(members = [HUMAN, IMPL, REV]): Promise<FakeCore> {
    const core = new FakeCore();
    render(<App api={core.api} />);
    await settle(() => core.listen());
    await settle(() => {
      core.resolve("appInfo", INFO);
      core.resolve("listProviders", [
        provider("provider-a", { displayName: "Alpha CLI", loginCommand: "alpha auth login" }),
      ]);
      core.resolve("listRooms", [summary()]);
    });
    await settle(() => {
      core.resolve("getRoom", snapshot(members));
      core.resolve("readMessages", []);
    });
    return core;
  }

  test("activity events reach the card of their member and render no other card", async () => {
    const core = await startRoom();
    const before = renders("model-rev");
    for (let index = 0; index < 10; index += 1) {
      await settle(() =>
        core.emit(activityEvent(activity("impl", "text", { text: `step ${index}\n` }))),
      );
    }
    await settle(() => core.emit(activityEvent(activity("impl", "tool_call", { tool: "Edit" }))));
    const impl = screen.getByRole("article", { name: "impl" });
    expect(impl.querySelector(".member-activity-text")?.textContent).toBe("Edit");
    expect(renders("model-rev")).toBe(before);
  });

  test("an error from member://changed shows Retry, and Retry calls retry_member", async () => {
    const core = await startRoom();
    await settle(() =>
      core.emit(
        memberChanged({
          ...IMPL,
          state: "error",
          error: { kind: "login_needed", message: "The login expired." },
        }),
      ),
    );
    const impl = screen.getByRole("article", { name: "impl" });
    const panel = screen.getByRole("region", { name: "Room members" });
    expect(within(panel).getByRole("status").textContent?.trim()).toBe("impl: Error.");
    const field = within(impl).getByLabelText("Login command");
    expect(field instanceof HTMLInputElement && field.value).toBe("alpha auth login");
    await settle(() => fireEvent.click(within(impl).getByRole("button", { name: "Retry impl" })));
    expect(core.calls("retryMember")).toEqual([["impl"]]);
    await settle(() =>
      core.reject("retryMember", { kind: "unavailable", message: "The supervisor stopped." }),
    );
    expect(within(impl).getByRole("alert").textContent).toBe(
      "Retry failed: The supervisor stopped.",
    );
    await settle(() => core.emit(memberChanged({ ...IMPL, state: "starting" })));
    expect(within(impl).queryByRole("button", { name: /^Retry/ })).toBeNull();
  });
});
