// The platform of the phone build (docs/design-phone.md, sections 4.3 and 5).
// The phone build takes this module in place of `src/core/platform.ts`.

import surfaceData from "../../bindings/RemoteSurface.json";
import type { SurfaceView } from "../../bindings/SurfaceView";
import type { Platform } from "../../core/platform";

export type { Form, Platform } from "../../core/platform";

/** The surface of the phone. The JSON has the same shape as `SurfaceView`. */
export const SURFACE = surfaceData as SurfaceView;

/** The commands that a phone can call. Each other command is desktop only. */
const PHONE_COMMANDS = new Set(
  SURFACE.commands.filter((command) => command.phone).map((command) => command.name),
);

export const platform: Platform = {
  form: "phone",
  surface: SURFACE,
  canRun: (command) => PHONE_COMMANDS.has(command),
};
