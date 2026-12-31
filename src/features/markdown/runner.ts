// Where the Markdown parse runs (docs/design.md, section 8.5). The main thread
// never parses a body: a Web Worker does, with a time limit. A parse that
// takes longer than `PARSE_DEADLINE_MS` stops (the worker is terminated and a
// new one starts), and the body shows as plain text. A cache keeps each
// result, so that a body is parsed once, also for the composer.
//
// jsdom (the tests) has no `Worker`: there the inline runner parses on the
// calling thread. A test can set its own runner (`setParseRunner`).

import { useEffect, useRef, useState } from "react";
import { normalizeLines, type ParseOutcome, parseSource } from "./pipeline";

/** The longest time of one parse in the worker. */
export const PARSE_DEADLINE_MS = 200;

/** The count of results that the cache keeps. */
export const CACHE_SIZE = 300;

/**
 * The longest time from the start of a worker to its `{ ready: true }`. A
 * worker that is not ready then counts as a worker that failed to load.
 */
export const LOAD_DEADLINE_MS = 5_000;

/**
 * After this count of workers in a row that fail to load, the runner makes no
 * more workers. Each job then gets the reason `error` at once (plain text).
 */
export const MAX_LOAD_FAILURES = 3;

/** Runs the parse of a source (the text after `normalizeLines`). */
export type ParseRunner = {
  run(source: string): ParseOutcome | Promise<ParseOutcome>;
};

/** Parses on the calling thread. For environments with no `Worker` (jsdom). */
export const inlineRunner: ParseRunner = { run: parseSource };

/** A worker as the runner uses it. `realWorker` makes one; a test can make a fake. */
export type WorkerPort = {
  post(message: { id: number; source: string }): void;
  terminate(): void;
  /** `onMessage` gets each message of the worker; `onError` a load or run error. */
  listen(onMessage: (data: unknown) => void, onError: () => void): void;
};

type Job = { id: number; source: string; resolve: (outcome: ParseOutcome) => void };

/**
 * A runner on a worker. One parse runs at a time, so that the time limit
 * measures that parse only. The worker posts `{ ready: true }` when it has
 * loaded; the time limit of a job starts when the job is posted to a ready
 * worker. At the time limit the runner terminates the worker, gives the
 * reason `time`, and starts a new worker for the next jobs. A worker that
 * fails during a job gives the reason `error` for that job.
 *
 * A worker that fails before it is ready (an error, or no `ready` before
 * `LOAD_DEADLINE_MS`) gives the reason `error` to each waiting job. The
 * runner does not start a new worker until the next job comes. After
 * `MAX_LOAD_FAILURES` such workers in a row, the runner makes no more workers.
 * Thus a worker that cannot load never makes a loop of new workers, and each
 * body shows as plain text.
 */
export function workerRunner(
  makeWorker: () => WorkerPort,
  deadlineMs: number = PARSE_DEADLINE_MS,
  loadDeadlineMs: number = LOAD_DEADLINE_MS,
): { run(source: string): Promise<ParseOutcome> } {
  const queue: Job[] = [];
  let worker: WorkerPort | null = null;
  let ready = false;
  let current: Job | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let loadTimer: ReturnType<typeof setTimeout> | null = null;
  let loadFailures = 0;
  let nextId = 1;

  const finish = (outcome: ParseOutcome) => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    const job = current;
    current = null;
    job?.resolve(outcome);
  };

  const restart = () => {
    if (loadTimer !== null) {
      clearTimeout(loadTimer);
      loadTimer = null;
    }
    worker?.terminate();
    worker = null;
    ready = false;
  };

  /** Gives the reason `error` to each waiting job. */
  const failAll = () => {
    for (const job of queue.splice(0)) {
      job.resolve({ kind: "plain", reason: "error" });
    }
  };

  /** A worker did not load. No job was posted to it, so `current` is null. */
  const loadFailed = () => {
    restart();
    loadFailures += 1;
    failAll();
  };

  const pump = () => {
    if (worker === null) {
      if (loadFailures >= MAX_LOAD_FAILURES) {
        failAll();
        return;
      }
      start();
    }
    if (!ready || current !== null || worker === null) {
      return;
    }
    const job = queue.shift();
    if (job === undefined) {
      return;
    }
    current = job;
    worker.post({ id: job.id, source: job.source });
    timer = setTimeout(() => {
      timer = null;
      restart();
      finish({ kind: "plain", reason: "time" });
      pump();
    }, deadlineMs);
  };

  function start(): void {
    let made: WorkerPort;
    try {
      made = makeWorker();
    } catch {
      // For example, a `new Worker` that the content security policy refuses.
      loadFailures += 1;
      failAll();
      return;
    }
    worker = made;
    ready = false;
    loadTimer = setTimeout(() => {
      loadTimer = null;
      loadFailed();
    }, loadDeadlineMs);
    made.listen(
      (data) => {
        if (worker !== made) {
          return;
        }
        if (isReady(data)) {
          if (loadTimer !== null) {
            clearTimeout(loadTimer);
            loadTimer = null;
          }
          ready = true;
          loadFailures = 0;
          pump();
          return;
        }
        const reply = asReply(data);
        if (reply !== null && current !== null && reply.id === current.id) {
          finish(reply.outcome);
          pump();
        }
      },
      () => {
        if (worker !== made) {
          return;
        }
        if (!ready) {
          loadFailed();
          return;
        }
        restart();
        finish({ kind: "plain", reason: "error" });
        pump();
      },
    );
  }

  return {
    run(source: string): Promise<ParseOutcome> {
      return new Promise((resolve) => {
        queue.push({ id: nextId, source, resolve });
        nextId += 1;
        pump();
      });
    },
  };
}

