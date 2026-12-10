// The two error paths of a body (review round 2 P1 4, round 3).
// 1. A parse that fails gives the outcome `error`: the body shows as plain
//    text with a note, and the other bodies keep their Markdown.
// 2. A render that fails stops at the `BodyBoundary` of that body.

import { cleanup, render, screen, within } from "@testing-library/react";
import type { JSX } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { HUMAN, member, message } from "../../state/testing";
import { failOnConsoleErrors } from "../../state/testingDom";
import { parseMentions } from "../composer/mentions";
import { Timeline } from "../timeline/Timeline";
import { M2_PROPS } from "../timeline/testProps";
import type { BodyNode } from "./pipeline";

/** A body with this text makes the remark plugin throw. */
const BREAKS_PARSE = "this body breaks the parser";
/** A body with this text makes the render of its tree throw. */
const BREAKS_RENDER = "this body breaks the render";

vi.mock("./visible", async (importOriginal) => {
  const original = await importOriginal<typeof import("./visible")>();
  return {
    ...original,
    sourceAsText(source: string) {
      if (source.includes(BREAKS_PARSE)) {
        return () => () => {
          throw new Error("a plugin failed");
        };
      }
      return original.sourceAsText(source);
    },
  };
});

vi.mock("./render", async (importOriginal) => {
  const original = await importOriginal<typeof import("./render")>();
  return {
    ...original,
    BodyTree(props: { nodes: readonly BodyNode[] }): JSX.Element {
      if (JSON.stringify(props.nodes).includes(BREAKS_RENDER)) {
        throw new Error("a render failed");
      }
      return <original.BodyTree nodes={props.nodes} />;
    },
  };
});

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const impl = member("m-impl", { name: "impl", role: "implementer" });
const members = { [HUMAN.id]: HUMAN, [impl.id]: impl };

function threeMessages(middle: string) {
  return [
    message(1, { from: impl.id, to: [HUMAN.id], body: "**first**" }),
    message(2, { from: impl.id, to: [HUMAN.id], kind: "task", body: middle }),
    message(3, { from: HUMAN.id, to: [impl.id], body: "_third_" }),
  ];
}

function expectOneFallback(middle: string): void {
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
  expect(broken.querySelector("pre.md-plain")?.textContent).toBe(middle);
  expect(articles[0]?.querySelector("strong")?.textContent).toBe("first");
  expect(articles[2]?.querySelector("em")?.textContent).toBe("third");
}

test("a body whose parse throws shows as plain text with its header; the others keep their Markdown", () => {
  const middle = `**${BREAKS_PARSE}** and more`;
  const caught: unknown[] = [];
  render(<Timeline {...M2_PROPS} messages={threeMessages(middle)} members={members} />, {
    onCaughtError: (error) => caught.push(error),
  });
  expect(caught).toHaveLength(0);
  expectOneFallback(middle);
});

test("a body whose render throws stops at its own boundary", () => {
  const middle = `**${BREAKS_RENDER}** and more`;
  const caught: unknown[] = [];
  render(<Timeline {...M2_PROPS} messages={threeMessages(middle)} members={members} />, {
    onCaughtError: (error) => caught.push(error),
  });
  expect(caught).toHaveLength(1);
  expectOneFallback(middle);
});

test("the composer reads the plain text of a body whose parse fails (round 2 P3 1 d)", () => {
  expect(parseMentions(`@impl ${BREAKS_PARSE} \`@reviewer\``, ["impl", "reviewer", "all"])).toEqual(
    {
      recipients: ["impl", "reviewer"],
      unknown: [],
    },
  );
});
