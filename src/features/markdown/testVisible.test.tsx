// The self-test of the oracle `missingWords` (round 3 P2 3), with a
// hand-made DOM. Each test is a case that the oracle must see.

import { cleanup, render } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, test } from "vitest";
import { failOnConsoleErrors } from "../../state/testingDom";
import { missingWords } from "./testVisible";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

function missing(source: string, dom: ReactNode): string[] {
  const { container } = render(<div>{dom}</div>);
  return missingWords(source, container);
}

test("a word that the DOM does not have", () => {
  expect(missing("alpha beta", <p>alpha</p>)).toEqual(["beta"]);
});

test("a list number that the DOM does not have", () => {
  expect(
    missing(
      "1. keep\n9. push",
      <ol>
        <li>1. keep</li>
        <li>push</li>
      </ol>,
    ),
  ).toEqual(["9"]);
});

test("one of two equal words", () => {
  expect(missing("go go", <p>go</p>)).toEqual(["go"]);
});

test("a word that is only a part of a longer word", () => {
  expect(missing("test", <p>tests</p>)).toEqual(["test"]);
});

test("a word in the note of a plain body does not count", () => {
  expect(
    missing(
      "message",
      <p className="md-note">Formatting was not applied: the message is too long.</p>,
    ),
  ).toEqual(["message"]);
});

test("a word split over two blocks", () => {
  expect(
    missing(
      "ab",
      <>
        <p>a</p>
        <p>b</p>
      </>,
    ),
  ).toEqual(["ab"]);
});

test("a word at the edge of a text node counts (a link that touches the text)", () => {
  expect(
    missing(
      "e@f.exampleא[x][r]",
      <p>
        <span>e@f.example</span>
        {"א"}
        <span>x</span>r
      </p>,
    ),
  ).toEqual([]);
});

test("each word of the source, all shown", () => {
  expect(
    missing(
      "- [x] done &amp; 7) seventh %",
      <ul>
        <li>
          <input type="checkbox" checked disabled readOnly aria-label="Done" /> done &amp; 7)
          seventh %
        </li>
      </ul>,
    ),
  ).toEqual([]);
});
