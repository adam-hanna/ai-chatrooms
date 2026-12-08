// The worker of the Markdown parse (`runner.ts`, docs/design.md section 8.5).
// It gets `{ id, source }` and answers `{ id, outcome }`. It posts
// `{ ready: true }` when it has loaded, so that the time limit of a job does
// not count the load of the worker.

import { parseSource } from "./pipeline";

/** `postMessage` of the worker scope. The DOM types of the app have no worker scope. */
function post(message: unknown): void {
  const send: unknown = Reflect.get(globalThis, "postMessage");
  if (typeof send === "function") {
    Reflect.apply(send, globalThis, [message]);
  }
}

globalThis.addEventListener("message", (event: Event) => {
  if (!(event instanceof MessageEvent)) {
    return;
  }
  const data: unknown = event.data;
  if (typeof data !== "object" || data === null) {
    return;
  }
  const id = Reflect.get(data, "id");
  const source = Reflect.get(data, "source");
  if (typeof id === "number" && typeof source === "string") {
    post({ id, outcome: parseSource(source) });
  }
});

post({ ready: true });
