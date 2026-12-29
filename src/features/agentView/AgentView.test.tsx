// The view "Agents" (docs/design-agent-view.md, section 3).

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MemberView } from "../../bindings/MemberView";
import type { TranscriptTurn } from "../../bindings/TranscriptTurn";
import { CoreError } from "../../core/errors";
import { HUMAN, member, turn } from "../../state/testing";
import { chooseOption, failOnConsoleErrors, settle } from "../../state/testingDom";
import { AgentView, agentOptionText } from "./AgentView";
import type { AgentViewApi } from "./controller";
import { header, textRow } from "./testing";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const lead = member("lead", { name: "lead", isModerator: true, joinedSeq: 5 });
const impl = member("impl", { name: "impl", state: "running", joinedSeq: 1 });
const rev = member("rev", { name: "reviewer", joinedSeq: 2 });
const gone = member("gone", { name: "tester", removed: true });
const never = member("never", { name: "helper", removed: true });
const MEMBERS = [HUMAN, impl, gone, never, rev, lead];

/** A core that answers at once: each agent but `never` has one turn. */
function fakeApi(): AgentViewApi & { reads: string[] } {
  const reads: string[] = [];
  const turnsOf = (id: string): TranscriptTurn[] =>
    id === "never" ? [] : [turn(`turn-${id}`, { events: [textRow(0, `I am ${id}.`)] })];
  return {
    reads,
    onCoreEvent: () => Promise.resolve(() => undefined),
    getAgent: (id) => Promise.resolve(header({ member: member(id) })),
    readTranscript: (id, _before, limit) => {
      reads.push(`${id} ${limit}`);
      return Promise.resolve(turnsOf(id));
    },
    readTurn: (id) => Promise.resolve(turnsOf(id)[0] ?? turn("none")),
    readRoomEvents: () => Promise.resolve([]),
  };
}

type Props = Parameters<typeof AgentView>[0];

async function open(change: Partial<Props> = {}) {
  let props: Props = {
    members: MEMBERS,
    active: true,
    selected: null,
    onSelect: vi.fn((id: string) => void update({ selected: id })),
    focusKey: 0,
    api: fakeApi(),
    onMessage: vi.fn(),
    onStopTurn: vi.fn(() => Promise.resolve()),
    ...change,
  };
  let view: ReturnType<typeof render> | null = null;
  const update = (next: Partial<Props>) => {
    props = { ...props, ...next };
    view?.rerender(<AgentView {...props} />);
  };
  await settle(() => {
    view = render(<AgentView {...props} />);
  });
  return { props, update: (next: Partial<Props>) => settle(() => update(next)) };
}

const select = () => screen.getByRole<HTMLSelectElement>("combobox", { name: "Agent" });
const options = () => [...select().options].map((option) => option.textContent);

describe("the select", () => {
  test("lists the moderator first, the state of each agent, and a removed agent with turns last", async () => {
    await open();
    expect(options()).toEqual([
      "lead (moderator) · Ready",
      "impl · Working",
      "reviewer · Ready",
      "tester (removed)",
    ]);
    expect(select().value).toBe("lead");
    expect(screen.getByText("I am lead.")).toBeTruthy();
  });

  test("a choice shows the agent", async () => {
    const { props } = await open();
    await chooseOption(select(), "rev");
    expect(props.onSelect).toHaveBeenCalledWith("rev");
    expect(select().value).toBe("rev");
    expect(screen.getByText("I am rev.")).toBeTruthy();
    expect(screen.queryByText("I am lead.")).toBeNull();
  });

  test("a new state of an agent shows, and the selected agent stays also when it is removed", async () => {
    const { update } = await open({ selected: "impl" });
    await update({
      members: MEMBERS.map(
        (item): MemberView => (item.id === "impl" ? { ...item, state: "idle" } : item),
      ),
    });
    expect(options()).toContain("impl · Ready");
    await update({
      members: MEMBERS.map(
        (item): MemberView => (item.id === "impl" ? { ...item, removed: true } : item),
      ),
    });
    expect(select().value).toBe("impl");
    expect(options()).toContain("impl (removed)");
    expect(screen.getByText("This agent was removed.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Message this agent" })).toBeNull();
  });

  test("a removed agent whose read fails is in the list", async () => {
    const api = fakeApi();
    const read = api.readTranscript;
    api.readTranscript = (id, before, limit) =>
      id === "never" ? Promise.reject(new CoreError("database", "no")) : read(id, before, limit);
    await open({ api });
    expect(options()).toContain("helper (removed)");
  });

  test("takes the focus at each open from a member card, not at the first open from the switch", async () => {
    const { update } = await open();
    expect(document.activeElement).not.toBe(select());
    await update({ selected: "rev", focusKey: 1 });
    expect(document.activeElement).toBe(select());
  });

  test("a hidden character in a name is visible", () => {
    expect(agentOptionText(member("x", { name: "a‮b" }))).toBe("a[U+202E]b · Ready");
  });

  test("a room with no agent says so", async () => {
    await open({ members: [HUMAN] });
    expect(screen.getByText("This room has no agents.")).toBeTruthy();
  });
});

describe("the actions", () => {
  test("Message this agent gives the name", async () => {
    const { props } = await open({ selected: "rev" });
    fireEvent.click(screen.getByRole("button", { name: "Message this agent" }));
    expect(props.onMessage).toHaveBeenCalledWith("reviewer");
  });

  test("Stop turn shows only while a turn runs, and shows a failure", async () => {
    const onStopTurn = vi.fn(() => Promise.reject(new CoreError("invalid", "no turn runs")));
    await open({ selected: "impl", onStopTurn });
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Stop turn" })));
    expect(onStopTurn).toHaveBeenCalledWith("impl");
    expect(screen.getByRole("alert").textContent).toBe("The turn could not stop: no turn runs");
    await chooseOption(select(), "rev");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop turn" })).toBeNull();
  });
});
