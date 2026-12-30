// The settings group "Data" (docs/design-m4.md, sections 8.2, 9 and 14.3;
// issue 5.1): the paths, Show in file manager, and Export room with the warning
// and the receipt.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import { CoreError } from "../../core/errors";
import { EXPORT_WARNING } from "../../core/exportWarning";
import { DATA_INFO } from "../../state/fakeCore";
import { deferred, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { DataGroup, type DataGroupProps, sizeText } from "./DataGroup";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const ROOMS = [summary({ id: "r-2", name: "Zeta" }), summary({ id: "r-1", name: "Alpha ‮room" })];

function renderGroup(change: Partial<DataGroupProps> = {}) {
  const props: DataGroupProps = {
    info: {
      databasePath: "/Users/someone/Library/Application Support/app/aichatrooms.sqlite",
      logDir: "/Users/someone/Library/Application Support/app/logs",
      databaseBytes: 5 * 1024 * 1024,
      copies: [],
    },
    rooms: ROOMS,
    onReveal: vi.fn(() => Promise.resolve()),
    onExport: vi.fn(() => Promise.resolve(null)),
    ...change,
  };
  return { ...render(<DataGroup {...props} />), props };
}

describe("the data folder", () => {
  test("it shows the paths with ~ and the size of the database", async () => {
    renderGroup();
    await settle();
    expect(screen.getByRole("group", { name: "Data" })).toBeTruthy();
    const database = screen.getByText("~/Library/Application Support/app/aichatrooms.sqlite");
    expect(database.tagName).toBe("BDI");
    expect(database.getAttribute("dir")).toBe("ltr");
    expect(screen.getByText("~/Library/Application Support/app/logs")).toBeTruthy();
    expect(screen.getByText("(5.0 MB)")).toBeTruthy();
  });

  test("sizes", () => {
    expect(sizeText(DATA_INFO.databaseBytes)).toBe("4.0 KB");
    expect(sizeText(0)).toBe("0 bytes");
    expect(sizeText(1023)).toBe("1023 bytes");
    expect(sizeText(200 * 1024 * 1024)).toBe("200 MB");
    expect(sizeText(3 * 1024 ** 3)).toBe("3.0 GB");
  });

  test("Show in file manager sends each item", async () => {
    const { props } = renderGroup();
    await settle();
    await settle(() =>
      fireEvent.click(
        screen.getByRole("button", { name: "Show the database in the file manager" }),
      ),
    );
    await settle(() =>
      fireEvent.click(
        screen.getByRole("button", { name: "Show the log folder in the file manager" }),
      ),
    );
    expect(props.onReveal).toHaveBeenNthCalledWith(1, "database");
    expect(props.onReveal).toHaveBeenNthCalledWith(2, "logs");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  test("a log folder that does not exist yet is a plain text, not an error", async () => {
    renderGroup({
      onReveal: () => Promise.reject(new CoreError("not_found", "the item does not exist yet")),
    });
    await settle();
    await settle(() =>
      fireEvent.click(
        screen.getByRole("button", { name: "Show the log folder in the file manager" }),
      ),
    );
    const text = screen.getByRole("alert");
    expect(text.textContent).toBe("The log folder does not exist yet.");
    expect(text.className).toBe("hint");
  });

  test("another error of Show in file manager shows the text of the core", async () => {
    const reveal = deferred<void>();
    renderGroup({ onReveal: () => reveal.promise });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Show the database in the file manager" }));
    expect(screen.getByText("Opening…")).toBeTruthy();
    await settle(() => reveal.reject(new CoreError("internal", "the file manager did not open")));
    expect(screen.getByRole("alert").textContent).toBe(
      "The database could not be shown: the file manager did not open",
    );
  });
});

describe("Export room", () => {
  test("the warning shows before the save panel, and describes the button", async () => {
    const { props } = renderGroup();
    await settle();
    const warning = screen.getByText(EXPORT_WARNING);
    const button = screen.getByRole("button", { name: "Export room…" });
    expect(button.getAttribute("aria-describedby")).toBe(warning.id);
    expect(props.onExport).not.toHaveBeenCalled();
  });

  test("the room select lists the rooms by name, isolated; JSON sends its format; the receipt shows its path", async () => {
    const receipt: ExportReceipt = { path: "/Users/someone/Desktop/zeta.json", bytes: 2048 };
    const onExport = vi.fn(() => Promise.resolve(receipt));
    renderGroup({ onExport });
    await settle();
    const select = screen.getByLabelText<HTMLSelectElement>("Room");
    expect([...select.options].map((option) => option.text)).toEqual(["⁨Alpha ‮room⁩", "⁨Zeta⁩"]);
    fireEvent.change(select, { target: { value: "r-2" } });
    fireEvent.click(screen.getByLabelText("JSON"));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export room…" })));
    expect(onExport).toHaveBeenCalledWith("r-2", "json");
    expect(screen.getByText("~/Desktop/zeta.json").tagName).toBe("BDI");
    expect(screen.getByText(/^The room is exported to/).textContent).toBe(
      "The room is exported to ~/Desktop/zeta.json (2.0 KB).",
    );
  });

  test("Markdown is the default format; a cancel writes nothing", async () => {
    const { props } = renderGroup();
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export room…" })));
    expect(props.onExport).toHaveBeenCalledWith("r-1", "markdown");
    expect(screen.getByText("The export is cancelled. No file was written.")).toBeTruthy();
  });

  test("the export is busy until it ends; a second click sends nothing", async () => {
    const exporting = deferred<ExportReceipt | null>();
    const onExport = vi.fn(() => exporting.promise);
    renderGroup({ onExport });
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Export room…" }));
    fireEvent.click(screen.getByRole("button", { name: "Exporting…" }));
    expect(onExport).toHaveBeenCalledTimes(1);
    await settle(() => exporting.resolve(null));
    expect(screen.getByRole("button", { name: "Export room…" })).toBeTruthy();
  });

  test("a failed export shows the error of the core", async () => {
    renderGroup({ onExport: () => Promise.reject(new CoreError("not_found", "no room r-1")) });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export room…" })));
    expect(screen.getByRole("alert").textContent).toBe("The room was not exported: no room r-1");
  });

  test("with no room there is nothing to export", async () => {
    renderGroup({ rooms: [] });
    await settle();
    expect(screen.getByText("No room to export.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Export room…" })).toBeNull();
  });

  test("a deleted room gives its place to the first room", async () => {
    const { rerender, props } = renderGroup();
    await settle();
    fireEvent.change(screen.getByLabelText("Room"), { target: { value: "r-2" } });
    rerender(<DataGroup {...props} rooms={[ROOMS[1] ?? summary()]} />);
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Export room…" })));
    expect(props.onExport).toHaveBeenCalledWith("r-1", "markdown");
  });
});
