// The one entry of the group "Remote access" on the settings page (phone
// issue 2.2): the page mounts it, and a close of the page ends a live
// pairing with `cancel_pairing`. The QR code is SVG with no inline style.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { RemoteAccessView } from "../../bindings/RemoteAccessView";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { SettingsPage } from "../settings/SettingsPage";
import { QrCode, qrPath } from "./QrCode";
import { encodeQr } from "./qr";

/** An invented pairing text. */
const TEXT = `aichatrooms-pair:1?id=${"0".repeat(64)}&s=${"e".repeat(64)}&n=Test`;

const SHOWING: RemoteAccessView = {
  state: { kind: "on" },
  checked: true,
  systemWarning: null,
  startAtLogin: false,
  startAtLoginUnknown: false,
  stayAwake: "while_agents_work",
  ownRelay: null,
  phones: [],
  pairing: { text: TEXT, endsAt: Date.now() + 200_000, step: { kind: "show_code" } },
};

const calls = vi.hoisted(() => ({ cancel: 0 }));

vi.mock("./api", () => ({
  remoteApi: {
    getRemoteAccess: () => Promise.resolve(SHOWING),
    setRemoteAccess: () => Promise.resolve(SHOWING),
    beginPairing: () => Promise.resolve(SHOWING),
    cancelPairing: () => {
      calls.cancel++;
      return Promise.resolve(SHOWING);
    },
    revokePhone: () => Promise.resolve(SHOWING),
    getSystem: () => Promise.resolve("macos"),
    listen: () => Promise.resolve(() => undefined),
  },
}));

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

describe("the entry on the settings page", () => {
  test("the page shows the group, and Close ends the live pairing", async () => {
    calls.cancel = 0;
    const onClose = vi.fn();
    const page = render(
      <SettingsPage
        defaults={BUILT_IN_DEFAULTS}
        onSave={() => Promise.resolve()}
        onClose={onClose}
      />,
    );
    await settle();
    const group = screen.getByRole("group", { name: "Remote access" });
    expect(within(group).getByRole("img", { name: "The pairing code as a QR code" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    // The app removes the page at Close: the group goes away with it.
    page.unmount();
    expect(calls.cancel).toBe(1);
    expect(document.body.innerHTML).not.toContain("e".repeat(64));
  });
});

describe("the QR code", () => {
  test("SVG elements with attributes only: no style, no <style>, no image", () => {
    const { container } = render(<QrCode text={TEXT} label="The code" />);
    const svg = container.querySelector("svg");
    expect(svg).not.toBeNull();
    expect(container.querySelector("[style]")).toBeNull();
    expect(container.querySelector("style")).toBeNull();
    expect(container.querySelector("image, img, foreignObject")).toBeNull();
    expect(container.innerHTML).not.toContain("data:");
    // The text is in no attribute: only the picture holds it.
    expect(container.innerHTML).not.toContain("e".repeat(64));
    const matrix = encodeQr(TEXT);
    const side = matrix.size + 8;
    expect(svg?.getAttribute("viewBox")).toBe(`0 0 ${side} ${side}`);
    expect(container.querySelector("path")?.getAttribute("d")).toBe(qrPath(matrix));
  });

  test("one square for each dark module, inside a quiet zone of 4 modules", () => {
    const matrix = encodeQr("HELLO", { mask: 0 });
    const dark = matrix.rows.flat().filter(Boolean).length;
    const path = qrPath(matrix);
    expect(path.match(/M/g)).toHaveLength(dark);
    // The first module of the finder pattern at the top left.
    expect(path.startsWith("M4 4h1v1h-1z")).toBe(true);
  });
});
