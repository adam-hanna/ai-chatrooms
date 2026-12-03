import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  // Keep the Rust compiler output visible in `pnpm tauri dev`.
  clearScreen: false,
  server: {
    // Tauri loads the UI from this port. See `devUrl` and `devCsp` in
    // src-tauri/tauri.conf.json.
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
