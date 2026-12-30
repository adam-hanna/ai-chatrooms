// @vitest-environment node
//
// The Vite configuration keeps its checks (phone issue 0.3): each mode has
// the output check, also in the worker, the phone modes exchange the modules,
// and the phone build writes into its own folder. This file is in the Node
// project of `tsconfig.node.json`, not in that of the app, because it imports
// `vite.config.ts`.

import type { PluginOption, UserConfig } from "vite";
import { describe, expect, test } from "vitest";
import config from "../../vite.config.ts";
import { PHONE_BROWSER_MODE, PHONE_MODE, PHONE_OUT_DIR } from "./modules.ts";

function configOf(mode: string, command: "build" | "serve"): UserConfig {
  if (typeof config !== "function") {
    throw new Error("vite.config.ts does not export a function");
  }
  return config({ mode, command }) as UserConfig;
}

/** The names of the plugins of an option, with nested lists flattened. */
async function names(option: PluginOption | PluginOption[] | undefined): Promise<string[]> {
  const value = await option;
  if (Array.isArray(value)) {
    return (await Promise.all(value.map((item) => names(item)))).flat();
  }
  if (value === null || value === undefined || value === false) {
    return [];
  }
  return "name" in value ? [value.name] : [];
}

describe("the Vite configuration", () => {
  test("each mode checks its output, in the app and in the worker", async () => {
    for (const mode of ["production", "development", PHONE_MODE, PHONE_BROWSER_MODE]) {
      const resolved = configOf(mode, "build");
      expect(await names(resolved.plugins), mode).toContain("output-check");
      const worker = resolved.worker?.plugins;
      expect(typeof worker, mode).toBe("function");
      expect(await names(typeof worker === "function" ? worker() : []), mode).toContain(
        "output-check",
      );
    }
  });

  test("only the phone modes exchange the modules", async () => {
    for (const mode of ["production", "development"]) {
      expect(await names(configOf(mode, "build").plugins), mode).not.toContain("phone-modules");
    }
    for (const mode of [PHONE_MODE, PHONE_BROWSER_MODE]) {
      const resolved = configOf(mode, "serve");
      expect(await names(resolved.plugins), mode).toContain("phone-modules");
      const worker = resolved.worker?.plugins;
      expect(await names(typeof worker === "function" ? worker() : []), mode).toContain(
        "phone-modules",
      );
    }
  });

  test("the phone build writes into its own folder, and the desktop build into dist/", () => {
    expect(configOf(PHONE_MODE, "build").build?.outDir).toBe(PHONE_OUT_DIR);
    expect(PHONE_OUT_DIR).not.toBe("dist");
    expect(configOf("production", "build").build?.outDir).toBeUndefined();
  });
});
