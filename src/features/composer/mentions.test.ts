import { describe, expect, test } from "vitest";
import {
  ALL_MENTION,
  completeMention,
  likelyMeant,
  mentionAt,
  parseMentions,
  suggestions,
} from "./mentions";

const NAMES = ["impl", "reviewer", "lead-2", ALL_MENTION];

function parse(text: string) {
  return parseMentions(text, NAMES);
}

describe("parseMentions", () => {
  test("@impl fix it gives impl", () => {
    expect(parse("@impl fix it")).toEqual({ recipients: ["impl"], unknown: [] });
  });

  test("two names give two, in the order of the text", () => {
    expect(parse("@reviewer check what @impl did")).toEqual({
      recipients: ["reviewer", "impl"],
      unknown: [],
    });
  });

  test("@all gives all", () => {
    expect(parse("@all stop now")).toEqual({ recipients: ["all"], unknown: [] });
  });

  test("an unknown name is not a recipient and is an unknown name", () => {
    expect(parse("@impl and @reviwer, look")).toEqual({
      recipients: ["impl"],
      unknown: ["reviwer"],
    });
  });

  test("an e-mail address is not a mention", () => {
    expect(parse("Mail impl@example.com or first.last+impl@host.org")).toEqual({
      recipients: [],
      unknown: [],
    });
  });

  test("a name at the end of the text works", () => {
    expect(parse("this is for @impl")).toEqual({ recipients: ["impl"], unknown: [] });
  });

  test.each([",", ".", ":", ";", "!", "?", ")", "'", '"', "…", "—"])(
    "a name before %s works",
    (mark) => {
      expect(parse(`ask @impl${mark} then wait`).recipients).toEqual(["impl"]);
    },
  );

  test("a name after an opening mark or a line feed works", () => {
    expect(parse('(@impl) "@reviewer"\n@lead-2').recipients).toEqual([
      "impl",
      "reviewer",
      "lead-2",
    ]);
  });

  test("a name with a hyphen is one name", () => {
    expect(parse("@lead-2 go")).toEqual({ recipients: ["lead-2"], unknown: [] });
  });

  test("a trailing hyphen is not part of a known name", () => {
    expect(parse("@impl-- see below").recipients).toEqual(["impl"]);
  });

  test("a name two times gives one recipient", () => {
    expect(parse("@impl @impl @IMPL @IMPL").recipients).toEqual(["impl"]);
    expect(parse("@impl @impl @IMPL @IMPL").unknown).toEqual(["IMPL"]);
  });

  test("the match is exact: another case or a look-alike letter is unknown", () => {
    // "і" is CYRILLIC SMALL LETTER BYELORUSSIAN-UKRAINIAN I.
    expect(parse("@Impl @іmpl @impl_x")).toEqual({
      recipients: [],
      unknown: ["Impl", "іmpl", "impl_x"],
    });
  });

  test("a zero-width space ends a name", () => {
    expect(parse("@impl\u200b go").recipients).toEqual(["impl"]);
  });

  test("a path, a second @ and a lone @ are not mentions", () => {
    expect(parse("see node_modules/@impl and @@impl and @ and a@")).toEqual({
      recipients: [],
      unknown: [],
    });
  });

  test("a name in a code span or a code block is not a mention", () => {
    const text = [
      "@impl use `@reviewer` and ``x @lead-2 ` y``",
      "```py",
      "@property",
      "def name(self): ...",
      "```",
      "~~~",
      "@decorator",
      "~~~",
      "then @reviewer",
    ].join("\n");
    expect(parse(text)).toEqual({ recipients: ["impl", "reviewer"], unknown: [] });
  });

  test("an open code span with no end is text", () => {
    expect(parse("a ` b @impl").recipients).toEqual(["impl"]);
  });

  test("a backtick in an earlier paragraph does not hide a later name (review P1 3)", () => {
    expect(parse("@reviewer what does the ` in line 3 do?\n\n@impl please fix `parse()`")).toEqual({
      recipients: ["reviewer", "impl"],
      unknown: [],
    });
  });

  test("escaped backticks are text, so the name between them is a mention (review P1 3)", () => {
    expect(parse("\\`@impl\\` hi").recipients).toEqual(["impl"]);
  });

  test("a code span with backtick runs of different lengths is not closed", () => {
    expect(parse("``a` @impl").recipients).toEqual(["impl"]);
    expect(parse("``a` @impl``").recipients).toEqual([]);
  });

  test("indented code, also in a list, is not a mention (review P2 2)", () => {
    expect(parse("@impl see\n\n- item\n\n      @reviewer\n")).toEqual({
      recipients: ["impl"],
      unknown: [],
    });
    expect(parse("text\n\n    @reviewer\n\n@impl").recipients).toEqual(["impl"]);
  });

  test("a fenced code block in a list or a quote is not a mention", () => {
    expect(
      parse("- step\n\n  ```\n  @reviewer\n  ```\n\n> ```\n> @lead-2\n> ```\n\n@impl").recipients,
    ).toEqual(["impl"]);
  });

  test("a name in a link text, a quote, a list or emphasis is a mention", () => {
    expect(parse("> @impl\n\n- **@reviewer**\n\n[@lead-2](https://x.example)").recipients).toEqual([
      "impl",
      "reviewer",
      "lead-2",
    ]);
  });

  test("a name in raw HTML is a mention, as the timeline shows it as text", () => {
    expect(parse("<b>@impl</b>").recipients).toEqual(["impl"]);
  });

  test("a package scope is not a mention (review P2 3)", () => {
    expect(parse("@impl run pnpm add @types/node")).toEqual({ recipients: ["impl"], unknown: [] });
  });

  test("an unknown token such as a time is an unknown name (review P2 3)", () => {
    expect(parse("@impl meet @5pm")).toEqual({ recipients: ["impl"], unknown: ["5pm"] });
  });

  test("a name after a full stop is not a mention (review P3 2)", () => {
    expect(parse("thanks.@impl x.@impl").recipients).toEqual([]);
  });

  test("a body above the Markdown limits gives the names of the plain text", () => {
    const deep = `${"> ".repeat(20)}@reviewer\n\n\`@impl\``;
    expect(parse(deep).recipients).toEqual(["reviewer", "impl"]);
  });

  test("an empty text gives nothing", () => {
    expect(parse("")).toEqual({ recipients: [], unknown: [] });
  });
});

