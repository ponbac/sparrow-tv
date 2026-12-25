import path from "path";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// https://vitejs.dev/config/
export default defineConfig({
  base: "/app/",
  plugins: [react()],
  build: {
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("commonjsHelpers")) {
            return "commonjs-runtime";
          }
          return id.includes("/node_modules/mpegts.js/")
            ? "mpegts"
            : undefined;
        },
      },
    },
  },
  test: {
    environment: "node",
    environmentMatchGlobs: [["**/*.test.tsx", "jsdom"]],
    setupFiles: ["./src/test/setup.ts"],
    // Node 25 and later define a localStorage that is undefined without a file,
    // and Vitest 2 keeps it instead of jsdom's.
    poolOptions: { forks: { execArgv: ["--no-experimental-webstorage"] } },
  },
  resolve: {
    alias: {
      // Bundle the audited, repository-patched source entry (including the
      // AC-3 parser fix) instead of the prebuilt UMD bundle.
      "mpegts.js": path.resolve(
        __dirname,
        "./node_modules/mpegts.js/src/mpegts.js",
      ),
    },
  },
});
