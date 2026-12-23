/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import path from "node:path";

// Tauri drives the dev server on a fixed port and expects a stable host.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": path.resolve(import.meta.dirname, "src") } },
  clearScreen: false,
  server: { port: 1420, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  // No source maps: Tauri builds every file in dist into the binary.
  // The window loads it from disk, so one larger file costs nothing.
  build: { target: "es2022", sourcemap: false, chunkSizeWarningLimit: 1000 },
  test: { environment: "jsdom", globals: true },
});
