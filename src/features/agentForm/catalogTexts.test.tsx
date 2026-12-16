// The texts of the built-in catalog that a rule of AGENTS.md requires
// (docs/design-m4.md, section 5.5). The rule "Rules the code must keep" says
// what the help of the preset select says about the allow rules of the
// Claude settings files (docs/design-m3.md, decision 10; PRD 6.4). The text
// lives only in `src-tauri/providers.json`, so this test keeps it there and
// checks that the agent form shows it. A test file may name a provider.

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, test } from "vitest";
import agents from "../../../AGENTS.md?raw";
import catalogSource from "../../../src-tauri/providers.json?raw";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { ProviderTexts } from "../../bindings/ProviderTexts";
import { provider } from "../../state/testing";
import { failOnConsoleErrors, settle } from "../../state/testingDom";
import { BUILT_IN_DEFAULTS } from "../members/agentSettings";
import { emptyAgent } from "../wizard/draft";
import { AgentForm } from "./AgentForm";

failOnConsoleErrors();

afterEach(() => {
  cleanup();
});

/**
 * The text of the old constant `CLAUDE_SETTINGS_HELP` (M3), which moved to
 * the catalog. Issue #370 changed it: the project files load only for a
 * repository that the user trusts.
 */
const SETTINGS_NOTE =
  "Allow rules in your Claude settings also apply. A repository that you trust loads its hooks, CLAUDE.md, skills and output styles, and the allow rules of an untracked .claude/settings.local.json; the allow rules of its .claude/settings.json do not apply unless you also trusted the folder in Claude Code itself.";

type CatalogEntry = { displayName: string; texts: ProviderTexts };

function entry(id: string): CatalogEntry {
  const catalog = JSON.parse(catalogSource) as { providers: Record<string, CatalogEntry> };
  const found = catalog.providers[id];
  if (found === undefined) throw new Error(`no catalog entry ${id}`);
  return found;
}

/** The quoted text of the rule in AGENTS.md, with the Markdown code marks removed. */
function agentsRule(): string {
  const match = /The help of the preset select and the docs say: "(.*?)" \(PRD 6\.4\)/.exec(agents);
  const text = match?.[1];
  if (text === undefined) throw new Error("the rule is not in AGENTS.md");
  return text.replaceAll("`", "");
}

/** The form with its own state. */
function Form(props: { status: ProviderStatus }) {
  const [value, setValue] = useState({
    ...emptyAgent(props.status.id, BUILT_IN_DEFAULTS),
    name: "impl",
  });
  return (
    <AgentForm
      value={value}
      providers={[props.status]}
      repo={null}
      roomHasModerator={false}
      listModels={() => Promise.resolve({ models: [], fromFallback: false })}
      onChange={setValue}
    />
  );
}

describe("the settings note of the Claude Code entry", () => {
  test("the catalog has the exact text of the AGENTS.md rule", () => {
    expect(agentsRule()).toBe(SETTINGS_NOTE);
    expect(entry("claude").texts.settingsNote).toBe(SETTINGS_NOTE);
  });

  test.each(["ask", "edit_worktree"] as const)(
    "the agent form shows it under the preset select for %s",
    async (preset) => {
      const claude = entry("claude");
      const status = provider("claude", { displayName: claude.displayName, texts: claude.texts });
      render(<Form status={status} />);
      await settle();
      const select = screen.getByLabelText("Permission preset") as HTMLSelectElement;
      fireEvent.change(select, { target: { value: preset } });
      await settle();
      expect(select.value).toBe(preset);
      const hint = document.getElementById(select.getAttribute("aria-describedby") ?? "");
      expect(hint?.textContent).toContain(SETTINGS_NOTE);
    },
  );
});
