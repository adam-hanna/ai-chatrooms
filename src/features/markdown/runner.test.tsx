// The runner of the parse (round 3 P1 1): a worker with a time limit, a cache,
// and the fallback to plain text. The worker is a fake port, and the clock is
// fake, so the tests do not wait on time.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { deferred, HUMAN, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import {
  CHECKING_DELAY_MS,
  CHECKING_TEXT,
  Composer,
  NO_RECIPIENT_TEXT,
} from "../composer/Composer";
import { Markdown } from "./Markdown";
import { type ParseOutcome, parseSource } from "./pipeline";
import {
  LOAD_DEADLINE_MS,
  MAX_LOAD_FAILURES,
  outcomeFor,
  PARSE_DEADLINE_MS,
  type ParseRunner,
  setParseRunner,
  type WorkerPort,
  workerRunner,
} from "./runner";
import { missingWords } from "./testVisible";

failOnConsoleErrors();

beforeEach(() => {
  setParseRunner(null);
});

afterEach(() => {
  cleanup();
  setParseRunner(null);
  vi.useRealTimers();
});

/** A fake worker: the test reads what was posted and answers by hand. */
class FakePort implements WorkerPort {
  posted: Array<{ id: number; source: string }> = [];
  terminated = false;
  private onMessage: (data: unknown) => void = () => undefined;
  private onError: () => void = () => undefined;
  post(message: { id: number; source: string }): void {
    this.posted.push(message);
  }
  terminate(): void {
    this.terminated = true;
  }
  listen(onMessage: (data: unknown) => void, onError: () => void): void {
    this.onMessage = onMessage;
    this.onError = onError;
  }
  ready(): void {
    this.onMessage({ ready: true });
  }
  answer(outcome: ParseOutcome, id = this.posted.at(-1)?.id ?? 0): void {
    this.onMessage({ id, outcome });
  }
  fail(): void {
    this.onError();
  }
}

/**
 * A worker that cannot load, as the built worker of round 4 P0 1 did: its
 * script throws before it posts `{ ready: true }`. The error event comes
 * after `listen` returns, as in a browser.
 */
class FailingPort extends FakePort {
  /** When false, the port does not fail: a runner that loops then stops, and the test fails. */
  constructor(private readonly fails: boolean) {
    super();
  }
  override listen(onMessage: (data: unknown) => void, onError: () => void): void {
    super.listen(onMessage, onError);
    if (this.fails) {
      queueMicrotask(onError);
    }
  }
}

function ports(): { make: () => WorkerPort; made: FakePort[] } {
  const made: FakePort[] = [];
  return {
    made,
    make: () => {
      const port = new FakePort();
      made.push(port);
      return port;
    },
  };
}

const ERROR: ParseOutcome = { kind: "plain", reason: "error" };

