// The UI does not use the dialogs and the notifications of the webview
// (docs/design-m4.md, sections 6.5 and 10; issue #314). The core shows
// notifications, and the UI asks in its own dialogs. This test fails on
// `alert`, `confirm` and `Notification` of the receivers `window`,
// `globalThis` and `self` (also with `?.`), on each computed access on these
// receivers (`window["alert"]`), on a bare call `alert(` or `confirm(`, and
// on the name `Notification`, in the code of a file of `src/` that is not a
// test. Comments and literal texts do not count.
//
// The test reads the whole code of a file, not each line, so that a space or
// a line break between the parts (`window` + line break + `.confirm(`) does
// not hide a use. The scanner replaces each literal text with a space, so
// `window["alert"]` is `window[ ]` in the code: the test refuses each
// computed access on the three receivers.

import { describe, expect, test } from "vitest";
import { appSources, scanSource } from "./sourceScan";

/** The global objects of the webview. */
const RECEIVER = String.raw`\b(window|globalThis|self)\b`;

/** One forbidden form. `name` gives the text of a match in the result. */
const FORBIDDEN: { pattern: RegExp; name: (match: RegExpMatchArray) => string }[] = [
  {
    // `window.alert`, `self?.confirm`, `globalThis . Notification`.
    pattern: new RegExp(String.raw`${RECEIVER}\s*\??\.\s*(alert|confirm|Notification)\b`, "g"),
    name: (match) => `${match[1]}.${match[2]}`,
  },
  {
    // `window["alert"]`, `self?.['confirm']`, `globalThis[name]`.
    pattern: new RegExp(String.raw`${RECEIVER}\s*(?:\?\.\s*)?\[`, "g"),
    name: (match) => `${match[1]}[...]`,
  },
  // A bare call: not a method of another object (`dialog.confirm(`).
  { pattern: /(?<![\w$.]\s*)\balert\s*\(/g, name: () => "alert(" },
  { pattern: /(?<![\w$.]\s*)\bconfirm\s*\(/g, name: () => "confirm(" },
  { pattern: /(?<![\w$])Notification(?![\w$])/g, name: () => "Notification" },
];

const FILES = import.meta.glob<string>(["../**/*.{ts,tsx}"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/**
 * Each forbidden use in the code of `source`, as `line: name`, in the order
 * of the source. The line is the line of the start of the use.
 */
function forbiddenUses(source: string, jsx: boolean): string[] {
  const code = scanSource(source, jsx).code;
  const found: { at: number; order: number; text: string }[] = [];
  FORBIDDEN.forEach((item, order) => {
    for (const match of code.matchAll(item.pattern)) {
      const at = match.index ?? 0;
      const line = code.slice(0, at).split("\n").length;
      found.push({ at, order, text: `${line}: ${item.name(match)}` });
    }
  });
  found.sort((a, b) => a.at - b.at || a.order - b.order);
  return found.map((item) => item.text);
}

describe("the window APIs of the webview", () => {
  test("the scanner finds each forbidden use in the code, and not in comments or texts", () => {
    const source = [
      "window.alert('a');",
      "if (window.confirm('b')) go();",
      "new window.Notification('c');",
      "alert('d');",
      "const ok = confirm('e');",
      "Notification.requestPermission();",
      "// alert('f') and Notification in a comment",
      "const text = 'confirm(this) Notification';",
      "dialog.confirm(x); props.alert(y); sendTestNotification(); type NotificationSettings = X;",
      "function F() {",
      "  return <p>Press confirm() for a Notification</p>;",
      "}",
    ].join("\n");
    expect(forbiddenUses(source, true)).toEqual([
      "1: window.alert",
      "2: window.confirm",
      "3: window.Notification",
      "3: Notification",
      "4: alert(",
      "5: confirm(",
      "6: Notification",
    ]);
  });

  test("the scanner finds each receiver and each form, also across a line break", () => {
    const source = [
      'globalThis.confirm("x");',
      'self.alert("y");',
      'window["alert"]("z");',
      "window['confirm']('w');",
      'globalThis [ "Notification" ];',
      'self?.["alert"]("v");',
      "const a = window",
      '  .confirm("u");',
      "const b = globalThis.",
      "  Notification;",
      "alert",
      '  ("t");',
      'window?.alert("s");',
      "const c = self . Notification;",
    ].join("\n");
    expect(forbiddenUses(source, false)).toEqual([
      "1: globalThis.confirm",
      "2: self.alert",
      "3: window[...]",
      "4: window[...]",
      "5: globalThis[...]",
      "6: self[...]",
      "7: window.confirm",
      "9: globalThis.Notification",
      "10: Notification",
      "11: alert(",
      "13: window.alert",
      "14: self.Notification",
      "14: Notification",
    ]);
  });

  test("the scanner does not find other names, methods of other objects or texts", () => {
    const source = [
      'confirmDelete("a"); onConfirm(); const handler = props.onConfirm;',
      'const label = "alert"; const help = `confirm(x) Notification`;',
      "props.alert(y); dialog.confirm(z); dialog",
      "  .confirm(z);",
      "myself.alert(1); selfTest.confirm(2); windowState.alert(3);",
      "sendTestNotification(); type NotificationSettings = X; NotificationsGroup;",
      "window.alerted; window.confirmed(); confirmed(); alerts();",
      "globalThis.addEventListener('message', handle);",
      "// window.alert('b'), self['confirm'] and Notification in a comment",
      "/* globalThis.confirm(",
      "   'c') */",
    ].join("\n");
    expect(forbiddenUses(source, false)).toEqual([]);
  });

  test("no file of src/ uses alert, confirm or Notification of the webview", () => {
    const sources = appSources(FILES, "../");
    expect([...sources.keys()]).toContain("src/App.tsx");
    const found: string[] = [];
    for (const [path, text] of sources) {
      expect(scanSource(text, path.endsWith(".tsx")).complete, path).toBe(true);
      for (const item of forbiddenUses(text, path.endsWith(".tsx"))) {
        found.push(`${path}:${item}`);
      }
    }
    expect(found).toEqual([]);
  });
});