function isReady(data: unknown): boolean {
  return typeof data === "object" && data !== null && Reflect.get(data, "ready") === true;
}

/** A reply of the worker, checked: `{ id, outcome }`. */
function asReply(data: unknown): { id: number; outcome: ParseOutcome } | null {
  if (typeof data !== "object" || data === null) {
    return null;
  }
  const id = Reflect.get(data, "id");
  const outcome: unknown = Reflect.get(data, "outcome");
  return typeof id === "number" && isOutcome(outcome) ? { id, outcome } : null;
}

/**
 * Checks the shape of an outcome from the worker. The worker is code of the
 * app, so the check is of the top level: the kind, the reason, the lists.
 */
function isOutcome(value: unknown): value is ParseOutcome {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const kind = Reflect.get(value, "kind");
  if (kind === "plain") {
    return typeof Reflect.get(value, "reason") === "string";
  }
  return (
    kind === "tree" &&
    Array.isArray(Reflect.get(value, "nodes")) &&
    Array.isArray(Reflect.get(value, "texts"))
  );
}

/** The real worker (`parse.worker.ts`). */
function realWorker(): WorkerPort {
  const worker = new Worker(new URL("./parse.worker.ts", import.meta.url), { type: "module" });
  return {
    post: (message) => worker.postMessage(message),
    terminate: () => worker.terminate(),
    listen(onMessage, onError) {
      worker.addEventListener("message", (event) => onMessage(event.data));
      worker.addEventListener("error", () => onError());
      worker.addEventListener("messageerror", () => onError());
    },
  };
}

let runner: ParseRunner | null = null;
const cache = new Map<string, ParseOutcome | Promise<ParseOutcome>>();

function currentRunner(): ParseRunner {
  if (runner === null) {
    runner = typeof Worker === "function" ? workerRunner(realWorker) : inlineRunner;
  }
  return runner;
}

/** Sets the runner (for tests) and empties the cache. `null` goes back to the default. */
export function setParseRunner(next: ParseRunner | null): void {
  runner = next;
  cache.clear();
}

/**
 * Empties the cache and keeps the runner. The phone calls it at the lock of
 * the app, so that no message body of the computer stays in memory
 * (docs/design-phone.md, section 16.1; phone issue 4.1). A parse that runs
 * still gives its outcome to its caller, but it does not go into the cache.
 */
export function clearParseCache(): void {
  cache.clear();
}

/**
 * The outcome of `body`: from the cache, or from the runner. A settled result
 * comes back at once; a parse in the worker comes back as a promise. The
 * cache keeps the last `CACHE_SIZE` bodies.
 */
export function outcomeFor(body: string): ParseOutcome | Promise<ParseOutcome> {
  const source = normalizeLines(body);
  const hit = cache.get(source);
  if (hit !== undefined) {
    cache.delete(source);
    cache.set(source, hit);
    return hit;
  }
  const result = currentRunner().run(source);
  if (result instanceof Promise) {
    const settled = result.then((outcome) => {
      if (cache.get(source) === settled) {
        cache.set(source, outcome);
      }
      return outcome;
    });
    remember(source, settled);
    return settled;
  }
  remember(source, result);
  return result;
}

/** The settled outcome of `body` in the cache, or `null`. Starts no parse. */
export function cachedOutcome(body: string): ParseOutcome | null {
  const hit = cache.get(normalizeLines(body));
  return hit === undefined || hit instanceof Promise ? null : hit;
}

function remember(source: string, value: ParseOutcome | Promise<ParseOutcome>): void {
  cache.set(source, value);
  while (cache.size > CACHE_SIZE) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) {
      break;
    }
    cache.delete(oldest);
  }
}

/**
 * The outcome of `body` for a component, or `null` while the worker parses
 * it. `enabled: false` starts no parse and gives `null`.
 */
export function useParseOutcome(body: string, enabled: boolean): ParseOutcome | null {
  const now = enabled ? outcomeFor(body) : null;
  const [late, setLate] = useState<{ body: string; outcome: ParseOutcome } | null>(null);
  useEffect(() => {
    if (!(now instanceof Promise)) {
      return;
    }
    let alive = true;
    void now.then((outcome) => {
      if (alive) {
        setLate({ body, outcome });
      }
    });
    return () => {
      alive = false;
    };
  }, [now, body]);
  if (now !== null && !(now instanceof Promise)) {
    return now;
  }
  return late !== null && late.body === body ? late.outcome : null;
}

/**
 * The outcome of a draft that the human types. At most one parse of the
 * composer runs at a time: while it runs, the newer text waits, and when it
 * ends, only the newest text is parsed. So a fast typist makes no queue, and
 * typing never waits for a parse. `null` while the newest text has no result,
 * and when `enabled` is `false` (an empty draft needs no parse).
 */
export function useDraftOutcome(text: string, enabled: boolean): ParseOutcome | null {
  const cached = enabled ? cachedOutcome(text) : null;
  const [, setTick] = useState(0);
  const inFlight = useRef(false);
  useEffect(() => {
    if (!enabled || cached !== null || inFlight.current) {
      return;
    }
    const result = outcomeFor(text);
    if (!(result instanceof Promise)) {
      setTick((tick) => tick + 1);
      return;
    }
    inFlight.current = true;
    void result.then(() => {
      inFlight.current = false;
      setTick((tick) => tick + 1);
    });
  });
  return cached;
}
