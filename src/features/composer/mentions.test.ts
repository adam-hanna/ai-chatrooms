import { describe, expect, test } from "vitest";
import {
  ALL_MENTION,
  completeMention,
  maskCode,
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
    expect(parse("@impl​ go").recipients).toEqual(["impl"]);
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

  test("an empty text gives nothing", () => {
    expect(parse("")).toEqual({ recipients: [], unknown: [] });
  });
});

describe("maskCode", () => {
  test("keeps the length and the line feeds", () => {
    const text = "a `b` c\n```\nx\n```\nd";
    const masked = maskCode(text);
    expect(masked).toHaveLength(text.length);
    expect(masked).toBe("a     c\n   \n \n   \nd");
  });

  test("an open fence runs to the end of the text", () => {
    expect(maskCode("a\n```\n@impl")).toBe("a\n   \n     ");
  });

  test("a closing fence must be at least as long as the opening fence", () => {
    expect(maskCode("````\n```\n@x\n````\n@y")).toBe("    \n   \n  \n    \n@y");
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
    // The caret is in a closed code span.
    expect(mentionAt("`@im` x", 4)).toBeNull();
  });

  test("looks only before the caret", () => {
    expect(mentionAt("@impl go", 3)).toEqual({ start: 0, query: "im" });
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
