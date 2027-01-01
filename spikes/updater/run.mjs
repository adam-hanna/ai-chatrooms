// Runs the updater spike of issue #485 (docs/design-updater.md, section 2).
//
//   node spikes/updater/run.mjs build         keys, versions 0.0.1 and 0.0.2, packages
//   node spikes/updater/run.mjs cases [name]  the cases that need no person
//   node spikes/updater/run.mjs manual [<protected folder>] [--cert]
//                                             serves a DMG with 0.0.1 for a person;
//                                             --cert: the bundles of `cert` (step S5)
//   node spikes/updater/run.mjs cert          one self-made certificate and a keychain of
//                                             its own (section 2.5); run after build
//
// Each file stays in `spikes/updater/run/` and `target/` (git ignores both).
// `manual` runs until Control-C. The keys are throwaway keys. The app
// has its own bundle ID and ends itself. The script stops no process.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
const run = join(here, "run");
const www = join(run, "www");
const APP = "Updater Spike 485.app";
const PORT = 48_485;
const base = `http://127.0.0.1:${PORT}`;
const cli = join(here, "../../node_modules/@tauri-apps/cli/tauri.js");

function sh(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", ...options });
  if (result.status !== 0 && !options.mayFail) {
    throw new Error(`${command} ${args.join(" ")}: ${result.status}\n${result.stdout}${result.stderr}`);
  }
  return `${result.stdout ?? ""}${result.stderr ?? ""}`.trim();
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function build() {
  rmSync(run, { recursive: true, force: true });
  mkdirSync(join(run, "keys"), { recursive: true });
  mkdirSync(www, { recursive: true });
  for (const name of ["spike", "other"]) {
    sh("node", [cli, "signer", "generate", "--ci", "-p", "spike", "-w", join(run, "keys", name)]);
  }
  const pubkey = readFileSync(join(run, "keys", "spike.pub"), "utf8").trim();
  for (const version of ["0.0.1", "0.0.2"]) {
    const config = JSON.stringify({ version, plugins: { updater: { pubkey } } });
    // No signing key in the environment of the build: the release design signs in a later job.
    sh("node", [cli, "build", "--ci", "--bundles", "app", "--config", config], { cwd: here, stdio: "inherit" });
    const out = join(run, version);
    mkdirSync(out);
    sh("ditto", [join(here, "target/release/bundle/macos", APP), join(out, APP)]);
    const file = join(www, `spike_${version}.app.tar.gz`);
    sh("tar", ["--no-mac-metadata", "-czf", file, "-C", out, APP], { env: { ...process.env, COPYFILE_DISABLE: "1" } });
    sign(file, "spike", version);
  }
  const good = join(www, "spike_0.0.2.app.tar.gz");
  cpSync(good, join(www, "other-key.tar.gz"));
  sign(join(www, "other-key.tar.gz"), "other", "0.0.2");
  const changed = readFileSync(good);
  changed[Math.floor(changed.length / 2)] ^= 1;
  writeFileSync(join(www, "changed.tar.gz"), changed);
  cpSync(`${good}.sig`, join(www, "changed.tar.gz.sig"));
  cpSync(good, join(www, "no-version.tar.gz"));
  sign(join(www, "no-version.tar.gz"), "spike", undefined);

  manifest("good", "0.0.2", "spike_0.0.2.app.tar.gz");
  manifest("changed", "0.0.2", "changed.tar.gz");
  manifest("other-key", "0.0.2", "other-key.tar.gz");
  manifest("no-version", "0.0.2", "no-version.tar.gz");
  // An old package with a true signature, announced as a new version.
  manifest("old-as-new", "0.0.9", "spike_0.0.1.app.tar.gz");
  console.log("built");
}

function sign(file, key, version) {
  const bind = version === undefined ? [] : ["--app-version", version];
  sh("node", [cli, "signer", "sign", "-f", join(run, "keys", key), "-p", "spike", ...bind, file]);
}

function manifest(name, version, file) {
  const platform = { url: `${base}/${file}`, signature: readFileSync(join(www, `${file}.sig`), "utf8").trim() };
  const body = { version, notes: "spike", pub_date: "2026-12-29T00:00:00Z", platforms: { "darwin-aarch64-app": platform } };
  writeFileSync(join(www, `${name}.json`), JSON.stringify(body, null, 2));
}

function serve() {
  const server = createServer((request, response) => {
    const file = join(www, resolve("/", request.url ?? "/"));
    if (!existsSync(file)) return response.writeHead(404).end();
    response.end(readFileSync(file));
  });
  // A port in use rejects, so that cert() still deletes its keychain.
  return new Promise((done, fail) => {
    server.once("error", fail);
    server.listen(PORT, "127.0.0.1", () => done(server));
  });
}

const steps = (log) =>
  existsSync(log) ? readFileSync(log, "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line)) : [];

async function waitFor(log, count, limitMs = 60_000) {
  const end = Date.now() + limitMs;
  while (Date.now() < end) {
    const found = steps(log);
    if (found.filter((step) => step.step === "exit").length >= count) return true;
    await sleep(200);
  }
  return false;
}

// The quarantine values of a browser download. 0x0040: a person approved the app.
// 0x0100: a person moved the app in Finder, so macOS does not translocate it.
const stamp = `;${Math.floor(Date.now() / 1000).toString(16)};Safari;5A5B2C0E-0000-4000-8000-000000000485`;
const CASES = {
  plain: { manifest: "good" },
  "quarantine-approved-moved": { manifest: "good", quarantine: `01c3${stamp}` },
  "quarantine-approved-translocated": { manifest: "good", quarantine: `00c3${stamp}`, force: true, stays: true },
  "read-only-image": { manifest: "good", image: true, force: true, stays: true },
  changed: { manifest: "changed", stays: true },
  "other-key": { manifest: "other-key", stays: true },
  "no-version": { manifest: "no-version", stays: true },
  "old-as-new": { manifest: "old-as-new", stays: true },
};

function describe(app) {
  const plist = join(app, "Contents/Info.plist");
  return {
    version: sh("/usr/libexec/PlistBuddy", ["-c", "Print :CFBundleShortVersionString", plist]),
    codesign: sh("codesign", ["--verify", "--deep", "--strict", app], { mayFail: true }) || "valid",
    requirement: sh("codesign", ["-d", "-r-", app], { mayFail: true }).split("\n").find((line) => line.includes("designated")),
    gatekeeper: sh("spctl", ["--assess", "--type", "execute", "-v", app], { mayFail: true }).split("\n")[0].replace(app, "<app>"),
    quarantine: sh("xattr", ["-p", "com.apple.quarantine", app], { mayFail: true }).replace(app, "<app>"),
    mode: sh("stat", ["-f", "%Sp", app]),
  };
}

async function runCase(name, options) {
  const folder = join(run, "cases", name);
  rmSync(folder, { recursive: true, force: true });
  mkdirSync(folder, { recursive: true });
  const log = join(folder, "log.jsonl");
  const config = { log, endpoint: `${base}/${options.manifest}.json`, update: true, liveSeconds: 3, forceInstall: options.force };
  let place = folder;
  let mounted;
  if (options.image) {
    const source = join(folder, "source");
    mkdirSync(source);
    sh("ditto", [join(run, "0.0.1", APP), join(source, APP)]);
    writeFileSync(join(source, "spike.json"), JSON.stringify(config));
    const image = join(folder, "spike.dmg");
    sh("hdiutil", ["create", "-quiet", "-volname", "Updater Spike 485", "-srcfolder", source, image]);
    mounted = join(folder, "mount");
    mkdirSync(mounted);
    sh("hdiutil", ["attach", "-quiet", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mounted, image]);
    place = mounted;
  } else {
    sh("ditto", [join(run, "0.0.1", APP), join(folder, APP)]);
    writeFileSync(join(folder, "spike.json"), JSON.stringify(config));
    if (options.quarantine) sh("xattr", ["-r", "-w", "com.apple.quarantine", options.quarantine, join(folder, APP)]);
  }
  const app = join(place, APP);
  const start = ["-n", "-g", "--env", "SPIKE_MARK=1", "--env", `SPIKE_CONFIG=${join(place, "spike.json")}`, app];
  console.log(`\n== ${name}\nbefore: ${JSON.stringify(describe(app), null, 1)}`);
  const opened = sh("open", start, { mayFail: true });
  if (opened) console.log(`open: ${opened}`);
  const ended = await waitFor(log, 1);
  console.log(`ended by itself: ${ended}\nafter: ${JSON.stringify(describe(app), null, 1)}`);
  if (!options.stays && ended) {
    // A later start, as from the Dock.
    console.log(`later start: ${sh("open", ["-n", "-g", app], { mayFail: true }) || "open accepted"}`);
    console.log(`later start ended by itself: ${await waitFor(log, 2, 20_000)}`);
  }
  for (const step of steps(log)) console.log(JSON.stringify(step).replaceAll(folder, "<case>"));
  if (mounted) sh("hdiutil", ["detach", "-quiet", mounted], { mayFail: true });
}

// The fixed self-made certificate (docs/design-updater.md, section 6.5). It
// makes the certificate with the commands of owner step S6 (section 13, with
// /usr/bin/openssl), so that S5 tests what S6 makes. It makes a keychain of
// its own in run/cert (never the login keychain), signs 0.0.1 and 0.0.2 with
// the certificate (by its SHA-1, as the job macos_sign does), and runs the
// update with a keychain item. An ad-hoc pair runs the same steps for
// comparison. At the end, also after a failure (for example when the port is
// in use) and on Control-C or SIGTERM, it deletes the keychain and checks
// that the search list is as before. It never adds its keychain to the
// search list.
async function cert() {
  const dir = join(run, "cert");
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  const kc = join(dir, "spike.keychain-db");
  const pw = "spike-throwaway";
  const listBefore = sh("security", ["list-keychains", "-d", "user"]);
  const openssl = (args) => sh("/usr/bin/openssl", args, { cwd: dir, env: { ...process.env, SPIKE_PASSWORD: pw } });
  // The two commands of owner step S6; only `-passout` is added.
  openssl(["req", "-x509", "-newkey", "rsa:3072", "-nodes", "-keyout", "cert.key", "-out", "cert.pem", "-days", "7300",
    "-subj", "/CN=AI Chatrooms Release Signing", "-addext", "keyUsage=critical,digitalSignature",
    "-addext", "extendedKeyUsage=critical,codeSigning", "-addext", "basicConstraints=critical,CA:false"]);
  openssl(["pkcs12", "-export", "-inkey", "cert.key", "-in", "cert.pem", "-out", "cert.p12",
    "-keypbe", "PBE-SHA1-3DES", "-certpbe", "PBE-SHA1-3DES", "-macalg", "sha1", "-passout", "env:SPIKE_PASSWORD"]);
  // The check of the job macos_sign: one Basic Constraints with CA:FALSE, and codeSigning.
  const lines = openssl(["x509", "-in", "cert.pem", "-noout", "-text"]).split("\n").map((line) => line.trim());
  const after = (header) => lines.flatMap((line, index) => (line.startsWith(header) ? [lines[index + 1]] : []));
  const constraints = after("X509v3 Basic Constraints");
  const usage = after("X509v3 Extended Key Usage");
  console.log(`${openssl(["version"])}: Basic Constraints ${constraints.join(", ")}; Extended Key Usage ${usage.join(", ")}`);
  if (constraints.length !== 1 || constraints[0] !== "CA:FALSE" || !usage.some((line) => line.includes("Code Signing"))) {
    throw new Error("The commands of S6 made a certificate that the job macos_sign refuses");
  }
  const sha1 = createHash("sha1")
    .update(spawnSync("/usr/bin/openssl", ["x509", "-in", join(dir, "cert.pem"), "-outform", "der"]).stdout)
    .digest("hex");
  let server;
  const cleanUp = () => {
    server?.close();
    if (existsSync(kc)) sh("security", ["delete-keychain", kc], { mayFail: true });
    console.log(`search list as before: ${sh("security", ["list-keychains", "-d", "user"]) === listBefore}`);
  };
  // Node runs no `finally` on Control-C (SIGINT) or on SIGTERM: delete the keychain here too.
  const onSignal = (signal) => {
    cleanUp();
    process.exit(signal === "SIGINT" ? 130 : 143);
  };
  process.once("SIGINT", onSignal);
  process.once("SIGTERM", onSignal);
  try {
    sh("security", ["create-keychain", "-p", pw, kc]);
    console.log(`search list changed by create-keychain: ${sh("security", ["list-keychains", "-d", "user"]) !== listBefore}`);
    server = await serve();
    sh("security", ["set-keychain-settings", kc]);
    sh("security", ["unlock-keychain", "-p", pw, kc]);
    sh("security", ["import", join(dir, "cert.p12"), "-k", kc, "-P", pw, "-T", "/usr/bin/codesign"]);
    sh("security", ["set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", pw, kc]);
    for (const kind of ["cert", "adhoc"]) {
      for (const version of ["0.0.1", "0.0.2"]) {
        const out = join(dir, kind, version);
        mkdirSync(out, { recursive: true });
        sh("ditto", [join(run, version, APP), join(out, APP)]);
        if (kind === "cert") {
          sh("codesign", ["--force", "--options", "runtime", "--keychain", kc, "-s", sha1, join(out, APP)]);
        }
        console.log(`${kind} ${version}: ${JSON.stringify(describe(join(out, APP)))}`);
      }
      const file = join(www, `${kind}_0.0.2.app.tar.gz`);
      sh("tar", ["--no-mac-metadata", "-czf", file, "-C", join(dir, kind, "0.0.2"), APP], { env: { ...process.env, COPYFILE_DISABLE: "1" } });
      sign(file, "spike", "0.0.2");
      manifest(`${kind}-good`, "0.0.2", `${kind}_0.0.2.app.tar.gz`);
      const folder = join(dir, `case-${kind}`);
      mkdirSync(folder);
      sh("ditto", [join(dir, kind, "0.0.1", APP), join(folder, APP)]);
      const log = join(folder, "log.jsonl");
      const config = { log, endpoint: `${base}/${kind}-good.json`, update: true, liveSeconds: 3,
        keychain: { path: kc, password: pw, service: `spike-485-${kind}` } };
      writeFileSync(join(folder, "spike.json"), JSON.stringify(config));
      sh("open", ["-n", "-g", "--env", `SPIKE_CONFIG=${join(folder, "spike.json")}`, join(folder, APP)]);
      console.log(`\n== ${kind}: ended by itself: ${await waitFor(log, 1)}`);
      console.log(`after: ${JSON.stringify(describe(join(folder, APP)))}`);
      for (const step of steps(log)) console.log(JSON.stringify(step).replaceAll(folder, "<case>").replaceAll(dir, "<cert>"));
    }
  } finally {
    process.removeListener("SIGINT", onSignal);
    process.removeListener("SIGTERM", onSignal);
    cleanUp();
  }
}

const [command, ...rest] = process.argv.slice(2);
if (command === "build") {
  build();
} else if (command === "cases") {
  const server = await serve();
  for (const [name, options] of Object.entries(CASES)) {
    if (rest.length === 0 || rest.includes(name)) await runCase(name, options);
  }
  server.close();
} else if (command === "manual") {
  // A real download in a browser and a real drag in Finder. The steps are in
  // docs/design-updater.md, section 2.4. With `--cert` (owner step S5, section
  // 2.6) the DMG and the update are the two bundles that `run.mjs cert` signed
  // with its self-made certificate, in place of the ad-hoc ones of `build`.
  const withCert = rest.includes("--cert");
  const folders = rest.filter((arg) => arg !== "--cert");
  const source = withCert ? join(run, "cert", "cert", "0.0.1") : join(run, "0.0.1");
  const manifestName = withCert ? "cert-good" : "good";
  const needed = [join(source, APP), join(www, `${manifestName}.json`)];
  if (withCert) needed.push(join(run, "cert", "cert", "0.0.2", APP), join(www, "cert_0.0.2.app.tar.gz"));
  const missing = needed.filter((file) => !existsSync(file));
  if (missing.length > 0) {
    console.error(`Missing: ${missing.join(", ")}. Run \`run.mjs build\`${withCert ? ", then `run.mjs cert`" : ""} first.`);
    process.exit(1);
  }
  const log = join(run, "manual.jsonl");
  rmSync(log, { force: true });
  const readFolder = folders[0] && resolve(folders[0]);
  const config = { log, endpoint: `${base}/${manifestName}.json`, update: true, liveSeconds: 5, readFolder };
  writeFileSync(join(run, "manual.json"), JSON.stringify(config));
  if (withCert) {
    // Only a read of the signature: no keychain and no identity.
    for (const version of ["0.0.1", "0.0.2"]) {
      console.log(`${version}: ${describe(join(run, "cert", "cert", version, APP)).requirement}`);
    }
  }
  const image = join(www, "spike.dmg");
  rmSync(image, { force: true });
  sh("hdiutil", ["create", "-quiet", "-volname", "Updater Spike 485", "-srcfolder", source, image]);
  await serve();
  console.log(`Open ${base}/spike.dmg in your browser. The log is ${log}. Press Control-C at the end.`);
} else if (command === "cert") {
  await cert();
} else {
  console.error("run.mjs build | cases [name ...] | manual [<protected folder>] [--cert] | cert");
  process.exitCode = 2;
}
