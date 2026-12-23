import { readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const host = process.env.TAURI_DEV_HOST;
const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8"));

// https://vite.dev/config/
export default defineConfig(() => ({
  plugins: [react(), tailwindcss()],
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  // There are no static web assets: everything is imported from src/. Kept off so a public/
  // folder can never be copied into dist/ (and so into the installer) by accident.
  publicDir: false as const,
  build: {
    // One bundle read from disk by the app, not fetched over a network: splitting it would only
    // add requests, so its size isn't worth a warning on every build.
    chunkSizeWarningLimit: 1024,
  },
  resolve: {
    alias: {
      "@": path.resolve(import.meta.dirname, "./src"),
    },
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    // Vite's own list, and the signing key: the dev server hands out any other file in the folder.
    fs: { deny: [".env", ".env.*", "*.{crt,pem}", "**/.git/**", "**/Keys/**", "*.key", "*.key.pub"] },
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      // Session logs are written all the time while WUPI runs; the engine, models and the
      // stable diffusion tools are gigabytes nothing in the page imports.
      ignored: ["**/src-tauri/**", "**/logs/**", "**/Logs/**", "**/engine/**", "**/models/**", "**/Data/**", "**/Saves/**", "**/Backups/**", "**/stable diffusion/**"],
    },
  },
}));
