// The trust panel of a repository (issue #370; docs/design-m4.md, section
// 20.6): the files, the switch, the question before "trusted", and the
// errors.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, test, vi } from "vitest";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import { deferred } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  APPLIES_AT_START,
  NOT_TRUSTED_COSTS,
  RepoTrustPanel,
  SAVED_AT_ONCE,
  TRUST_ALLOWS,
  TRUST_LABEL,
  TRUST_WHICH_FILES,
  type TrustApi,
} from "./RepoTrust";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

const PATH = "/work/repo";

function info(change: Partial<RepoTrustInfo> = {}): RepoTrustInfo {
  return {
    path: PATH,
    root: PATH,
    trusted: false,
    settings: ["Alpha: .alpha/settings.json"],
    instructions: ["Alpha: ALPHA.md"],
    ...change,
  };
}

function api(change: Partial<TrustApi> = {}) {
  return {
    getRepoTrust: vi.fn(change.getRepoTrust ?? (() => Promise.resolve(info()))),
    setRepoTrust: vi.fn(
      change.setRepoTrust ??
        ((_path: string, trusted: boolean) => Promise.resolve(info({ trusted }))),
    ),
  };
}

function trustSwitch(): HTMLInputElement {
  return screen.getByRole("checkbox", { name: TRUST_LABEL });
}

