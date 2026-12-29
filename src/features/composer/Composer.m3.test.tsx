// "Message this agent" (docs/design-m3.md, sections 13.4 and 13.5): a new
// `mention.key` puts `@name` into the composer.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { MessageDraft } from "../../bindings/MessageDraft";
import { deferred, HUMAN, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { Composer, withMention } from "./Composer";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const MEMBERS = [HUMAN, member("m-impl", { name: "impl" }), member("m-rev", { name: "rev" })];

type Mention = { name: string; key: number } | null;

function renderComposer(onSend: (draft: MessageDraft) => Promise<void> = () => Promise.resolve()) {
  const element = (mention: Mention) => (
    <Composer members={MEMBERS} disabled={false} roomRunning onSend={onSend} mention={mention} />
  );
  const view = render(element(null));
  return { ...view, mention: (next: Mention) => view.rerender(element(next)) };
}

function textBox(): HTMLTextAreaElement {
  const element = screen.getByLabelText("Message");
  if (!(element instanceof HTMLTextAreaElement)) {
    throw new Error("no text area");
  }
  return element;
}

describe("withMention", () => {
  test.each([
    ["", "impl", "@impl "],
    ["hello", "impl", "@impl hello"],
    ["  hello", "impl", "@impl hello"],
    ["@impl look", "impl", "@impl look"],
    ["ask @impl now", "impl", "ask @impl now"],
    ["@impl-2 look", "impl", "@impl @impl-2 look"],
    ["mail@impl", "impl", "@impl mail@impl"],
  ])("%j with %s gives %j", (text, name, result) => {
    expect(withMention(text, name)).toBe(result);
  });
});

describe("the mention prop", () => {
  test("a new key puts @name into the text and moves the focus", async () => {
    const { mention } = renderComposer();
    await settle(() => mention({ name: "impl", key: 1 }));
    expect(textBox().value).toBe("@impl ");
    expect(document.activeElement).toBe(textBox());
  });

  test("the same key does nothing again; a new key for another agent adds it", async () => {
    const { mention } = renderComposer();
    await settle(() => mention({ name: "impl", key: 1 }));
    fireEvent.change(textBox(), { target: { value: "@impl fix it" } });
    await settle(() => mention({ name: "impl", key: 1 }));
    expect(textBox().value).toBe("@impl fix it");
    await settle(() => mention({ name: "rev", key: 2 }));
    expect(textBox().value).toBe("@rev @impl fix it");
  });

  test("a request during a send waits until the send ends", async () => {
    const reply = deferred<void>();
    const onSend = vi.fn(() => reply.promise);
    const { mention } = renderComposer(onSend);
    fireEvent.change(textBox(), { target: { value: "@impl hi" } });
    await settle();
    act(() => {
      fireEvent.keyDown(textBox(), { key: "Enter" });
    });
    expect(onSend).toHaveBeenCalledTimes(1);
    await settle(() => mention({ name: "rev", key: 1 }));
    expect(textBox().value).toBe("@impl hi");
    await settle(() => reply.resolve());
    // The sent text is cleared, then the mention goes in.
    expect(textBox().value).toBe("@rev ");
  });
});
