// The input of a permission request as the tray shows it (PRD 11.7;
// docs/design-m3.md, section 13.4).
//
// The input is the exact action that the agent wants to do, as JSON text.
// The agent writes it, so it can hold hostile text: markup, very long lines,
// and characters that hide or change the order of other characters. The tray
// shows it only as text (never as markup), and each character that does not
// show a glyph of its own shows as `[U+XXXX]`, so that the human sees the
// whole action.
//
// "Always allow" matches the exact input (decision 5), so no field of the
// input stays hidden: the fields that a view does not show in its own form
// show as JSON under "Other fields".

import { isInvisible, textForDisplay } from "../markdown/hubCharacters";

/** One file of a file change, with the parts of its change. */
export type FileView = {
  path: string;
  /** For example "add", "update", "delete", or `null`. */
  change: string | null;
  parts: { label: string; text: string }[];
};

export type InputView =
  /** A shell command (a field `command` that is a string). */
  | { kind: "command"; command: string; other: string | null }
  /** A change of files: paths with their diffs or their new text. */
  | { kind: "files"; files: FileView[]; other: string | null }
  /** Any other JSON value, formatted. */
  | { kind: "json"; text: string }
  /** The input is not JSON: the text as it is. */
  | { kind: "text"; text: string };

/** The white space that shows as it is. Each other invisible character shows as `[U+XXXX]`. */
const PLAIN_SPACE = new Set([" ", "\t", "\n"]);

function codePoint(char: string): string {
  const code = char.codePointAt(0) ?? 0;
  return `[U+${code.toString(16).toUpperCase().padStart(4, "0")}]`;
}

/**
 * The text as the tray shows it: each invisible character (a control
 * character, a direction mark, a zero-width character, white space other
 * than space, tab and line feed) as `[U+XXXX]`, and a long run of combining
 * marks as `[+N marks]` (`textForDisplay`). A permission request is a
 * decision, so this is stricter than the timeline: one hidden character is
 * enough to show it.
 */
export function visibleText(text: string): string {
  let out = "";
  let changed = false;
  for (const char of text) {
    if (!PLAIN_SPACE.has(char) && isInvisible(char)) {
      out += codePoint(char);
      changed = true;
    } else {
      out += char;
    }
  }
  return textForDisplay(changed ? out : text);
}

/** More empty lines than this in a row show as one marker. */
export const MAX_EMPTY_LINES = 2;

/** More spaces and tabs than this in a row show as one marker. */
export const MAX_BLANKS = 16;

/**
 * The text of a box of the tray: `visibleText`, and each long run of white
 * space as a marker (review round 1 of PR #298). Many line feeds or spaces
 * can push the end of a command out of the box, where the human does not
 * see it. A run of more than `MAX_EMPTY_LINES` empty lines shows as
 * `[N empty lines]`, and a run of more than `MAX_BLANKS` spaces and tabs as
 * `[N blank characters]`.
 */
export function boxText(text: string): string {
  const shown = visibleText(text);
  const emptyRun = new RegExp(`\\n(?:[ \\t]*\\n){${MAX_EMPTY_LINES + 1},}`, "g");
  const lines = shown.replace(emptyRun, (run) => {
    const empty = run.split("\n").length - 2;
    return `\n[${empty} empty lines]\n`;
  });
  return lines.replace(
    new RegExp(`[ \\t]{${MAX_BLANKS + 1},}`, "g"),
    (run) => `[${run.length} blank characters]`,
  );
}

/** The count of lines of a text. */
export function lineCount(text: string): number {
  let count = 1;
  for (const char of text) {
    if (char === "\n") {
      count += 1;
    }
  }
  return count;
}

/** The last line of a text that is not empty, or `null`. */
export function lastLine(text: string): string | null {
  const lines = text.split("\n");
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    const line = lines[index] ?? "";
    if (line.trim().length > 0) {
      return line;
    }
  }
  return null;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function json(value: unknown): string {
  return JSON.stringify(value, null, 2);
}

/** The fields of `input` that are not in `shown`, as JSON, or `null` when none is left. */
function otherFields(input: Record<string, unknown>, shown: readonly string[]): string | null {
  const rest: Record<string, unknown> = {};
  let any = false;
  for (const [key, value] of Object.entries(input)) {
    if (!shown.includes(key)) {
      rest[key] = value;
      any = true;
    }
  }
  return any ? json(rest) : null;
}

