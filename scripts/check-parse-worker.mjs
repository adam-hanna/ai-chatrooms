// Loads the built Markdown parse worker (dist/assets/parse.worker-*.js) in a
// context that has no `document`, as a Web Worker has none
// (src/features/markdown/runner.ts, docs/design.md section 8.5). The worker
// must post `{ ready: true }` and then answer one parse job with a tree.
// jsdom tests cannot see a worker that fails at load, so `pnpm build` runs
// this check after `vite build`.
//
// Usage: node scripts/check-parse-worker.mjs [dist directory]

import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const root = fileURLToPath(new URL("..", import.meta.url));
const dist = resolve(root, process.argv[2] ?? "dist");
const assets = join(dist, "assets");

function fail(message) {
  console.error(`check-parse-worker: ${message}`);
  process.exit(1);
}

const files = readdirSync(assets).filter((name) => /^parse\.worker-.*\.js$/.test(name));
if (files.length !== 1) {
  fail(`expected one parse.worker-*.js in ${assets}, found ${files.length}.`);
}
const file = join(assets, files[0]);
const code = readFileSync(file, "utf8");

// The worker scope: `addEventListener`, `postMessage` and the web classes
// that the worker uses. No `document` and no `window`.
const posted = [];
const listeners = [];
const scope = {
  console,
  MessageEvent,
  TextEncoder,
  TextDecoder,
  URL,
  setTimeout,
  clearTimeout,
  queueMicrotask,
  postMessage: (message) => posted.push(structuredClone(message)),
  addEventListener: (type, listener) => {
    if (type === "message") {
      listeners.push(listener);
    }
  },
};
scope.self = scope;
const context = vm.createContext(scope);

if (vm.runInContext("typeof document", context) !== "undefined") {
  fail("the test context has a document.");
}

try {
  vm.runInContext(code, context, { filename: file, timeout: 10_000 });
} catch (error) {
  fail(`the worker threw at load: ${error instanceof Error ? error.stack : String(error)}`);
}

const ready = posted.shift();
if (ready?.ready !== true) {
  fail(`the worker did not post { ready: true } at load. It posted: ${JSON.stringify(ready)}`);
}

// One job. `&copy;` needs the table of named character references, which is
// the code that failed with no `document`.
const source = "**bold** and &copy;";
for (const listener of listeners) {
  listener(new MessageEvent("message", { data: { id: 7, source } }));
}

const reply = posted.shift();
const text = JSON.stringify(reply);
if (reply?.id !== 7 || reply.outcome?.kind !== "tree") {
  fail(`the worker did not answer the job with a tree. It posted: ${text}`);
}
if (!text.includes('"strong"') || !text.includes("©")) {
  fail(`the tree has no strong element or no decoded "&copy;": ${text}`);
}

console.log(`check-parse-worker: ${files[0]} loads with no document and parses a job.`);
