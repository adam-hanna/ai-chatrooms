// Texts of the core, as the UI shows them (issue #147).
//
// The texts of the core can hold a home directory, and with it the name of
// the user account: for example an error that names the configured path of a
// CLI. The UI shows each such text with the home directory as `~`, so that a
// screenshot does not show the name. The core is meant to send safe texts.
// This is a second line of defence.
//
// - `errorText` gives the text of an error of the core (`CoreError`,
//   `MemberError`). Each part of the UI that shows such a text calls it.
// - `shortenHome` gives a path of the core (`ProviderInstall.path`).
// - The reducer gives the text of an `error` activity (`member://activity`,
//   a driver error) through `shortenHomePaths` (`ACTIVITY_TEXT_SOURCE` in
//   src/state/reducer.ts). The text of the agent stays as it is.
// - `errorKey` gives a React key for an error. It is not shown.
//
// A guard test (src/state/testGuards.test.ts) fails when the app reads
// `message` outside this file and src/core/errors.ts, or `install.path`
// outside a call of `shortenHome`.

/** The text of an error of the core, with each home directory as `~`. */
export function errorText(error: { readonly message: string }): string {
  return shortenHomePaths(error.message);
}

/**
 * A key that changes when the error changes (its kind or its full text), for
 * a React key. Do not show it: it holds the text as it came from the core.
 */
export function errorKey(error: { readonly kind: string; readonly message: string }): string {
  return `${error.kind}\u0000${error.message}`;
}

/**
 * Replaces the home directory at the start of a path with `~`. It is
 * `shortenHomePaths` on one path, so that the two cannot disagree.
 */
export function shortenHome(path: string): string {
  return shortenHomePaths(path);
}

// A home directory in a text: `/Users/<name>`, `/home/<name>` or
// `C:\Users\<name>`, also on another volume of macOS
// (`/Volumes/<volume>/Users/<name>`, `/System/Volumes/<volume>/Users/<name>`;
// a volume name can hold spaces). It starts after the start of the text or
// after a character that cannot be in a path name (so also after `file://`, a
// bracket, a comma or an angle bracket), and not after a letter, a digit, `.`,
// `~` or `-`. The account name ends at a character that cannot be in it (also
// `=` and `&`, which start the value of a query).
//
// Each form has a list of folders of the system that are not the home of a
// user (`NOT_A_HOME`): `/Users/Shared` and `/Users/Deleted Users` (macOS),
// `/home/linuxbrew` (Homebrew on Linux), and `C:\Users\Public`, `Default`, `Default User` and `All Users`
// (Windows). A name that only starts with one of them is a home:
// `/Users/Shared-zed` is one. The list belongs to the form of the path, so it
// needs no guess of the platform (issue #168).
//
// Windows ignores the letter case of a path. The Windows form thus ignores
// the case of `Users` and of each folder of its list: `c:\users\public` is
// not a home, and `C:\USERS\name` is one (issue #191).
//
// Not found (rare): a home path right after a letter (`-C/Users/name` in an
// argument of git), other cases of `/Users` (`/users`, `/USERS`: `/users/42`
// is also a web route), slashes with a backslash before them (JSON), and a
// name with a curly apostrophe stops at the next space.
//
// Changed but not a home (rare): a web route that starts with `/home/` after
// a space, for example `GET /home/dashboard`. Only the core knows the real
// home directory; the text alone cannot tell the route from an account with
// that name.
const NAME_CHAR = String.raw`[^/\\\s"'\`()[\]{}<>,;:|=&]`;
const NOT_A_HOME = {
  mac: ["Shared", "Deleted Users"],
  linux: ["linuxbrew"],
  windows: ["Public", "Default", "All Users"],
} as const;

/** The account name of a home, with no folder of `notAHome`. */
function name(notAHome: readonly string[]): string {
  const folders = notAHome.join("|");
  return String.raw`(?!(?:${folders})(?:[/\\]|[.?!…]*(?!${NAME_CHAR})))${NAME_CHAR}+`;
}

const HOME_IN_TEXT = [
  new RegExp(
    String.raw`(^|[^\w.~-])(?:(?:\/System)?\/Volumes\/[^/\n]+)?\/Users\/(${name(NOT_A_HOME.mac)})`,
    "g",
  ),
  new RegExp(String.raw`(^|[^\w.~-])\/home\/(${name(NOT_A_HOME.linux)})`, "g"),
  new RegExp(String.raw`(^|[^\w.~-])[A-Za-z]:\\Users\\(${name(NOT_A_HOME.windows)})`, "gi"),
];

/**
 * Replaces each home directory in a text of the core with `~`, as
 * `shortenHome` does for a path. The punctuation at the end of a sentence
 * after the account name stays (`.`, `?`, `!`, `…`).
 */
export function shortenHomePaths(text: string): string {
  let result = text;
  for (const pattern of HOME_IN_TEXT) {
    result = result.replace(pattern, (_match, before: string, name: string) => {
      const stops = /[.?!…]+$/.exec(name)?.[0] ?? "";
      return `${before}~${stops}`;
    });
  }
  return result;
}
