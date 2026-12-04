import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// `pnpm dev:app` (scripts/tauri-dev.mjs) sets this variable to a free port, so
// that two worktrees can run the app at the same time. `pnpm tauri dev` uses
// 1420, the port in `devUrl` and `devCsp` in src-tauri/tauri.conf.json.
const DEFAULT_DEV_PORT = 1420;

function devPort(value: string | undefined): number {
  const port = Number(value);
  // An empty value gives 0, and Vite would then take a port that Tauri does not
  // know. Use the default for each value that is not a valid port.
  return Number.isInteger(port) && port > 0 && port < 65536 ? port : DEFAULT_DEV_PORT;
}

const DEV_PORT = devPort(process.env.AICHATROOMS_DEV_PORT);

export default defineConfig({
  plugins: [react()],
  // Keep the Rust compiler output visible in `pnpm tauri dev`.
  clearScreen: false,
  server: {
    port: DEV_PORT,
    // Tauri loads the UI from exactly this port. Fail instead of moving.
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**", "**/.dev-data/**"],
    },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
    // After each test of each file: no fake timers stay on (src/state/testTimers.ts).
    setupFiles: ["src/testSetup.ts"],
    // Vitest gives an empty text for a CSS import, also with `?raw`. The style
    // test of the safety badge reads this file as text. No `$`: the module ID
    // ends with `?raw`.
    css: { include: [/PresetWarningBadge\.css/] },
  },
});
