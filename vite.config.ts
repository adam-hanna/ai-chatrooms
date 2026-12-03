import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// `pnpm dev:app` (scripts/tauri-dev.mjs) sets this variable to a free port, so
// that two worktrees can run the app at the same time. `pnpm tauri dev` uses
// 1420, the port in `devUrl` and `devCsp` in src-tauri/tauri.conf.json.
const DEV_PORT = Number(process.env.AICHATROOMS_DEV_PORT ?? "1420");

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
  },
});
