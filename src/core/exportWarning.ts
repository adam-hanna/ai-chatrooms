// The warning of a room export (docs/design-m4.md, section 8.2; decision 5).
//
// The Export control (the room actions and the settings group "Data") shows
// this text before the core opens the save panel. The export holds the full
// transcripts of the agents, and they can hold secrets. The same text is in
// `EXPORT_WARNING` of src-tauri/src/export/mod.rs, in the Markdown export and
// in the README section "Export a room". A test checks that the three agree.

/** The text that the Export control shows before the save panel opens. */
export const EXPORT_WARNING =
  "The export holds the full transcripts of the agents: file contents, command output, paths and branch names. It can hold secrets, for example keys in a file that an agent read. Check it before you share it.";
