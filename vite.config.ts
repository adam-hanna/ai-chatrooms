import { relative, resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { normalizePath, type Plugin, type Rolldown } from "vite";
import { defineConfig } from "vitest/config";
import {
  exchangedModules,
  forbiddenModulesIn,
  PHONE_BROWSER_MODE,
  PHONE_MODE,
  PHONE_OUT_DIR,
} from "./src/phone/modules.ts";

// `pnpm dev:app` (scripts/tauri-dev.mjs) sets this variable to a free port, so
// that two worktrees can run the app at the same time. `pnpm tauri dev` uses
// 1420, the port in `devUrl` and `devCsp` in src-tauri/tauri.conf.json.
const DEFAULT_DEV_PORT = 1420;

function devPort(value: string | undefined): number {
  const port = Number(value);
  // An empty value gives 0, and Vite would then take a port that Tauri does not
  // know. Use the default for each value that is not a valid port.
  return Number.isInteger(port) && port > 0 && port < 65536 ? port : DEFAULT_DEV_PORT;
}

const DEV_PORT = devPort(process.env.AICHATROOMS_DEV_PORT);

// The Markdown parse runs in a Web Worker (src/features/markdown/runner.ts),
// and a worker has no `document`. micromark imports
// decode-named-character-reference. The `browser` entry of that package
// (`index.dom.js`) calls `document.createElement` when it loads, so the worker
// fails before it can parse. This resolver replaces that entry with `index.js`,
// which uses a table and no DOM. It applies to each module: in the build, in
// the worker build, and in the dependencies that the dev server bundles.
// `pnpm build` then runs scripts/check-parse-worker.mjs, which loads the built
// worker with no `document`.
const DOM_ENTRY = /[\\/]decode-named-character-reference[\\/]index\.dom\.js$/;

const noDomEntities = {
  name: "no-dom-entities",
  async resolveId(
    this: Rolldown.PluginContext,
    source: string,
    importer: string | undefined,
    options: Parameters<Rolldown.PluginContext["resolve"]>[2],
  ) {
    if (source !== "decode-named-character-reference") {
      return null;
    }
    const resolved = await this.resolve(source, importer, { ...options, skipSelf: true });
    if (resolved === null || !DOM_ENTRY.test(resolved.id)) {
      return resolved;
    }
    return { ...resolved, id: resolved.id.replace(/index\.dom\.js$/, "index.js") };
  },
};

function noDomEntitiesPlugin(): Plugin {
  return { ...noDomEntities, enforce: "pre" };
}

/**
 * The key of a module path for the table: `/` as the separator and lowercase
 * letters, so that a second spelling of one path (the case of a drive letter
 * on Windows, a folder on a file system that ignores case) still matches.
 */
function moduleKey(path: string): string {
  return normalizePath(path).toLowerCase();
}

// One UI, two builds (docs/design-phone.md, section 4.3). The phone build
// takes the phone file of `src/phone/modules.ts` in place of each listed
// desktop file. The phone file itself still gets the desktop file, so that an
// import of the desktop file in it is not an import of itself. A phone file
// imports only types from its desktop file: the output check refuses the
// desktop module in a phone build.
function exchangePlugin(table: Readonly<Record<string, string>>): Plugin {
  let byPath = new Map<string, string>();
  return {
    name: "phone-modules",
    enforce: "pre",
    configResolved(config) {
      byPath = new Map(
        Object.entries(table).map(([from, to]) => [
          moduleKey(resolve(config.root, from)),
          normalizePath(resolve(config.root, to)),
        ]),
      );
    },
    async resolveId(source, importer, options) {
      if (importer === undefined || byPath.size === 0) {
        return null;
      }
      const resolved = await this.resolve(source, importer, { ...options, skipSelf: true });
      if (resolved === null) {
        return null;
      }
      const phone = byPath.get(moduleKey(resolved.id));
      if (phone === undefined || moduleKey(importer) === moduleKey(phone)) {
        return resolved;
      }
      return phone;
    },
  };
}

// The check of the output of each build (phone issue 0.3). It reads the module
// IDs of each chunk, also of the worker, and fails the build on each module
// of `forbiddenModulesIn`: in the desktop build each module of `src/phone/`,
// in a phone build each desktop module that it did not exchange, and in the
// phone build also the fake core of `src/phone/dev/`. `pnpm build`,
// `pnpm bundle` and `pnpm build:phone` run it, and so does CI.
function outputCheckPlugin(mode: string): Plugin {
  let root = process.cwd();
  return {
    name: "output-check",
    configResolved(config) {
      root = config.root;
    },
    generateBundle(_options, bundle) {
      for (const output of Object.values(bundle)) {
        if (output.type !== "chunk") {
          continue;
        }
        const paths = output.moduleIds.map((id) => normalizePath(relative(root, id)));
        const found = forbiddenModulesIn(paths, mode);
        if (found.length > 0) {
          this.error(
            `the chunk ${output.fileName} of the mode "${mode}" holds modules that this build must not hold: ${found.join(", ")}`,
          );
        }
      }
    },
  };
}

export default defineConfig(({ mode }) => {
  const phone = mode === PHONE_MODE || mode === PHONE_BROWSER_MODE;
  // The phone builds take the phone files. Each build checks its output.
  const formPlugins = (): Plugin[] => [
    ...(phone ? [exchangePlugin(exchangedModules(mode))] : []),
    outputCheckPlugin(mode),
  ];
  return {
    plugins: [react(), noDomEntitiesPlugin(), ...formPlugins()],
    // The phone build writes into its own folder, never into `dist/`, the
    // folder of the desktop app (`frontendDist` in src-tauri/tauri.conf.json).
    ...(mode === PHONE_MODE ? { build: { outDir: PHONE_OUT_DIR } } : {}),
    worker: {
      plugins: () => [noDomEntitiesPlugin(), ...formPlugins()],
    },
    optimizeDeps: {
      rolldownOptions: { plugins: [noDomEntities] },
    },
    // Keep the Rust compiler output visible in `pnpm tauri dev`.
    clearScreen: false,
    server: phone
      ? {
          // `pnpm dev:phone`: a browser opens the page, not Tauri, so any free
          // port is good.
          port: DEV_PORT + 100,
          strictPort: false,
          watch: {
            ignored: ["**/src-tauri/**", "**/.dev-data/**", "**/mobile/**"],
          },
        }
      : {
          port: DEV_PORT,
          // Tauri loads the UI from exactly this port. Fail instead of moving.
          strictPort: true,
          watch: {
            ignored: ["**/src-tauri/**", "**/.dev-data/**"],
          },
        },
    test: {
      environment: "jsdom",
      // The tests of the release scripts (`scripts/*.test.mjs`) run in Node
      // (`@vitest-environment node` at the top of each file).
      include: ["src/**/*.test.{ts,tsx}", "scripts/**/*.test.mjs"],
      // After each test of each file: no fake timers stay on (src/state/testTimers.ts).
      setupFiles: ["src/testSetup.ts"],
      // Vitest gives an empty text for a CSS import, also with `?raw`. The style
      // test of the safety badge reads this file as text. No `$`: the module ID
      // ends with `?raw`. The layout test of the app (src/App.layout.test.tsx,
      // issue #440) reads each CSS file with `?raw`: only that import gets the
      // text, so jsdom still gets no CSS from the imports of the components.
      css: { include: [/PresetWarningBadge\.css/, /\.css\?raw$/] },
    },
  };
});
