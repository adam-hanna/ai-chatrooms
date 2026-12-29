// A small scanner of TypeScript and TSX source for the source tests
// (providerNames.test.ts, windowApis.test.ts; docs/design-m4.md, sections 5.5
// and 6.5). It splits a file into the code and the literal texts: string
// literals, the text parts of template literals, the strings of JSX
// attributes and the JSX text. Comments and regular expressions go to
// neither part. The app does not import this file.
//
// It is not a full parser. It knows the forms that the code of this app
// uses: `//` and `/* */` comments, quotes with escapes, nested template
// literals, regular expression literals, and JSX elements and fragments in
// `.tsx` files. A `<` starts JSX only where an expression can start, so a
// generic type (`useState<Draft>`) or a comparison is code.

/** One literal text of a source file, with its line (from 1). */
export type LiteralText = { text: string; line: number };

/** What the scanner finds in one file. */
export type ScannedSource = {
  /**
   * The code with each comment, literal text and regular expression replaced
   * by a space. It keeps each line break, so a line of `code` is the same line
   * of the source.
   */
  code: string;
  literals: LiteralText[];
  /** The scan ended in the code of the top level. False: the scanner did not understand the file. */
  complete: boolean;
};

type Frame =
  /** Code. `endOnBrace`: a `}` at depth 0 ends it (a `${ }` or a JSX `{ }`). */
  | { kind: "code"; depth: number; endOnBrace: boolean }
  | { kind: "template" }
  /** The inside of a JSX tag, from `<` to `>` or `/>`. `closing`: a `</x>` tag. */
  | { kind: "tag"; closing: boolean }
  /** The children of a JSX element, up to its closing tag. */
  | { kind: "children" };

/** The characters after which a `/` starts a regular expression and a `<` starts JSX. */
const EXPRESSION_START = new Set([
  "",
  "(",
  ",",
  "=",
  ":",
  "[",
  "!",
  "&",
  "|",
  "?",
  "{",
  "}",
  ";",
  ">",
]);

function isWordChar(char: string | undefined): boolean {
  return char !== undefined && /[A-Za-z0-9_$]/.test(char);
}

