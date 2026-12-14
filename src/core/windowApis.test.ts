// The UI does not use the dialogs and the notifications of the webview
// (docs/design-m4.md, sections 6.5 and 10; issue #314). The core shows
// notifications, and the UI asks in its own dialogs. This test fails on
// `window.alert`, `window.confirm`, `window.Notification`, a bare call
// `alert(` or `confirm(`, and the name `Notification` in the code of a file
// of `src/` that is not a test. Comments and literal texts do not count.

import { describe, expect, test } from "vitest";
import { appSources, scanSource } from "./sourceScan";

const FORBIDDEN: { name: string; pattern: RegExp }[] = [
  { name: "window.alert", pattern: /\bwindow\s*\.\s*alert\b/ },
  { name: "window.confirm", pattern: /\bwindow\s*\.\s*confirm\b/ },
  { name: "window.Notification", pattern: /\bwindow\s*\.\s*Notification\b/ },
  { name: "alert(", pattern: /(?<![\w$.]\s*)\balert\s*\(/ },
  { name: "confirm(", pattern: /(?<![\w$.]\s*)\bconfirm\s*\(/ },
  { name: "Notification", pattern: /(?<![\w$])Notification(?![\w$])/ },
];

const FILES = import.meta.glob<string>(["../**/*.{ts,tsx}"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Each forbidden use in the code of `source`, as `line: name`. */
function forbiddenUses(source: string, jsx: boolean): string[] {
  const lines = scanSource(source, jsx).code.split("\n");
  const found: string[] = [];
  lines.forEach((line, index) => {
    for (const item of FORBIDDEN) {
      if (item.pattern.test(line)) {
        found.push(`${index + 1}: ${item.name}`);
      }
    }
  });
  return found;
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
