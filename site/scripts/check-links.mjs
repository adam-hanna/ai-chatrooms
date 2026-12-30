// Checks the links of the built site that VitePress does not check.
//
// VitePress fails the build on a dead link to a page, but not on a dead
// anchor (`./settings#nope` builds). This script reads the built pages in
// `.vitepress/dist/` and fails when:
//
// - a link of a page names a page or an anchor that the build does not have,
// - a site URL in `README.md` or in `.github/workflows/release.yml` (the
//   release notes) names a page or an anchor that the build does not have.
//
// Run it after `docs:build`: `pnpm --dir site docs:check`.

import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const site = dirname(dirname(fileURLToPath(import.meta.url)));
const repo = dirname(site);
const dist = join(site, ".vitepress", "dist");
const BASE = "/ai-chatrooms/";
const SITE_URL = "https://adam-hanna.github.io/ai-chatrooms/";
const OUTSIDE = ["README.md", ".github/workflows/release.yml"];

/** The route of a built page, as a link with clean URLs names it. */
function route(file) {
  const path = relative(dist, file).split("\\").join("/");
  return BASE + path.replace(/\.html$/, "").replace(/(^|\/)index$/, "$1");
}

function pages(folder) {
  const found = [];
  for (const name of readdirSync(folder)) {
    const path = join(folder, name);
    if (statSync(path).isDirectory()) {
      found.push(...pages(path));
    } else if (path.endsWith(".html")) {
      found.push(path);
    }
  }
  return found;
}

const files = pages(dist);
if (files.length === 0) {
  console.error(`check-links: no built page in ${dist}. Run docs:build first.`);
  process.exit(1);
}

/** The anchors of each page, by route. */
const anchors = new Map();
for (const file of files) {
  const html = readFileSync(file, "utf8");
  anchors.set(route(file), new Set([...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1])));
}

const problems = [];

/** Checks one link. `url` is an absolute URL of the site. */
function check(url, source) {
  const path = url.pathname.replace(/\.html$/, "");
  const hash = decodeURIComponent(url.hash.slice(1));
  const ids = anchors.get(path) ?? anchors.get(path.endsWith("/") ? path : `${path}/`);
  if (ids === undefined) {
    problems.push(`${source}: no page ${path}`);
  } else if (hash !== "" && !ids.has(hash)) {
    problems.push(`${source}: no anchor #${hash} on ${path}`);
  }
}

let count = 0;
for (const file of files) {
  const from = route(file);
  const html = readFileSync(file, "utf8");
  for (const match of html.matchAll(/<a\s[^>]*href="([^"]+)"/g)) {
    const href = match[1];
    if (/^[a-z]+:/i.test(href) || href.startsWith("//")) {
      continue;
    }
    const url = new URL(href, `https://site.invalid${from}`);
    if (!url.pathname.startsWith(BASE) || /\.[a-z0-9]+$/i.test(url.pathname)) {
      continue;
    }
    count += 1;
    check(url, `page ${from}`);
  }
}

for (const name of OUTSIDE) {
  const text = readFileSync(join(repo, name), "utf8");
  const pattern = new RegExp(`${SITE_URL.replaceAll(".", "\\.")}[^\\s)>"'\`]*`, "g");
  for (const match of text.matchAll(pattern)) {
    count += 1;
    check(new URL(match[0]), name);
  }
}

for (const problem of problems) {
  console.error(`check-links: ${problem}`);
}
console.log(`check-links: ${files.length} pages, ${count} links, ${problems.length} dead.`);
process.exit(problems.length === 0 ? 0 : 1);
