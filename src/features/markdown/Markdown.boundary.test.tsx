// The error boundary of each body (review round 2, P1 4). A plugin of the
// real pipeline throws for one body. The timeline must show that body as
// plain text with its header, and the Markdown of the other bodies.

import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { HUMAN, member, message } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { Timeline } from "../timeline/Timeline";

/** A body with this text makes the remark plugin throw. */
const BREAKS = "this body breaks the parser";

vi.mock("./visible", async (importOriginal) => {
  const original = await importOriginal<typeof import("./visible")>();
  return {
    ...original,
    sourceAsText(source: string) {
      if (source.includes(BREAKS)) {
        return () => () => {
          throw new Error("a plugin failed");
        };
      }
      return original.sourceAsText(source);
    },
  };
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

test("a body whose pipeline throws shows as plain text with its header, and the others keep their Markdown", () => {
  const impl = member("m-impl", { name: "impl", role: "implementer" });
  const members = { [HUMAN.id]: HUMAN, [impl.id]: impl };
  const messages = [
    message(1, { from: impl.id, to: [HUMAN.id], body: "**first**" }),
    message(2, { from: impl.id, to: [HUMAN.id], kind: "task", body: `**${BREAKS}** and more` }),
    message(3, { from: HUMAN.id, to: [impl.id], body: "_third_" }),
  ];
  const caught: unknown[] = [];
  render(<Timeline messages={messages} members={members} />, {
    onCaughtError: (error) => caught.push(error),
  });
  expect(caught).toHaveLength(1);
  // The timeline itself did not fall back.
  expect(screen.queryByRole("alert")).toBeNull();
  const articles = screen.getAllByRole("article");
  expect(articles).toHaveLength(3);
  const broken = articles[1];
  if (broken === undefined) {
    throw new Error("no second article");
  }
  expect(within(broken).getByText("task")).not.toBeNull();
  expect(broken.querySelector(".timeline-sender")?.textContent).toBe("impl");
  expect(broken.querySelector(".md-note")?.textContent).toBe(
    "Formatting was not applied: the message could not be formatted.",
  );
  expect(broken.querySelector("pre.md-plain")?.textContent).toBe(`**${BREAKS}** and more`);
  expect(articles[0]?.querySelector("strong")?.textContent).toBe("first");
  expect(articles[2]?.querySelector("em")?.textContent).toBe("third");
});
