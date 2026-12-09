// The New room wizard (PRD F1; docs/design-m2.md, sections 10 and 11.5).
// M2 wave 0 (#213) gives the contract only.

import type { NewRoom } from "../../bindings/NewRoom";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import type { TemplateSummary } from "../../bindings/TemplateSummary";
import type { WizardApi } from "./api";

export type WizardProps = {
  providers: ProviderStatus[];
  templates: TemplateSummary[];
  api: WizardApi;
  onCreate: (spec: NewRoom) => Promise<void>;
  onCancel: () => void;
};

export function Wizard(_props: WizardProps) {
  return <p>The New room wizard is not built yet.</p>;
}
