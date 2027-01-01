// @vitest-environment node
// The rules of .github/workflows/release.yml for the update signing key
// (docs/design-updater.md, sections 10.2 and 16, U6). The test reads the file
// as text, with the indentation of this file: two spaces for a job, six for a
// step, eight for a key of a step.
// biome-ignore-all lint/suspicious/noTemplateCurlyInString: the tests read the GitHub expressions (`${{ }}`) of the workflow as text.

import { spawnSync } from "node:child_process";
import { createHash, X509Certificate } from "node:crypto";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { sourceArchiveName } from "./appimage-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const sha256 = (text) => createHash("sha256").update(text).digest("hex");
// The time limit of each test that starts programs (bash, git, grep, node),
// in place of the default of 5 s (#662). The test "attest: the step checks
// the hash of each file" runs the step 13 times (once right, once for each
// wrong hash), and each run starts up to 49 programs (bash, ls, sort,
// sha256sum, cut): 436 in all, counted on macOS. On a loaded CI runner it
// took more than 5 s one time. No retry: a test that needs more than this
// time has a real fault.
const PROGRAMS = { timeout: 30_000 };
const workflow = readFileSync(join(root, ".github", "workflows", "release.yml"), "utf8").replace(
  /\r\n/g,
  "\n",
);
const design = readFileSync(join(root, "docs", "design-updater.md"), "utf8");

/** The jobs: the name and the lines of each one. */
function jobsOf(text) {
  const lines = text.split("\n");
  const jobs = new Map();
  let current;
  for (const line of lines.slice(lines.indexOf("jobs:") + 1)) {
    const name = /^ {2}([A-Za-z0-9_-]+):$/.exec(line)?.[1];
    if (name !== undefined) {
      current = [];
      jobs.set(name, current);
    } else if (current !== undefined && !/^ {0,2}#/.test(line)) {
      current.push(line);
    }
  }
  return jobs;
}

/** The steps of a job, with no comment line and no blank line. */
function stepsOf(job) {
  const steps = [];
  let current;
  for (const line of job.slice(job.indexOf("    steps:") + 1)) {
    if (/^ {4}\S/.test(line)) {
      break;
    }
    if (line.trim() === "" || /^\s*#/.test(line)) {
      continue;
    }
    if (line.startsWith("      - ")) {
      current = [line];
      steps.push(current);
    } else {
      current?.push(line);
    }
  }
  return steps.map((lines) => lines.join("\n"));
}

function nameOf(step) {
  return /^ {6}- name: (.*)$/m.exec(step)?.[1] ?? /uses: (\S+)/.exec(step)?.[1] ?? step;
}

/** The script of each `run:` of a text: a block (`run: |`) or one line. */
function runScripts(text) {
  const lines = text.split("\n");
  const scripts = [];
  for (let index = 0; index < lines.length; index += 1) {
    const match = /^(\s*)(?:- )?run: (.*)$/.exec(lines[index]);
    if (match === null) {
      continue;
    }
    if (match[2] !== "|") {
      scripts.push(match[2]);
      continue;
    }
    const indent = match[1].length;
    const body = [];
    for (index += 1; index < lines.length; index += 1) {
      const line = lines[index];
      if (line.trim() !== "" && line.length - line.trimStart().length <= indent) {
        index -= 1;
        break;
      }
      body.push(line);
    }
    scripts.push(body.join("\n"));
  }
  return scripts;
}

/** The condition of a job (`if: >-`), as one line. */
function conditionOf(lines) {
  const start = lines.indexOf("    if: >-");
  expect(start, "the job has a condition").toBeGreaterThan(-1);
  const body = [];
  for (const line of lines.slice(start + 1)) {
    if (!line.startsWith("      ")) {
      break;
    }
    body.push(line.trim());
  }
  return body.join(" ");
}

/**
 * The value of a condition of this workflow in a run. It reads only the forms
 * of this file: `needs.<job>.result`, `needs.<job>.outputs.<name>`,
 * `inputs.<name>`, `github.ref`, `startsWith(github.ref, '...')`,
 * `!cancelled()`, `==`, `!=`, `&&`, `||`, `!` and parentheses.
 */
function evaluate(condition, run) {
  const code = condition
    .replace(/startsWith\(github\.ref, '([^']*)'\)/g, (_, prefix) =>
      String(run.ref.startsWith(prefix)),
    )
    .replace(/'([^']*)'/g, (_, value) => JSON.stringify(value))
    .replace(/!cancelled\(\)/g, () => "true")
    .replace(/needs\.(\w+)\.result/g, (_, name) => JSON.stringify(run.result[name]))
    .replace(/needs\.(\w+)\.outputs\.(\w+)/g, (_, name, output) =>
      JSON.stringify(run.outputs[name]?.[output] ?? ""),
    )
    .replace(/inputs\.(\w+)/g, (_, name) => String(run.inputs[name]))
    .replace(/github\.ref/g, () => JSON.stringify(run.ref))
    .replace(/ == /g, () => " === ")
    .replace(/ != /g, () => " !== ");
  // Only literals and operators are left.
  expect(code, condition).toMatch(/^(?:[\s()!&|=]|true|false|"[a-z0-9./_-]*")*$/);
  return Function(`"use strict"; return (${code});`)();
}

const jobs = jobsOf(workflow);
const job = (name) => {
  const lines = jobs.get(name);
  expect(lines, `the job ${name}`).toBeDefined();
  return lines;
};
const allSteps = [...jobs.entries()].flatMap(([name, lines]) =>
  stepsOf(lines).map((step) => ({ job: name, step })),
);