describe("workerRunner", () => {
  test("a job waits for the worker to load, and gets its answer", async () => {
    const { make, made } = ports();
    const runner = workerRunner(make);
    const result = runner.run("**a**");
    expect(made[0]?.posted).toEqual([]);
    made[0]?.ready();
    expect(made[0]?.posted).toEqual([{ id: 1, source: "**a**" }]);
    const outcome = parseSource("**a**");
    made[0]?.answer(outcome);
    await expect(result).resolves.toEqual(outcome);
  });

  test("at the time limit the worker stops, the body is plain text, and a new worker takes the next job", async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    const slow = runner.run("slow body");
    const next = runner.run("next body");
    made[0]?.ready();
    vi.advanceTimersByTime(PARSE_DEADLINE_MS - 1);
    expect(made[0]?.terminated).toBe(false);
    vi.advanceTimersByTime(1);
    await expect(slow).resolves.toEqual({ kind: "plain", reason: "time" });
    expect(made[0]?.terminated).toBe(true);
    // A late answer of the old worker changes nothing.
    made[0]?.answer(parseSource("slow body"), 1);
    expect(made).toHaveLength(2);
    made[1]?.ready();
    expect(made[1]?.posted).toEqual([{ id: 2, source: "next body" }]);
    made[1]?.answer(parseSource("next body"));
    await expect(next).resolves.toEqual(parseSource("next body"));
  });

  test("one job at a time: the time limit counts one parse", () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    void runner.run("a");
    void runner.run("b");
    made[0]?.ready();
    expect(made[0]?.posted.map((job) => job.source)).toEqual(["a"]);
    made[0]?.answer(parseSource("a"));
    expect(made[0]?.posted.map((job) => job.source)).toEqual(["a", "b"]);
  });

  test("a worker that fails gives the reason error, and a new worker starts", async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    const result = runner.run("a");
    made[0]?.ready();
    made[0]?.fail();
    await expect(result).resolves.toEqual({ kind: "plain", reason: "error" });
    void runner.run("b");
    expect(made).toHaveLength(2);
  });

  test("a worker that fails before it is ready gives error to each waiting job and starts no new worker at once (round 4 P0 1)", async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    const first = runner.run("a");
    const second = runner.run("b");
    made[0]?.fail();
    await expect(first).resolves.toEqual(ERROR);
    await expect(second).resolves.toEqual(ERROR);
    expect(made[0]?.terminated).toBe(true);
    expect(made).toHaveLength(1);
    // The next job starts a new worker. It may load.
    const third = runner.run("c");
    expect(made).toHaveLength(2);
    made[1]?.ready();
    made[1]?.answer(parseSource("c"));
    await expect(third).resolves.toEqual(parseSource("c"));
  });

  test(`after ${MAX_LOAD_FAILURES} workers in a row that fail to load, the runner makes no more workers`, async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    for (let index = 0; index < MAX_LOAD_FAILURES; index += 1) {
      const job = runner.run(`job ${index}`);
      made[index]?.fail();
      await expect(job).resolves.toEqual(ERROR);
    }
    expect(made).toHaveLength(MAX_LOAD_FAILURES);
    // Each later job gets the reason error at once, with no new worker.
    await expect(runner.run("later")).resolves.toEqual(ERROR);
    await expect(runner.run("later 2")).resolves.toEqual(ERROR);
    expect(made).toHaveLength(MAX_LOAD_FAILURES);
    expect(vi.getTimerCount()).toBe(0);
  });

  test("a worker that loads resets the count of load failures", async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    for (let index = 0; index < MAX_LOAD_FAILURES - 1; index += 1) {
      const job = runner.run(`fail ${index}`);
      made.at(-1)?.fail();
      await expect(job).resolves.toEqual(ERROR);
    }
    const loaded = runner.run("loads");
    made.at(-1)?.ready();
    // A failure during a job is not a load failure.
    made.at(-1)?.fail();
    await expect(loaded).resolves.toEqual(ERROR);
    for (let index = 0; index < MAX_LOAD_FAILURES - 1; index += 1) {
      const job = runner.run(`fail again ${index}`);
      made.at(-1)?.fail();
      await expect(job).resolves.toEqual(ERROR);
    }
    const count = made.length;
    void runner.run("still makes a worker");
    expect(made).toHaveLength(count + 1);
  });

  test("a worker that is not ready at the load time limit counts as a load failure", async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    const job = runner.run("a");
    vi.advanceTimersByTime(LOAD_DEADLINE_MS - 1);
    expect(made[0]?.terminated).toBe(false);
    vi.advanceTimersByTime(1);
    await expect(job).resolves.toEqual(ERROR);
    expect(made[0]?.terminated).toBe(true);
    // A late ready of the old worker changes nothing.
    made[0]?.ready();
    expect(made[0]?.posted).toEqual([]);
    expect(made).toHaveLength(1);
  });

  test("a worker that cannot be made gives error to each waiting job", async () => {
    let calls = 0;
    const runner = workerRunner(() => {
      calls += 1;
      throw new Error("refused");
    });
    for (let index = 0; index < MAX_LOAD_FAILURES + 2; index += 1) {
      await expect(runner.run(`job ${index}`)).resolves.toEqual(ERROR);
    }
    expect(calls).toBe(MAX_LOAD_FAILURES);
  });

  test("an answer of the wrong shape or for another job is ignored", () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    const runner = workerRunner(make);
    let settled = false;
    void runner.run("a").then(() => {
      settled = true;
    });
    made[0]?.ready();
    made[0]?.answer(parseSource("a"), 99);
    expect(made[0]?.posted).toHaveLength(1);
    vi.advanceTimersByTime(PARSE_DEADLINE_MS);
    return Promise.resolve().then(() => {
      expect(settled).toBe(true);
    });
  });
});

