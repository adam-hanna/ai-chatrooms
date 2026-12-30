import { relative, resolve } from "node:path";
import react from "@vitejs/plugin-react";
import { normalizePath, type Plugin, type Rolldown } from "vite";
import { defineConfig } from "vitest/config";
import {
  exchangedModules,
  PHONE_BROWSER_MODE,
  PHONE_MODE,
  phoneModulesIn,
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

// One UI, two builds (docs/design-phone.md, section 4.3). The phone build
// takes the phone file of `src/phone/modules.ts` in place of each listed
// desktop file. Only the importer that is the phone file itself still gets
// the desktop file, so that a phone file can import from it.
function exchangePlugin(table: Readonly<Record<string, string>>): Plugin {
  let byPath = new Map<string, string>();
  return {
    name: "phone-modules",
    enforce: "pre",
    configResolved(config) {
      byPath = new Map(
        Object.entries(table).map(([from, to]) => [
          normalizePath(resolve(config.root, from)),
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
      const phone = byPath.get(normalizePath(resolved.id));
      if (phone === undefined || normalizePath(importer) === phone) {
        return resolved;
      }
      return phone;
    },
  };
}

// The desktop build holds no code of `src/phone/` (phone issue 0.3). This
// check reads the module IDs of each chunk of the output, also of the worker,
// and fails the build when one is in `src/phone/`. `pnpm build` and
// `pnpm bundle` run it, and so does CI.
function desktopOnlyPlugin(): Plugin {
  let root = process.cwd();
  return {
    name: "desktop-holds-no-phone-code",
    configResolved(config) {
      root = config.root;
    },
    generateBundle(_options, bundle) {
      for (const output of Object.values(bundle)) {
        if (output.type !== "chunk") {
          continue;
        }
        const paths = output.moduleIds.map((id) => normalizePath(relative(root, id)));
        const found = phoneModulesIn(paths);
        if (found.length > 0) {
          this.error(
            `the desktop chunk ${output.fileName} holds code of src/phone/: ${found.join(", ")}`,
          );
        }
      }
    },
  };
}

export default defineConfig(({ mode }) => {
  const phone = mode === PHONE_MODE || mode === PHONE_BROWSER_MODE;
  // The desktop build checks its output. The phone builds take the phone files.
  const formPlugins = (): Plugin[] =>
    phone ? [exchangePlugin(exchangedModules(mode))] : [desktopOnlyPlugin()];
  return {
    plugins: [react(), noDomEntitiesPlugin(), ...formPlugins()],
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
      include: ["src/**/*.test.{ts,tsx}"],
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