/** Splits `source` into its code and its literal texts. `jsx`: the file is a `.tsx` file. */
export function scanSource(source: string, jsx: boolean): ScannedSource {
  const literals: LiteralText[] = [];
  let code = "";
  let index = 0;
  /** The last character of code that is not a space, and the word that ends there. */
  let last = "";
  let lastWord = "";
  let wordEnded = false;
  const stack: Frame[] = [{ kind: "code", depth: 0, endOnBrace: false }];

  const lineAt = (at: number) => source.slice(0, at).split("\n").length;
  const top = (): Frame => stack[stack.length - 1] as Frame;
  /** The index up to which the line breaks of the source are in `code`. */
  let synced = 0;
  const syncLines = () => {
    for (; synced < index && synced < source.length; synced += 1) {
      if (source[synced] === "\n") {
        code += "\n";
      }
    }
  };
  const emitCode = (text: string) => {
    code += text.replaceAll("\n", "");
    for (const char of text) {
      if (/\s/.test(char)) {
        // A space ends the word, but `last` and `lastWord` stay: `return <p>`.
        wordEnded = true;
        continue;
      }
      last = char;
      lastWord = isWordChar(char) ? (wordEnded ? char : lastWord + char) : "";
      wordEnded = false;
    }
  };
  const addLiteral = (text: string, at: number) => {
    if (text.trim().length > 0) {
      // The line of the first character that is not a space.
      const lead = text.length - text.trimStart().length;
      literals.push({ text, line: lineAt(at + lead) });
    }
  };
  const expressionCanStart = () => EXPRESSION_START.has(last) || lastWord === "return";

  /** Reads a quoted string from `index` (at the quote). Returns its text. */
  const readQuoted = (): string => {
    const quote = source[index];
    const start = index;
    index += 1;
    let text = "";
    while (index < source.length && source[index] !== quote && source[index] !== "\n") {
      if (source[index] === "\\") {
        text += source.slice(index, index + 2);
        index += 2;
        continue;
      }
      text += source[index];
      index += 1;
    }
    index += 1;
    addLiteral(text, start);
    return text;
  };

  while (index < source.length) {
    syncLines();
    const frame = top();
    const char = source[index] as string;
    const next = source[index + 1];

    if (frame.kind === "template") {
      const start = index;
      let text = "";
      while (index < source.length && source[index] !== "`") {
        if (source[index] === "\\") {
          text += source.slice(index, index + 2);
          index += 2;
          continue;
        }
        if (source[index] === "$" && source[index + 1] === "{") {
          break;
        }
        text += source[index];
        index += 1;
      }
      addLiteral(text, start);
      if (source[index] === "`") {
        stack.pop();
        index += 1;
        emitCode("` ");
        last = "x";
      } else if (index < source.length) {
        index += 2;
        emitCode("${");
        last = "{";
        stack.push({ kind: "code", depth: 0, endOnBrace: true });
      }
      continue;
    }

    if (frame.kind === "children") {
      if (char === "<" && next === "/") {
        // The closing tag of this element.
        stack.pop();
        stack.push({ kind: "tag", closing: true });
        index += 2;
        continue;
      }
      if (char === "<") {
        stack.push({ kind: "tag", closing: false });
        index += 1;
        if (source[index] === ">") {
          // A fragment `<>`.
          stack.pop();
          stack.push({ kind: "children" });
          index += 1;
        }
        continue;
      }
      if (char === "{") {
        stack.push({ kind: "code", depth: 0, endOnBrace: true });
        index += 1;
        last = "{";
        lastWord = "";
        continue;
      }
      const start = index;
      let text = "";
      while (index < source.length && !["<", "{"].includes(source[index] as string)) {
        text += source[index];
        index += 1;
      }
      addLiteral(text, start);
      continue;
    }

    if (frame.kind === "tag") {
      if (char === '"' || char === "'") {
        readQuoted();
        continue;
      }
      if (char === "{") {
        stack.push({ kind: "code", depth: 0, endOnBrace: true });
        index += 1;
        last = "{";
        lastWord = "";
        continue;
      }
      if (char === "/" && next === ">") {
        // A self-closing element ends.
        stack.pop();
        index += 2;
        if (top().kind === "code") {
          emitCode(" ");
          last = "x";
        }
        continue;
      }
      if (char === ">") {
        stack.pop();
        index += 1;
        if (frame.closing) {
          if (top().kind === "code") {
            emitCode(" ");
            last = "x";
          }
        } else {
          stack.push({ kind: "children" });
        }
        continue;
      }
      index += 1;
      continue;
    }

    // Code.
    if (char === "/" && next === "/") {
      while (index < source.length && source[index] !== "\n") {
        index += 1;
      }
      continue;
    }
    if (char === "/" && next === "*") {
      const end = source.indexOf("*/", index + 2);
      index = end === -1 ? source.length : end + 2;
      emitCode(" ");
      continue;
    }
    if (char === '"' || char === "'") {
      readQuoted();
      emitCode(" ");
      last = "x";
      continue;
    }
    if (char === "`") {
      stack.push({ kind: "template" });
      index += 1;
      continue;
    }
    if (char === "/" && expressionCanStart()) {
      // A regular expression literal.
      index += 1;
      let inClass = false;
      while (index < source.length && source[index] !== "\n") {
        const current = source[index];
        if (current === "\\") {
          index += 2;
          continue;
        }
        if (current === "[") inClass = true;
        else if (current === "]") inClass = false;
        else if (current === "/" && !inClass) break;
        index += 1;
      }
      index += 1;
      while (isWordChar(source[index])) {
        index += 1;
      }
      emitCode(" ");
      last = "x";
      continue;
    }
    if (
      jsx &&
      char === "<" &&
      (next === ">" || /[A-Za-z]/.test(next ?? "")) &&
      expressionCanStart()
    ) {
      emitCode(" ");
      stack.push({ kind: "tag", closing: false });
      index += 1;
      if (source[index] === ">") {
        stack.pop();
        stack.push({ kind: "children" });
        index += 1;
      }
      continue;
    }
    if (frame.kind === "code" && char === "{") {
      frame.depth += 1;
    } else if (frame.kind === "code" && char === "}") {
      if (frame.depth === 0 && frame.endOnBrace) {
        stack.pop();
        index += 1;
        if (top().kind === "code") {
          emitCode("}");
        }
        continue;
      }
      frame.depth -= 1;
    }
    emitCode(char);
    index += 1;
  }
  syncLines();
  const end = top();
  const complete = stack.length === 1 && end.kind === "code" && end.depth === 0;
  return { code, literals, complete };
}

/**
 * The files of `src/` as `{ path: text }`, with the path relative to the
 * root of the worktree (`src/...`). Test files (`*.test.ts`, `*.test.tsx`)
 * and the generated bindings are left out.
 */
export function appSources(files: Record<string, string>, base: string): Map<string, string> {
  const sources = new Map<string, string>();
  for (const [path, text] of Object.entries(files)) {
    if (/\.test\.tsx?$/.test(path) || path.includes("/bindings/")) {
      continue;
    }
    sources.set(`src/${path.slice(base.length)}`, text);
  }
  return sources;
}
