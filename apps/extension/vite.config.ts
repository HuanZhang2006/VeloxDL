import fs from "node:fs";
import path from "node:path";
import { defineConfig } from "vitest/config";

function copyManifestPlugin() {
  return {
    name: "velox-copy-manifest",
    closeBundle() {
      const src = path.resolve(__dirname, "manifest.json");
      const dst = path.resolve(__dirname, "dist", "manifest.json");
      fs.mkdirSync(path.dirname(dst), { recursive: true });
      fs.copyFileSync(src, dst);
    },
  };
}

export default defineConfig({
  base: "./",
  publicDir: "public",
  plugins: [copyManifestPlugin()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: {
      input: {
        background: path.resolve(__dirname, "src/background/index.ts"),
        popup: path.resolve(__dirname, "popup.html"),
        options: path.resolve(__dirname, "options.html"),
      },
      output: {
        entryFileNames: "[name].js",
        chunkFileNames: "chunks/[name]-[hash].js",
        assetFileNames: "assets/[name]-[hash][extname]",
      },
    },
  },
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
