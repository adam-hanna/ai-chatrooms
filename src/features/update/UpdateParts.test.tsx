// The places of the updater in the window (docs/design-updater.md, section
// 9.1): the sidebar line, the open rule of the dialog, the line after a
// restart, and the page of `Installing` and `Broken`.

import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { UpdatePhase } from "../../bindings/UpdatePhase";
import type { UpdateStatus } from "../../bindings/UpdateStatus";
import { CoreError } from "../../core/errors";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import type { UpdateApi } from "./api";
import { UpdateCover, UpdateResultLine, UpdateSidebarLine, useUpdateDialog } from "./UpdateParts";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const OFFER = {
  version: "0.3.0",
  date: null,
  notes: null,
  action: { kind: "install" as const },
  skipped: false,
};

function status(change: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: "0.2.0",
    configured: true,
    autoCheck: true,
    lastCheck: null,
    offer: OFFER,
    phase: { kind: "idle" },
    error: null,
    lastInstall: null,
    ...change,
  };
}

function fakeApi() {
  const done = () => Promise.resolve();
  return {
    checkForUpdate: vi.fn<UpdateApi["checkForUpdate"]>(done),
    startUpdate: vi.fn<UpdateApi["startUpdate"]>(done),
    confirmUpdate: vi.fn<UpdateApi["confirmUpdate"]>(done),
    cancelUpdate: vi.fn<UpdateApi["cancelUpdate"]>(done),
    skipUpdate: vi.fn<UpdateApi["skipUpdate"]>(done),
    dismissUpdateResult: vi.fn<UpdateApi["dismissUpdateResult"]>(done),
    openReleasePage: vi.fn<UpdateApi["openReleasePage"]>(done),
    setUpdateSettings: vi.fn<UpdateApi["setUpdateSettings"]>(done),
  };
}

describe("the sidebar line", () => {
  test("an offer that is not skipped is a button that opens the dialog", () => {
    const onOpen = vi.fn();
    render(<UpdateSidebarLine status={status()} onOpen={onOpen} />);
    const line = screen.getByRole("button", { name: "Version 0.3.0 is available" });
    fireEvent.click(line);
    expect(onOpen).toHaveBeenCalledWith(line);
  });

  test("a skipped offer, no offer, and no status show no line", () => {
    const { container, rerender } = render(
      <UpdateSidebarLine
        status={status({ offer: { ...OFFER, skipped: true } })}
        onOpen={vi.fn()}
      />,
    );
    expect(container.textContent).toBe("");
    rerender(<UpdateSidebarLine status={status({ offer: null })} onOpen={vi.fn()} />);
    expect(container.textContent).toBe("");
    rerender(<UpdateSidebarLine status={null} onOpen={vi.fn()} />);
    expect(container.textContent).toBe("");
  });

  test("a download shows its progress", () => {
    render(
      <UpdateSidebarLine
        status={status({ phase: { kind: "downloading", done: 45_000_000, total: 90_000_000 } })}
        onOpen={vi.fn()}
      />,
    );
    expect(screen.getByRole("button").textContent).toBe("Downloading 45 of 90 MB");
  });
});

describe("the open rule of the dialog", () => {
  function hook(phase: UpdatePhase | null) {
    return renderHook(
      ({ value }) => useUpdateDialog(value === null ? null : status({ phase: value })),
      {
        initialProps: { value: phase },
      },
    );
  }

  test("the end of a download opens the dialog", () => {
    const { result, rerender } = hook({ kind: "idle" });
    expect(result.current.open).toBe(false);
    rerender({ value: { kind: "downloading", done: 1, total: 2 } });
    expect(result.current.open).toBe(false);
    rerender({ value: { kind: "confirm", working: [] } });
    expect(result.current.open).toBe(true);
    act(() => result.current.close());
    expect(result.current.open).toBe(false);
  });

  test("the app opens no dialog by itself in another case", () => {
    // A first status in `Confirm` (a new window), an offer, an error.
    const { result, rerender } = hook({ kind: "confirm", working: [] });
    expect(result.current.open).toBe(false);
    rerender({ value: { kind: "idle" } });
    rerender({ value: { kind: "checking" } });
    rerender({ value: { kind: "waiting", working: [] } });
    rerender({ value: { kind: "confirm", working: [] } });
    expect(result.current.open).toBe(false);
  });

  test("show opens it and keeps the opener for the focus", () => {
    const { result } = hook({ kind: "idle" });
    const button = document.createElement("button");
    act(() => result.current.show(button));
    expect(result.current.open).toBe(true);
    expect(result.current.opener.current).toBe(button);
  });
});

