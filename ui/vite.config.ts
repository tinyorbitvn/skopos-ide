import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

/**
 * The web edition (`--mode web`) tries `.web.ts` before Vite's default extensions, so
 * `./edition` resolves to `edition.web.ts` in `ipc/transport/` and `platform/`: its bundle
 * holds the web transport and platform and no Tauri code.
 */
const WEB_EXTENSIONS = [
  ".web.ts",
  ".mjs",
  ".js",
  ".mts",
  ".ts",
  ".jsx",
  ".tsx",
  ".json",
];

export default defineConfig(({ mode }) => {
  const web = mode === "web";
  return {
    plugins: [react()],
    clearScreen: false,
    server: { port: 5173, strictPort: true },
    resolve: web ? { extensions: WEB_EXTENSIONS } : {},
    // Monaco's lazy chunk is far over the default warning, and is meant to be.
    build: {
      outDir: web ? "dist-web" : "dist",
      chunkSizeWarningLimit: 5000,
      // The logo files are never inlined as data URIs, whatever their size.
      assetsInlineLimit: (file) => (file.endsWith(".svg") ? false : undefined),
    },
    worker: { format: "es" },
    test: {
      environment: "jsdom",
      setupFiles: "src/test/setup.ts",
      // Real CSS, so tests can read computed styles, with stable class names.
      css: {
        include: /.+/,
        modules: { classNameStrategy: "non-scoped" },
      },
    },
  };
});