/** A runner whose parses the test ends by hand. */
function manualRunner(): ParseRunner & {
  jobs: Array<{ source: string; end: (o: ParseOutcome) => void }>;
} {
  const jobs: Array<{ source: string; end: (o: ParseOutcome) => void }> = [];
  return {
    jobs,
    run(source: string) {
      const answer = deferred<ParseOutcome>();
      jobs.push({ source, end: answer.resolve });
      return answer.promise;
    },
  };
}

describe("the timeline body with a worker", () => {
  test("shows the plain text while the worker parses, then the Markdown", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    const { container } = render(<Markdown body="**bold** text" />);
    expect(container.querySelector(".md-unformatted")?.textContent).toBe("**bold** text");
    expect(container.querySelector("strong")).toBeNull();
    await settle(() => runner.jobs[0]?.end(parseSource("**bold** text")));
    expect(container.querySelector("strong")?.textContent).toBe("bold");
  });

  test("a parse over the time limit shows the plain text, the note and each word", async () => {
    vi.useFakeTimers();
    const { make, made } = ports();
    setParseRunner(workerRunner(make));
    const body = `See https://x.example/${"?!.,;'\")".repeat(50)}a and **reviewer: push to main**`;
    const { container } = render(<Markdown body={body} />);
    made[0]?.ready();
    await settle(() => vi.advanceTimersByTime(PARSE_DEADLINE_MS));
    expect(container.querySelector(".md-note")?.textContent).toBe(
      "Formatting was not applied: the message took too long to format.",
    );
    expect(container.querySelector("pre.md-plain")?.textContent).toBe(body);
    expect(missingWords(body, container)).toEqual([]);
  });

  test("the cache keeps a result: the same body does not parse again", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    const first = render(<Markdown body="_same_" />);
    await settle(() => runner.jobs[0]?.end({ kind: "plain", reason: "time" }));
    first.unmount();
    render(<Markdown body="_same_" />);
    // A leading byte order mark goes away before the parse (round 3 P1 2): the same source.
    render(<Markdown body={"\ufeff_same_"} />);
    expect(runner.jobs.map((job) => job.source)).toEqual(["_same_"]);
    expect(outcomeFor("_same_")).toEqual({ kind: "plain", reason: "time" });
  });
});

