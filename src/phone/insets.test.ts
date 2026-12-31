// One path for the insets on each system (review of PR #635, P2-3).

import { describe, expect, test } from "vitest";
import modalCss from "../features/roomSettings/Modal.phone.css?raw";
import { insetsOwner, markInsets } from "./insets";
import phoneCss from "./phone.phone.css?raw";

const ANDROID =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/AP2A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/159.0.0.0 Mobile Safari/537.36";
const IPHONE =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148";
const CHROME =
  "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/159.0.0.0 Safari/537.36";

describe("the owner of the insets", () => {
  test("Android: the native padding; iOS and a browser: the CSS", () => {
    expect(insetsOwner(ANDROID)).toBe("native");
    expect(insetsOwner(IPHONE)).toBe("css");
    expect(insetsOwner(CHROME)).toBe("css");
  });

  test("sets data-insets on the root element", () => {
    const root = document.createElement("html");
    markInsets(root, ANDROID);
    expect(root.getAttribute("data-insets")).toBe("native");
    markInsets(root, IPHONE);
    expect(root.getAttribute("data-insets")).toBe("css");
  });

  test("the phone CSS reads env() only in the variables, and the native path sets them to 0", () => {
    // Each use of a safe area goes through --phone-inset-*.
    const uses = `${phoneCss}\n${modalCss}`.match(/env\(safe-area-inset-[a-z]+\)/g) ?? [];
    const definitions = phoneCss.match(/--phone-inset-[a-z]+:\s*env\(safe-area-inset-[a-z]+\)/g);
    expect(definitions).toHaveLength(4);
    expect(uses).toHaveLength(4);
    expect(modalCss).not.toMatch(/env\(/);
    expect(phoneCss).toMatch(
      /\[data-form="phone"\]\[data-insets="native"\]\s*\{[^}]*--phone-inset-top:\s*0px;[^}]*--phone-inset-right:\s*0px;[^}]*--phone-inset-bottom:\s*0px;[^}]*--phone-inset-left:\s*0px;/,
    );
  });
});
