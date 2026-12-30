// What the build of the UI is, and which commands it can run
// (docs/design-phone.md, sections 4.3 and 14.1). The phone build exchanges
// this module for `src/phone/core/platform.ts` (the list is in
// `src/phone/modules.ts`).
//
// The surface comes from Rust: `pnpm bindings` writes
// `src/bindings/RemoteSurface.json` from the table of the shared crate, so the
// UI and the bridge of the desktop cannot differ.

import surfaceData from "../bindings/RemoteSurface.json";
import type { SurfaceView } from "../bindings/SurfaceView";

/** The form of the UI. `main.tsx` writes it to `data-form` on `<html>`. */
export type Form = "desktop" | "phone";

export type Platform = {
  form: Form;
  /** The rule of each command for a phone, from Rust. */
  surface: SurfaceView;
  /**
   * True when this build can run the command. Do not show the button of a
   * command that gives false.
   */
  canRun(command: string): boolean;
};

/** The surface of the phone. The JSON has the same shape as `SurfaceView`. */
export const SURFACE = surfaceData as SurfaceView;

/** The desktop window runs each command. */
export const platform: Platform = {
  form: "desktop",
  surface: SURFACE,
  canRun: () => true,
};