describe("the job sign", () => {
  const sign = job("sign");
  const text = sign.join("\n");

  test("only one step names a secret of the key, and it is the key step of sign", () => {
    const withKey = allSteps.filter(({ step }) => /secrets\.TAURI_SIGNING_/.test(step));
    expect(withKey.map(({ job: name, step }) => `${name}: ${nameOf(step)}`)).toEqual([
      "sign: Sign the three update files",
    ]);
    const lines = withKey[0].step.split("\n").filter((line) => line.includes("secrets."));
    expect(lines.map((line) => line.trim())).toEqual([
      "TAURI_SIGNING_PRIVATE_KEY: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}",
      "TAURI_SIGNING_PRIVATE_KEY_PASSWORD: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}",
    ]);
  });

  test("no permission, the environment release-signing, and only for a draft from a tag v*", () => {
    expect(sign).toContain("    permissions: {}");
    expect(sign).toContain("    environment: release-signing");
    // The whole condition is in the test of the conditions below.
    expect(conditionOf(sign)).toContain(
      "needs.version.outputs.sign == 'true' && inputs.draft_release && startsWith(github.ref, 'refs/tags/v')",
    );
  });

  test("no checkout, no npm, no cargo, and no other secret", () => {
    for (const forbidden of [
      /actions\/checkout/,
      /setup-node/,
      /pnpm/,
      /\bnpm\b/,
      /\bnpx\b/,
      /\bcargo (?!-)/,
      /\bcargo$/m,
      /rustup/,
    ]) {
      expect(text).not.toMatch(forbidden);
    }
    const secrets = text.match(/secrets\.\w+/g) ?? [];
    expect([...new Set(secrets)].sort()).toEqual([
      "secrets.TAURI_SIGNING_PRIVATE_KEY",
      "secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
    ]);
  });

  const keyScript = () => {
    const step = stepsOf(sign).find((one) => nameOf(one) === "Sign the three update files");
    return runScripts(step)[0];
  };
  const codeLines = (script) =>
    script
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line !== "" && !line.startsWith("#"));

  test("the key step passes the key through the environment only, to the checked CLI", () => {
    const script = keyScript();
    const lines = codeLines(script);
    expect(lines).toContain('tool="$RUNNER_TEMP/cargo-tauri/cargo-tauri"');
    expect(lines).toContain('version="$VERSION"');
    const subshell = [
      "(",
      'if ! names=$(compgen -e) || [ -z "$names" ] ||',
      "! functions=$(compgen -A function); then",
      'fail "The step cannot list the variables and the functions of the shell. The Tauri CLI did not start."',
      "fi",
      "for name in $names; do",
      'case "$name" in',
      "TAURI_SIGNING_PRIVATE_KEY | TAURI_SIGNING_PRIVATE_KEY_PASSWORD) ;;",
      '*) unset "$name" ;;',
      "esac",
      "done",
      "for name in $functions; do",
      'unset -f "$name"',
      "done",
      'exec "$tool" signer sign --app-version "$version" "$file" > /dev/null',
      ")",
    ].join("\n");
    expect(lines.join("\n")).toContain(subshell);
    // A key variable is read only in the checks before the CLI: never as an
    // argument of a program, and never printed.
    expect(lines.filter((line) => /\$\{?TAURI_SIGNING_/.test(line))).toEqual([
      'if [ -z "$TAURI_SIGNING_PRIVATE_KEY" ]; then',
      'if [ -z "$TAURI_SIGNING_PRIVATE_KEY_PASSWORD" ]; then',
      'case "$TAURI_SIGNING_PRIVATE_KEY" in',
      'case "$TAURI_SIGNING_PRIVATE_KEY_PASSWORD" in',
    ]);
    expect(script).not.toMatch(/set -x|printenv|\benv\b|\$\{#/);
  });

  test("the key step refuses a key that ends with a line end, with a fixed text, before the CLI", () => {
    const script = keyScript();
    for (const variable of ["TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"]) {
      const start = script.indexOf(`case "$${variable}" in`);
      expect(start).toBeGreaterThan(-1);
      expect(start).toBeLessThan(script.indexOf("exec "));
      const block = codeLines(script.slice(start, script.indexOf("esac", start)));
      expect(block[1]).toBe("*$'\\n' | *$'\\r')");
      expect(block[2]).toMatch(
        new RegExp(`^fail "The key variable ${variable} ends with a line end\\.[^"$]*"$`),
      );
    }
  });

  // The subshell of the key step with /usr/bin/env in place of the CLI: only
  // the two key variables reach the program. Two exported functions test the
  // loop that removes the functions. With no compgen, the step stops before
  // the program.
  const runSubshell = (prefix) => {
    const script = keyScript();
    const start = script.search(/^ *\($/m);
    const end = script.indexOf("\n", script.search(/^ *\)$/m));
    expect(start).toBeGreaterThan(-1);
    const subshell = script
      .slice(start, end)
      .replace(
        'exec "$tool" signer sign --app-version "$version" "$file" > /dev/null',
        'exec "$tool"',
      );
    expect(subshell).toContain('exec "$tool"\n');
    const shell = [
      prefix,
      'fail() { echo "::error::$1"; exit 1; }',
      "helper() { :; }",
      "export -f fail helper",
      "tool=/usr/bin/env",
      subshell,
    ].join("\n");
    return spawnSync("bash", ["-e", "-c", shell], {
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        OTHER: "x",
        TAURI_SIGNING_PRIVATE_KEY: "k",
        TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "p",
      },
    });
  };

  test.runIf(process.platform !== "win32")(
    "the subshell gives the program only the key variables",
    PROGRAMS,
    () => {
      const result = runSubshell("");
      expect(result.status, result.stderr).toBe(0);
      const names = result.stdout
        .split("\n")
        .filter((line) => /^[A-Za-z_][A-Za-z0-9_%]*=/.test(line))
        .map((line) => line.split("=")[0])
        // Set by bash itself for each program (bash 3.2 of macOS).
        .filter((name) => name !== "SHLVL" && name !== "_");
      expect(names.sort()).toEqual([
        "TAURI_SIGNING_PRIVATE_KEY",
        "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
      ]);
      expect(result.stdout).not.toMatch(/BASH_FUNC|helper|OTHER/);
    },
  );

  test.runIf(process.platform !== "win32")(
    "the subshell stops before the program when compgen is not there",
    PROGRAMS,
    () => {
      // The exported functions reach the program when the function loop
      // does nothing: this checks the test itself.
      const control = runSubshell("unset() { :; }");
      expect(control.stdout).toMatch(/BASH_FUNC_helper/);
      const result = runSubshell("enable -n compgen");
      expect(result.status).not.toBe(0);
      expect(result.stdout).toContain(
        "::error::The step cannot list the variables and the functions of the shell. The Tauri CLI did not start.",
      );
      expect(result.stdout).not.toMatch(/TAURI_SIGNING_PRIVATE_KEY=|OTHER=/);
    },
  );

  test("the Tauri CLI is the file of the design, checked by its SHA-256", () => {
    const hash =
      /`cargo-tauri-x86_64-unknown-linux-gnu\.tgz` of the release `tauri-cli-v2\.13\.0` and checks its SHA-256 \(`([0-9a-f]{64})`/.exec(
        design,
      )?.[1];
    expect(hash).toMatch(/^[0-9a-f]{64}$/);
    expect(text).toContain(`CARGO_TAURI_SHA256: ${hash}`);
    expect(text).toContain(
      "CARGO_TAURI_URL: https://github.com/tauri-apps/tauri/releases/download/tauri-cli-v2.13.0/cargo-tauri-x86_64-unknown-linux-gnu.tgz",
    );
    expect(text).toContain("sha256sum --check --strict -");
  });

  test("no step before the key step writes to GITHUB_PATH or GITHUB_ENV", () => {
    expect(text).not.toMatch(/GITHUB_PATH|GITHUB_ENV/);
    expect(job("sign_proof").join("\n")).not.toMatch(/GITHUB_PATH|GITHUB_ENV/);
  });

  test("each action of sign and sign_proof is pinned by its commit hash", () => {
    for (const name of ["sign", "sign_proof"]) {
      const uses = job(name).filter((line) => /^\s+(?:- )?uses: /.test(line));
      expect(uses.length).toBeGreaterThan(0);
      for (const line of uses) {
        expect(line).toMatch(
          /uses: actions\/(download|upload)-artifact@[0-9a-f]{40} # v\d+\.\d+\.\d+$/,
        );
      }
    }
  });
});

describe("the job sign_proof", () => {
  const proof = job("sign_proof");

  test("no environment, no secret, no permission, and never with a draft or from a tag", () => {
    const text = proof.join("\n");
    expect(text).not.toMatch(/environment:|secrets\./);
    expect(proof).toContain("    permissions: {}");
    // The whole condition is in the test of the conditions below.
    expect(
      conditionOf(proof).startsWith(
        "inputs.signing_proof && !inputs.draft_release && !startsWith(github.ref, 'refs/tags/') &&",
      ),
    ).toBe(true);
  });

  test("has the steps of sign, with a throwaway key in place of the secrets", () => {
    const placeholder = (step) =>
      step.replace(
        /^( +TAURI_SIGNING_PRIVATE_KEY(?:_PASSWORD)?: )\$\{\{ .* \}\}$/gm,
        "$1<the key>",
      );
    const sign = stepsOf(job("sign")).map(placeholder);
    // sign_proof takes the macOS files of macos_sign_proof where sign takes
    // those of macos_sign.
    const proofSteps = stepsOf(proof)
      .filter((step) => nameOf(step) !== "Make a throwaway key")
      .map((step) => placeholder(step).replaceAll("needs.macos_sign_proof.", "needs.macos_sign."));
    expect(proofSteps).toEqual(sign);
    const key = stepsOf(proof).find((step) => nameOf(step) === "Sign the three update files");
    expect(key).toContain("TAURI_SIGNING_PRIVATE_KEY: ${{ steps.throwaway.outputs.key }}");
    expect(key).toContain(
      "TAURI_SIGNING_PRIVATE_KEY_PASSWORD: ${{ steps.throwaway.outputs.password }}",
    );
  });

  test("the throwaway key stays in a temp folder that the step deletes, and in the step outputs", () => {
    const step = stepsOf(proof).find((one) => nameOf(one) === "Make a throwaway key");
    const [script] = runScripts(step);
    const lines = script
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line !== "" && !line.startsWith("#"));
    expect(lines[0]).toBe("folder=$(mktemp -d)");
    // Each write goes to /dev/null or to GITHUB_OUTPUT. The CLI writes the key
    // files only into the temp folder.
    const targets = [...script.matchAll(/(?<![0-9&<])>>? *("[^"]*"|\S+)/g)].map(
      (match) => match[1],
    );
    expect([...new Set(targets)].sort()).toEqual(['"$GITHUB_OUTPUT"', "/dev/null"]);
    expect(script).toContain('-w "$folder/throwaway.key"');
    expect(script).not.toMatch(/\b(cp|mv|tee|install|ln|dd)\b/);
    const remove = lines.indexOf('rm -rf "$folder"');
    expect(remove).toBeGreaterThan(-1);
    expect(remove).toBeLessThan(lines.findIndex((line) => line.includes("GITHUB_OUTPUT")));
  });

  test("the uploaded folder of each signing job holds only the three .sig files", () => {
    for (const name of ["sign", "sign_proof"]) {
      const steps = stepsOf(job(name));
      const give = steps.find(
        (step) => nameOf(step) === "Give the names and the hashes of the signatures",
      );
      const [script] = runScripts(give);
      const copies = script.split("\n").filter((line) => /\bcp\b/.test(line));
      expect(copies.map((line) => line.trim())).toEqual(['cp "$file.sig" "signatures/$name"']);
      expect(script).toContain('name="$(basename "$file").sig"');
      const uploads = steps.filter((step) => step.includes("upload-artifact"));
      expect(uploads).toHaveLength(1);
      expect(uploads[0]).toContain("name: release-signatures");
      expect(uploads[0]).toContain("path: signatures/");
    }
  });

  test("masks the throwaway key and its password", () => {
    const step = stepsOf(proof).find((one) => nameOf(one) === "Make a throwaway key");
    const [script] = runScripts(step);
    expect(script).toContain('echo "::add-mask::$password"');
    expect(script).toContain('echo "::add-mask::$key"');
    expect(script.indexOf('::add-mask::$key"')).toBeLessThan(script.indexOf('echo "key=$key"'));
  });
});

// The fixed macOS certificate (docs/design-updater.md, sections 6.5 and 10.2;
// issue U10, #513). The tests never use a keychain: the step "Sign the app"
// runs with stand-ins for /usr/bin/security and /usr/bin/codesign that only
// write their arguments to a log.
describe("the jobs macos_sign, macos_sign_proof and macos_verify (U10)", () => {
  const sign = job("macos_sign");
  const proof = job("macos_sign_proof");
  const stepNamed = (lines, title) => {
    const step = stepsOf(lines).find((one) => nameOf(one) === title);
    expect(step, title).toBeDefined();
    return step;
  };
  const keyScript = (lines = sign) => runScripts(stepNamed(lines, "Sign the app"))[0];
  const codeLines = (script) =>
    script
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line !== "" && !line.startsWith("#"));

  // The DER items from `start` to `end`: the tag and the place of the value of
  // each one. The certificate check below needs no openssl, so it runs with
  // Node alone on each system.
  const derItems = (der, start = 0, end = der.length) => {
    const items = [];
    let at = start;
    while (at < end) {
      const tag = der[at];
      let length = der[at + 1];
      let head = 2;
      if (length & 0x80) {
        const count = length & 0x7f;
        length = 0;
        for (let index = 0; index < count; index++) {
          length = length * 256 + der[at + 2 + index];
        }
        head += count;
      }
      items.push({ tag, start: at + head, end: at + head + length });
      at += head + length;
    }
    expect(at, "the DER items end at the end of their parent").toBe(end);
    return items;
  };
  // The extensions of a certificate: the OID (hex), the critical flag and the
  // value (hex) of each one, in the order of the file.
  const extensionsOf = (der) => {
    const [certificate] = derItems(der);
    const [tbs] = derItems(der, certificate.start, certificate.end);
    const wrapper = derItems(der, tbs.start, tbs.end).find((item) => item.tag === 0xa3);
    expect(wrapper, "the certificate has extensions").toBeDefined();
    const [list] = derItems(der, wrapper.start, wrapper.end);
    const hex = (item) => der.subarray(item.start, item.end).toString("hex");
    return derItems(der, list.start, list.end).map((extension) => {
      const parts = derItems(der, extension.start, extension.end);
      return {
        oid: hex(parts[0]),
        critical: parts.length === 3 && parts[1].tag === 0x01 && hex(parts[1]) === "ff",
        value: hex(parts.at(-1)),
      };
    });
  };

  // The public certificate of the owner (owner step S6, docs/design-updater.md,
  // section 13): one certificate in PEM form, no private key, the extensions
  // that the key step of macos_sign checks (exactly one Basic Constraints with
  // CA:FALSE, and the extended key usage codeSigning), and the fingerprints
  // that section 13 records.
  test("src-tauri/macos-release-cert.pem is one certificate with the extensions that macos_sign checks", () => {
    const pem = readFileSync(join(root, "src-tauri", "macos-release-cert.pem"), "utf8");
    expect(pem.match(/-----BEGIN [A-Z0-9 ]+-----/g)).toEqual(["-----BEGIN CERTIFICATE-----"]);
    expect(pem.match(/-----END [A-Z0-9 ]+-----/g)).toEqual(["-----END CERTIFICATE-----"]);
    expect(pem).not.toMatch(/PRIVATE|ENCRYPTED/);
    const certificate = new X509Certificate(pem);
    // The whole file is the PEM form of the certificate: one block, lines of
    // 64 characters, LF, one final line end, and no other text.
    const body = certificate.raw
      .toString("base64")
      .match(/.{1,64}/g)
      .join("\n");
    expect(pem).toBe(`-----BEGIN CERTIFICATE-----\n${body}\n-----END CERTIFICATE-----\n`);
    expect(certificate.subject).toBe("CN=AI Chatrooms Release Signing");
    expect(certificate.issuer).toBe(certificate.subject);
    expect(certificate.verify(certificate.publicKey), "self-signed").toBe(true);
    expect(certificate.publicKey.asymmetricKeyType).toBe("rsa");
    expect(certificate.publicKey.asymmetricKeyDetails.modulusLength).toBeGreaterThanOrEqual(3072);
    expect(certificate.ca).toBe(false);
    const extensions = extensionsOf(certificate.raw);
    const named = (oid) => extensions.filter((extension) => extension.oid === oid);
    // 2.5.29.19 Basic Constraints: one time, critical, an empty SEQUENCE
    // (CA:FALSE, the default, so DER leaves it out).
    expect(named("551d13")).toEqual([{ oid: "551d13", critical: true, value: "3000" }]);
    // 2.5.29.37 Extended Key Usage: one time, critical, only codeSigning
    // (1.3.6.1.5.5.7.3.3).
    expect(named("551d25")).toEqual([
      { oid: "551d25", critical: true, value: "300a06082b06010505070303" },
    ]);
    // 2.5.29.15 Key Usage: one time, critical, only digitalSignature.
    expect(named("551d0f")).toEqual([{ oid: "551d0f", critical: true, value: "03020780" }]);
    expect(design).toContain(`- SHA-1: \`${certificate.fingerprint}\``);
    expect(design).toContain(`- SHA-256: \`${certificate.fingerprint256}\``);
  });

  test("macos_sign: no permission, the environment release-signing, only for a draft from a tag v*", () => {
    expect(sign).toContain("    permissions: {}");
    expect(sign).toContain("    environment: release-signing");
    expect(sign).toContain("    needs: [version, macos]");
    expect(sign).toContain("    runs-on: macos-15");
    expect(conditionOf(sign)).toBe("inputs.draft_release && startsWith(github.ref, 'refs/tags/v')");
  });

  test("only the step Sign the app of macos_sign names a secret, and only the two certificate secrets", () => {
    const withKey = allSteps.filter(({ step }) => /secrets\.MACOS_CERT_/.test(step));
    expect(withKey.map(({ job: name, step }) => `${name}: ${nameOf(step)}`)).toEqual([
      "macos_sign: Sign the app",
    ]);
    const secrets = sign.join("\n").match(/secrets\.\w+/g) ?? [];
    expect(secrets).toEqual(["secrets.MACOS_CERT_P12", "secrets.MACOS_CERT_PASSWORD"]);
  });

  test("macos_sign: no npm, no cargo, no build code, and a checkout of the certificate and tauri.conf.json only", () => {
    const text = sign.join("\n");
    for (const forbidden of [
      /setup-node/,
      /pnpm/,
      /\bnpm\b/,
      /\bnpx\b/,
      /\bnode\b/,
      /\bcargo\b/,
      /rustup/,
      /release-smoke/,
    ]) {
      expect(text).not.toMatch(forbidden);
    }
    const checkouts = stepsOf(sign).filter((step) => step.includes("actions/checkout@"));
    expect(checkouts).toHaveLength(1);
    expect(checkouts[0]).toContain("          persist-credentials: false");
    expect(checkouts[0]).toContain(
      [
        "          sparse-checkout: |",
        "            /src-tauri/macos-release-cert.pem",
        "            /src-tauri/tauri.conf.json",
        "          sparse-checkout-cone-mode: false",
      ].join("\n"),
    );
    for (const name of ["macos_sign", "macos_sign_proof", "macos_verify"]) {
      expect(job(name).join("\n"), name).not.toMatch(/GITHUB_PATH|GITHUB_ENV/);
    }
  });

  test("macos_sign_proof: no environment, no secret, no permission, and the steps of macos_sign but the key", () => {
    const text = proof.join("\n");
    expect(text).not.toMatch(/environment:|secrets\./);
    expect(proof).toContain("    permissions: {}");
    expect(proof).toContain("    needs: [version, macos]");
    expect(conditionOf(proof)).toBe(
      "inputs.signing_proof && !inputs.draft_release && !startsWith(github.ref, 'refs/tags/')",
    );
    const placeholder = (step) =>
      step.replace(/^( +MACOS_CERT_(?:P12|PASSWORD): )\$\{\{ .* \}\}$/gm, "$1<the key>");
    const proofSteps = stepsOf(proof)
      .filter((step) => nameOf(step) !== "Make a throwaway certificate")
      .map(placeholder);
    expect(proofSteps).toEqual(stepsOf(sign).map(placeholder));
    const key = stepNamed(proof, "Sign the app");
    expect(key).toContain("MACOS_CERT_P12: ${{ steps.throwaway.outputs.p12 }}");
    expect(key).toContain("MACOS_CERT_PASSWORD: ${{ steps.throwaway.outputs.password }}");
    // The throwaway step comes before the key step.
    const names = stepsOf(proof).map(nameOf);
    expect(names.indexOf("Make a throwaway certificate")).toBe(names.indexOf("Sign the app") - 1);
  });

  test("the throwaway certificate is made with the commands of owner step S6 (section 13)", () => {
    const fence = /\*\*The certificate of D10[^\n]*\*\*\n[\s\S]*?```sh\n([\s\S]*?)```/.exec(design);
    expect(fence).not.toBeNull();
    const flatten = (text) =>
      text
        .replace(/\\\n\s*/g, "")
        .split("\n")
        .map((line) => line.trim())
        .filter(Boolean);
    const commands = flatten(fence[1]);
    expect(commands).toHaveLength(2);
    const script = flatten(runScripts(stepNamed(proof, "Make a throwaway certificate"))[0]).join(
      "\n",
    );
    for (const command of commands) {
      expect(command).toMatch(/^\/usr\/bin\/openssl /);
    }
    expect(script).toContain(commands[0]);
    expect(script).toContain(`${commands[1]} -passout env:PROOF_PASSWORD`);
    // The openssl of PATH only prints its version.
    expect(script).not.toMatch(/"\$path_tool" (?:req|pkcs12|x509)/);
    expect(commands[0]).toContain("rsa:3072");
    expect(commands[0]).toContain("-days 7300");
    expect(commands[0]).toContain('-subj "/CN=AI Chatrooms Release Signing"');
  });

  test("the key step moves the secrets into shell variables before a program starts, and gives the password only to openssl", () => {
    const lines = codeLines(keyScript());
    const first = lines.findIndex((line) => line.startsWith("p12="));
    expect(lines.slice(first, first + 3)).toEqual([
      "p12=${MACOS_CERT_P12:-}",
      "password=${MACOS_CERT_PASSWORD:-}",
      "unset MACOS_CERT_P12 MACOS_CERT_PASSWORD",
    ]);
    // Before the unset: only `set`, the function fail and the reads.
    expect(lines.slice(0, first)).toEqual([
      "set -euo pipefail",
      "fail() {",
      'echo "::error::$1"',
      "exit 1",
      "}",
    ]);
    expect(lines.filter((line) => /\$\{?MACOS_CERT_/.test(line))).toEqual([
      "p12=${MACOS_CERT_P12:-}",
      "password=${MACOS_CERT_PASSWORD:-}",
    ]);
    // The password is in a test, or in the environment of /usr/bin/openssl.
    for (const line of lines.filter((one) => one.includes("$password"))) {
      expect(line).toMatch(
        /^(?:if \[ -z "\$p12" \] && \[ -z "\$password" \]; then|if \[ -z "\$password" \]; then|case "\$password" in|(?:if ! |-(?:inkey|in) <\()?MACOS_CERT_PASSWORD="\$password" \/usr\/bin\/openssl pkcs12 .*)$/,
      );
    }
    const script = keyScript();
    // `env:` is the form of openssl for a password in the environment.
    expect(script).not.toMatch(/set -x|printenv|\benv\b(?!:)|\$\{#/);
    expect(script).not.toMatch(/-P "\$password"|pass:/);
  });

  test("the key step runs each program by its absolute path", () => {
    const script = codeLines(keyScript())
      .filter((line) => !/^(?:fail|echo) "/.test(line))
      .join("\n");
    for (const tool of [
      "security",
      "codesign",
      "openssl",
      "base64",
      "shasum",
      "tr",
      "cut",
      "sed",
      "awk",
      "grep",
    ]) {
      const uses = [
        ...script.matchAll(new RegExp(`(?:^|[\\s|(])([^\\s(]*\\b${tool})(?=\\s|$)`, "gm")),
      ].map((m) => m[1]);
      expect(uses.length, tool).toBeGreaterThan(0);
      for (const program of uses) {
        expect(program, tool).toBe(`/usr/bin/${tool}`);
      }
    }
    for (const lines of [sign, proof]) {
      expect(stepNamed(lines, "Sign the app")).toContain(
        "        shell: /bin/bash --noprofile --norc -p -eo pipefail {0}",
      );
    }
  });

  test("the keychain is deleted in each case: a trap in the key step, and a step with if: always()", () => {
    const lines = codeLines(keyScript());
    const trap = lines.indexOf("trap cleanup EXIT");
    const create = lines.findIndex((line) => line.includes("security create-keychain"));
    expect(trap).toBeGreaterThan(-1);
    expect(trap).toBeLessThan(create);
    expect(lines).toContain('/usr/bin/security delete-keychain "$keychain" || true');
    for (const lines of [sign, proof]) {
      const names = stepsOf(lines).map(nameOf);
      expect(names.indexOf("Delete the keychain")).toBe(names.indexOf("Sign the app") + 1);
      const step = stepNamed(lines, "Delete the keychain");
      expect(step).toContain("        if: always()");
      expect(step).toContain('/usr/bin/security delete-keychain "$keychain" || true');
    }
  });

  test("macos_verify: no secret, contents read, and the certificate of the commit unless a proof run", () => {
    const verify = job("macos_verify");
    const text = verify.join("\n");
    expect(text).not.toMatch(/environment:|secrets\./);
    expect(verify).toContain("    permissions:");
    expect(verify).toContain("      contents: read");
    expect(verify).toContain("    needs: [version, macos_sign, macos_sign_proof]");
    expect(text).toContain(
      "PROOF: ${{ needs.macos_sign.result != 'success' && needs.macos_sign_proof.result == 'success' }}",
    );
    const script = runScripts(
      stepNamed(verify, "Check the designated requirement and run the smoke test"),
    )[0];
    expect(script).toContain("src-tauri/macos-release-cert.pem");
    expect(script).toContain(
      'expected="identifier \\"$identifier\\" and certificate leaf = H\\"$sha1\\""',
    );
    expect(script).toContain('node scripts/release-smoke.mjs "$mount/$product.app"');
  });

  test("an update signature comes only after macos_verify, and the jobs after it take the signed files", () => {
    expect(job("sign")).toContain(
      "    needs: [version, macos, windows, linux, macos_sign, macos_verify]",
    );
    expect(job("sign_proof")).toContain(
      "    needs: [version, macos, windows, linux, macos_sign_proof, macos_verify]",
    );
    for (const name of ["sign", "sign_proof", "verify", "attest", "release"]) {
      const text = job(name).join("\n");
      expect(text, name).not.toContain("          name: release-macos\n");
      expect(text, name).toMatch(/&& 'release-macos-signed' \|\| 'release-macos' \}\}/);
      // Each hash of the macos job is only the fallback of the hash of the
      // signing job.
      for (const match of text.matchAll(/^ {10}(DMG|UPDATE)_SHA256: (.*)$/gm)) {
        expect(match[2], `${name}: ${match[1]}`).toMatch(
          /^\$\{\{ .*needs\.macos_sign(?:_proof)?\.outputs\.signed == 'true' && needs\.macos_sign(?:_proof)?\.outputs\.(?:dmg|update)_sha256\)? \|\| needs\.macos\.outputs\.(?:dmg|update)_sha256 \}\}$/,
        );
      }
    }
  });

  test("the draft text of a certificate signature still asks for Open Anyway", () => {
    const step = stepNamed(job("release"), "Make the draft release");
    expect(step).toContain(
      "          MACOS_CERT: ${{ needs.macos_sign.outputs.signed == 'true' }}",
    );
    const line = runScripts(step)[0]
      .split("\n")
      .find((one) => one.includes("release certificate of this repository"));
    expect(line).toContain('\\"Open Anyway\\"');
    expect(line).toContain("Apple did not notarize the app");
  });

  // The step "Sign the app" in bash, with stand-ins for security and
  // codesign. Each stand-in writes its arguments and the count of
  // MACOS_CERT_ variables in its environment to the log.
  function runKey({
    p12 = "",
    password = "",
    pem,
    developerId = "false",
    codesignFails = false,
    deleteFails = false,
  }) {
    const folder = mkdtempSync(join(tmpdir(), "macos-sign-"));
    try {
      const stubs = join(folder, "stubs");
      const log = join(folder, "log");
      mkdirSync(stubs);
      mkdirSync(join(folder, "runner"));
      mkdirSync(join(folder, "bundles", "app", "AI Chatrooms.app"), { recursive: true });
      const head = [
        "#!/bin/bash",
        `echo "$(basename "$0") $* [secret variables: $(env | grep -c '^MACOS_CERT_' || true)]" >> "${log}"`,
      ];
      writeFileSync(
        join(stubs, "security"),
        [
          ...head,
          'list="${RUNNER_TEMP}/../search-list"',
          'case "$1" in',
          '  create-keychain) : > "${@: -1}" ;;',
          deleteFails
            ? "  delete-keychain) exit 1 ;;"
            : '  delete-keychain) rm -f "$2"; grep -Fxv "$2" "$list" > "$list.new" || true; mv "$list.new" "$list" ;;',
          "  list-keychains)",
          '    if [ "$4" = -s ]; then shift 4; printf "%s\\n" "$@" > "$list"',
          '    else sed \'s/.*/    "&"/\' "$list"; fi ;;',
          "esac",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );
      writeFileSync(
        join(stubs, "codesign"),
        [...head, codesignFails ? "exit 1" : "exit 0", ""].join("\n"),
        {
          mode: 0o755,
        },
      );
      writeFileSync(
        join(folder, "search-list"),
        "/Users/runner/Library/Keychains/login.keychain-db\n",
      );
      if (pem !== undefined) {
        mkdirSync(join(folder, "repo", "src-tauri"), { recursive: true });
        writeFileSync(join(folder, "repo", "src-tauri", "macos-release-cert.pem"), pem);
      }
      const script = keyScript()
        .replaceAll("/usr/bin/security", join(stubs, "security"))
        .replaceAll("/usr/bin/codesign --", `${join(stubs, "codesign")} --`);
      // The shell of the key step (on macOS, bash 3.2).
      const result = spawnSync(
        "/bin/bash",
        ["--noprofile", "--norc", "-p", "-eo", "pipefail", "-c", script],
        {
          cwd: folder,
          encoding: "utf8",
          env: {
            PATH: process.env.PATH,
            RUNNER_TEMP: join(folder, "runner"),
            GITHUB_OUTPUT: join(folder, "output"),
            MACOS_CERT_P12: p12,
            MACOS_CERT_PASSWORD: password,
            DEVELOPER_ID: developerId,
            PRODUCT: "AI Chatrooms",
          },
        },
      );
      const read = (name) => {
        try {
          return readFileSync(join(folder, name), "utf8");
        } catch {
          return "";
        }
      };
      return {
        ...result,
        log: read("log"),
        output: read("output"),
        left: spawnSync("ls", ["-A", join(folder, "runner")], { encoding: "utf8" }).stdout.trim(),
        list: read("search-list"),
      };
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  }

  const onBash = test.skipIf(process.platform === "win32");
  const PEM = "-----BEGIN CERTIFICATE-----\nnot a real certificate\n-----END CERTIFICATE-----\n";

  onBash("no secret and no certificate file: the ad-hoc app, with a warning", () => {
    const result = runKey({});
    expect(result.status, result.stdout + result.stderr).toBe(0);
    expect(result.output).toBe("signed=false\n");
    expect(result.stdout).toContain(
      "::warning::The environment release-signing has no macOS certificate",
    );
    expect(result.stdout).toContain("The app keeps the ad-hoc signature of the macos job.");
    expect(result.log).toBe("");
    expect(result.left).toBe("");
  });

  onBash(
    "no secret, no certificate file and a Developer ID: the Developer ID app, with no warning",
    () => {
      const result = runKey({ developerId: "true" });
      expect(result.status, result.stdout + result.stderr).toBe(0);
      expect(result.output).toBe("signed=false\n");
      expect(result.stdout).not.toContain("::warning::");
      expect(result.stdout).not.toContain("ad-hoc");
      expect(result.stdout).toContain("The app keeps the Developer ID signature of the macos job.");
      expect(result.log).toBe("");
    },
  );

  onBash.each([
    [
      "a certificate file and no secret",
      { pem: PEM },
      "The commit has src-tauri/macos-release-cert.pem",
    ],
    [
      "the secrets and no certificate file",
      { p12: "cDEy", password: "pw" },
      "but the commit has no src-tauri/macos-release-cert.pem",
    ],
    ["the file and no password", { pem: PEM, p12: "cDEy" }, "MACOS_CERT_PASSWORD is empty"],
    ["the file and no p12", { pem: PEM, password: "pw" }, "MACOS_CERT_P12 is empty"],
    [
      "a password with a line end",
      { pem: PEM, p12: "cDEy", password: "pw\n" },
      "MACOS_CERT_PASSWORD ends with a line end",
    ],
    [
      "a Developer ID and the certificate",
      { pem: PEM, p12: "cDEy", password: "pw", developerId: "true" },
      "Keep one of them",
    ],
    ["a developer_id that is not true or false", { developerId: "yes" }, "no developer_id"],
    [
      "a certificate file that holds no certificate",
      { pem: PEM, p12: "cDEy", password: "pw" },
      "src-tauri/macos-release-cert.pem holds no certificate in PEM form",
    ],
  ])("%s: the step fails with a fixed text and makes no keychain", (_, options, text) => {
    const result = runKey(options);
    expect(result.status).not.toBe(0);
    expect(result.stdout).toContain("::error::");
    expect(result.stdout).toContain(text);
    expect(result.output).toBe("");
    expect(result.log).toBe("");
  });

  // Only on macOS: the step decodes with /usr/bin/base64 -D of macOS. The
  // certificate is made by the throwaway step itself, with the commands of
  // section 13 and each openssl of this computer.
  const onMac = test.runIf(process.platform === "darwin");
  function throwaway() {
    const folder = mkdtempSync(join(tmpdir(), "macos-proof-"));
    try {
      const app = join(folder, "bundles", "app", "AI Chatrooms.app", "Contents");
      mkdirSync(app, { recursive: true });
      writeFileSync(
        join(app, "Info.plist"),
        '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>0.2.0</string><key>CFBundleVersion</key><string>0.2.0</string></dict></plist>\n',
      );
      const temp = join(folder, "tmp");
      mkdirSync(temp);
      const result = spawnSync(
        "bash",
        ["-eo", "pipefail", "-c", runScripts(stepNamed(proof, "Make a throwaway certificate"))[0]],
        {
          cwd: folder,
          encoding: "utf8",
          env: {
            PATH: process.env.PATH,
            TMPDIR: temp,
            GITHUB_OUTPUT: join(folder, "output"),
            PRODUCT: "AI Chatrooms",
          },
        },
      );
      expect(result.status, result.stdout + result.stderr).toBe(0);
      const outputs = Object.fromEntries(
        readFileSync(join(folder, "output"), "utf8")
          .trim()
          .split("\n")
          .map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]),
      );
      const pem = readFileSync(join(folder, "repo", "src-tauri", "macos-release-cert.pem"), "utf8");
      const second = spawnSync(
        "/usr/libexec/PlistBuddy",
        [
          "-c",
          "Print :CFBundleShortVersionString",
          join(folder, "bundles", "second", "AI Chatrooms.app", "Contents", "Info.plist"),
        ],
        { encoding: "utf8" },
      ).stdout.trim();
      const left = spawnSync("ls", ["-A", temp], { encoding: "utf8" }).stdout.trim();
      return { result, outputs, pem, second, left };
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  }

  onMac(
    "the proof: a throwaway certificate, then the key step signs and deletes its keychain",
    () => {
      const made = throwaway();
      expect(made.result.stdout).toContain("Code Signing");
      expect(made.result.stdout).toContain("3072 bit");
      expect(made.second).toBe("9.9.9");
      expect(made.left, "the temp folder of the step").toBe("");
      const { p12, password, sha1 } = made.outputs;
      expect(sha1).toMatch(/^[0-9a-f]{40}$/);
      expect(made.result.stdout).toContain(`::add-mask::${password}`);
      expect(made.result.stdout).toContain(`::add-mask::${p12}`);
      const der = spawnSync("/usr/bin/openssl", ["x509", "-outform", "der"], {
        input: made.pem,
      }).stdout;
      expect(createHash("sha1").update(der).digest("hex")).toBe(sha1);

      const signed = runKey({ p12, password, pem: made.pem });
      expect(signed.status, signed.stdout + signed.stderr).toBe(0);
      expect(signed.output).toBe("signed=true\n");
      const calls = signed.log.trim().split("\n");
      const create = calls.findIndex((line) => line.startsWith("security create-keychain"));
      const keychain = /^security create-keychain -p [0-9a-f]{64} (\S+release\.keychain-db) /.exec(
        calls[create],
      )?.[1];
      expect(keychain, signed.log).toBeDefined();
      expect(calls.map((line) => line.split(" ").slice(0, 2).join(" "))).toEqual([
        "security list-keychains",
        "security list-keychains",
        "security create-keychain",
        "security set-keychain-settings",
        "security unlock-keychain",
        "security import",
        "security set-key-partition-list",
        "security find-identity",
        "security list-keychains",
        "security list-keychains",
        "security list-keychains",
        "codesign --force",
        "security list-keychains",
        "security delete-keychain",
        "security list-keychains",
      ]);
      const login = "/Users/runner/Library/Keychains/login.keychain-db";
      expect(calls[5]).toMatch(/ -f pkcs12 -P [0-9a-f]{64} -T \/usr\/bin\/codesign /);
      expect(calls[7]).toContain(`security find-identity -p codesigning ${keychain} `);
      // The keychain goes first on the list for codesign, and the saved list comes back after it.
      expect(calls[9]).toContain(`security list-keychains -d user -s ${keychain} ${login} `);
      expect(calls[11]).toContain(
        `codesign --force --options runtime --timestamp=none --keychain ${keychain} --sign ${sha1} bundles/app/AI Chatrooms.app`,
      );
      expect(calls[12]).toContain(`security list-keychains -d user -s ${login} `);
      expect(signed.list).toBe(`${login}\n`);
      expect(signed.stdout).toContain("Diagnostics: /usr/bin/openssl is ");
      expect(signed.stdout).toContain("CA:FALSE");
      // No program got a secret variable or a secret value as an argument.
      for (const line of calls) {
        expect(line).toMatch(/\[secret variables: 0\]$/);
        expect(line).not.toContain(password);
        expect(line).not.toContain(p12.slice(0, 40));
      }
      expect(signed.stdout).not.toContain(password);
      // Only the saved search list stays, for the step "Delete the keychain".
      expect(signed.left, "the folder of the keychain").toBe("macos-sign-search-list.txt");

      // A failure of codesign: the trap still deletes the keychain.
      const failed = runKey({ p12, password, pem: made.pem, codesignFails: true });
      expect(failed.status).not.toBe(0);
      expect(failed.log).toMatch(
        /^security delete-keychain \S+\/runner\/macos-sign\/release\.keychain-db /m,
      );
      // The trap put the saved search list back before it deleted the keychain.
      expect(failed.list).toBe("/Users/runner/Library/Keychains/login.keychain-db\n");
      expect(failed.left).toBe("macos-sign-search-list.txt");

      // codesign and delete-keychain fail: only the trap puts the list back.
      const noDelete = runKey({
        p12,
        password,
        pem: made.pem,
        codesignFails: true,
        deleteFails: true,
      });
      expect(noDelete.status).not.toBe(0);
      expect(noDelete.list).toBe("/Users/runner/Library/Keychains/login.keychain-db\n");

      // A wrong password: a fixed text, and no keychain.
      const wrong = runKey({ p12, password: "another password", pem: made.pem });
      expect(wrong.status).not.toBe(0);
      expect(wrong.stdout).toContain("::error::/usr/bin/openssl cannot read MACOS_CERT_P12");
      expect(
        wrong.log
          .split("\n")
          .filter((line) => line && !line.startsWith("security list-keychains -d user [")),
      ).toEqual([]);
      expect(wrong.left).toBe("macos-sign-search-list.txt");
    },
  );

  // The check of the extensions of the certificate, in the key step and in the
  // throwaway step: the same awk program and the same expected value. The
  // texts are the forms of `openssl x509 -text` that run 53020230080 printed.
  const extensionCheck = (script) => {
    const match =
      /extensions=\$\(\/usr\/bin\/openssl x509 -in "[^"]+" -noout -text \| \/usr\/bin\/awk '\n([\s\S]*?)'\)\n/.exec(
        script,
      );
    expect(match, "the extension check").not.toBeNull();
    return match[1];
  };
  const throwawayScript = () => runScripts(stepNamed(proof, "Make a throwaway certificate"))[0];

  test("the key step and the throwaway step check one Basic Constraints with CA:FALSE and codeSigning", () => {
    const program = extensionCheck(keyScript());
    expect(extensionCheck(throwawayScript())).toBe(program);
    expect(extensionCheck(keyScript(proof))).toBe(program);
    for (const script of [keyScript(), throwawayScript()]) {
      expect(script).toContain('if [ "$extensions" != "1 CA:FALSE; 1" ]; then');
    }
    // The key step checks before it makes a keychain.
    const lines = codeLines(keyScript());
    expect(lines.findIndex((line) => line.startsWith('if [ "$extensions"'))).toBeLessThan(
      lines.findIndex((line) => line.includes("security create-keychain")),
    );
    const awk = (input) => spawnSync("awk", [program], { input, encoding: "utf8" }).stdout;
    const libressl = [
      "        X509v3 extensions:",
      "            X509v3 Key Usage: critical",
      "                Digital Signature",
      "            X509v3 Extended Key Usage: critical",
      "                Code Signing",
      "            X509v3 Basic Constraints: critical",
      "                CA:FALSE",
      "",
    ].join("\n");
    const openssl111 = [
      "        X509v3 extensions:",
      "            X509v3 Subject Key Identifier: ",
      "                AB:CD",
      "            X509v3 Basic Constraints: critical",
      "                CA:TRUE",
      "            X509v3 Key Usage: critical",
      "                Digital Signature",
      "            X509v3 Extended Key Usage: critical",
      "                Code Signing",
      "            X509v3 Basic Constraints: critical",
      "                CA:FALSE",
      "",
    ].join("\n");
    expect(awk(libressl)).toBe("1 CA:FALSE; 1");
    expect(awk(openssl111)).toBe("2 CA:TRUE;CA:FALSE; 1");
    expect(awk(libressl.replace("Code Signing", "TLS Web Server Authentication"))).toBe(
      "1 CA:FALSE; 0",
    );
    expect(awk(libressl.replace("CA:FALSE", "CA:TRUE"))).toBe("1 CA:TRUE; 1");
    expect(awk("no extension\n")).toBe("0  0");
  });

  test("each check of the signed app runs: the conditions of the check steps, and codesign --verify with -R", () => {
    for (const lines of [sign, proof]) {
      const check = stepNamed(lines, "Check the signature and the designated requirement");
      expect(check).toContain("        if: steps.sign.outputs.signed == 'true'");
      expect(check.match(/^ {8}if: .*$/gm)).toHaveLength(1);
      expect(runScripts(check)[0]).toContain(
        '/usr/bin/codesign --verify --deep --strict -R="$expected" "$bundle"',
      );
    }
    const verify = stepNamed(
      job("macos_verify"),
      "Check the designated requirement and run the smoke test",
    );
    expect(verify).toContain("        if: steps.choose.outputs.signed == 'true'");
    expect(verify.match(/^ {8}if: .*$/gm)).toHaveLength(1);
    const script = runScripts(verify)[0];
    expect(script).toContain('/usr/bin/codesign --verify --deep --strict -R="$expected" "$app"');
    expect(script.match(/codesign --verify/g)).toHaveLength(1);
  });

  // The check steps with stand-ins for codesign, openssl, plutil, PlistBuddy,
  // hdiutil and node. Each app bundle holds the answers of the stand-in of
  // codesign: `stub-verify` (ok or not), `stub-satisfies` (the one requirement
  // that the signature satisfies), `stub-requirement` (the text that
  // `codesign -d -r-` shows), `stub-details` and `stub-entitlements`.
  const IDENTIFIER = "dev.aichatrooms.app";
  const CERT = "-----BEGIN CERTIFICATE-----\nstand-in\n-----END CERTIFICATE-----\n";
  const CERT_SHA1 = createHash("sha1").update(CERT).digest("hex");
  const EXPECTED = `identifier "${IDENTIFIER}" and certificate leaf = H"${CERT_SHA1}"`;
  const goodApp = (cdhash = "a".repeat(40)) => ({
    verify: "ok",
    satisfies: EXPECTED,
    requirement: EXPECTED,
    details: [
      `Identifier=${IDENTIFIER}`,
      "Format=app bundle with Mach-O thin (arm64)",
      "CodeDirectory v=20500 size=1000 flags=0x10000(runtime) hashes=20+7 location=embedded",
      "Hash type=sha256 size=32",
      `CandidateCDHash sha256=${cdhash}`,
      `CDHash=${cdhash}`,
      "Signature size=1500",
      "Authority=AI Chatrooms Release Signing",
      "TeamIdentifier=not set",
    ].join("\n"),
    entitlements: "",
    version: "0.2.0",
  });
  function writeApp(path, app) {
    mkdirSync(join(path, "Contents"), { recursive: true });
    for (const key of ["verify", "satisfies", "requirement", "details", "entitlements"]) {
      writeFileSync(join(path, `stub-${key}`), app[key]);
    }
    // The stand-in of PlistBuddy prints this file.
    writeFileSync(join(path, "Contents", "Info.plist"), app.version);
  }
  const STUBS = {
    codesign: [
      "#!/bin/bash",
      'bundle="${@: -1}"',
      'case "$1" in',
      "  --verify)",
      '    [ "$(cat "$bundle/stub-verify")" = ok ] || exit 1',
      '    for arg in "$@"; do',
      '      case "$arg" in -R=*) [ "${arg#-R=}" = "$(cat "$bundle/stub-satisfies")" ] || exit 3 ;; esac',
      "    done ;;",
      "  --display)",
      '    case "$2" in',
      // codesign --display prints CDHash= (and the hash lines) only from
      // --verbose=3, Authority= from 2, and the other lines from 1 (man
      // codesign; /usr/bin/codesign -d --verbose=N on macOS 27).
      "      --verbose=*)",
      '        printf "Executable=%s\\n" "$bundle" >&2',
      '        awk -v level="${2#--verbose=}" \'/^(CDHash=|CandidateCDHash|Hash type=|CMSDigest)/ { if (level < 3) next } /^Authority=/ { if (level < 2) next } { print }\' "$bundle/stub-details" >&2 ;;',
      '      --entitlements) cat "$bundle/stub-entitlements" ;;',
      '      --requirements) printf "Executable=%s\\n" "$bundle" >&2; printf "designated => %s\\n" "$(cat "$bundle/stub-requirement")" ;;',
      "    esac ;;",
      "esac",
    ],
    openssl: ["#!/bin/bash", 'cat "$3"'],
    plutil: [
      "#!/bin/bash",
      'case "$1" in',
      `  -extract) case "$2" in productName) echo "AI Chatrooms" ;; identifier) echo "${IDENTIFIER}" ;; esac ;;`,
      '  -convert) if grep -q "<key>"; then echo "{\\"jit\\":true}"; else echo "{}"; fi ;;',
      "esac",
    ],
    PlistBuddy: ["#!/bin/bash", 'cat "$3"'],
    hdiutil: [
      "#!/bin/bash",
      'case "$1" in',
      '  attach) shift; while [ "$1" != -mountpoint ]; do shift; done; cp -R "$3.contents/." "$2/" ;;',
      "esac",
    ],
    smoke: ["#!/bin/bash", 'echo "smoke test of $1"'],
  };
  function runCheck(script, { env = {}, prepare }) {
    const folder = mkdtempSync(join(tmpdir(), "macos-check-"));
    try {
      const stubs = join(folder, "stubs");
      mkdirSync(stubs);
      mkdirSync(join(folder, "tmp"));
      for (const [name, lines] of Object.entries(STUBS)) {
        writeFileSync(join(stubs, name), `${lines.join("\n")}\n`, { mode: 0o755 });
      }
      prepare(folder);
      const run = script
        .replaceAll("/usr/bin/codesign", join(stubs, "codesign"))
        .replaceAll("/usr/bin/openssl", join(stubs, "openssl"))
        .replaceAll("/usr/bin/plutil", join(stubs, "plutil"))
        .replaceAll("/usr/libexec/PlistBuddy", join(stubs, "PlistBuddy"))
        .replaceAll("/usr/bin/hdiutil", join(stubs, "hdiutil"))
        .replaceAll("/usr/bin/shasum", "shasum")
        .replaceAll("node scripts/release-smoke.mjs", join(stubs, "smoke"));
      return spawnSync("bash", ["-eo", "pipefail", "-c", run], {
        cwd: folder,
        encoding: "utf8",
        env: { PATH: process.env.PATH, TMPDIR: join(folder, "tmp"), ...env },
      });
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  }

  const signCheck = runScripts(
    stepNamed(sign, "Check the signature and the designated requirement"),
  )[0];
  function runSignCheck(apps) {
    return runCheck(signCheck, {
      env: { PRODUCT: "AI Chatrooms", IDENTIFIER },
      prepare: (folder) => {
        mkdirSync(join(folder, "repo", "src-tauri"), { recursive: true });
        writeFileSync(join(folder, "repo", "src-tauri", "macos-release-cert.pem"), CERT);
        for (const [name, app] of Object.entries(apps)) {
          writeApp(join(folder, "bundles", name, "AI Chatrooms.app"), app);
        }
      },
    });
  }

  onBash(
    "the check step of macos_sign passes a right signature, and shows the requirement of two builds",
    PROGRAMS,
    () => {
      const one = runSignCheck({ app: goodApp() });
      expect(one.status, one.stdout + one.stderr).toBe(0);
      expect(one.stdout).toContain(`designated requirement: ${EXPECTED}`);
      const two = runSignCheck({ app: goodApp(), second: goodApp("b".repeat(40)) });
      expect(two.status, two.stdout + two.stderr).toBe(0);
      expect(two.stdout).toContain(`::notice::2 builds with other code`);
      expect(two.stdout).toContain(`have the same designated requirement: ${EXPECTED}`);
    },
  );

  onBash.each([
    [
      "another requirement text",
      { requirement: `identifier "${IDENTIFIER}" and certificate leaf = H"${"0".repeat(40)}"` },
      "another designated requirement",
    ],
    ["a signature that does not satisfy the requirement", { satisfies: "anchor apple" }, ""],
    ["a signature that codesign --verify refuses", { verify: "bad" }, ""],
    [
      "an ad-hoc signature",
      { details: `${goodApp().details}\nSignature=adhoc` },
      "still has an ad-hoc signature",
    ],
    [
      "no hardened runtime",
      { details: goodApp().details.replace("flags=0x10000(runtime)", "flags=0x0(none)") },
      "has no hardened runtime",
    ],
    [
      "entitlements",
      { entitlements: "<plist><dict><key>jit</key><true/></dict></plist>" },
      "has entitlements",
    ],
  ])("the check step of macos_sign fails on %s", (_, change, text) => {
    const result = runSignCheck({ app: { ...goodApp(), ...change } });
    expect(result.status, result.stdout + result.stderr).not.toBe(0);
    expect(result.stdout).toContain(text);
  });

  onBash(
    "the check step of macos_sign fails when codesign gives no CDHash, also for one build",
    () => {
      const details = goodApp()
        .details.split("\n")
        .filter((line) => !line.startsWith("CDHash="))
        .join("\n");
      const result = runSignCheck({ app: { ...goodApp(), details } });
      expect(result.status).not.toBe(0);
      expect(result.stdout).toContain("codesign gives no CDHash of 40 hex characters");
    },
  );

  onBash("the check step of macos_sign fails when two builds have the same code", () => {
    const result = runSignCheck({ app: goodApp(), second: goodApp() });
    expect(result.status).not.toBe(0);
    expect(result.stdout).toContain("Two builds have the same code");
  });

  const verifyCheck = runScripts(
    stepNamed(job("macos_verify"), "Check the designated requirement and run the smoke test"),
  )[0];
  function runVerifyCheck({ update = {}, dmg = {}, link = true }) {
    return runCheck(verifyCheck, {
      env: { VERSION: "0.2.0", PROOF: "false", PROOF_SHA1: "" },
      prepare: (folder) => {
        mkdirSync(join(folder, "src-tauri"), { recursive: true });
        writeFileSync(join(folder, "src-tauri", "macos-release-cert.pem"), CERT);
        const macos = join(folder, "macos");
        const source = join(folder, "update");
        writeApp(join(source, "AI Chatrooms.app"), { ...goodApp(), ...update });
        mkdirSync(macos);
        const tar = spawnSync(
          "tar",
          [
            "-czf",
            join(macos, "AI-Chatrooms_0.2.0_aarch64.app.tar.gz"),
            "-C",
            source,
            "AI Chatrooms.app",
          ],
          { encoding: "utf8" },
        );
        expect(tar.status, tar.stderr).toBe(0);
        const contents = join(macos, "AI-Chatrooms_0.2.0_aarch64.dmg.contents");
        writeApp(join(contents, "AI Chatrooms.app"), { ...goodApp(), ...dmg });
        if (link) {
          spawnSync("ln", ["-s", "/Applications", join(contents, "Applications")]);
        }
        writeFileSync(join(macos, "AI-Chatrooms_0.2.0_aarch64.dmg"), "stand-in");
      },
    });
  }
  const other = `identifier "${IDENTIFIER}" and certificate leaf = H"${"0".repeat(40)}"`;

  onBash(
    "the check step of macos_verify passes a right app and starts the smoke test on the app of the DMG",
    PROGRAMS,
    () => {
      const result = runVerifyCheck({});
      expect(result.status, result.stdout + result.stderr).toBe(0);
      expect(result.stdout).toContain(
        `The app in the update file: version 0.2.0, designated requirement ${EXPECTED}`,
      );
      expect(result.stdout).toContain(
        `The app in the DMG: version 0.2.0, designated requirement ${EXPECTED}`,
      );
      expect(result.stdout).toMatch(/^smoke test of \S*\/AI Chatrooms\.app$/m);
    },
  );

  onBash.each([
    [
      "another requirement text in the update file",
      { update: { requirement: other } },
      "The app in the update file has another designated requirement",
    ],
    [
      "another requirement text in the DMG",
      { dmg: { requirement: other } },
      "The app in the DMG has another designated requirement",
    ],
    [
      "a signature that does not satisfy the requirement",
      { update: { satisfies: "anchor apple" } },
      "",
    ],
    ["a signature that codesign --verify refuses", { update: { verify: "bad" } }, ""],
    ["a signature that codesign --verify refuses in the DMG", { dmg: { verify: "bad" } }, ""],
    ["another version", { update: { version: "0.1.9" } }, "has another version than 0.2.0"],
    ["another version in the DMG", { dmg: { version: "0.1.9" } }, "has another version than 0.2.0"],
    ["no link to /Applications", { link: false }, "The DMG has no link to /Applications"],
  ])("the check step of macos_verify fails on %s, before the smoke test", (_, options, text) => {
    const result = runVerifyCheck(options);
    expect(result.status, result.stdout + result.stderr).not.toBe(0);
    expect(result.stdout).toContain(text);
    expect(result.stdout).not.toContain("smoke test of");
  });

  // The step "Delete the keychain" with a stand-in for security that keeps
  // the search list in a file.
  const deleteStep = runScripts(stepNamed(sign, "Delete the keychain"))[0];
  function runDelete({ list, saved, keychainFile = false, failSetOnce = false, failRead = false }) {
    const folder = mkdtempSync(join(tmpdir(), "macos-delete-"));
    try {
      const runner = join(folder, "runner");
      const keychain = join(runner, "macos-sign", "release.keychain-db");
      mkdirSync(join(runner, "macos-sign"), { recursive: true });
      if (keychainFile) {
        writeFileSync(keychain, "");
      }
      const listFile = join(folder, "search-list");
      writeFileSync(
        listFile,
        `${list.map((line) => line.replace("<keychain>", keychain)).join("\n")}\n`,
      );
      if (saved !== undefined) {
        writeFileSync(join(runner, "macos-sign-search-list.txt"), `${saved.join("\n")}\n`);
      }
      const stub = join(folder, "security");
      writeFileSync(
        stub,
        [
          "#!/bin/bash",
          `list="${listFile}"`,
          `echo "security $*" >> "${join(folder, "log")}"`,
          `once="${join(folder, "failed-once")}"`,
          'case "$1" in',
          '  delete-keychain) rm -f "$2"; grep -Fxv "$2" "$list" > "$list.new" || true; mv "$list.new" "$list" ;;',
          "  list-keychains)",
          `    if [ "$4" = -s ]; then ${failSetOnce ? '[ -e "$once" ] || { : > "$once"; exit 1; }; ' : ""}shift 4; printf "%s\\n" "$@" > "$list"`,
          `    else ${failRead ? "exit 1; " : ""}sed 's/.*/    "&"/' "$list"; fi ;;`,
          "esac",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );
      // The options of `shell: bash` on the runner.
      const result = spawnSync(
        "bash",
        ["-eo", "pipefail", "-c", deleteStep.replaceAll("/usr/bin/security", stub)],
        {
          cwd: folder,
          encoding: "utf8",
          env: { PATH: process.env.PATH, RUNNER_TEMP: runner },
        },
      );
      return {
        ...result,
        keychain,
        list: readFileSync(listFile, "utf8"),
        left: spawnSync("ls", ["-A", runner], { encoding: "utf8" }).stdout.trim(),
      };
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  }
  const LOGIN = "/Users/runner/Library/Keychains/login.keychain-db";

  onBash(
    "the step Delete the keychain: deletes the keychain, puts the saved list back, and checks the list",
    PROGRAMS,
    () => {
      const clean = runDelete({ list: [LOGIN], saved: [LOGIN], keychainFile: true });
      expect(clean.status, clean.stdout + clean.stderr).toBe(0);
      expect(clean.stdout).toContain(
        "No keychain of this job is left, and the search list is as before",
      );
      expect(clean.left).toBe("");
      // The key step stopped after it changed the list, with no keychain file.
      const changed = runDelete({ list: ["/other.keychain-db", LOGIN], saved: [LOGIN] });
      expect(changed.status, changed.stdout + changed.stderr).toBe(0);
      expect(changed.list).toBe(`${LOGIN}\n`);
      expect(changed.stdout).toContain("The search list of keychains before this step:");
      expect(changed.stdout).toContain("The search list of keychains after this step:");
      // No saved list: a keychain of the job that is still on the list fails the step.
      const left = runDelete({ list: ["<keychain>", LOGIN] });
      expect(left.status).not.toBe(0);
      expect(left.stdout).toContain("::error::The keychain of this job is still there");
    },
  );

  onBash(
    "the step Delete the keychain: deletes the keychain when security cannot read the list, and then fails",
    () => {
      const result = runDelete({
        list: [LOGIN],
        saved: [LOGIN],
        keychainFile: true,
        failRead: true,
      });
      expect(result.status).not.toBe(0);
      expect(result.stdout).toContain("::error::security cannot read the search list of keychains");
      expect(result.left, "the keychain and the saved list").toBe("");
    },
  );

  onBash("the step Delete the keychain: fails when it cannot put the saved list back", () => {
    const result = runDelete({
      list: ["/other.keychain-db", LOGIN],
      saved: [LOGIN],
      failSetOnce: true,
    });
    expect(result.status).not.toBe(0);
    expect(result.list).toBe(`/other.keychain-db\n${LOGIN}\n`);
    expect(result.stdout).toContain(
      "::error::The search list of keychains is not the same as before the key step",
    );
  });
});

// The build jobs run the checks of CI (`pnpm check:ci`), so each one needs
// what the job of CI for its system sets up. A test that needs a new system
// package then cannot break only the release.
describe("the build jobs have what the checks of ci.yml need", () => {
  const ci = readFileSync(join(root, ".github", "workflows", "ci.yml"), "utf8").replace(
    /\r\n/g,
    "\n",
  );
  const ciJobs = jobsOf(ci);
  /** The packages of the folded value `APT_PACKAGES: >-` of a job. */
  const packagesOf = (lines) => {
    const start = lines.findIndex((line) => /^\s+APT_PACKAGES: >-$/.test(line));
    expect(start, "the job has APT_PACKAGES").toBeGreaterThan(-1);
    const indent = lines[start].length - lines[start].trimStart().length;
    const packages = [];
    for (const line of lines.slice(start + 1)) {
      if (line.length - line.trimStart().length <= indent) {
        break;
      }
      packages.push(...line.trim().split(/\s+/));
    }
    return packages;
  };
  // The packages of ci.yml that the release does not need. None today.
  const NOT_FOR_THE_RELEASE = [];

  test("each package of the Linux job of ci.yml is in the Linux build job", () => {
    const ciPackages = packagesOf(ciJobs.get("linux"));
    expect(ciPackages).toContain("zsh");
    const releasePackages = packagesOf(job("linux"));
    const missing = ciPackages.filter(
      (name) => !releasePackages.includes(name) && !NOT_FOR_THE_RELEASE.includes(name),
    );
    expect(missing).toEqual([]);
  });

  test("the macOS and Windows build jobs run on the runners of ci.yml, with the same setup", () => {
    const runner = (lines) => lines.find((line) => /^ {4}runs-on: /.test(line));
    // The setup steps before the checks: the actions and the commands, with
    // no cache (the release uses none) and no option of an action.
    const setup = (lines) => {
      const steps = stepsOf(lines);
      const checks = steps.findIndex((step) => step.includes("run: pnpm check:ci"));
      expect(checks).toBeGreaterThan(-1);
      return steps
        .slice(0, checks + 1)
        .map((step) => /uses: ([^@\s]+)@|run: (.*)$/m.exec(step))
        .filter((match) => match !== null)
        .map((match) => match[1] ?? match[2])
        .filter((name) => name !== "Swatinem/rust-cache" && !name.startsWith("|"));
    };
    for (const name of ["macos", "windows"]) {
      expect(runner(job(name)), name).toBe(runner(ciJobs.get(name)));
      expect(setup(job(name)), name).toEqual(setup(ciJobs.get(name)));
    }
    // The Linux build job runs on an older image on purpose (the AppImage,
    // docs/design-m4.md, section 11.5), with the same setup.
    expect(runner(job("linux"))).toBe("    runs-on: ubuntu-22.04");
    expect(setup(job("linux"))).toEqual(
      setup(ciJobs.get("linux")).filter((name) => !name.startsWith("actions/cache/")),
    );
  });

  test("the checks get AICHATROOMS_NO_LOGIN_SHELL from scripts/check.mjs, as in ci.yml", () => {
    expect(ci).toContain('AICHATROOMS_NO_LOGIN_SHELL: "1"');
    const check = readFileSync(join(root, "scripts", "check.mjs"), "utf8");
    expect(check).toContain('AICHATROOMS_NO_LOGIN_SHELL: "1"');
  });
});

// The notices of the third-party code (#605): each build of a package writes
// the notices file for its target and gives the overlay to Tauri, and each
// smoke test of the workflow fails when the package has no notices file.
describe("the notices file in each package", () => {
  const scripts = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).scripts;
  const overlay = "--config src-tauri/tauri.notices.conf.json";
  const notices = "node scripts/third-party-notices.mjs";

  test("the macOS, Windows and bundle builds write the file for their target first", () => {
    const builds = {
      "release:mac": "aarch64-apple-darwin",
      "release:windows": "x86_64-pc-windows-msvc",
    };
    for (const [name, target] of Object.entries(builds)) {
      expect(scripts[name], name).toMatch(
        new RegExp(
          `^${notices} --target ${target} && .*tauri build .*--target ${target} ${overlay} -- --locked$`,
        ),
      );
    }
    expect(scripts.bundle).toMatch(
      new RegExp(`^${notices} && tauri build .* ${overlay} -- --locked$`),
    );
  });

  test("the Linux build writes the file for x64 before tauri build, with the overlay", () => {
    const linux = readFileSync(join(root, "scripts", "release-linux.mjs"), "utf8");
    const write = linux.indexOf(
      'run("node", [join("scripts", "third-party-notices.mjs"), "--target", TARGET]);',
    );
    const build = linux.indexOf('"build",\n      "--bundles",\n      "deb,appimage",');
    expect(write).toBeGreaterThan(-1);
    expect(build).toBeGreaterThan(write);
    expect(linux).toContain('"--config",\n      join("src-tauri", "tauri.notices.conf.json"),');
    expect(linux).toContain('const TARGET = "x86_64-unknown-linux-gnu";');
  });

  test.skipIf(process.platform !== "darwin")(
    "the macOS smoke test stops with exit code 1 when the notices file is missing or bad",
    PROGRAMS,
    () => {
      const app = mkdtempSync(join(tmpdir(), "aichatrooms-smoke-notices-"));
      try {
        const smoke = () =>
          spawnSync(process.execPath, [join(root, "scripts", "release-smoke.mjs"), app], {
            encoding: "utf8",
          });
        const missing = smoke();
        expect(missing.status).toBe(1);
        expect(missing.stderr).toMatch(
          /^release-smoke: FAIL: the package has no THIRD-PARTY-NOTICES\.txt at [^\n]*\n$/,
        );
        // The test stops there: it starts no app.
        expect(missing.stdout).toBe("");
        mkdirSync(join(app, "Contents", "Resources"), { recursive: true });
        writeFileSync(join(app, "Contents", "Resources", "THIRD-PARTY-NOTICES.txt"), "Other\n");
        const bad = smoke();
        expect(bad.status).toBe(1);
        expect(bad.stderr).toMatch(/^release-smoke: FAIL: [^\n]* does not start with [^\n]*\n$/);
        expect(bad.stdout).toBe("");
      } finally {
        rmSync(app, { recursive: true, force: true });
      }
    },
  );

  test("each smoke test of the workflow checks the file of its package", () => {
    const smoke = (name) => readFileSync(join(root, "scripts", name), "utf8");
    expect(smoke("release-smoke.mjs")).toContain(
      'checkNoticesFile(join(app, "Contents", "Resources", NOTICES_FILE))',
    );
    expect(smoke("release-smoke-windows.mjs")).toContain(
      "checkNoticesFile(join(installDir, NOTICES_FILE))",
    );
    const linux = smoke("release-smoke-linux.mjs");
    expect(linux).toContain('const notices = join("/usr/lib", config.productName, NOTICES_FILE);');
    expect(linux).toContain(
      'checkNoticesFile(notices) ?? checkNoSystemNotices(readFileSync(notices, "utf8"));',
    );
    expect(linux).toContain(
      'const notices = join(run.image, "usr", "lib", config.productName, NOTICES_FILE);',
    );
    expect(linux).toContain(
      'checkSystemNotices(readFileSync(notices, "utf8"), (path) =>\n        existsSync(join(run.image, path)),',
    );
    // The workflow runs each of them on the files that the user downloads.
    expect(stepsOf(job("macos")).some((s) => s.includes("node scripts/release-smoke.mjs"))).toBe(
      true,
    );
    expect(
      stepsOf(job("windows")).some((s) => s.includes("node scripts/release-smoke-windows.mjs")),
    ).toBe(true);
    const linuxSteps = stepsOf(job("linux"));
    expect(linuxSteps.some((s) => s.includes("node scripts/release-smoke-linux.mjs"))).toBe(true);
    expect(
      linuxSteps.some((s) => s.includes("node scripts/release-smoke-linux-containers.mjs")),
    ).toBe(true);
    for (const [name, command] of [
      ["macos", "run: pnpm release:mac"],
      ["windows", "run: pnpm release:windows"],
      ["linux", "run: pnpm release:linux"],
    ]) {
      expect(
        stepsOf(job(name)).some((s) => s.includes(command)),
        name,
      ).toBe(true);
    }
  });
});

describe("the source archive of the AppImage (#619)", () => {
  // The name in the bash of the workflow: the name that the notices in the
  // AppImage give (sourceArchiveName), for the version of the run.
  const name = sourceArchiveName(
    JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8")).productName,
    "${VERSION}",
  );
  const stepOf = (jobName, stepName) => {
    const step = stepsOf(job(jobName)).find((one) => nameOf(one) === stepName);
    expect(step, `${jobName}: ${stepName}`).toBeDefined();
    return step;
  };

  test("the Linux job makes it with the name of the notices, in an artifact of its own, and the smoke test checks it", () => {
    expect(name).toBe("AI-Chatrooms_${VERSION}_AppImage-sources.tar");
    const files = stepOf("linux", "Make the release files");
    expect(files).toContain(`source_archive="${name}"`);
    expect(files).toContain(
      'if [ "${sources[0]}" != "$base/appimage-sources/$source_archive" ]; then',
    );
    expect(files).toContain('cp "${sources[0]}" "release-sources/$source_archive"');
    expect(files).toContain('echo "sources_name=$source_archive"');
    expect(files).toContain('echo "sources_sha256=$sources_sha256"');
    // The artifact of the release files holds only the package and the AppImage.
    expect(files).not.toMatch(/release-files\/\$source_archive/);
    const outputs = job("linux").join("\n");
    expect(outputs).toContain("      sources_name: ${{ steps.files.outputs.sources_name }}");
    expect(outputs).toContain("      sources_sha256: ${{ steps.files.outputs.sources_sha256 }}");
    const upload = stepOf("linux", "Upload the source archive");
    expect(upload).toContain(
      "          name: release-linux-sources\n          path: release-sources/\n          if-no-files-found: error",
    );
    const smoke = stepOf("linux", "Run the smoke test on the mounted AppImage");
    expect(smoke).toContain(
      "          SOURCES: release-sources/${{ steps.files.outputs.sources_name }}",
    );
    expect(smoke).toContain('--fuse --sources "$SOURCES" "$APPIMAGE"');
    // scripts/release-linux.mjs writes the one file of that folder.
    const linux = readFileSync(join(root, "scripts", "release-linux.mjs"), "utf8");
    expect(linux).toContain(
      'const SOURCES_FOLDER = join("src-tauri", "target", TARGET, "release", "bundle", "appimage-sources");',
    );
    expect(linux).toContain("out: join(sources, notices.sourceArchive),");
    // The smoke test unpacks the archive and checks it against the notices in the image.
    const smokeScript = readFileSync(join(root, "scripts", "release-smoke-linux.mjs"), "utf8");
    expect(smokeScript).toContain(
      "unpackSourceArchive(options.sources, unpacked) ??\n        checkSourceArchive({\n          noticesText: text,",
    );
    expect(smokeScript).toContain('const text = readFileSync(notices, "utf8");');
  });

  test("only attest and release download it: the jobs of the update key and latest.json never name it", () => {
    for (const [jobName, lines] of jobs) {
      const downloads = stepsOf(lines).filter(
        (step) =>
          step.includes("actions/download-artifact@") &&
          step.includes("          name: release-linux-sources\n"),
      );
      expect(downloads.length, jobName).toBe(["attest", "release"].includes(jobName) ? 1 : 0);
      if (downloads.length > 0) expect(downloads[0]).toContain("          path: linux-sources");
    }
    for (const jobName of ["sign", "sign_proof", "verify"]) {
      expect(job(jobName).join("\n"), jobName).not.toMatch(/sources/i);
    }
    for (const script of ["write-latest-json.mjs", "verify-update-files.mjs"]) {
      expect(readFileSync(join(root, "scripts", script), "utf8"), script).not.toMatch(
        /AppImage-sources|sources_name|\.tar"/,
      );
    }
  });

  test("attest attests it, and release checks it, lists it in SHA256SUMS and puts it in the draft", () => {
    for (const jobName of ["attest", "release"]) {
      const check = stepOf(jobName, "Check the files against the jobs that made them");
      expect(check).toContain("          SOURCES_NAME: ${{ needs.linux.outputs.sources_name }}");
      expect(check).toContain(
        "          SOURCES_SHA256: ${{ needs.linux.outputs.sources_sha256 }}",
      );
      expect(check).toContain(`source_archive="${name}"`);
      expect(check).toContain('check_folder linux-sources "$source_archive"');
      expect(check).toContain(
        'check linux-sources "$SOURCES_NAME" "$SOURCES_SHA256" "$source_archive"',
      );
    }
    expect(stepOf("attest", "Attest the files of the builds")).toContain(
      "            linux-sources/${{ needs.linux.outputs.sources_name }}",
    );
    const sums = stepOf("release", "Make SHA256SUMS");
    expect(sums).toContain('"$SOURCES_SHA256" "$SOURCES_NAME" \\\n');
    expect(sums).toContain('linux-sources/"$SOURCES_NAME" \\\n');
    const draft = stepOf("release", "Make the draft release");
    expect(draft).toContain(
      'assets=("$DMG_NAME" "$UPDATE_NAME" "$INSTALLER_NAME" "$DEB_NAME" "$APPIMAGE_NAME" "$SOURCES_NAME" "$IPA_NAME")',
    );
    expect(draft).toContain(
      "\\`$SOURCES_NAME\\` holds the source of the GPL and LGPL libraries in the AppImage",
    );
  });
});

/** The direct `needs` of each job of a workflow, and its condition (or null). */
function needsAndConditions(text) {
  const jobs = new Map();
  for (const [name, lines] of jobsOf(text)) {
    const body = lines.join("\n");
    const match = /^ {4}needs: (?:\[(.*)\]|(\S+))$/m.exec(body);
    const needs = match === null ? [] : match[1] !== undefined ? match[1].split(", ") : [match[2]];
    const start = lines.findIndex((line) => /^ {4}if: /.test(line));
    let condition = null;
    if (start > -1) {
      const first = lines[start].replace(/^ {4}if: /, "");
      condition = /^[>|]-?$/.test(first) ? conditionOf(lines) : first;
    }
    jobs.set(name, { needs, condition });
  }
  return jobs;
}

/** Each job in the whole chain of `needs` of a job. */
function chainOf(jobs, name, seen = new Set()) {
  for (const need of jobs.get(name)?.needs ?? []) {
    if (!seen.has(need)) {
      seen.add(need);
      chainOf(jobs, need, seen);
    }
  }
  return seen;
}

const jobGraph = needsAndConditions(workflow);

// GitHub adds success() to a condition with no status function, and
// success() is false when a job anywhere in the chain of `needs` was skipped
// (issue #513: run 53043025206 skipped `sign_proof`). So a job whose chain
// has a job that can be skipped (a job with a condition) needs a status
// function and a check of the result of each job of its `needs`.
describe("each job after a job that can be skipped checks the results of its needs", () => {
  const folder = join(root, ".github", "workflows");
  const files = readdirSync(folder).filter((name) => /\.ya?ml$/.test(name));

  /** The jobs of a workflow that break the rule, with what they miss. */
  function breaches(text) {
    const all = needsAndConditions(text);
    const found = [];
    for (const [name, { needs, condition }] of all) {
      const skippable = [...chainOf(all, name)].filter((one) => all.get(one)?.condition != null);
      if (skippable.length === 0) {
        continue;
      }
      const status =
        condition !== null && /\b(?:always|cancelled|success|failure)\(\)/.test(condition);
      const unchecked = needs.filter((need) => !(condition ?? "").includes(`needs.${need}.result`));
      if (!status || unchecked.length > 0) {
        found.push(
          `${name}: status function ${status}; no result check of: ${unchecked.join(", ")}`,
        );
      }
    }
    return found;
  }

  test.each(files)("%s", (name) => {
    const text = readFileSync(join(folder, name), "utf8").replace(/\r\n/g, "\n");
    expect(breaches(text)).toEqual([]);
  });

  test("the rule finds the conditions of sign and sign_proof before the fix (c004926e)", () => {
    const before = workflow
      .replace(
        conditionBlock("sign"),
        "    if: >-\n      needs.version.outputs.sign == 'true' && inputs.draft_release &&\n      startsWith(github.ref, 'refs/tags/v')\n",
      )
      .replace(
        conditionBlock("sign_proof"),
        "    if: >-\n      inputs.signing_proof && !inputs.draft_release &&\n      !startsWith(github.ref, 'refs/tags/')\n",
      );
    const found = breaches(before);
    expect(found.find((line) => line.startsWith("sign: status function false"))).toBeDefined();
    expect(
      found.find((line) => line.startsWith("sign_proof: status function false")),
    ).toBeDefined();
  });

  /** The text of the condition of a job of this workflow, from `if: >-`. */
  function conditionBlock(name) {
    const lines = workflow.split("\n");
    const start = lines.indexOf(`  ${name}:`);
    const at = lines.findIndex((line, index) => index > start && line === "    if: >-");
    let end = at + 1;
    while (lines[end].startsWith("      ")) {
      end += 1;
    }
    return `${lines.slice(at, end).join("\n")}\n`;
  }
});

describe("the whole workflow", () => {
  test("each action is pinned by its commit hash", () => {
    const uses = workflow.split("\n").filter((line) => /^\s+(?:- )?uses: /.test(line));
    expect(uses.length).toBeGreaterThan(0);
    for (const line of uses) {
      expect(line).toMatch(/uses: [\w.-]+\/[\w.-]+@[0-9a-f]{40} # v\d+(\.\d+)*$/);
    }
  });

  test("no run script has ${{ }}: each value goes through env", () => {
    for (const script of runScripts(workflow)) {
      expect(script).not.toContain("${{");
    }
  });

  test("the conditions of verify, attest and release are the ones of the design", () => {
    expect(conditionOf(job("macos_sign"))).toBe(
      "inputs.draft_release && startsWith(github.ref, 'refs/tags/v')",
    );
    expect(conditionOf(job("macos_sign_proof"))).toBe(
      "inputs.signing_proof && !inputs.draft_release && !startsWith(github.ref, 'refs/tags/')",
    );
    expect(conditionOf(job("macos_verify"))).toBe(
      [
        "needs.version.result == 'success' &&",
        "(needs.macos_sign.result == 'success' || needs.macos_sign_proof.result == 'success') &&",
        "!cancelled()",
      ].join(" "),
    );
    const buildsPassed = [
      "needs.version.result == 'success' && needs.macos.result == 'success' &&",
      "needs.windows.result == 'success' && needs.linux.result == 'success' &&",
    ];
    // sign and sign_proof: each job of `needs` passed, also macos_sign (or
    // macos_sign_proof) and macos_verify (issue #513, run 53043025206).
    expect(conditionOf(job("sign"))).toBe(
      [
        "needs.version.result == 'success' && needs.version.outputs.sign == 'true' &&",
        "inputs.draft_release && startsWith(github.ref, 'refs/tags/v') &&",
        "needs.macos.result == 'success' && needs.windows.result == 'success' &&",
        "needs.linux.result == 'success' && needs.macos_sign.result == 'success' &&",
        "needs.macos_verify.result == 'success' && !cancelled()",
      ].join(" "),
    );
    expect(conditionOf(job("sign_proof"))).toBe(
      [
        "inputs.signing_proof && !inputs.draft_release &&",
        "!startsWith(github.ref, 'refs/tags/') &&",
        ...buildsPassed,
        "needs.macos_sign_proof.result == 'success' && needs.macos_verify.result == 'success' &&",
        "!cancelled()",
      ].join(" "),
    );
    expect(conditionOf(job("verify"))).toBe(
      [
        ...buildsPassed,
        "(needs.macos_sign.result == 'success' || needs.macos_sign.result == 'skipped') &&",
        "(needs.macos_sign_proof.result == 'success' || needs.macos_sign_proof.result == 'skipped') &&",
        "(needs.sign.result == 'success' || needs.sign_proof.result == 'success') &&",
        "!cancelled()",
      ].join(" "),
    );
    const builds = [
      "needs.version.result == 'success' && needs.macos.result == 'success' &&",
      "needs.windows.result == 'success' && needs.linux.result == 'success' &&",
      "needs.android.result == 'success' && needs.ios.result == 'success' &&",
      "(needs.sign_apk.result == 'success' || needs.sign_apk.result == 'skipped') &&",
      "(needs.macos_sign.result == 'success' || needs.macos_sign.result == 'skipped') &&",
      "(needs.macos_verify.result == 'success' || needs.macos_verify.result == 'skipped') &&",
      "(needs.macos_sign.result != 'success' || needs.macos_verify.result == 'success') &&",
      "needs.macos_sign_proof.result == 'skipped' &&",
    ];
    const signed = [
      "(needs.sign.result == 'success' || needs.sign.result == 'skipped') &&",
      "(needs.verify.result == 'success' || needs.verify.result == 'skipped') &&",
      "(needs.sign.result != 'success' || needs.verify.result == 'success') &&",
      "(needs.version.outputs.sign != 'true' ||",
      "(needs.sign.result == 'success' && needs.verify.result == 'success')) &&",
      "!cancelled()",
    ];
    expect(conditionOf(job("attest"))).toBe(
      [...builds, "needs.sign_proof.result == 'skipped' &&", ...signed].join(" "),
    );
    expect(conditionOf(job("release"))).toBe(
      [
        "inputs.draft_release &&",
        "(github.ref == 'refs/heads/develop' || github.ref == 'refs/heads/main' ||",
        "startsWith(github.ref, 'refs/tags/v')) &&",
        ...builds,
        "needs.attest.result == 'success' && needs.sign_proof.result == 'skipped' &&",
        ...signed,
      ].join(" "),
    );
  });

  // Each kind of run, with the jobs after the builds that run in it. The
  // builds pass. A job with no status function in its condition runs only
  // when each job in the whole chain of its `needs` passed, as in GitHub:
  // "If a run contains a series of jobs that need each other, a failure or
  // skip applies to all jobs in the dependency chain from the point of
  // failure or skip onwards" (workflow syntax, `jobs.<job_id>.needs`).
  const ORDER = [
    "sign_apk",
    "sign_apk_proof",
    "macos_sign",
    "macos_sign_proof",
    "macos_verify",
    "sign",
    "sign_proof",
    "verify",
    "attest",
    "release",
  ];
  // The output `sign` of the job `version`: the script of its step "Check the
  // updater configuration", run with a stand-in for the configuration check.
  const updaterStep = stepsOf(job("version")).find(
    (step) => nameOf(step) === "Check the updater configuration",
  );
  function versionSign({ ref, draft, proof, configured }) {
    const folder = mkdtempSync(join(tmpdir(), "release-workflow-"));
    try {
      const output = join(folder, "output");
      const stand = `node() { echo ${configured ? "configured" : "absent"}; }`;
      const result = spawnSync("bash", ["-e", "-c", `${stand}\n${runScripts(updaterStep)[0]}`], {
        encoding: "utf8",
        env: {
          PATH: process.env.PATH,
          GITHUB_OUTPUT: output,
          REF_TYPE: ref.startsWith("refs/tags/") ? "tag" : "branch",
          VERSION: "0.2.0",
          DRAFT_RELEASE: String(draft),
          SIGNING_PROOF: String(proof),
        },
      });
      expect(result.status, result.stderr).toBe(0);
      return /^sign=(.*)$/m.exec(readFileSync(output, "utf8"))?.[1];
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  }
  // `certificate`: the environment and the commit have the macOS certificate
  // (owner step S6), so macos_sign gives `signed` "true".
  function simulate({ ref, draft, proof, configured = false, certificate = true, fail = [] }) {
    const run = {
      ref,
      inputs: { draft_release: draft, signing_proof: proof },
      result: {
        version: "success",
        macos: "success",
        windows: "success",
        linux: "success",
        android: "success",
        ios: "success",
      },
      outputs: {
        version: { sign: versionSign({ ref, draft, proof, configured }) },
        macos_sign: { signed: String(certificate) },
        macos_sign_proof: { signed: "true" },
      },
    };
    for (const name of ORDER) {
      const lines = job(name);
      const needs = /^ {4}needs: \[(.*)\]$/m.exec(lines.join("\n"))?.[1].split(", ") ?? [];
      expect(needs.length, name).toBeGreaterThan(0);
      const condition = conditionOf(lines);
      const implicit = !/cancelled\(\)|always\(\)|success\(\)|failure\(\)/.test(condition);
      const ready =
        !implicit || [...chainOf(jobGraph, name)].every((need) => run.result[need] === "success");
      if (!ready || !evaluate(condition, run)) {
        run.result[name] = "skipped";
      } else {
        run.result[name] = fail.includes(name) ? "failure" : "success";
      }
    }
    return ORDER.filter((name) => run.result[name] === "success");
  }

  const develop = "refs/heads/develop";
  const branch = "refs/heads/feature";
  const tag = "refs/tags/v0.2.0";
  // The step runs in bash: not on Windows, where the bash of the path can be
  // the stub of WSL.
  const onBash = test.skipIf(process.platform === "win32");
  onBash.each([
    ["a draft from develop", { ref: develop, draft: true }, ["attest", "release"]],
    ["develop with draft off", { ref: develop, draft: false }, ["attest"]],
    ["another branch with draft on", { ref: branch, draft: true }, ["attest"]],
    [
      "a tag with the updater configured",
      { ref: tag, draft: true, configured: true },
      ["sign_apk", "macos_sign", "macos_verify", "sign", "verify", "attest", "release"],
    ],
    [
      "a tag with the updater and no macOS certificate yet",
      { ref: tag, draft: true, configured: true, certificate: false },
      ["sign_apk", "macos_sign", "macos_verify", "sign", "verify", "attest", "release"],
    ],
    [
      "a tag with no updater",
      { ref: "refs/tags/v0.1.1", draft: true },
      ["sign_apk", "macos_sign", "macos_verify", "attest", "release"],
    ],
    ["a tag with draft off", { ref: tag, draft: false, configured: true }, ["attest"]],
    [
      "proof on with draft on (ignored)",
      { ref: develop, draft: true, proof: true },
      ["attest", "release"],
    ],
    [
      "proof on from a tag (ignored)",
      { ref: tag, draft: false, proof: true, configured: true },
      ["attest"],
    ],
    [
      "a proof run from a branch",
      { ref: branch, draft: false, proof: true },
      ["sign_apk_proof", "macos_sign_proof", "macos_verify", "sign_proof", "verify"],
    ],
    [
      "a proof run from develop",
      { ref: develop, draft: false, proof: true },
      ["sign_apk_proof", "macos_sign_proof", "macos_verify", "sign_proof", "verify"],
    ],
  ])("the jobs of a run: %s", PROGRAMS, (_, run, expected) => {
    expect(simulate({ proof: false, ...run })).toEqual(expected);
  });

  onBash("a failure of a signing job or of verify stops attest and release", PROGRAMS, () => {
    const signed = { ref: tag, draft: true, proof: false, configured: true };
    const mac = ["macos_sign", "macos_verify"];
    expect(simulate({ ...signed, fail: ["sign"] })).toEqual(["sign_apk", ...mac]);
    expect(simulate({ ...signed, fail: ["verify"] })).toEqual(["sign_apk", ...mac, "sign"]);
    expect(simulate({ ...signed, fail: ["sign_apk"] })).toEqual([...mac, "sign", "verify"]);
    // No update signature and no draft after a failure of the macOS
    // certificate jobs (issue #513).
    expect(simulate({ ...signed, fail: ["macos_sign"] })).toEqual(["sign_apk"]);
    expect(simulate({ ...signed, fail: ["macos_verify"] })).toEqual(["sign_apk", "macos_sign"]);
    const proof = { ref: branch, draft: false, proof: true };
    const macProof = ["macos_sign_proof", "macos_verify"];
    expect(simulate({ ...proof, fail: ["sign_proof"] })).toEqual(["sign_apk_proof", ...macProof]);
    expect(simulate({ ...proof, fail: ["verify"] })).toEqual([
      "sign_apk_proof",
      ...macProof,
      "sign_proof",
    ]);
    expect(simulate({ ...proof, fail: ["sign_apk_proof"] })).toEqual([
      ...macProof,
      "sign_proof",
      "verify",
    ]);
    expect(simulate({ ...proof, fail: ["macos_sign_proof"] })).toEqual(["sign_apk_proof"]);
    expect(simulate({ ...proof, fail: ["macos_verify"] })).toEqual([
      "sign_apk_proof",
      "macos_sign_proof",
    ]);
  });

  test("only the known lines read a secret, and nothing reads all secrets", () => {
    const expressions = [...workflow.matchAll(/\$\{\{(.*?)\}\}/g)].map((match) => match[1].trim());
    const withSecrets = expressions.filter((expression) => /\bsecrets\b/.test(expression));
    expect(withSecrets.length).toBeGreaterThan(0);
    for (const expression of withSecrets) {
      expect(expression).toMatch(
        /^secrets\.(?:APPLE_(?:CERTIFICATE|CERTIFICATE_PASSWORD|SIGNING_IDENTITY|ID|PASSWORD|TEAM_ID)(?: != '')?|TAURI_SIGNING_PRIVATE_KEY(?:_PASSWORD)?|MACOS_CERT_(?:P12|PASSWORD)|ANDROID_(?:KEYSTORE|KEYSTORE_PASSWORD|KEY_ALIAS|KEY_PASSWORD))$/,
      );
    }
    for (const [name, lines] of jobs) {
      for (const line of lines.filter((one) => /^\s+(?:- )?if:/.test(one))) {
        expect(line, name).not.toMatch(/\bsecrets\b/);
      }
      if (name !== "macos" && name !== "sign" && name !== "sign_apk" && name !== "macos_sign") {
        expect(lines.join("\n"), name).not.toMatch(/\bsecrets\s*[.[)]|\(\s*secrets\b/);
      }
    }
    expect(
      job("sign")
        .join("\n")
        .match(/\bsecrets\b/g),
    ).toHaveLength(2);
  });

  test("each job after the builds checks the version and the tag of each build against the job version", () => {
    for (const name of ["sign", "sign_proof", "attest", "release"]) {
      const step = stepsOf(job(name)).find((one) => nameOf(one).startsWith("Check the "));
      expect(step, name).toContain("          VERSION: ${{ needs.version.outputs.version }}");
      const lines = runScripts(step)[0]
        .split("\n")
        .map((line) => line.trim());
      expect(lines, name).toContain(
        'if [ "$MACOS_VERSION" != "$VERSION" ] || [ "$MACOS_TAG" != "v$VERSION" ]; then',
      );
      expect(lines, name).toContain('if [ "$WINDOWS_VERSION" != "$VERSION" ]; then');
      expect(lines, name).toContain('if [ "$LINUX_VERSION" != "$VERSION" ]; then');
      if (name === "attest" || name === "release") {
        expect(lines, name).toContain('if [ "$ANDROID_VERSION" != "$VERSION" ]; then');
        expect(lines, name).toContain('if [ "$IOS_VERSION" != "$VERSION" ]; then');
      }
    }
    const signApk = stepsOf(job("sign_apk")).find((one) => nameOf(one).startsWith("Check the "));
    expect(signApk).toContain("          VERSION: ${{ needs.version.outputs.version }}");
    expect(runScripts(signApk)[0]).toContain('if [ "$ANDROID_VERSION" != "$VERSION" ]; then');
    const release = job("release").join("\n");
    expect(release).not.toMatch(
      /^ {10}(?:TAG|VERSION): \$\{\{ needs\.macos\.outputs\.(?:tag|version) \}\}/m,
    );
  });

  test("an error line of a job after the builds prints no value of another job", () => {
    for (const name of [
      "sign_apk",
      "sign_apk_proof",
      "macos_sign",
      "macos_sign_proof",
      "macos_verify",
      "sign",
      "sign_proof",
      "verify",
      "attest",
      "release",
    ]) {
      for (const step of stepsOf(job(name))) {
        const fromJobs = [...step.matchAll(/^ {10}([A-Z0-9_]+): .*\bneeds\.(?!version\.)/gm)].map(
          (match) => match[1],
        );
        const [script] = runScripts(step);
        const errors = (script ?? "")
          .split("\n")
          .filter((line) => /\bfail "|::error::/.test(line))
          .filter((line) => line.trim() !== 'echo "::error::$1"');
        for (const line of errors) {
          for (const variable of [...fromJobs, "name", "found", "other", "entries"]) {
            expect(line, `${name}: ${line}`).not.toMatch(new RegExp(`\\$\\{?${variable}\\b`));
          }
        }
      }
    }
  });

  test("verify takes the throwaway public key only when sign did not pass", () => {
    const text = job("verify").join("\n");
    expect(text).toContain(
      "PROOF: ${{ needs.sign.result != 'success' && needs.sign_proof.result == 'success' }}",
    );
    expect(text).not.toMatch(/secrets\./);
  });
});

// The phone app in the release (docs/design-phone.md, section 20; issue
// #531): the build jobs get no secret and no token that can write, and only
// the step "Sign the .apk" of `sign_apk` gets the Android key.
describe("the phone app in the release", () => {
  const mobile = readFileSync(join(root, ".github", "workflows", "mobile.yml"), "utf8").replace(
    /\r\n/g,
    "\n",
  );
  const mobileJobs = jobsOf(mobile);

  test("the build jobs android and ios have only contents: read and no secret", () => {
    for (const name of ["android", "ios"]) {
      const lines = job(name);
      expect(lines, name).toContain("    permissions:");
      expect(lines, name).toContain("      contents: read");
      expect(lines.join("\n"), name).not.toMatch(/secrets|environment:|id-token|write/);
      expect(lines, name).toContain("    needs: version");
    }
  });

  test("the release builds are the builds of mobile.yml, with no mock computer", () => {
    const buildStep = (lines, prefix) => {
      const step = stepsOf(lines).find((one) => nameOf(one).startsWith(prefix));
      expect(step, prefix).toBeDefined();
      return runScripts(step)[0];
    };
    const android = buildStep(job("android"), "Build the release .apk");
    expect(android).toBe(buildStep(mobileJobs.get("android_release"), "Build the release .apk"));
    expect(android).toContain('"$tauri" android build --apk --target aarch64 --ci');
    const ios = buildStep(job("ios"), "Build the release .ipa");
    expect(ios).toBe(buildStep(mobileJobs.get("ios_release"), "Build the release .ipa"));
    expect(ios).toContain('"$tauri" ios build --target aarch64 --no-sign --ci');
    for (const script of [android, ios]) {
      expect(script).not.toMatch(/--debug|mock-computer|--features/);
    }
    expect(job("ios").join("\n")).toContain("run: pnpm phone:test");
  });

  // #647: each Android release build fails when a library of Google Play
  // services or ML Kit is on the classpath, and runs the decode test of the
  // scan plugin, after the build and before the .apk goes anywhere.
  test("each Android release build checks its libraries and tests the decoder of the scan", () => {
    const UPLOAD = "Upload the list of the Android libraries";
    const checks = (lines, next) => {
      const steps = stepsOf(lines);
      const names = steps.map(nameOf);
      const build = names.findIndex((name) => name.startsWith("Build the release .apk"));
      const at = (prefix) => names.findIndex((name) => name.startsWith(prefix));
      const libraries = at("Check the Android libraries");
      const decoder = at("Test the decoder of the camera scan");
      expect(build).toBeGreaterThan(-1);
      expect(libraries).toBeGreaterThan(build);
      // Between the build and the check, only the upload of the list of the
      // Android libraries (#611), which runs also after a failure.
      expect(names.slice(build + 1, libraries).filter((name) => name !== UPLOAD)).toEqual([]);
      expect(decoder).toBe(libraries + 1);
      expect(at(next)).toBeGreaterThan(decoder);
      for (const step of [steps[libraries], steps[decoder]]) {
        expect(step).not.toMatch(/continue-on-error|if:/);
      }
      return [runScripts(steps[libraries])[0], runScripts(steps[decoder])[0]];
    };
    const release = checks(job("android"), "Make the release file");
    expect(release).toEqual([
      "node mobile/scripts/scan-checks.mjs libraries mobile/src-tauri/gen/android",
      "node mobile/scripts/scan-checks.mjs decoder-test mobile/src-tauri/gen/android",
    ]);
    expect(checks(mobileJobs.get("android_release"), "Check the .apk")).toEqual(release);
  });

  test("the targets come from rustup target add, not from rust-toolchain.toml", () => {
    const toolchain = readFileSync(join(root, "rust-toolchain.toml"), "utf8");
    expect(toolchain).not.toMatch(/targets|android|ios/);
    expect(job("android").join("\n")).toContain("rustup target add aarch64-linux-android");
    expect(job("ios").join("\n")).toContain("rustup target add aarch64-apple-ios");
  });

  const signApk = job("sign_apk");
  const signApkText = signApk.join("\n");

  // Owner step P0 (#535): the expected certificate SHA-256 of the release
  // key. A bad form shows otherwise only in the first draft run from a tag,
  // after the approval. The test does not hold the value: a new key changes
  // only the file.
  test("mobile/scripts/android-cert.sha256 is one line that sign-apk.sh reads as 64 hex characters", () => {
    const text = readFileSync(join(root, "mobile", "scripts", "android-cert.sha256"), "utf8");
    expect(text).toMatch(/^[^\n]+\n$/);
    // The clean-up of sign-apk.sh, in the same form.
    const script = readFileSync(join(root, "mobile", "scripts", "sign-apk.sh"), "utf8");
    expect(script).toContain(
      `expected=$(printf '%s' "$expected" | tr -d ':[:space:]' | tr 'A-F' 'a-f')`,
    );
    const value = text
      .replace(/[: \t\n\v\f\r]/g, "")
      .replace(/[A-F]/g, (letter) => letter.toLowerCase());
    expect(value).toMatch(/^[0-9a-f]{64}$/);
  });

  test("sign_apk: no permission, the environment release-signing, only for a draft from a tag v*", () => {
    expect(signApk).toContain("    permissions: {}");
    expect(signApk).toContain("    environment: release-signing");
    expect(conditionOf(signApk)).toBe(
      "inputs.draft_release && startsWith(github.ref, 'refs/tags/v')",
    );
    // It waits for the approval with the job sign: after each build job.
    expect(signApk).toContain("    needs: [version, macos, windows, linux, android, ios]");
  });

  test("sign_apk: only the step Sign the .apk names a secret, and only the four Android secrets", () => {
    const withAndroid = allSteps.filter(({ step }) => /secrets\.ANDROID_/.test(step));
    expect(withAndroid.map(({ job: name, step }) => `${name}: ${nameOf(step)}`)).toEqual([
      "sign_apk: Sign the .apk",
    ]);
    const secrets = signApkText.match(/secrets\.\w+/g) ?? [];
    expect(secrets.sort()).toEqual([
      "secrets.ANDROID_KEYSTORE",
      "secrets.ANDROID_KEYSTORE_PASSWORD",
      "secrets.ANDROID_KEY_ALIAS",
      "secrets.ANDROID_KEY_PASSWORD",
    ]);
  });

  test("sign_apk: no npm, no cargo, no build code, and a checkout of mobile/scripts only", () => {
    for (const forbidden of [/setup-node/, /pnpm/, /\bnpm\b/, /\bnpx\b/, /\bcargo\b/, /rustup/]) {
      expect(signApkText).not.toMatch(forbidden);
    }
    const checkout = stepsOf(signApk).find((step) => step.includes("actions/checkout@"));
    expect(checkout).toContain("persist-credentials: false");
    expect(checkout).toContain("sparse-checkout: /mobile/scripts/");
    expect(checkout).toContain("sparse-checkout-cone-mode: false");
    expect(signApkText).not.toMatch(/GITHUB_PATH|GITHUB_ENV/);
    for (const line of signApk.filter((one) => /^\s+(?:- )?uses: /.test(one))) {
      expect(line).toMatch(
        /uses: actions\/(download-artifact|upload-artifact|checkout)@[0-9a-f]{40} # v\d+\.\d+\.\d+$/,
      );
    }
  });

  test("sign_apk: the key step moves the base64 key out of the environment before a program starts", () => {
    const step = stepsOf(signApk).find((one) => nameOf(one) === "Sign the .apk");
    const lines = runScripts(step)[0]
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line !== "" && !line.startsWith("#"));
    // Before the move: only the shell options and the function fail (bash
    // builtins, no program).
    const move = lines.indexOf("keystore=${ANDROID_KEYSTORE:-}");
    expect(lines.slice(0, move)).toEqual([
      "set -euo pipefail",
      "fail() {",
      'echo "::error::$1"',
      "exit 1",
      "}",
    ]);
    expect(lines[move + 1]).toBe("unset ANDROID_KEYSTORE");
    expect(lines.filter((line) => /ANDROID_KEYSTORE(?!_)/.test(line)).length).toBe(2);
    expect(lines).not.toContain("export keystore");
    const decode = lines.indexOf(
      'printf \'%s\' "$keystore" | base64 --decode > "$folder/release.keystore"',
    );
    expect(decode).toBeGreaterThan(move);
    expect(lines[decode + 1]).toBe("keystore=");
    // The key store is only in a temporary folder that the step deletes.
    expect(lines).toContain("folder=$(mktemp -d)");
    expect(lines).toContain("trap 'rm -rf \"$folder\"' EXIT");
    expect(lines).toContain("certificate=repo/mobile/scripts/android-cert.sha256");
    expect(lines.join("\n")).toMatch(/::warning::[^"]*This release has no \.apk\./);
    expect(runScripts(step)[0]).not.toMatch(/set -x|printenv|\benv\b|\$\{#/);
  });

  // The key step in bash, with a stand-in for sign-apk.sh that records its
  // arguments and its environment. The cases: no key and no certificate file,
  // only one of the two, and both.
  test.runIf(process.platform !== "win32").each([
    ["no key and no certificate file", { key: false, certificate: false }, "skip"],
    ["the certificate file with no key", { key: false, certificate: true }, "fail"],
    ["the key with no certificate file", { key: true, certificate: false }, "fail"],
    ["the key and an empty certificate file", { key: true, certificate: "" }, "fail"],
    ["the key and the certificate file", { key: true, certificate: true }, "sign"],
  ])("sign_apk: the key step with %s", PROGRAMS, (_, { key, certificate }, expected) => {
    const step = stepsOf(signApk).find((one) => nameOf(one) === "Sign the .apk");
    const folder = mkdtempSync(join(tmpdir(), "sign-apk-step-"));
    try {
      const scripts = join(folder, "repo", "mobile", "scripts");
      mkdirSync(scripts, { recursive: true });
      mkdirSync(join(folder, "unsigned"));
      writeFileSync(
        join(folder, "unsigned", "AI-Chatrooms_0.2.0_android-arm64-unsigned.apk"),
        "apk",
      );
      if (certificate !== false) {
        writeFileSync(
          join(scripts, "android-cert.sha256"),
          certificate === true ? "AB:CD\n" : certificate,
        );
      }
      // The stand-in: it records its environment and copies the file.
      writeFileSync(
        join(scripts, "sign-apk.sh"),
        [
          "#!/usr/bin/env bash",
          "set -eu",
          'env > "$RECORD.env"',
          'printf \'%s\\n\' "$@" > "$RECORD.args"',
          'cp "$ANDROID_KEYSTORE_FILE" "$RECORD.keystore"',
          'cp "$1" "$2"',
          "",
        ].join("\n"),
        { mode: 0o755 },
      );
      const output = join(folder, "output");
      writeFileSync(output, "");
      const record = join(folder, "record");
      const result = spawnSync("bash", ["-eo", "pipefail", "-c", runScripts(step)[0]], {
        cwd: folder,
        encoding: "utf8",
        env: {
          PATH: process.env.PATH,
          GITHUB_OUTPUT: output,
          RECORD: record,
          VERSION: "0.2.0",
          ANDROID_KEYSTORE: key ? Buffer.from("the key store").toString("base64") : "",
          ANDROID_KEYSTORE_PASSWORD: key ? "store password" : "",
          ANDROID_KEY_ALIAS: key ? "alias" : "",
          ANDROID_KEY_PASSWORD: key ? "key password" : "",
        },
      });
      const outputs = readFileSync(output, "utf8");
      if (expected === "skip") {
        expect(result.status, result.stderr).toBe(0);
        expect(outputs).toBe("signed=false\n");
        expect(result.stdout).toContain("::warning::");
      } else if (expected === "fail") {
        expect(result.status).not.toBe(0);
        expect(result.stdout).toContain("::error::");
        expect(outputs).toBe("");
      } else {
        expect(result.status, result.stderr).toBe(0);
        const name = "AI-Chatrooms_0.2.0_android-arm64.apk";
        expect(readFileSync(join(folder, "signed", name), "utf8")).toBe("apk");
        expect(outputs).toContain("signed=true\n");
        expect(outputs).toContain(`name=${name}\n`);
        expect(outputs).toContain(`sha256=${sha256("apk")}\n`);
        expect(readFileSync(`${record}.keystore`, "utf8")).toBe("the key store");
        expect(readFileSync(`${record}.args`, "utf8")).toBe(
          `unsigned/AI-Chatrooms_0.2.0_android-arm64-unsigned.apk\nsigned/${name}\nAB:CD\n`,
        );
        // sign-apk.sh gets the passwords and the path of the key store, never
        // the base64 key store.
        const environment = readFileSync(`${record}.env`, "utf8");
        expect(environment).not.toMatch(/^ANDROID_KEYSTORE=/m);
        expect(environment).not.toContain(Buffer.from("the key store").toString("base64"));
        expect(environment).toMatch(/^ANDROID_KEYSTORE_FILE=/m);
        expect(environment).toMatch(/^ANDROID_KEY_PASSWORD=key password$/m);
      }
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  });

  test("the draft takes the .apk only from sign_apk, and says when it has none", () => {
    const release = job("release").join("\n");
    expect(release).toContain("name: release-android\n");
    expect(release).not.toContain("release-android-unsigned");
    expect(job("attest").join("\n")).not.toContain("release-android-unsigned");
    expect(release).toContain(
      "this release has no .apk, because the environment release-signing has no Android signing key",
    );
    expect(release).toContain(
      "this draft has no .apk. Only a release from a tag v* signs the .apk.",
    );
  });
});

// The proof of `sign_apk` (docs/design-updater.md, section 10.2;
// docs/design-phone.md, section 20.2): its steps with a throwaway key.
describe("the job sign_apk_proof", () => {
  const proof = job("sign_apk_proof");
  const throwaway = stepsOf(proof).find((one) => nameOf(one) === "Make a throwaway Android key");

  test("no environment, no secret, no permission, and never with a draft or from a tag", () => {
    const text = proof.join("\n");
    expect(text).not.toMatch(/environment:|secrets\./);
    expect(proof).toContain("    permissions: {}");
    const gate =
      "inputs.signing_proof && !inputs.draft_release && !startsWith(github.ref, 'refs/tags/')";
    expect(conditionOf(proof)).toBe(gate);
    expect(conditionOf(job("sign_proof")).startsWith(`${gate} &&`)).toBe(true);
    expect(proof).toContain("    needs: [version, android]");
  });

  test("has the steps of sign_apk, with a throwaway key in place of the secrets", () => {
    const placeholder = (step) =>
      step.replace(
        /^( +ANDROID_(?:KEYSTORE|KEYSTORE_PASSWORD|KEY_ALIAS|KEY_PASSWORD): )\$\{\{ .* \}\}$/gm,
        "$1<the key>",
      );
    const real = stepsOf(job("sign_apk")).map(placeholder);
    const steps = stepsOf(proof);
    expect(steps.map(nameOf)).toEqual([
      "Download the unsigned .apk",
      "Check the values and the file against the job that made them",
      "Check out the signing script",
      "Make a throwaway Android key",
      "Sign the .apk",
      "Upload the signed .apk",
    ]);
    expect(steps.filter((step) => step !== throwaway).map(placeholder)).toEqual(real);
    const key = steps.find((step) => nameOf(step) === "Sign the .apk");
    for (const [variable, output] of [
      ["ANDROID_KEYSTORE", "keystore"],
      ["ANDROID_KEYSTORE_PASSWORD", "password"],
      ["ANDROID_KEY_ALIAS", "alias"],
      ["ANDROID_KEY_PASSWORD", "password"],
    ]) {
      expect(key).toContain(`          ${variable}: \${{ steps.throwaway.outputs.${output} }}`);
    }
  });

  test("the throwaway key stays in a temp folder that the step deletes, masked in the log", () => {
    const [script] = runScripts(throwaway);
    const lines = script
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => line !== "" && !line.startsWith("#"));
    expect(lines.slice(0, 3)).toEqual([
      "set -euo pipefail",
      "folder=$(mktemp -d)",
      "trap 'rm -rf \"$folder\"' EXIT",
    ]);
    // Each write goes to the temp folder, to /dev/null, to GITHUB_OUTPUT or
    // to the certificate file of the checkout folder.
    const targets = [...script.matchAll(/(?<![0-9&<])>>? *("[^"]*"|\S+)/g)].map(
      (match) => match[1],
    );
    expect([...new Set(targets)].sort()).toEqual([
      '"$GITHUB_OUTPUT"',
      '"$folder/throwaway.sha256"',
      "/dev/null",
    ]);
    expect(lines.filter((line) => /\b(cp|mv|tee|install|ln|dd)\b/.test(line))).toEqual([
      'cp "$folder/throwaway.sha256" repo/mobile/scripts/android-cert.sha256',
    ]);
    expect(script).not.toMatch(/\bgit\b|-storepass [^:]|-keypass /);
    expect(script).toContain('-keystore "$folder/throwaway.p12"');
    const mask = (value) => lines.indexOf(`echo "::add-mask::${value}"`);
    expect(mask("$PROOF_PASSWORD")).toBeGreaterThan(-1);
    expect(mask("$PROOF_PASSWORD")).toBeLessThan(lines.indexOf("export PROOF_PASSWORD"));
    expect(mask("$keystore")).toBeGreaterThan(-1);
    expect(mask("$keystore")).toBeLessThan(lines.indexOf('echo "keystore=$keystore"'));
  });
});

// A check of a hash that a change removes must fail a test (review of PR
// #612). Each step that compares downloaded files with the outputs of the job
// that made them runs here in bash, in a temporary folder with invented
// files. With the right hashes it passes; with one wrong hash it fails.
const onBashSuite = describe.runIf(process.platform !== "win32");
onBashSuite("each check of a hash fails on a wrong file", PROGRAMS, () => {
  const version = "0.2.0";
  const update = `AI-Chatrooms_${version}_aarch64.app.tar.gz`;
  const installer = `AI-Chatrooms_${version}_x64-setup.exe`;
  const appimage = `AI-Chatrooms_${version}_x86_64.AppImage`;
  // The prefix of each variable pair (<prefix>_NAME, <prefix>_SHA256), and
  // its folder and file.
  const files = {
    DMG: ["macos", `AI-Chatrooms_${version}_aarch64.dmg`],
    UPDATE: ["macos", update],
    INSTALLER: ["windows", installer],
    DEB: ["linux", `AI-Chatrooms_${version}_amd64.deb`],
    APPIMAGE: ["linux", appimage],
    SOURCES: ["linux-sources", `AI-Chatrooms_${version}_AppImage-sources.tar`],
    IPA: ["ios", `AI-Chatrooms_${version}_ios-unsigned.ipa`],
    APK: ["sign_apk", `AI-Chatrooms_${version}_android-arm64.apk`],
    MACOS_SIG: ["signatures", `${update}.sig`],
    WINDOWS_SIG: ["signatures", `${installer}.sig`],
    LINUX_SIG: ["signatures", `${appimage}.sig`],
    LATEST: ["latest", "latest.json"],
  };
  const envNames = (step) => [...step.matchAll(/^ {10}([A-Z0-9_]+): /gm)].map((m) => m[1]);

  /** Runs the script of a step with the right values, and `change` on top. */
  function stand(step, change = {}, extra = () => {}) {
    const folder = mkdtempSync(join(tmpdir(), "release-hash-"));
    try {
      for (const [folderName, file] of Object.values(files)) {
        mkdirSync(join(folder, folderName), { recursive: true });
        writeFileSync(join(folder, folderName, file), `the file ${file}`);
      }
      const env = { PATH: process.env.PATH };
      for (const name of envNames(step)) {
        const pair = /^(.*)_(NAME|SHA256)$/.exec(name);
        if (pair !== null && files[pair[1]] !== undefined) {
          const file = files[pair[1]][1];
          env[name] = pair[2] === "NAME" ? file : sha256(`the file ${file}`);
        } else if (name === "LATEST_SHA256") {
          env[name] = sha256("the file latest.json");
        } else if (name === "VERSION" || name.endsWith("_VERSION")) {
          env[name] = version;
        } else if (name.endsWith("_TAG")) {
          env[name] = `v${version}`;
        } else if (name === "APK_SIGNED" || name === "SIGNED") {
          env[name] = "true";
        } else {
          throw new Error(`no value for ${name}`);
        }
      }
      Object.assign(env, change);
      extra(folder);
      const result = spawnSync("bash", ["-eo", "pipefail", "-c", runScripts(step)[0]], {
        cwd: folder,
        encoding: "utf8",
        env,
      });
      let sums = "";
      try {
        sums = readFileSync(join(folder, "SHA256SUMS"), "utf8");
      } catch {}
      return { ...result, sums };
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
  }

  const checkSteps = [
    ["macos_sign", "Check the values and the files against the job that made them"],
    ["macos_sign_proof", "Check the values and the files against the job that made them"],
    ["macos_verify", "Check the files against the job that made them"],
    ["sign", "Check the values and the files against the jobs that made them"],
    ["sign_proof", "Check the values and the files against the jobs that made them"],
    ["verify", "Check the files against the jobs that made them"],
    ["attest", "Check the files against the jobs that made them"],
    ["release", "Check the files against the jobs that made them"],
  ];
  const stepOf = (name, title) => {
    const step = stepsOf(job(name)).find((one) => nameOf(one) === title);
    expect(step, `${name}: ${title}`).toBeDefined();
    return step;
  };
  // The files that each step must check. A change that removes the variable
  // and its check together fails here.
  const checked = {
    macos_sign: ["DMG", "UPDATE"],
    macos_sign_proof: ["DMG", "UPDATE"],
    macos_verify: ["DMG", "UPDATE"],
    sign: ["APPIMAGE", "DEB", "DMG", "INSTALLER", "UPDATE"],
    sign_proof: ["APPIMAGE", "DEB", "DMG", "INSTALLER", "UPDATE"],
    verify: ["APPIMAGE", "INSTALLER", "LINUX_SIG", "MACOS_SIG", "UPDATE", "WINDOWS_SIG"],
    attest: Object.keys(files).sort(),
    release: Object.keys(files).sort(),
  };

  test.each(checkSteps)("%s: the step checks the hash of each file", (name, title) => {
    const step = stepOf(name, title);
    const hashes = envNames(step)
      .filter((variable) => variable.endsWith("_SHA256"))
      .map((variable) => variable.replace(/_SHA256$/, ""))
      .sort();
    expect(hashes).toEqual(checked[name]);
    const right = stand(step);
    expect(right.status, right.stdout + right.stderr).toBe(0);
    for (const prefix of hashes) {
      const wrong = stand(step, { [`${prefix}_SHA256`]: sha256("another file") });
      expect(wrong.status, `${name}: a wrong ${prefix}_SHA256 passed`).not.toBe(0);
      expect(wrong.stdout, name).toContain("::error::");
    }
  });

  test("attest and release: with no signed .apk, a folder sign_apk fails, and no folder passes", () => {
    for (const name of ["attest", "release"]) {
      const step = stepOf(name, "Check the files against the jobs that made them");
      expect(stand(step, { APK_SIGNED: "false" }).status, name).not.toBe(0);
      const none = stand(step, { APK_SIGNED: "false" }, (folder) =>
        rmSync(join(folder, "sign_apk"), { recursive: true }),
      );
      expect(none.status, name + none.stdout).toBe(0);
    }
  });

  test("sign_apk and sign_apk_proof: the check of the unsigned .apk", () => {
    for (const name of ["sign_apk", "sign_apk_proof"]) {
      const step = stepOf(name, "Check the values and the file against the job that made them");
      const file = `AI-Chatrooms_${version}_android-arm64-unsigned.apk`;
      const run = (hash) => {
        const folder = mkdtempSync(join(tmpdir(), "release-hash-"));
        try {
          mkdirSync(join(folder, "unsigned"));
          writeFileSync(join(folder, "unsigned", file), "the unsigned file");
          return spawnSync("bash", ["-eo", "pipefail", "-c", runScripts(step)[0]], {
            cwd: folder,
            encoding: "utf8",
            env: {
              PATH: process.env.PATH,
              VERSION: version,
              ANDROID_VERSION: version,
              APK_NAME: file,
              APK_SHA256: hash,
            },
          });
        } finally {
          rmSync(folder, { recursive: true, force: true });
        }
      };
      const right = run(sha256("the unsigned file"));
      expect(right.status, name + right.stdout).toBe(0);
      const wrong = run(sha256("another file"));
      expect(wrong.status, `${name}: a wrong SHA-256 passed`).not.toBe(0);
      expect(wrong.stdout).toContain("::error::");
    }
  });

  test("release: SHA256SUMS has each file, and sha256sum -c checks the copies", () => {
    const step = stepOf("release", "Make SHA256SUMS");
    const lines = (sums) => sums.trim().split("\n").sort();
    const line = (prefix) =>
      prefix === "LATEST"
        ? `${sha256("the file latest.json")}  latest.json`
        : `${sha256(`the file ${files[prefix][1]}`)}  ${files[prefix][1]}`;
    const all = stand(step);
    expect(all.status, all.stdout + all.stderr).toBe(0);
    expect(lines(all.sums)).toEqual(Object.keys(files).map(line).sort());
    const builds = stand(step, { APK_SIGNED: "false", SIGNED: "false" });
    expect(builds.status, builds.stderr).toBe(0);
    expect(lines(builds.sums)).toEqual(
      ["DMG", "UPDATE", "INSTALLER", "DEB", "APPIMAGE", "SOURCES", "IPA"].map(line).sort(),
    );
    for (const prefix of ["IPA", "APK", "APPIMAGE", "SOURCES"]) {
      const wrong = stand(step, { [`${prefix}_SHA256`]: sha256("another file") });
      expect(wrong.status, `a wrong ${prefix}_SHA256 passed sha256sum -c`).not.toBe(0);
    }
  });

  test("attest: the attestation has each file of the release", () => {
    const subjects = (title) =>
      stepOf("attest", title)
        .split("\n")
        .filter((one) => /^ {12}\S/.test(one))
        .map((one) => one.trim());
    expect(subjects("Attest the files of the builds")).toEqual([
      "macos/${{ needs.macos.outputs.dmg_name }}",
      "macos/${{ needs.macos.outputs.update_name }}",
      "windows/${{ needs.windows.outputs.installer_name }}",
      "linux/${{ needs.linux.outputs.deb_name }}",
      "linux/${{ needs.linux.outputs.appimage_name }}",
      "linux-sources/${{ needs.linux.outputs.sources_name }}",
      "ios/${{ needs.ios.outputs.ipa_name }}",
    ]);
    expect(subjects("Attest the signed .apk")).toEqual([
      "sign_apk/${{ needs.sign_apk.outputs.apk_name }}",
    ]);
    expect(stepOf("attest", "Attest the signed .apk")).toContain(
      "        if: needs.sign_apk.outputs.signed == 'true'",
    );
  });

  test("version: the job checks the version of the phone app with --fetch", () => {
    const step = stepOf("version", "Check the version of the phone app and the phone snapshot");
    expect(runScripts(step)).toEqual(["node scripts/release-version.mjs --fetch"]);
    expect(step).not.toMatch(/^ {8}(?:if|continue-on-error):/m);
  });
});

// ci.yml (docs/design-phone.md, section 20.3): the phone crate in a job of its
// own, only when a phone file changed, and the phone bundle in the Linux job.
describe("the phone in ci.yml", () => {
  const ci = readFileSync(join(root, ".github", "workflows", "ci.yml"), "utf8").replace(
    /\r\n/g,
    "\n",
  );
  const ciJobs = jobsOf(ci);

  test("the Linux job builds the phone UI after the frontend build", () => {
    const steps = stepsOf(ciJobs.get("linux"));
    const build = steps.findIndex(
      (step) => step.includes("run: pnpm build\n") || step.endsWith("run: pnpm build"),
    );
    const phone = steps.findIndex((step) => step.includes("run: pnpm build:phone"));
    expect(build).toBeGreaterThan(-1);
    expect(phone).toBe(build + 1);
    for (const name of ["macos", "windows"]) {
      expect(ciJobs.get(name).join("\n"), name).not.toContain("build:phone");
    }
  });

  test("the job phone runs only after phone_changes says so, with the phone scripts", () => {
    const phone = ciJobs.get("phone");
    expect(phone).toContain("    needs: phone_changes");
    expect(phone).toContain("    if: needs.phone_changes.outputs.phone == 'true'");
    const text = phone.join("\n");
    for (const script of [
      "pnpm phone:fmt:check",
      "pnpm phone:lint",
      "pnpm phone:test",
      // The licence notices of each release target (#611), after the install.
      "node scripts/third-party-notices.mjs --check all",
    ]) {
      expect(text).toContain(`run: ${script}`);
    }
    expect(text.indexOf("run: pnpm install --frozen-lockfile")).toBeGreaterThan(0);
    expect(text.indexOf("run: pnpm install --frozen-lockfile")).toBeLessThan(
      text.indexOf("--check all"),
    );
    expect(text).toContain("workspaces: mobile/src-tauri");
    expect(ciJobs.get("phone_changes")).toContain("    timeout-minutes: 5");
  });

  // The pattern of the step "Find the changed files", run with grep -E.
  const filter = stepsOf(ciJobs.get("phone_changes")).find(
    (step) => nameOf(step) === "Find the changed files",
  );
  const pattern = /^\s*pattern='([^']*)'$/m.exec(runScripts(filter)[0])?.[1];
  const matches = (path) =>
    spawnSync("grep", ["-qE", pattern], { input: `${path}\n`, encoding: "utf8" }).status === 0;

  test.runIf(process.platform !== "win32").each([
    ["mobile/src-tauri/src/lib.rs", true],
    ["mobile/scripts/sign-apk.sh", true],
    ["mobile/src-tauri/Cargo.lock", true],
    ["src-tauri/remote/src/wire.rs", true],
    ["src/phone/boot.tsx", true],
    ["pnpm-lock.yaml", true],
    ["src-tauri/Cargo.lock", true],
    ["src-tauri/Cargo.toml", true],
    ["rust-toolchain.toml", true],
    ["package.json", true],
    [".github/workflows/ci.yml", true],
    ["scripts/notices/allow.json", true],
    ["scripts/third-party-notices.mjs", true],
    ["scripts/third-party-notices.test.mjs", false],
    ["src/App.tsx", false],
    ["src-tauri/src/lib.rs", false],
    ["src-tauri/remoteX/a.rs", false],
    ["src-tauri/Cargo.toml.orig", false],
    ["src-tauri/remote/Cargo.toml", true],
    ["docs/design-phone.md", false],
    ["site/package.json", false],
    [".github/workflows/release.yml", false],
  ])("the filter of phone files: %s is %s", PROGRAMS, (path, expected) => {
    expect(pattern).toBeDefined();
    expect(matches(path)).toBe(expected);
  });

  // The whole step script in a temporary git repository: a PR (a merge
  // commit whose first parent is the base), and a push with no commit to
  // compare with.
  test.runIf(process.platform !== "win32")(
    "the step finds the changed files of a PR and runs the job when it cannot compare",
    PROGRAMS,
    () => {
      const script = runScripts(filter)[0];
      expect(script).toContain("changed=$(git diff --name-only HEAD^1 HEAD)");
      expect(ciJobs.get("phone_changes").join("\n")).toContain("fetch-depth: 2");
      const folder = mkdtempSync(join(tmpdir(), "phone-changes-"));
      try {
        const git = (...args) => {
          const result = spawnSync("git", args, { cwd: folder, encoding: "utf8" });
          expect(result.status, result.stderr).toBe(0);
          return result.stdout.trim();
        };
        git("init", "-q", "-b", "base");
        git("config", "user.email", "test@example.invalid");
        git("config", "user.name", "test");
        git("config", "commit.gpgsign", "false");
        const write = (file, text) => {
          mkdirSync(dirname(join(folder, file)), { recursive: true });
          writeFileSync(join(folder, file), text);
        };
        write("README.md", "a\n");
        git("add", "-A");
        git("commit", "-q", "-m", "base");
        const run = (event, before = "") => {
          const output = join(folder, "..", `${basename(folder)}-output`);
          writeFileSync(output, "");
          const result = spawnSync("bash", ["-c", script], {
            cwd: folder,
            encoding: "utf8",
            env: { ...process.env, EVENT: event, BEFORE: before, GITHUB_OUTPUT: output },
          });
          expect(result.status, result.stderr).toBe(0);
          const text = readFileSync(output, "utf8");
          rmSync(output, { force: true });
          return text;
        };
        const pr = (file) => {
          git("checkout", "-q", "-B", "topic", "base");
          write(file, `${file}\n`);
          git("add", "-A");
          git("commit", "-q", "-m", file);
          git("checkout", "-q", "base");
          git("checkout", "-q", "-B", "merge", "base");
          git("merge", "-q", "--no-ff", "-m", "merge", "topic");
          return run("pull_request");
        };
        expect(pr("mobile/src-tauri/src/x.rs")).toBe("phone=true\n");
        expect(pr("src/App.tsx")).toBe("phone=false\n");
        expect(pr("src-tauri/Cargo.toml")).toBe("phone=true\n");
        expect(run("push", "")).toBe("phone=true\n");
      } finally {
        rmSync(folder, { recursive: true, force: true });
      }
    },
  );
});

// mobile.yml (docs/design-phone.md, sections 20.3 and 21.3).
describe("mobile.yml", () => {
  const mobile = readFileSync(join(root, ".github", "workflows", "mobile.yml"), "utf8").replace(
    /\r\n/g,
    "\n",
  );
  const mobileJobs = jobsOf(mobile);

  test("the triggers: tags v*, by hand, each week; no pull_request_target", () => {
    expect(mobile).toContain('  push:\n    tags: ["v*"]\n');
    expect(mobile).toContain("  workflow_dispatch:\n");
    expect(mobile).toMatch(/ {2}schedule:\n(?: {4}#.*\n)* {4}- cron: "\d+ \d+ \* \* \d"\n/);
    expect(mobile).not.toContain("pull_request_target");
  });

  test("the pull_request trigger: only PRs into main, with the phone paths", () => {
    const block = /\n {2}pull_request:\n((?: {4}.*\n)+)/.exec(mobile);
    expect(block).not.toBeNull();
    expect(block[1]).toContain("    branches: [main]\n");
    for (const path of [
      ".github/workflows/mobile.yml",
      "mobile/**",
      "src-tauri/remote/**",
      "src/**",
      "vite.config.ts",
      "pnpm-lock.yaml",
      "rust-toolchain.toml",
    ]) {
      expect(block[1]).toContain(`      - ${path}\n`);
    }
    expect(mobile).not.toContain("TEMPORARY");
  });

  test("only contents: read, and no secret", () => {
    expect(mobile).toContain("permissions:\n  contents: read\n");
    expect(mobile).not.toMatch(/secrets|id-token|: write/);
    for (const [name, lines] of mobileJobs) {
      expect(lines, name).toContain("      contents: read");
    }
  });

  test("each action is pinned by its commit hash, and each artifact is kept 7 days", () => {
    const uses = mobile.split("\n").filter((line) => /^\s+(?:- )?uses: /.test(line));
    expect(uses.length).toBeGreaterThan(0);
    for (const line of uses) {
      expect(line).toMatch(/uses: [\w.-]+\/[\w.-]+@[0-9a-f]{40} # v\d+(\.\d+)*$/);
    }
    const uploads = mobile.split("\n").filter((line) => line.includes("upload-artifact@"));
    expect(uploads.length).toBeGreaterThan(0);
    expect(mobile.match(/retention-days: 7\n/g)).toHaveLength(uploads.length);
  });

  test("no run script has ${{ }}: each value goes through env", () => {
    for (const script of runScripts(mobile)) {
      expect(script).not.toContain("${{");
    }
  });

  test("the debug builds have the mock computer, the release builds do not", () => {
    const text = (name) => mobileJobs.get(name).join("\n");
    expect(text("android")).toContain("--debug --features mock-computer");
    expect(text("ios")).toContain("--debug --features mock-computer");
    expect(text("android_release")).not.toContain("mock-computer");
    expect(text("ios_release")).not.toContain("mock-computer");
    expect(text("android")).toContain("mobile/scripts/launch-android.sh");
    expect(text("ios")).toContain("mobile/scripts/launch-ios.sh");
    expect(text("android_release")).toContain("mobile/scripts/sign-apk-test.sh");
    expect(text("ios_release")).toContain("mobile/scripts/check-ipa.sh");
  });

  test("each release build checks the version of the app", () => {
    expect(job("android").join("\n")).toContain(
      'mobile/scripts/check-apk.sh "$unsigned" "$VERSION"',
    );
    expect(job("ios").join("\n")).toMatch(
      /mobile\/scripts\/check-ipa\.sh mobile\/src-tauri\/gen\/apple\/build "release-files\/\$name" "\$VERSION"\n/,
    );
    expect(mobileJobs.get("android_release").join("\n")).toContain("mobile/scripts/check-apk.sh");
    expect(mobileJobs.get("ios_release").join("\n")).toContain(
      'mobile/scripts/check-ipa.sh mobile/src-tauri/gen/apple/build "" "$version"',
    );
  });

  test("each phone release build writes the notices of its target, then builds with the overlay (#611)", () => {
    const builds = [
      [job("android"), "aarch64-linux-android", "android build"],
      [mobileJobs.get("android_release"), "aarch64-linux-android", "android build"],
      [job("ios"), "aarch64-apple-ios", "ios build"],
      [mobileJobs.get("ios_release"), "aarch64-apple-ios", "ios build"],
    ];
    for (const [lines, target, build] of builds) {
      const all = lines.join("\n");
      const notices = all.indexOf(
        `node "$GITHUB_WORKSPACE/scripts/third-party-notices.mjs" --target ${target}\n`,
      );
      const tauri = all.indexOf(`"$tauri" ${build} `);
      expect(notices, target).toBeGreaterThan(0);
      expect(tauri, target).toBeGreaterThan(notices);
      expect(all.slice(tauri).split("\n")[0]).toContain(
        "--config src-tauri/tauri.notices.conf.json",
      );
    }
    // The Android release builds check the Android libraries before the build:
    // the init script goes into init.d before `tauri android build`.
    for (const lines of [job("android"), mobileJobs.get("android_release")]) {
      const all = lines.join("\n");
      const init = all.indexOf(
        'cp "$GITHUB_WORKSPACE/mobile/scripts/android-libraries.init.gradle" "$HOME/.gradle/init.d/"\n',
      );
      expect(init).toBeGreaterThan(all.indexOf('mkdir -p "$HOME/.gradle/init.d"\n'));
      expect(all.indexOf('"$tauri" android build ')).toBeGreaterThan(init);
    }
    // The debug builds of mobile.yml have no notices: no release ships them.
    for (const name of ["android", "ios"]) {
      expect(mobileJobs.get(name).join("\n"), name).not.toContain("tauri.notices.conf.json");
      expect(mobileJobs.get(name).join("\n"), name).not.toContain("android-libraries.init.gradle");
    }
    const overlay = JSON.parse(
      readFileSync(join(root, "mobile", "src-tauri", "tauri.notices.conf.json"), "utf8"),
    );
    expect(overlay.bundle.resources).toEqual({
      "target/third-party-notices/THIRD-PARTY-NOTICES.txt": "THIRD-PARTY-NOTICES.txt",
    });
  });

  test("each iOS build makes its Xcode project with ios-init.sh (libresolv)", () => {
    for (const text of [mobileJobs.get("ios"), mobileJobs.get("ios_release"), job("ios")]) {
      const all = text.join("\n");
      expect(all).toContain('scripts/ios-init.sh "$tauri"\n');
      expect(all).not.toContain("ios init");
    }
    const script = readFileSync(join(root, "mobile", "scripts", "ios-init.sh"), "utf8");
    expect(script).toContain('"$tauri" ios init --ci');
    expect(script).toContain("- sdk: libresolv.tbd");
    expect(script).toContain("xcodegen generate --spec project.yml");
  });

  test("each mobile job adds its targets with rustup target add", () => {
    const targets = {
      android: "x86_64-linux-android",
      ios: "aarch64-apple-ios-sim",
      android_release: "aarch64-linux-android",
      ios_release: "aarch64-apple-ios",
    };
    for (const [name, target] of Object.entries(targets)) {
      expect(mobileJobs.get(name).join("\n"), name).toContain(`rustup target add ${target}\n`);
    }
  });
});

// A syntax check of each script with `bash -n`. Not on Windows: the `bash` of
// the path there can be the stub of WSL.
describe.runIf(process.platform !== "win32")("the scripts", () => {
  test("each run script is valid bash", PROGRAMS, () => {
    const others = ["ci.yml", "mobile.yml"].map((name) =>
      readFileSync(join(root, ".github", "workflows", name), "utf8").replace(/\r\n/g, "\n"),
    );
    const scripts = [workflow, ...others].flatMap(runScripts);
    expect(scripts.length).toBeGreaterThan(20);
    for (const script of scripts) {
      const result = spawnSync("bash", ["-n"], { input: script, encoding: "utf8" });
      expect(result.status, `${result.stderr}\n${script}`).toBe(0);
    }
  });
});
