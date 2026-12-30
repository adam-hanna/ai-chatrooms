// The transport of the phone app (docs/design-phone.md, sections 4.3 and 6).
// The phone build takes this module in place of `src/core/transport.ts`.
//
// The phone Rust (issue 3.1) sends each call to the computer with its command
// `remote_call`, and gives each event of the computer to this webview with the
// same name and the same payload as the desktop core does.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { InvokeArgs, Transport } from "../../core/transport";

export type { InvokeArgs, Transport, UnlistenFn } from "../../core/transport";

export const transport: Transport = {
  call: <T>(command: string, args: InvokeArgs) => invoke<T>("remote_call", { command, args }),
  listen: (event, handler) =>
    listen<unknown>(event, (message) => {
      handler(message.payload);
    }),
};