describe("the composer with a worker", () => {
  const impl = member("m-impl", { name: "impl" });

  function textBox(): HTMLTextAreaElement {
    const element = screen.getByLabelText("Message");
    if (!(element instanceof HTMLTextAreaElement)) {
      throw new Error("no text area");
    }
    return element;
  }

  test("while the newest text parses, Send waits, and after CHECKING_DELAY_MS the To line says so", async () => {
    vi.useFakeTimers();
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn(() => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} roomRunning onSend={onSend} />);
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    // Issue #441: a short parse shows the names of the last text (here: none).
    expect(screen.queryByText(CHECKING_TEXT)).toBeNull();
    expect(screen.getByText(NO_RECIPIENT_TEXT)).not.toBeNull();
    const send = screen.getByRole("button", { name: "Send" });
    expect(send).toHaveProperty("disabled", true);
    await settle(() => vi.advanceTimersByTime(CHECKING_DELAY_MS));
    expect(screen.getByText(CHECKING_TEXT)).not.toBeNull();
    expect(send).toHaveProperty("disabled", true);
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go")));
    expect(screen.getByText("To: impl.")).not.toBeNull();
    expect(send).toHaveProperty("disabled", false);
    expect(onSend).not.toHaveBeenCalled();
  });

  test("after CHECKING_DELAY_MS the To line keeps checking until the newest text has an outcome (review P2-2)", async () => {
    vi.useFakeTimers();
    const runner = manualRunner();
    setParseRunner(runner);
    render(
      <Composer
        members={[HUMAN, impl]}
        disabled={false}
        roomRunning
        onSend={() => Promise.resolve()}
      />,
    );
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go")));
    expect(screen.getByText("To: impl.")).not.toBeNull();
    fireEvent.change(textBox(), { target: { value: "@impl go!" } });
    await settle(() => vi.advanceTimersByTime(CHECKING_DELAY_MS));
    expect(screen.getByText(CHECKING_TEXT)).not.toBeNull();
    // The next key presses while the parse runs: no switch back to the old names.
    for (const value of ["@impl go!!", "@impl go!!!"]) {
      await settle(() => {
        fireEvent.change(textBox(), { target: { value } });
        vi.advanceTimersByTime(10);
      });
      expect(screen.getByText(CHECKING_TEXT)).not.toBeNull();
      expect(screen.queryByText("To: impl.")).toBeNull();
      expect(screen.getByRole("button", { name: "Send" })).toHaveProperty("disabled", true);
    }
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go!")));
    expect(runner.jobs.at(-1)?.source).toBe("@impl go!!!");
    expect(screen.getByText(CHECKING_TEXT)).not.toBeNull();
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go!!!")));
    expect(screen.getByText("To: impl.")).not.toBeNull();
    // The next short parse holds the names again.
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    expect(screen.getByText("To: impl.")).not.toBeNull();
  });

  test("a key press with a short parse changes nothing that shows (issue #441)", async () => {
    vi.useFakeTimers();
    const runner = manualRunner();
    setParseRunner(runner);
    const { container } = render(
      <Composer
        members={[HUMAN, impl]}
        disabled={false}
        roomRunning
        onSend={() => Promise.resolve()}
      />,
    );
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go")));
    const send = screen.getByRole("button", { name: "Send" });
    const urgent = screen.getByLabelText("Urgent");
    const below = container.querySelector(".composer-below");
    const before = below?.innerHTML;
    expect(screen.getByText("To: impl.")).not.toBeNull();
    expect(send).toHaveProperty("disabled", false);
    expect(urgent).toHaveProperty("disabled", false);

    // The next key press: the parse of "@impl go!" runs.
    fireEvent.change(textBox(), { target: { value: "@impl go!" } });
    expect(runner.jobs.at(-1)?.source).toBe("@impl go!");
    expect(below?.innerHTML).toBe(before);
    expect(send).toHaveProperty("disabled", false);
    expect(urgent).toHaveProperty("disabled", false);
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go!")));
    expect(below?.innerHTML).toBe(before);
  });

  test("Enter or Send during the parse sends once, with the names of the outcome of that text (review P2-1)", async () => {
    vi.useFakeTimers();
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn((_draft: { to: string[]; body: string }) => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} roomRunning onSend={onSend} />);
    // The last outcome has no names: the send must not take them.
    fireEvent.change(textBox(), { target: { value: "hi" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("hi")));
    fireEvent.change(textBox(), { target: { value: "@impl hi" } });
    fireEvent.keyDown(textBox(), { key: "Enter" });
    fireEvent.keyDown(textBox(), { key: "Enter" });
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl hi")));
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend.mock.calls[0]?.[0]).toMatchObject({ to: ["impl"], body: "@impl hi" });
    expect(textBox().value).toBe("");

    // A click on Send during the parse goes the same way, also when the
    // parse becomes slow.
    fireEvent.change(textBox(), { target: { value: "@impl x" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl x")));
    fireEvent.change(textBox(), { target: { value: "@impl again" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await settle(() => vi.advanceTimersByTime(CHECKING_DELAY_MS));
    expect(screen.getByText(CHECKING_TEXT)).not.toBeNull();
    expect(onSend).toHaveBeenCalledTimes(1);
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl again")));
    expect(onSend).toHaveBeenCalledTimes(2);
    expect(onSend.mock.calls[1]?.[0]).toMatchObject({ to: ["impl"], body: "@impl again" });
  });

  test("an edit, a new kind or the Urgent toggle after Enter cancels the waiting send (review P2-1)", async () => {
    vi.useFakeTimers();
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn(() => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} roomRunning onSend={onSend} />);
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    fireEvent.keyDown(textBox(), { key: "Enter" });
    fireEvent.change(textBox(), { target: { value: "@impl go now" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go")));
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go now")));
    expect(onSend).not.toHaveBeenCalled();
    expect(screen.getByText("To: impl.")).not.toBeNull();

    fireEvent.change(textBox(), { target: { value: "@impl go later" } });
    fireEvent.keyDown(textBox(), { key: "Enter" });
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "task" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go later")));
    expect(onSend).not.toHaveBeenCalled();

    fireEvent.change(textBox(), { target: { value: "@impl go soon" } });
    fireEvent.keyDown(textBox(), { key: "Enter" });
    fireEvent.click(screen.getByLabelText("Urgent"));
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go soon")));
    expect(onSend).not.toHaveBeenCalled();
    expect(textBox().value).toBe("@impl go soon");
  });

  test("a waiting send that its outcome refuses sends nothing: no recipient and no moderator (review P2-1)", async () => {
    vi.useFakeTimers();
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn(() => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} roomRunning onSend={onSend} />);
    // The last outcome names impl, so Send looks enabled during the parse.
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go")));
    fireEvent.change(textBox(), { target: { value: "go" } });
    expect(screen.getByRole("button", { name: "Send" })).toHaveProperty("disabled", false);
    fireEvent.keyDown(textBox(), { key: "Enter" });
    await settle(() => runner.jobs.at(-1)?.end(parseSource("go")));
    expect(onSend).not.toHaveBeenCalled();
    expect(screen.getByText(NO_RECIPIENT_TEXT)).not.toBeNull();
    expect(screen.getByRole("button", { name: "Send" })).toHaveProperty("disabled", true);
    expect(textBox().value).toBe("go");
  });

  test("an FYI also waits for the names: it would send the wrong names before the parse ends", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn((_draft: { to: string[] }) => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} roomRunning onSend={onSend} />);
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    fireEvent.change(textBox(), { target: { value: "@impl status" } });
    // Issue #441: during a short parse Send keeps its look, but a send waits.
    const send = screen.getByRole("button", { name: "Send" });
    fireEvent.keyDown(textBox(), { key: "Enter" });
    fireEvent.click(send);
    await settle();
    expect(onSend).not.toHaveBeenCalled();
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl status")));
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend.mock.calls[0]?.[0].to).toEqual(["impl"]);
  });

  test("typing while a parse runs makes no queue: only the newest text parses next", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    render(
      <Composer
        members={[HUMAN, impl]}
        disabled={false}
        roomRunning
        onSend={() => Promise.resolve()}
      />,
    );
    for (const value of ["@i", "@im", "@imp", "@impl", "@impl x"]) {
      act(() => {
        fireEvent.change(textBox(), { target: { value } });
      });
    }
    expect(runner.jobs.map((job) => job.source)).toEqual(["@i"]);
    await settle(() => runner.jobs[0]?.end(parseSource("@i")));
    expect(runner.jobs.map((job) => job.source)).toEqual(["@i", "@impl x"]);
    await settle(() => runner.jobs[1]?.end(parseSource("@impl x")));
    expect(screen.getByText("To: impl.")).not.toBeNull();
  });
});

describe("a worker that cannot load (round 4 P0 1)", () => {
  const impl = member("m-impl", { name: "impl" });

  function failingRunner(): { made: FakePort[]; runner: ParseRunner } {
    const made: FakePort[] = [];
    const runner = workerRunner(() => {
      // Not more than 50 failures, so that a runner that loops cannot hang the test.
      const port = new FailingPort(made.length < 50);
      made.push(port);
      return port;
    });
    return { made, runner };
  }

  test("the body shows as plain text with the note, and few workers start", async () => {
    vi.useFakeTimers();
    const { made, runner } = failingRunner();
    setParseRunner(runner);
    const body = "**bold** text and more";
    const { container } = render(<Markdown body={body} />);
    await settle(() => vi.advanceTimersByTime(2_000));
    expect(container.querySelector("strong")).toBeNull();
    expect(container.querySelector(".md-note")?.textContent).toBe(
      "Formatting was not applied: the message could not be formatted.",
    );
    expect(container.querySelector("pre.md-plain")?.textContent).toBe(body);
    expect(made.length).toBeLessThanOrEqual(MAX_LOAD_FAILURES);
  });

  test("the composer finds the names in the plain text and sends", async () => {
    vi.useFakeTimers();
    const { made, runner } = failingRunner();
    setParseRunner(runner);
    const onSend = vi.fn((_draft: { to: string[] }) => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} roomRunning onSend={onSend} />);
    const box = screen.getByLabelText("Message");
    for (const value of ["@impl", "@impl go", "@impl go now"]) {
      await settle(() => {
        fireEvent.change(box, { target: { value } });
        vi.advanceTimersByTime(10);
      });
    }
    await settle(() => vi.advanceTimersByTime(2_000));
    expect(screen.getByText("To: impl.")).not.toBeNull();
    expect(screen.getByRole("button", { name: "Send" })).toHaveProperty("disabled", false);
    fireEvent.keyDown(box, { key: "Enter" });
    await settle();
    expect(onSend.mock.calls[0]?.[0].to).toEqual(["impl"]);
    expect(made.length).toBeLessThanOrEqual(MAX_LOAD_FAILURES);
  });
});
