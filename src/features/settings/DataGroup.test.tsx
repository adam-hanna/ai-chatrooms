// The settings group "Data" (docs/design-m4.md, sections 8.2, 9 and 14.3;
// issue 5.1): the paths, Show in file manager, the database copies of the
// updater with "Delete" (docs/design-updater.md, section 8.3), and Export
// room with the warning and the receipt.

import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { DatabaseCopy } from "../../bindings/DatabaseCopy";
import type { ExportReceipt } from "../../bindings/ExportReceipt";
import { CoreError } from "../../core/errors";
import { EXPORT_WARNING } from "../../core/exportWarning";
import { DATA_INFO } from "../../state/fakeCore";
import { deferred, summary } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  COPIES_HINT,
  copyText,
  DataGroup,
  type DataGroupProps,
  DELETE_COPIES_QUESTION,
  dateText,
  sizeText,
} from "./DataGroup";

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
      copiesError: null,
    },
    rooms: ROOMS,
    onReveal: vi.fn(() => Promise.resolve()),
    onExport: vi.fn(() => Promise.resolve(null)),
    onDeleteCopies: vi.fn(() => Promise.resolve()),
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

/** Two copies, newest first, as the core gives them. */
const COPIES: DatabaseCopy[] = [
  {
    targetVersion: "0.3.0",
    madeAt: new Date(2026, 11, 29, 10, 15).getTime(),
    bytes: 4 * 1024 * 1024,
    baseVersion: "0.2.1",
  },
  {
    targetVersion: "0.2.0-rc.1",
    madeAt: new Date(2026, 0, 5, 8, 0).getTime(),
    bytes: 900,
    baseVersion: null,
  },
];

function infoWith(copies: DatabaseCopy[]): DataGroupProps["info"] {
  return {
    databasePath: "/Users/someone/app/ai-chatrooms.db",
    logDir: "/Users/someone/app/logs",
    databaseBytes: 1024,
    copies,
    copiesError: null,
  };
}

describe("Database copies", () => {
  test("no copy: a plain text and no Delete", async () => {
    renderGroup();
    await settle();
    expect(screen.getByText(COPIES_HINT)).toBeTruthy();
    expect(screen.getByText("No database copy.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull();
  });

  test("a list that failed shows its error, and the rest of the group stays", async () => {
    renderGroup({
      info: {
        ...infoWith([]),
        copiesError: 'the folder "backups" in the data folder is a link or a file',
      },
    });
    await settle();
    expect(screen.getByRole("alert").textContent).toBe(
      'The database copies could not be read: the folder "backups" in the data folder is a link or a file',
    );
    expect(screen.queryByText("No database copy.")).toBeNull();
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull();
    expect(
      screen.getByRole("button", { name: "Show the database in the file manager" }),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "Export room…" })).toBeTruthy();
  });

  test("the hint promises no step that the app does not have", () => {
    expect(COPIES_HINT).not.toContain("README");
    expect(COPIES_HINT).toContain("30 days or more after the copy was made");
  });

  test("the list shows the update, the date, the size and the version that opens each copy, in the order of the core", async () => {
    renderGroup({ info: infoWith(COPIES) });
    await settle();
    const list = screen.getByRole("list", { name: "Database copies" });
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual([
      "Before the update to 0.3.0, made Dec 29, 2026 (4.0 MB). Version 0.2.1 opens this copy.",
      "Before the update to 0.2.0-rc.1, made Jan 5, 2026 (900 bytes).",
    ]);
    // A copy from an older core has no field `baseVersion` (review of PR #580, P3-5).
    const older = {
      targetVersion: "0.2.0",
      madeAt: new Date(2026, 11, 29, 10, 15).getTime(),
      bytes: 900,
    } as DatabaseCopy;
    expect(copyText(older)).toBe("Before the update to 0.2.0, made Dec 29, 2026 (900 bytes).");
    expect(dateText(Number.NaN)).toBe("an unknown date");
  });

  test("Delete asks first, with the focus on Cancel; Cancel deletes nothing", async () => {
    const { props } = renderGroup({ info: infoWith(COPIES) });
    await settle();
    const ask = screen.getByRole("button", { name: "Delete…" });
    await settle(() => fireEvent.click(ask));
    const question = screen.getByText(DELETE_COPIES_QUESTION);
    const confirm = screen.getByRole("button", { name: "Delete the copies" });
    expect(confirm.getAttribute("aria-describedby")).toBe(question.id);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Cancel" }));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Cancel" })));
    expect(props.onDeleteCopies).not.toHaveBeenCalled();
    expect(screen.queryByText(DELETE_COPIES_QUESTION)).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Delete…" }));
  });

  test("the delete is busy until it ends; a second click sends nothing; the new info shows no copy", async () => {
    const deleting = deferred<void>();
    const onDeleteCopies = vi.fn(() => deleting.promise);
    const { props, rerender } = renderGroup({ info: infoWith(COPIES), onDeleteCopies });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Delete…" })));
    fireEvent.click(screen.getByRole("button", { name: "Delete the copies" }));
    fireEvent.click(screen.getByRole("button", { name: "Deleting…" }));
    expect(onDeleteCopies).toHaveBeenCalledTimes(1);
    await settle(() => deleting.resolve());
    rerender(<DataGroup {...props} info={infoWith([])} />);
    await settle();
    expect(screen.getByText("The database copies are deleted.")).toBeTruthy();
    expect(screen.getByText("No database copy.")).toBeTruthy();
  });

  test("a failed delete shows the text of the core", async () => {
    renderGroup({
      info: infoWith(COPIES),
      onDeleteCopies: () =>
        Promise.reject(new CoreError("io", "a database copy could not be deleted")),
    });
    await settle();
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Delete…" })));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Delete the copies" })));
    expect(screen.getByRole("alert").textContent).toBe(
      "A database copy was not deleted: a database copy could not be deleted",
    );
    expect(screen.getByRole("button", { name: "Delete…" })).toBeTruthy();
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