describe("the trust panel", () => {
  test("it shows the files of the core, the switch off, and what the switch allows and costs", async () => {
    const calls = api();
    const onChange = vi.fn();
    await settle(() =>
      render(<RepoTrustPanel path={PATH} api={calls} existing={true} onChange={onChange} />),
    );
    expect(calls.getRepoTrust).toHaveBeenCalledWith(PATH);
    expect(screen.getByRole("list", { name: "Settings files of the repository" }).textContent).toBe(
      "Alpha: .alpha/settings.json",
    );
    expect(
      screen.getByRole("list", { name: "Instruction files of the repository" }).textContent,
    ).toBe("Alpha: ALPHA.md");
    expect(trustSwitch().checked).toBe(false);
    const described = trustSwitch().getAttribute("aria-describedby") ?? "";
    const texts = described.split(" ").map((id) => document.getElementById(id)?.textContent);
    expect(texts).toEqual([
      `${TRUST_ALLOWS} ${TRUST_WHICH_FILES}`,
      NOT_TRUSTED_COSTS,
      APPLIES_AT_START,
    ]);
    expect(screen.getByRole("status").textContent).toBe("Not trusted.");
    expect(onChange).toHaveBeenCalledWith(info(), false);
  });

  test("a new room says that the trust is saved at once, not when it applies", async () => {
    await settle(() => render(<RepoTrustPanel path={PATH} api={api()} existing={false} />));
    expect(screen.queryByText(APPLIES_AT_START)).toBeNull();
    screen.getByText(SAVED_AT_ONCE);
  });

  test("trust asks first, with the focus on Cancel, and Cancel changes nothing", async () => {
    const calls = api();
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    await settle(() => fireEvent.click(trustSwitch()));
    const dialog = screen.getByRole("dialog", { name: "Trust the settings of this repository?" });
    expect(dialog.textContent).toContain(TRUST_ALLOWS);
    expect(dialog.textContent).toContain(TRUST_WHICH_FILES);
    const cancel = screen.getByRole("button", { name: "Cancel" });
    expect(document.activeElement).toBe(cancel);
    expect(trustSwitch().checked).toBe(false);
    await settle(() => fireEvent.click(cancel));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls.setRepoTrust).not.toHaveBeenCalled();
    expect(trustSwitch().checked).toBe(false);
  });

  test("Escape closes the question with no change", async () => {
    const calls = api();
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    await settle(() => fireEvent.click(trustSwitch()));
    await settle(() => fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls.setRepoTrust).not.toHaveBeenCalled();
  });

  test("Trust in the question sends the change, and the switch shows the state of the core", async () => {
    const calls = api();
    const onChange = vi.fn();
    await settle(() =>
      render(<RepoTrustPanel path={PATH} api={calls} existing={true} onChange={onChange} />),
    );
    await settle(() => fireEvent.click(trustSwitch()));
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Trust" })));
    expect(calls.setRepoTrust).toHaveBeenCalledWith(PATH, true);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(trustSwitch().checked).toBe(true);
    expect(screen.getByRole("status").textContent).toBe("Trusted in this app.");
    expect(onChange).toHaveBeenLastCalledWith(info({ trusted: true }), true);
  });

  test("the second click of a double click on the switch does not trust", async () => {
    const calls = api();
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    await settle(() => fireEvent.click(trustSwitch(), { detail: 1 }));
    await settle(() =>
      fireEvent.click(screen.getByRole("button", { name: "Trust" }), { detail: 2 }),
    );
    expect(calls.setRepoTrust).not.toHaveBeenCalled();
    screen.getByRole("dialog");
  });

  test("a double click on Trust sends one change", async () => {
    const answer = deferred<RepoTrustInfo>();
    const calls = api({ setRepoTrust: () => answer.promise });
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    await settle(() => fireEvent.click(trustSwitch()));
    const trust = screen.getByRole("button", { name: "Trust" });
    fireEvent.click(trust);
    fireEvent.click(trust);
    expect(calls.setRepoTrust).toHaveBeenCalledTimes(1);
    await settle(() => answer.resolve(info({ trusted: true })));
    expect(trustSwitch().checked).toBe(true);
  });

  test("a new version reads again with no Checking line", async () => {
    let trusted = false;
    const calls = api({ getRepoTrust: () => Promise.resolve(info({ trusted })) });
    const { rerender } = render(
      <RepoTrustPanel path={PATH} api={calls} existing={true} version={0} />,
    );
    await settle();
    expect(trustSwitch().checked).toBe(false);
    trusted = true;
    await settle(() =>
      rerender(<RepoTrustPanel path={PATH} api={calls} existing={true} version={1} />),
    );
    expect(calls.getRepoTrust).toHaveBeenCalledTimes(2);
    expect(trustSwitch().checked).toBe(true);
  });

  test("not trusted needs no question", async () => {
    const calls = api({ getRepoTrust: () => Promise.resolve(info({ trusted: true })) });
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    expect(trustSwitch().checked).toBe(true);
    await settle(() => fireEvent.click(trustSwitch()));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls.setRepoTrust).toHaveBeenCalledWith(PATH, false);
    expect(trustSwitch().checked).toBe(false);
  });

  test("the switch waits for the core, and a refused change keeps the state", async () => {
    const answer = deferred<RepoTrustInfo>();
    const calls = api({
      getRepoTrust: () => Promise.resolve(info({ trusted: true })),
      setRepoTrust: () => answer.promise,
    });
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    await settle(() => fireEvent.click(trustSwitch()));
    expect(trustSwitch().disabled).toBe(true);
    await act(async () => {
      answer.reject({ kind: "database", message: "the database failed" });
      await answer.promise.catch(() => undefined);
    });
    await settle();
    expect(screen.getByRole("alert").textContent).toBe(
      "The trust was not changed: the database failed",
    );
    expect(trustSwitch().checked).toBe(true);
    expect(trustSwitch().disabled).toBe(false);
  });

  test("a failed read shows the error and Read again reads again", async () => {
    let fail = true;
    const calls = api({
      getRepoTrust: () =>
        fail ? Promise.reject({ kind: "io", message: "no disk" }) : Promise.resolve(info()),
    });
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    expect(screen.getByRole("alert").textContent).toContain("no disk");
    expect(screen.queryByRole("checkbox")).toBeNull();
    fail = false;
    await settle(() => fireEvent.click(screen.getByRole("button", { name: "Read again" })));
    expect(trustSwitch().checked).toBe(false);
  });

  test("a folder that does not exist has no switch, and no files say so", async () => {
    const calls = api({ getRepoTrust: () => Promise.resolve(info({ root: null })) });
    await settle(() => render(<RepoTrustPanel path={PATH} api={calls} existing={true} />));
    expect(screen.queryByRole("checkbox")).toBeNull();
    screen.getByText("The folder does not exist, so the app cannot trust its settings.");
    cleanup();
    const empty = api({
      getRepoTrust: () => Promise.resolve(info({ settings: [], instructions: [] })),
    });
    await settle(() => render(<RepoTrustPanel path={PATH} api={empty} existing={true} />));
    expect(screen.queryByRole("list")).toBeNull();
    screen.getByText(/has no settings files of the CLIs now/);
  });

  test("an old read of another path does not replace the new one", async () => {
    const first = deferred<RepoTrustInfo>();
    const calls = api({
      getRepoTrust: (path) =>
        path === "/old" ? first.promise : Promise.resolve(info({ path, root: path })),
    });
    const { rerender } = render(<RepoTrustPanel path="/old" api={calls} existing={true} />);
    await settle(() => rerender(<RepoTrustPanel path="/new" api={calls} existing={true} />));
    await settle(() => first.resolve(info({ path: "/old", root: "/old", trusted: true })));
    expect(trustSwitch().checked).toBe(false);
    screen.getByText("/new");
  });
});
