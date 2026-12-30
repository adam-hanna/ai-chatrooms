// The way of the UI to the core (docs/design-phone.md, section 4.3). This is
// the only file of the desktop build that imports `@tauri-apps/api`: the
// commands (`commands.ts`), the events (`events.ts`) and the agent view
// (`features/agentView/api.ts`) go through it. A source test refuses an import
// of Tauri in each other file (`transport.test.ts`).
//
// The phone build exchanges this module for `src/phone/core/transport.ts`, and
// the phone build in a browser for `src/phone/dev/transport.ts` (the list is in
// `src/phone/modules.ts`). Each of them exports the same names with the same
// types.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** The arguments of a command, by their camelCase names. */
export type InvokeArgs = Record<string, unknown>;

/** Removes the listener of a `listen` call. */
export type UnlistenFn = () => void;

export type Transport = {
  /** Calls a command of the core. Rejects with the error value of the core. */
  call<T>(command: string, args: InvokeArgs): Promise<T>;
  /** Listens to an event of the core. Resolves when the listener exists. */
  listen(event: string, handler: (payload: unknown) => void): Promise<UnlistenFn>;
};

/** The desktop: the commands and the events of Tauri in this window. */
export const transport: Transport = {
  call: <T>(command: string, args: InvokeArgs) => invoke<T>(command, args),
  listen: (event, handler) =>
    listen<unknown>(event, (message) => {
      handler(message.payload);
    }),
};
