import path from "node:path";
import { defineConfig } from "vite";

/**
 * Separate self-contained IIFE build for the Manifest V3 content script
 * so Chrome/Edge can execute `content.js` without ES module chunk imports.
 */
export default defineConfig({
  publicDir: false,
  build: {
    outDir: "dist",
    emptyOutDir: false,
    target: "es2022",
    lib: {
      entry: path.resolve(__dirname, "src/content/index.ts"),
      name: "VeloxDLVideoOverlay",
      formats: ["iife"],
      fileName: () => "content.js",
    },
    rollupOptions: {
      output: {
        inlineDynamicImports: true,
      },
    },
  },
});
