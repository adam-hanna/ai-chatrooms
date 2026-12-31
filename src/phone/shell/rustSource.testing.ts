// Reads the Rust sources for the tests of the phone shell (phone issue 4.1).
// The phone crate has no ts-rs, so the tests compare the texts, the kinds and
// the field names of the UI with the Rust files themselves.

const SOURCES = import.meta.glob(
  [
    "../../../mobile/src-tauri/src/*.rs",
    "../../../src-tauri/remote/src/client.rs",
    "../../../src-tauri/remote/src/view.rs",
    "../../../src-tauri/src/remote/bridge.rs",
    "../../../src-tauri/src/remote/phones.rs",
    "../../../src-tauri/src/hub/mod.rs",
    "../../../src-tauri/src/state.rs",
    "../../../src-tauri/src/notify/rules.rs",
  ],
  { query: "?raw", import: "default", eager: true },
) as Record<string, string>;

/** The text of a Rust file, by its path from the root of the tree (`mobile/src-tauri/src/lock.rs`). */
export function rustFile(path: string): string {
  const text = SOURCES[`../../../${path}`];
  if (text === undefined) throw new Error(`no Rust file ${path}`);
  return text;
}

/**
 * The value of `pub const <name>: &str = "...";` in `path`, also over more
 * than one line (a `\` at the end of a line, then the spaces of the next line).
 */
export function rustString(path: string, name: string): string {
  const source = rustFile(path);
  const match = new RegExp(`pub const ${name}: &str =\\s*"((?:[^"\\\\]|\\\\[\\s\\S])*)";`).exec(
    source,
  );
  if (match?.[1] === undefined) throw new Error(`no string constant ${name} in ${path}`);
  return match[1].replace(/\\\n\s*/g, "").replace(/\\"/g, '"');
}

/** The names of the fields of `pub struct <name>`, in camelCase (serde `rename_all = "camelCase"`). */
export function rustFields(path: string, name: string): string[] {
  const source = rustFile(path);
  const start = source.indexOf(`pub struct ${name} {`);
  if (start < 0) throw new Error(`no struct ${name} in ${path}`);
  const end = source.indexOf("\n}", start);
  const body = source.slice(start, end);
  return [...body.matchAll(/^\s*pub ([a-z_0-9]+):/gm)].map((match) =>
    (match[1] ?? "").replace(/_([a-z0-9])/g, (_all, letter: string) => letter.toUpperCase()),
  );
}
