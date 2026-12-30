// The warning of a room export (docs/design-m4.md, section 8.2; decision 5;
// docs/design-m5.md, section 12.1).
//
// The Export control (the room actions and the settings group "Data") shows
// this text before the core opens the save panel. The export holds the full
// transcripts and the prompts of the agents, and they can hold secrets. It is
// the view of the human: it also holds messages and reasons that some agents
// could not read. The same text is in
// `EXPORT_WARNING` of src-tauri/src/export/mod.rs, in the Markdown export and
// on the page site/guide/templates-export-delete.md of the documentation site
// ("Export a room"). A test checks that the three agree.

/** The text that the Export control shows before the save panel opens. */
export const EXPORT_WARNING =
  "The export holds the full transcripts of the agents and the prompt of each agent: file contents, command output, paths and branch names. It also holds each message and the reason of each gate decision, also those that other agents could not read: a message that waits or that was refused, and a decision notice. It can hold secrets, for example keys in a file that an agent read. Check it before you share it.";
