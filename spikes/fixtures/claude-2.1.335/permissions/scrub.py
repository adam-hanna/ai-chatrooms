#!/usr/bin/env python3
"""Make a scrubbed fixture from the logs of one `spike-claude-7` run.

Usage: scrub.py <logs dir> <run name> <case name>

Reads `<logs dir>/claude7-<run name>-<time>.{stdout,perm,harness}.jsonl` and
writes `<case name>/` next to this file:

- stdout.jsonl    the stdout lines of the CLI, in order
- stdin.jsonl     the lines that the spike wrote to the CLI (prompts, control
                  responses, control requests)
- requests.jsonl  each permission request with the answer of the spike
- argv.json       the argument lists of the CLI processes

The script replaces text only. It does not parse and write the stdout lines
again, so each line stays as the CLI printed it, apart from the replacements.
Read the result before you commit it. See README.md in this directory.
"""
import glob
import json
import os
import re
import sys

logs, run, case = sys.argv[1:4]
home = os.path.expanduser("~")
user = os.path.basename(home)
host = os.uname().nodename


def scrub(text):
    # The temporary directory of macOS has a part that is specific to the user.
    text = re.sub(r"/private/var/folders/[^/\"\\ ]+/[^/\"\\ ]+/T/", "/private/tmp/", text)
    text = re.sub(r"/var/folders/[^/\"\\ ]+/[^/\"\\ ]+/T/", "/private/tmp/", text)
    # The same path in the name of the transcript directory.
    text = re.sub(r"-private-var-folders-[A-Za-z0-9-]+?-T-agentrooms", "-private-tmp-agentrooms", text)
    text = text.replace(home, "/Users/USER")
    text = re.sub(r'"credential_expires_at":\s*("[^"]*"|\d+)', '"credential_expires_at":"2027-01-01T00:00:00.000Z"', text)
    # The token of a test MCP server in a URL.
    text = re.sub(r"/mcp/[0-9a-f]{64}", "/mcp/TOKEN", text)
    return text


def newest(ext):
    files = sorted(glob.glob(os.path.join(logs, f"claude7-{run}-*.{ext}")))
    if not files:
        sys.exit(f"no log for {run} ({ext})")
    return files[-1]


out = os.path.join(os.path.dirname(os.path.abspath(__file__)), case)
os.makedirs(out, exist_ok=True)

with open(newest("stdout.jsonl")) as f:
    stdout = scrub(f.read())
with open(newest("perm.jsonl")) as f:
    requests = scrub(f.read())

stdin, argv = [], []
with open(newest("harness.jsonl")) as f:
    for line in f:
        entry = json.loads(line)
        if entry["dir"] == "in":
            stdin.append(scrub(entry["line"]))
        elif entry["dir"] == "meta":
            meta = json.loads(entry["line"])
            if "args" in meta:
                argv.append(json.loads(scrub(json.dumps(meta["args"]))))

files = {
    "stdout.jsonl": stdout,
    "stdin.jsonl": "".join(line + "\n" for line in stdin),
    "requests.jsonl": requests,
    "argv.json": json.dumps(argv, indent=1) + "\n",
}
for name, text in files.items():
    for bad in (home, user, host):
        if bad and bad in text:
            sys.exit(f"{case}/{name} still holds personal data: {bad!r}")
    if re.search(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[a-z]{2,}", text):
        sys.exit(f"{case}/{name} holds an e-mail address")
    if not text:
        continue
    with open(os.path.join(out, name), "w") as f:
        f.write(text)
print(f"wrote {out}")
