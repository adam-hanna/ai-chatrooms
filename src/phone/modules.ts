// The list of exchanged modules (docs/design-phone.md, section 4.3). One UI,
// two builds: the phone build takes the phone file in place of each desktop
// file of `PHONE_MODULES`. `vite.config.ts` reads this file, and
// `modules.test.ts` compares the list with the files.
//
// This file is data for the build and for the tests. It imports nothing, so
// that both the Vite configuration (Node) and the app can read it.

/** The Vite mode of the phone build (`pnpm build:phone`). */
export const PHONE_MODE = "phone";

/** The Vite mode of the phone build in a browser, with the fake core (`pnpm dev:phone`). */
export const PHONE_BROWSER_MODE = "phone-browser";

/**
 * Each desktop module and its phone module, as paths from the root of the
 * repository. A phone module has the path of its desktop module under
 * `src/phone/`, and it exports the same names with the same types.
 */
export const PHONE_MODULES: Readonly<Record<string, string>> = {
  "src/boot.tsx": "src/phone/boot.tsx",
  "src/core/platform.ts": "src/phone/core/platform.ts",
  "src/core/transport.ts": "src/phone/core/transport.ts",
  "src/features/remote/entry.tsx": "src/phone/features/remote/entry.tsx",
};

/**
 * In a browser there is no phone Rust: the transport is the fake core with
 * recorded data (design 21.2). These entries replace those of `PHONE_MODULES`.
 */
export const PHONE_BROWSER_MODULES: Readonly<Record<string, string>> = {
  "src/core/transport.ts": "src/phone/dev/transport.ts",
};

/** The exchanged modules of a Vite mode. Empty for the desktop and the tests. */
export function exchangedModules(mode: string): Readonly<Record<string, string>> {
  if (mode === PHONE_MODE) {
    return PHONE_MODULES;
  }
  if (mode === PHONE_BROWSER_MODE) {
    return { ...PHONE_MODULES, ...PHONE_BROWSER_MODULES };
  }
  return {};
}

/** The output folder of the phone build, from the root of the repository (`pnpm build:phone`). */
export const PHONE_OUT_DIR = "mobile/dist";

/**
 * A path from the root of the repository in the folder `src/phone/`, with
 * either separator and any case of letters (a file system of macOS or Windows
 * finds `src/Phone/` too).
 */
const PHONE_FOLDER = /^src[\\/]phone[\\/]/i;

/** The same for the fake core and its data, `src/phone/dev/`. */
const PHONE_DEV_FOLDER = /^src[\\/]phone[\\/]dev[\\/]/i;

/** A path with `/` and lowercase letters, to compare two spellings of one path. */
function pathKey(path: string): string {
  return path.replace(/\\/g, "/").toLowerCase();
}

/**
 * The modules that the output of a build of `mode` must not hold. `moduleIds`
 * are paths from the root of the repository. Each build fails when one is
 * there (`vite.config.ts`):
 *
 * - The desktop: each module of `src/phone/`.
 * - The phone builds: each desktop module of their list, because the build
 *   did not exchange it. The phone build (not the browser) also refuses each
 *   module of `src/phone/dev/`, the fake core and its invented data.
 */
export function forbiddenModulesIn(moduleIds: readonly string[], mode: string): string[] {
  const table = exchangedModules(mode);
  const desktop = new Set(Object.keys(table).map(pathKey));
  if (desktop.size === 0) {
    return moduleIds.filter((id) => PHONE_FOLDER.test(id));
  }
  return moduleIds.filter(
    (id) => desktop.has(pathKey(id)) || (mode === PHONE_MODE && PHONE_DEV_FOLDER.test(id)),
  );
}