describe("mentionAt", () => {
  test("gives the @ and the text before the caret", () => {
    expect(mentionAt("hi @re", 6)).toEqual({ start: 3, query: "re" });
    expect(mentionAt("@", 1)).toEqual({ start: 0, query: "" });
  });

  test("gives null outside a mention", () => {
    expect(mentionAt("hi there", 8)).toBeNull();
    expect(mentionAt("@impl go", 8)).toBeNull();
    expect(mentionAt("me@ho", 5)).toBeNull();
  });

  test("looks only before the caret", () => {
    expect(mentionAt("@impl go", 3)).toEqual({ start: 0, query: "im" });
  });
});

describe("review round 2", () => {
  test("a carriage return ends a line for the mentions too (P1 1)", () => {
    // After a blank line made of carriage returns, 4 spaces start indented code.
    expect(parse("text\r\r    @reviewer\r\r@impl").recipients).toEqual(["impl"]);
    expect(parse("a\r\n```\r\n@reviewer\r\n```\r\n@impl").recipients).toEqual(["impl"]);
  });

  test("a name in a link title or in an image is a mention, as the timeline shows it (P3 5)", () => {
    expect(parse('[x](u "@impl")').recipients).toEqual(["impl"]);
    expect(parse("![@reviewer](u)").recipients).toEqual(["reviewer"]);
  });

  test("a long run of hyphens resolves with no regular expression (P3 2)", () => {
    // The trim is a loop from the end (round 2 P3 2); this checks its result.
    // A check of the time would fail on a loaded machine (round 3 P2 5).
    expect(parseMentions(`@${"-".repeat(32000)}x`, NAMES)).toEqual({
      recipients: [],
      unknown: [`${"-".repeat(32000)}x`],
    });
    expect(parseMentions(`@impl${"-".repeat(32000)}`, NAMES).recipients).toEqual(["impl"]);
  });
});

describe("likelyMeant", () => {
  test("another case or at most 2 edits of a name of 4 or more characters", () => {
    expect(likelyMeant("Impl", NAMES)).toBe("impl");
    expect(likelyMeant("reviwer", NAMES)).toBe("reviewer");
    expect(likelyMeant("lead2", NAMES)).toBe("lead-2");
  });

  test("other tokens are not a name", () => {
    expect(likelyMeant("5pm", NAMES)).toBeNull();
    expect(likelyMeant("types", NAMES)).toBeNull();
    expect(likelyMeant("al", NAMES)).toBeNull();
  });
});

describe("suggestions", () => {
  test("gives the names that start with the text, with no difference between cases", () => {
    expect(suggestions(NAMES, "")).toEqual(NAMES);
    expect(suggestions(NAMES, "RE")).toEqual(["reviewer"]);
    expect(suggestions(NAMES, "x")).toEqual([]);
  });
});

describe("completeMention", () => {
  test("puts the name and a space at the caret", () => {
    expect(completeMention("hi @re", { start: 3, query: "re" }, 6, "reviewer")).toEqual({
      text: "hi @reviewer ",
      caret: 13,
    });
  });

  test("replaces the rest of the token and adds no second space", () => {
    expect(completeMention("@imxx go", { start: 0, query: "im" }, 3, "impl")).toEqual({
      text: "@impl go",
      caret: 6,
    });
  });
});
