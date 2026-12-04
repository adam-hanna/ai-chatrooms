// The runner of the parse (round 3 P1 1): a worker with a time limit, a cache,
// and the fallback to plain text. The worker is a fake port, and the clock is
// fake, so the tests do not wait on time.

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { deferred, HUMAN, member } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { CHECKING_TEXT, Composer } from "../composer/Composer";
import { Markdown } from "./Markdown";
import { type ParseOutcome, parseSource } from "./pipeline";
import {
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
    const { make, made } = ports();
    const runner = workerRunner(make);
    const result = runner.run("a");
    made[0]?.ready();
    made[0]?.fail();
    await expect(result).resolves.toEqual({ kind: "plain", reason: "error" });
    void runner.run("b");
    expect(made).toHaveLength(2);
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

  test("while the newest text parses, the To line says so and Send waits", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn(() => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} onSend={onSend} />);
    fireEvent.change(textBox(), { target: { value: "@impl go" } });
    expect(screen.getByText(CHECKING_TEXT)).not.toBeNull();
    const send = screen.getByRole("button", { name: "Send" });
    expect(send).toHaveProperty("disabled", true);
    fireEvent.keyDown(textBox(), { key: "Enter" });
    expect(onSend).not.toHaveBeenCalled();
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl go")));
    expect(screen.getByText("To: impl.")).not.toBeNull();
    expect(send).toHaveProperty("disabled", false);
  });

  test("an FYI also waits for the names: it would send the wrong names before the parse ends", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    const onSend = vi.fn((_draft: { to: string[] }) => Promise.resolve());
    render(<Composer members={[HUMAN, impl]} disabled={false} onSend={onSend} />);
    fireEvent.change(screen.getByLabelText("Kind"), { target: { value: "fyi" } });
    fireEvent.change(textBox(), { target: { value: "@impl status" } });
    expect(screen.getByRole("button", { name: "Send" })).toHaveProperty("disabled", true);
    fireEvent.keyDown(textBox(), { key: "Enter" });
    expect(onSend).not.toHaveBeenCalled();
    await settle(() => runner.jobs.at(-1)?.end(parseSource("@impl status")));
    fireEvent.keyDown(textBox(), { key: "Enter" });
    await settle();
    expect(onSend.mock.calls[0]?.[0].to).toEqual(["impl"]);
  });

  test("typing while a parse runs makes no queue: only the newest text parses next", async () => {
    const runner = manualRunner();
    setParseRunner(runner);
    render(<Composer members={[HUMAN, impl]} disabled={false} onSend={() => Promise.resolve()} />);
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
