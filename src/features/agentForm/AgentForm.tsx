// The agent form of the wizard and of Add agent (PRD 11.6;
// docs/design-m2.md, sections 10 and 11.5). M2 wave 0 (#213) gives the
// contract only.

import type { CatchUp } from "../../bindings/CatchUp";
import type { ModelOption } from "../../bindings/ModelOption";
import type { NewAgent } from "../../bindings/NewAgent";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { RepoInfo } from "../../bindings/RepoInfo";

export type AgentFormProps = {
  value: NewAgent;
  providers: ProviderStatus[];
  repo: RepoInfo | null;
  /** The toggle asks before it moves the role. */
  roomHasModerator: boolean;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOption[]>;
  /** Add agent only. */
  catchUp?: { value: CatchUp; moderatorPresent: boolean; onChange: (c: CatchUp) => void };
  onChange: (value: NewAgent) => void;
};

export function AgentForm(_props: AgentFormProps) {
  return <p>The agent form is not built yet.</p>;
}