describe("the line after a restart", () => {
  test("Updated to 0.3.0, and Close removes it in the core", async () => {
    const api = fakeApi();
    render(
      <UpdateResultLine
        status={status({ lastInstall: { kind: "updated", from: "0.2.0", to: "0.3.0" } })}
        api={api}
        onOpen={vi.fn()}
      />,
    );
    expect(screen.getByRole("status").textContent).toContain("Updated to 0.3.0");
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    expect(api.dismissUpdateResult).toHaveBeenCalledTimes(1);
  });

  test("a failed update: the error, and Try again downloads the offer again", async () => {
    const api = fakeApi();
    const onOpen = vi.fn();
    render(
      <UpdateResultLine
        status={status({
          lastInstall: { kind: "failed", from: "0.2.0", to: "0.3.0", text: "the disk is full" },
        })}
        api={api}
        onOpen={onOpen}
      />,
    );
    expect(screen.getByRole("alert").textContent).toContain(
      "The update to 0.3.0 failed: the disk is full",
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    expect(api.dismissUpdateResult).toHaveBeenCalledTimes(1);
    expect(api.startUpdate).toHaveBeenCalledTimes(1);
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(api.checkForUpdate).not.toHaveBeenCalled();
  });

  test("Try again with no offer yet checks first", async () => {
    const api = fakeApi();
    render(
      <UpdateResultLine
        status={status({
          offer: null,
          lastInstall: { kind: "failed", from: "0.2.0", to: "0.3.0", text: "no" },
        })}
        api={api}
        onOpen={vi.fn()}
      />,
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Try again" })));
    expect(api.checkForUpdate).toHaveBeenCalledTimes(1);
    expect(api.startUpdate).not.toHaveBeenCalled();
  });

  test("a failed Close shows its error", async () => {
    const api = fakeApi();
    api.dismissUpdateResult.mockRejectedValueOnce(new CoreError("internal", "Not built."));
    render(
      <UpdateResultLine
        status={status({ lastInstall: { kind: "updated", from: "0.2.0", to: "0.3.0" } })}
        api={api}
        onOpen={vi.fn()}
      />,
    );
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    expect(screen.getByText("Not built.")).toBeTruthy();
  });
});

describe("the page of Installing and Broken", () => {
  test("Installing: the text, no button, and the focus on the text", () => {
    render(<UpdateCover status={status({ phase: { kind: "installing" } })} api={fakeApi()} />);
    const heading = screen.getByRole("heading", {
      name: "Installing. The app restarts by itself.",
    });
    expect(document.activeElement).toBe(heading);
    expect(screen.queryAllByRole("button")).toHaveLength(0);
  });

  test("Broken: the path of the earlier app and Open release page", async () => {
    const api = fakeApi();
    render(
      <UpdateCover
        status={status({
          phase: {
            kind: "broken",
            text: "the update failed, and the app could not be put back; the earlier app is at /Applications/Test App.app",
          },
        })}
        api={api}
      />,
    );
    expect(screen.getByRole("alert").textContent).toBe(
      "The update failed, and the app could not be put back. Your data is safe. The earlier app is at /Applications/Test App.app.",
    );
    expect(screen.getByText("/Applications/Test App.app").tagName).toBe("BDI");
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Open release page" })));
    expect(api.openReleasePage).toHaveBeenCalledTimes(1);
  });

  test("another phase shows no page", () => {
    const { container } = render(<UpdateCover status={status()} api={fakeApi()} />);
    expect(container.textContent).toBe("");
  });
});
