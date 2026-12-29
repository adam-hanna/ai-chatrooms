import { describe, expect, test } from "vitest";
import { errorText, shortenHome, shortenHomePaths } from "./coreText";
import { CoreError } from "./errors";

describe("errorText", () => {
  test("the text of a core error has each home directory as ~ (issue #147)", () => {
    expect(errorText(new CoreError("io", "cannot read /Users/someone/.config/x"))).toBe(
      "cannot read ~/.config/x",
    );
    expect(errorText({ message: "the configured path /home/someone/bin/cli is missing." })).toBe(
      "the configured path ~/bin/cli is missing.",
    );
    expect(errorText(new CoreError("unavailable", "the hub stopped"))).toBe("the hub stopped");
    expect(errorText(new CoreError("internal", ""))).toBe("");
  });
});

describe("home directories", () => {
  test("each home directory in a text becomes ~", () => {
    expect(
      shortenHomePaths(
        'the configured path /Users/someone/bin/cli of A is "/home/other/x" (C:\\Users\\third\\y)',
      ),
    ).toBe('the configured path ~/bin/cli of A is "~/x" (~\\y)');
    expect(shortenHomePaths("/Users/someone")).toBe("~");
    expect(shortenHomePaths("path=/home/someone/a:b")).toBe("path=~/a:b");
    // Not a home directory: a path that only holds the word, or a URL.
    expect(shortenHomePaths("/opt/Users/someone/x and a/home/b")).toBe(
      "/opt/Users/someone/x and a/home/b",
    );
    expect(shortenHomePaths("no path here")).toBe("no path here");
    // Two macOS paths in one text: each one changes.
    expect(shortenHomePaths("/Users/one/a and /Users/two/b")).toBe("~/a and ~/b");
    // A URL, brackets, a comma, angle brackets and braces.
    expect(shortenHomePaths("file:///Users/someone/x")).toBe("file://~/x");
    expect(shortenHomePaths("[/Users/someone/x]")).toBe("[~/x]");
    expect(shortenHomePaths("a,/Users/someone/x")).toBe("a,~/x");
    expect(shortenHomePaths("</Users/someone/x>")).toBe("<~/x>");
    expect(shortenHomePaths("{/home/someone/x}")).toBe("{~/x}");
    // A full stop after the account name stays.
    expect(shortenHomePaths("at /Users/someone.")).toBe("at ~.");
    expect(shortenHomePaths("at /Users/someone/x.")).toBe("at ~/x.");
    // The other punctuation of the end of a sentence also stays (issue #137).
    expect(shortenHomePaths("Not found: /Users/someone?")).toBe("Not found: ~?");
    expect(shortenHomePaths("Not found: /Users/someone!")).toBe("Not found: ~!");
    expect(shortenHomePaths("at /Users/someone…")).toBe("at ~…");
    // A closing character right after the account name (issue #137).
    expect(shortenHomePaths("(/Users/someone)")).toBe("(~)");
    expect(shortenHomePaths("[/Users/someone]")).toBe("[~]");
    expect(shortenHomePaths('"/Users/someone",')).toBe('"~",');
    expect(shortenHomePaths("{/home/someone}")).toBe("{~}");
    expect(shortenHomePaths("</home/someone>")).toBe("<~>");
    // The value of a query is not a part of the account name.
    expect(shortenHomePaths("/home/someone=1&b")).toBe("~=1&b");
    expect(shortenHomePaths("/home/someone&b")).toBe("~&b");
    // /Users/Shared is not a home.
    expect(shortenHomePaths("/Users/Shared/tool")).toBe("/Users/Shared/tool");
    expect(shortenHomePaths("/Users/Shared")).toBe("/Users/Shared");
    expect(shortenHomePaths("/Users/Sharedname/x")).toBe("~/x");
    // A name that starts with Shared is a home (review of PR #146).
    expect(shortenHomePaths("/Users/Shared-zed/x")).toBe("~/x");
    expect(shortenHomePaths("/Users/Shared.zed/x")).toBe("~/x");
    expect(shortenHomePaths("Saved in /Users/Shared.")).toBe("Saved in /Users/Shared.");
    // Other folders of the system are not a home (issue #168), but a name
    // that only starts with one is.
    expect(shortenHomePaths("/home/linuxbrew/.linuxbrew/bin/codex")).toBe(
      "/home/linuxbrew/.linuxbrew/bin/codex",
    );
    expect(shortenHomePaths("at /home/linuxbrew.")).toBe("at /home/linuxbrew.");
    expect(shortenHomePaths("/home/linuxbrewer/x")).toBe("~/x");
    // macOS keeps the home of a deleted account in /Users/Deleted Users
    // (issue #179). An account with the name `Deleted` is a home.
    expect(shortenHomePaths("/Users/Deleted Users/x")).toBe("/Users/Deleted Users/x");
    expect(shortenHomePaths("at /Users/Deleted Users.")).toBe("at /Users/Deleted Users.");
    expect(shortenHomePaths("/Users/Deleted/x")).toBe("~/x");
    expect(shortenHomePaths("C:\\Users\\Public\\tool.exe")).toBe("C:\\Users\\Public\\tool.exe");
    expect(shortenHomePaths("C:\\Users\\Default\\x")).toBe("C:\\Users\\Default\\x");
    expect(shortenHomePaths("C:\\Users\\Default User\\x")).toBe("C:\\Users\\Default User\\x");
    expect(shortenHomePaths("C:\\Users\\All Users\\x")).toBe("C:\\Users\\All Users\\x");
    expect(shortenHomePaths("C:\\Users\\Publican\\x")).toBe("~\\x");
    expect(shortenHomePaths("C:\\Users\\All\\x")).toBe("~\\x");
    // Windows ignores the letter case of a path (issue #191): each folder of
    // the list in another case is not a home either, and `Users` in another
    // case still names the folder of the homes.
    for (const folder of [
      "public",
      "PUBLIC",
      "default",
      "DEFAULT USER",
      "all users",
      "All USERS",
    ]) {
      expect(shortenHomePaths(`C:\\Users\\${folder}\\x`)).toBe(`C:\\Users\\${folder}\\x`);
      expect(shortenHomePaths(`c:\\users\\${folder}\\x`)).toBe(`c:\\users\\${folder}\\x`);
    }
    expect(shortenHomePaths("at C:\\Users\\public.")).toBe("at C:\\Users\\public.");
    expect(shortenHomePaths("c:\\users\\someone\\x")).toBe("~\\x");
    expect(shortenHomePaths("C:\\USERS\\someone\\x")).toBe("~\\x");
    expect(shortenHomePaths("C:\\Users\\publican\\x")).toBe("~\\x");
    expect(shortenHomePaths("d:\\users\\all\\x")).toBe("~\\x");
    // Each list belongs to its form: `Public` under `/home` is a home.
    expect(shortenHomePaths("/home/Public/x /Users/linuxbrew/y")).toBe("~/x ~/y");
    // A web route is not a home: only `/Users` with a capital letter is one.
    expect(shortenHomePaths("GET /users/42 failed")).toBe("GET /users/42 failed");
    expect(shortenHomePaths("Request to /users/me failed: 401")).toBe(
      "Request to /users/me failed: 401",
    );
    // A home on another volume, also with a space in the name of the volume.
    expect(shortenHomePaths("/Volumes/Data/Users/someone/x")).toBe("~/x");
    expect(shortenHomePaths("/Volumes/Macintosh HD/Users/someone/x")).toBe("~/x");
    expect(shortenHomePaths("/System/Volumes/Data/Users/someone/x")).toBe("~/x");
    // An account name with a dot in it.
    expect(shortenHomePaths("/Users/first.last/x")).toBe("~/x");
    // Not after a letter, a digit, a dot, a tilde or a hyphen.
    expect(shortenHomePaths("x/Users/a ./Users/b ~/Users/c -/Users/d")).toBe(
      "x/Users/a ./Users/b ~/Users/c -/Users/d",
    );
  });

  test("the home directory at the start of a path becomes ~", () => {
    expect(shortenHome("/Users/someone/.local/bin/cli")).toBe("~/.local/bin/cli");
    expect(shortenHome("/home/someone/bin/cli")).toBe("~/bin/cli");
    expect(shortenHome("/Users/someone")).toBe("~");
    expect(shortenHome("C:\\Users\\someone\\bin\\cli.exe")).toBe("~\\bin\\cli.exe");
    expect(shortenHome("/usr/local/bin/cli")).toBe("/usr/local/bin/cli");
    expect(shortenHome("/opt/Users/someone/cli")).toBe("/opt/Users/someone/cli");
    expect(shortenHome("/Users/Shared/cli")).toBe("/Users/Shared/cli");
    expect(shortenHome("/users/someone/cli")).toBe("/users/someone/cli");
    expect(shortenHome("/Volumes/Data/Users/someone/cli")).toBe("~/cli");
  });

  test("shortenHome and shortenHomePaths agree on each path (review of PR #146)", () => {
    const paths = [
      "/Users/someone/bin/cli",
      "/Users/someone",
      "/Users/Shared/cli",
      "/Users/Shared-zed/cli",
      "/Users/Shared.zed/cli",
      "/Users/Deleted Users/cli",
      "/home/someone/bin/cli",
      "C:\\Users\\someone\\bin\\cli.exe",
      "/Volumes/Macintosh HD/Users/someone/cli",
      "/System/Volumes/Data/Users/someone/cli",
      "/users/someone/cli",
      "/opt/Users/someone/cli",
      "/usr/local/bin/cli",
    ];
    for (const path of paths) {
      expect(shortenHome(path), path).toBe(shortenHomePaths(path));
    }
  });
});
