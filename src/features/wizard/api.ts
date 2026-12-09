// The calls of the New room wizard (docs/design-m2.md, section 11.5). The
// controller gives an object of this type. Each call rejects with a
// `CoreError`.

import type { ModelOption } from "../../bindings/ModelOption";
import type { NewRoom } from "../../bindings/NewRoom";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RoomTemplate } from "../../bindings/RoomTemplate";
import type { TemplateSummary } from "../../bindings/TemplateSummary";

export type WizardApi = {
  inspectRepo: (path: string) => Promise<RepoInfo>;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOption[]>;
  getTemplate: (id: string) => Promise<RoomTemplate>;
  saveTemplate: (name: string, spec: NewRoom, replace: boolean) => Promise<TemplateSummary>;
  deleteTemplate: (id: string) => Promise<void>;
};
