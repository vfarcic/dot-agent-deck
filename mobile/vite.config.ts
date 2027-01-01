import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    // The desktop app's dev server has 1420.
    port: 1430,
    strictPort: true,
    // Set by the Tauri CLI when a phone has to reach this server.
    host: process.env.TAURI_DEV_HOST || false,
    // This directory and the one file imported from outside it. A phone reaches
    // this server over the network, so nothing else in the repository may be read.
    fs: {
      allow: [".", "../assets/brand/logo.svg"].map((path) =>
        fileURLToPath(new URL(path, import.meta.url)),
      ),
    },
  },
  build: {
    // Tauri's default minimum is iOS 14. Android's web view updates itself.
    target: ["safari14", "chrome105"],
    sourcemap: Boolean(process.env.TAURI_ENV_DEBUG),
  },
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.tsx", "scripts/**/*.test.mjs", "*.test.mjs"],
    reporters: process.env.CI ? ["default", "junit"] : ["default"],
    outputFile: { junit: "junit/vitest.xml" },
    // As in desktop/vite.config.ts: a loaded box needs more than 5s.
    testTimeout: 30_000,
  },
});
