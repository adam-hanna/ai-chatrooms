// The settings group "Providers" (PRD 11.8; docs/design-m4.md, sections 6, 9
// and 14.3). Issue 5.1 builds it: the status, path and source, version,
// login state and route of each provider, Choose CLI and Use automatic, the
// API-key toggle with its warning, and one "Check again" button.

import type { JSX } from "react";
import type { ProviderSettings } from "../../bindings/ProviderSettings";
import type { ProviderStatus } from "../../bindings/ProviderStatus";
import { NotBuiltGroup } from "./NotBuilt";

export type ProvidersGroupProps = {
  statuses: ProviderStatus[];
  settings: ProviderSettings;
  onCheckAgain(): Promise<void>;
  onChooseCli(provider: string): Promise<void>;
  onClearCli(provider: string): Promise<void>;
  onSetApiKeyFallback(provider: string, on: boolean): Promise<void>;
};

export function ProvidersGroup(_props: ProvidersGroupProps): JSX.Element {
  return <NotBuiltGroup title="Providers" />;
}
