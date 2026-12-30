// The call of the folder browser of the wizard on the phone
// (docs/design-phone.md, section 15; phone issue 3.3). `list_folders` is a
// read that a phone can call. The wizard takes this object as a prop, so that
// a test gives a fake.

import type { FolderPage } from "../../bindings/FolderPage";
import type { FolderQuery } from "../../bindings/FolderQuery";
import { listFolders } from "../../core/commands";

export type FolderApi = {
  /** The folders of one folder, or the roots (`path: null`). Rejects with a `CoreError`. */
  listFolders: (query: FolderQuery) => Promise<FolderPage>;
};

export const folderApi: FolderApi = { listFolders };
