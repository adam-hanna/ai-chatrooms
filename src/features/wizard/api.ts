// The calls of the New room wizard (docs/design-m2.md, section 11.5). The
// controller gives an object of this type. Each call rejects with a
// `CoreError`.

import type { ExportReceipt } from "../../bindings/ExportReceipt";
import type { ModelOptions } from "../../bindings/ModelOptions";
import type { NewRoom } from "../../bindings/NewRoom";
import type { RepoInfo } from "../../bindings/RepoInfo";
import type { RepoTrustInfo } from "../../bindings/RepoTrustInfo";
import type { RoomTemplate } from "../../bindings/RoomTemplate";
import type { TemplateFile } from "../../bindings/TemplateFile";
import type { TemplateSummary } from "../../bindings/TemplateSummary";

export type WizardApi = {
  inspectRepo: (path: string) => Promise<RepoInfo>;
  /** Issue #370: the trust of the settings of the repository. */
  getRepoTrust: (path: string) => Promise<RepoTrustInfo>;
  setRepoTrust: (path: string, trusted: boolean) => Promise<RepoTrustInfo>;
  listModels: (provider: string, refresh: boolean) => Promise<ModelOptions>;
  getTemplate: (id: string) => Promise<RoomTemplate>;
  saveTemplate: (name: string, spec: NewRoom, replace: boolean) => Promise<TemplateSummary>;
  deleteTemplate: (id: string) => Promise<void>;
  /**
   * #665 (docs/design-template-files.md, section 11): the core opens the open
   * panel, reads the file and checks it. `null`: the user cancelled.
   */
  importTemplateFile: () => Promise<TemplateFile | null>;
  /** #665: the core opens the save panel and writes the file. `null`: the user cancelled. */
  exportTemplateFile: (id: string) => Promise<ExportReceipt | null>;
};
