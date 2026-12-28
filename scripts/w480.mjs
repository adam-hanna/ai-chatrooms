// TEMPORARY (issue #480). The loops of the search, with no shell of Git for
// Windows around them: such a shell keeps the shared memory of its runtime
// alive, and the CI job has none. Usage: node scripts/w480.mjs cold|tests
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

// biome-ignore lint/suspicious/noControlCharactersInRegex: the colours.
const build = readFileSync("build.txt", "utf8").replace(/\u001b\[[0-9;]*m/g, "");
const exe = (name) => {
  const found = build.match(new RegExp(`Executable .*\\((.*[\\\\/]${name}-[0-9a-f]+\\.exe)\\)`));
  return resolve(found[1]);
};
const stamp = () => new Date().toISOString().slice(11, 19);
const log = (text) => console.log(text);
const lines = (text, pattern) => text.split(/\r?\n/).filter((line) => pattern.test(line));
const run = (name, args, env) => {
  const result = spawnSync(exe(name), args, {
    cwd: "src-tauri",
    encoding: "utf8",
    maxBuffer: 2 ** 30,
    env: { ...process.env, W480_TRACE: "1", ...env },
  });
  return { status: result.status, out: result.stdout ?? "", err: result.stderr ?? "" };
};
const msys = () => {
  const list = spawnSync("tasklist", ["/m", "msys-2.0.dll"], { encoding: "utf8" }).stdout;
  log(`msys processes now: ${lines(list, /msys-2/).length}`);
};
const probe = (mode, seconds, workers, killers, burn) => {
  log(`--- ${stamp()} ${mode} ${seconds} ${workers} ${killers} ${burn}`);
  msys();
  const { out, err } = run("win480_probe", ["--nocapture"], {
    W480_MODE: mode,
    W480_SECONDS: `${seconds}`,
    W480_WORKERS: `${workers}`,
    W480_KILLERS: `${killers}`,
    W480_BURN: `${burn}`,
  });
  const seen = lines(out, /W480 (RESULT|BAD|SPAWN|SLOW)/);
  for (const line of seen.slice(0, 60).concat(seen.slice(60).slice(-1))) log(line.slice(0, 900));
  for (const line of lines(err, /panicked|QUERY FAILED|REPLACE JOB|leader runs: true/).slice(0, 20))
    log(line);
  for (const line of lines(out, /W480 BAD/).slice(0, 4)) {
    const pid = line.match(/ pid (\d+) /)[1];
    log(`trace of ${pid}:\n${lines(err, new RegExp(`(of|PROCESS) ${pid}\\b`)).slice(0, 6).join("\n")}`);
  }
};
const tests = (label, seconds, name, args) => {
  const end = Date.now() + seconds * 1000;
  let [runs, failed, queries] = [0, 0, 0];
  while (Date.now() < end) {
    runs += 1;
    const { status, out, err } = run(name, args, {});
    queries += lines(err, /QUERY FAILED/).length;
    if (status === 0) continue;
    failed += 1;
    log(`=== ${stamp()} ${label} run ${runs} failed`);
    for (const line of lines(out, /^test .*FAILED/)) log(line);
    const text = out.split(/\r?\n/);
    for (const [at, line] of text.entries())
      if (/panicked at/.test(line)) log(text.slice(at, at + 7).join("\n").slice(0, 2500));
    for (const line of lines(err, /QUERY FAILED|REPLACE JOB|leader runs: true/).slice(0, 20))
      log(line);
  }
  log(`W480 TESTS ${label}: runs ${runs} failed ${failed} failed queries ${queries}`);
};
if (process.argv[2] === "cold") {
  probe("cold", 300, 0, 0, 0);
  probe("cold", 600, 0, 1, 0);
  probe("cold", 600, 0, 1, 4);
  probe("manager-sh", 240, 1, 1, 4);
} else {
  msys();
  tests("lib", 1800, "ai_chatrooms", ["process::", "state::", "cli_env::", "bus_mcp::turns"]);
}