/** A text of a field, or `null` when the field is not a string. */
function text(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

/**
 * A file change as a list of changes (`changes: [{ path, kind, diff }]`).
 * `null` when one item does not have this shape: the input then shows as
 * JSON, so that no field is lost.
 */
function changeList(changes: unknown): FileView[] | null {
  if (!Array.isArray(changes) || changes.length === 0) {
    return null;
  }
  const files: FileView[] = [];
  for (const item of changes) {
    if (!isObject(item)) {
      return null;
    }
    const path = text(item.path);
    const diff = text(item.diff);
    if (path === null || diff === null) {
      return null;
    }
    const kind = item.kind;
    const known = ["path", "diff", "kind"];
    let change: string | null = null;
    if (typeof kind === "string") {
      change = kind;
    } else if (isObject(kind) && typeof kind.type === "string") {
      change = kind.type;
      const movePath = text(kind.move_path);
      if (movePath !== null) {
        change = `${kind.type}, move to ${movePath}`;
      }
      if (Object.keys(kind).some((key) => key !== "type" && key !== "move_path")) {
        // A field of the kind that this view does not know: show it.
        known.splice(known.indexOf("kind"), 1);
      }
    } else if (kind !== undefined) {
      known.splice(known.indexOf("kind"), 1);
    }
    const parts = [{ label: "Diff", text: diff }];
    const other = otherFields(item, known);
    if (other !== null) {
      parts.push({ label: "Other fields", text: other });
    }
    files.push({ path, change, parts });
  }
  return files;
}

/**
 * One file with its change in the fields of the input: `file_path` with
 * `old_string` and `new_string` (a replacement), with `content` (the new
 * text of the file), or with `edits` (a list of replacements). `null` for
 * another shape.
 */
function oneFile(input: Record<string, unknown>): { file: FileView; shown: string[] } | null {
  const path = text(input.file_path);
  if (path === null) {
    return null;
  }
  const oldText = text(input.old_string);
  const newText = text(input.new_string);
  if (oldText !== null && newText !== null) {
    return {
      file: {
        path,
        change: "replace",
        parts: [
          { label: "Old text", text: oldText },
          { label: "New text", text: newText },
        ],
      },
      shown: ["file_path", "old_string", "new_string"],
    };
  }
  const content = text(input.content);
  if (content !== null) {
    return {
      file: { path, change: "write", parts: [{ label: "New content", text: content }] },
      shown: ["file_path", "content"],
    };
  }
  const edits = input.edits;
  if (Array.isArray(edits) && edits.length > 0) {
    const parts: FileView["parts"] = [];
    for (const [index, edit] of edits.entries()) {
      if (!isObject(edit)) {
        return null;
      }
      const before = text(edit.old_string);
      const after = text(edit.new_string);
      if (before === null || after === null) {
        return null;
      }
      const number = index + 1;
      parts.push({ label: `Edit ${number}: old text`, text: before });
      parts.push({ label: `Edit ${number}: new text`, text: after });
      const other = otherFields(edit, ["old_string", "new_string"]);
      if (other !== null) {
        parts.push({ label: `Edit ${number}: other fields`, text: other });
      }
    }
    return { file: { path, change: "edit", parts }, shown: ["file_path", "edits"] };
  }
  return null;
}

/**
 * The view of the input of a request. The shape of the input decides, not
 * the name of the tool, so that a new tool with a known shape shows well,
 * and a tool with an unknown shape shows as JSON.
 */
export function inputView(input: string): InputView {
  let value: unknown;
  try {
    value = JSON.parse(input);
  } catch {
    return { kind: "text", text: input };
  }
  if (!isObject(value)) {
    return { kind: "json", text: json(value) };
  }
  const command = text(value.command);
  if (command !== null) {
    return { kind: "command", command, other: otherFields(value, ["command"]) };
  }
  const changes = changeList(value.changes);
  if (changes !== null) {
    return { kind: "files", files: changes, other: otherFields(value, ["changes"]) };
  }
  const file = oneFile(value);
  if (file !== null) {
    return { kind: "files", files: [file.file], other: otherFields(value, file.shown) };
  }
  return { kind: "json", text: json(value) };
}
