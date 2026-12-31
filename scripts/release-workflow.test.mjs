// @vitest-environment node
// The rules of .github/workflows/release.yml for the update signing key
// (docs/design-updater.md, sections 10.2 and 16, U6). The test reads the file
// as text, with the indentation of this file: two spaces for a job, six for a
// step, eight for a key of a step.
// biome-ignore-all lint/suspicious/noTemplateCurlyInString: the tests read the GitHub expressions (`${{ }}`) of the workflow as text.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { sourceArchiveName } from "./appimage-notices.mjs";

const root = fileURLToPath(new URL("..", import.meta.url));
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
    expect(conditionOf(sign)).toBe(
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
    expect(conditionOf(proof)).toBe(
      "inputs.signing_proof && !inputs.draft_release && !startsWith(github.ref, 'refs/tags/')",
    );
  });

  test("has the steps of sign, with a throwaway key in place of the secrets", () => {
    const placeholder = (step) =>
      step.replace(
        /^( +TAURI_SIGNING_PRIVATE_KEY(?:_PASSWORD)?: )\$\{\{ .* \}\}$/gm,
        "$1<the key>",
      );
    const sign = stepsOf(job("sign")).map(placeholder);
    const proofSteps = stepsOf(proof)
      .filter((step) => nameOf(step) !== "Make a throwaway key")
      .map(placeholder);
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
    expect(stepOf("attest", "Attest the six files")).toContain(
      "            linux-sources/${{ needs.linux.outputs.sources_name }}",
    );
    const sums = stepOf("release", "Make SHA256SUMS");
    expect(sums).toContain('"$SOURCES_SHA256" "$SOURCES_NAME" > SHA256SUMS');
    expect(sums).toContain('linux-sources/"$SOURCES_NAME" .');
    const draft = stepOf("release", "Make the draft release");
    expect(draft).toContain(
      'assets=("$DMG_NAME" "$UPDATE_NAME" "$INSTALLER_NAME" "$DEB_NAME" "$APPIMAGE_NAME" "$SOURCES_NAME")',
    );
    expect(draft).toContain(
      "\\`$SOURCES_NAME\\` holds the source of the GPL and LGPL libraries in the AppImage",
    );
  });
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
    expect(conditionOf(job("verify"))).toBe(
      "(needs.sign.result == 'success' || needs.sign_proof.result == 'success') && !cancelled()",
    );
    const builds = [
      "needs.version.result == 'success' && needs.macos.result == 'success' &&",
      "needs.windows.result == 'success' && needs.linux.result == 'success' &&",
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
  // builds pass. A job with no status function in its condition (`sign`,
  // `sign_proof`) runs only when each job of its `needs` passed, as in GitHub.
  const ORDER = ["sign", "sign_proof", "verify", "attest", "release"];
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
  function simulate({ ref, draft, proof, configured = false, fail = [] }) {
    const run = {
      ref,
      inputs: { draft_release: draft, signing_proof: proof },
      result: { version: "success", macos: "success", windows: "success", linux: "success" },
      outputs: { version: { sign: versionSign({ ref, draft, proof, configured }) } },
    };
    for (const name of ORDER) {
      const lines = job(name);
      const needs = /^ {4}needs: \[(.*)\]$/m.exec(lines.join("\n"))?.[1].split(", ") ?? [];
      expect(needs.length, name).toBeGreaterThan(0);
      const condition = conditionOf(lines);
      const implicit = !/cancelled\(\)|always\(\)|success\(\)|failure\(\)/.test(condition);
      const ready = !implicit || needs.every((need) => run.result[need] === "success");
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
      ["sign", "verify", "attest", "release"],
    ],
    ["a tag with no updater", { ref: "refs/tags/v0.1.1", draft: true }, ["attest", "release"]],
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
      ["sign_proof", "verify"],
    ],
    [
      "a proof run from develop",
      { ref: develop, draft: false, proof: true },
      ["sign_proof", "verify"],
    ],
  ])("the jobs of a run: %s", (_, run, expected) => {
    expect(simulate({ proof: false, ...run })).toEqual(expected);
  });

  onBash("a failure of a signing job or of verify stops attest and release", () => {
    const signed = { ref: tag, draft: true, proof: false, configured: true };
    expect(simulate({ ...signed, fail: ["sign"] })).toEqual([]);
    expect(simulate({ ...signed, fail: ["verify"] })).toEqual(["sign"]);
    const proof = { ref: branch, draft: false, proof: true };
    expect(simulate({ ...proof, fail: ["sign_proof"] })).toEqual([]);
    expect(simulate({ ...proof, fail: ["verify"] })).toEqual(["sign_proof"]);
  });

  test("only the known lines read a secret, and nothing reads all secrets", () => {
    const expressions = [...workflow.matchAll(/\$\{\{(.*?)\}\}/g)].map((match) => match[1].trim());
    const withSecrets = expressions.filter((expression) => /\bsecrets\b/.test(expression));
    expect(withSecrets.length).toBeGreaterThan(0);
    for (const expression of withSecrets) {
      expect(expression).toMatch(
        /^secrets\.(?:APPLE_(?:CERTIFICATE|CERTIFICATE_PASSWORD|SIGNING_IDENTITY|ID|PASSWORD|TEAM_ID)(?: != '')?|TAURI_SIGNING_PRIVATE_KEY(?:_PASSWORD)?)$/,
      );
    }
    for (const [name, lines] of jobs) {
      for (const line of lines.filter((one) => /^\s+(?:- )?if:/.test(one))) {
        expect(line, name).not.toMatch(/\bsecrets\b/);
      }
      if (name !== "macos" && name !== "sign") {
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
    }
    const release = job("release").join("\n");
    expect(release).not.toMatch(
      /^ {10}(?:TAG|VERSION): \$\{\{ needs\.macos\.outputs\.(?:tag|version) \}\}/m,
    );
  });

  test("an error line of a job after the builds prints no value of another job", () => {
    for (const name of ["sign", "sign_proof", "verify", "attest", "release"]) {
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

// A syntax check of each script with `bash -n`. Not on Windows: the `bash` of
// the path there can be the stub of WSL.
describe.runIf(process.platform !== "win32")("the scripts", () => {
  test("each run script is valid bash", () => {
    const scripts = runScripts(workflow);
    expect(scripts.length).toBeGreaterThan(20);
    for (const script of scripts) {
      const result = spawnSync("bash", ["-n"], { input: script, encoding: "utf8" });
      expect(result.status, `${result.stderr}\n${script}`).toBe(0);
    }
  });
});
