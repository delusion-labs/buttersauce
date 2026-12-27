import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { resolve } from "node:path";
// @ts-expect-error type error without @types/node package
import process from "node:process";
const host = process.env.TAURI_DEV_HOST;

export default defineConfig(() => ({
  plugins: [react()],
  // Relative asset URLs — absolute `/assets/...` blanks under Tauri custom protocol.
  base: "./",
  clearScreen: false,
  build: {
    rollupOptions: {
      input: {
        main: resolve(import.meta.dirname, "index.html"),
        sky: resolve(import.meta.dirname, "sky.html"),
        camera: resolve(import.meta.dirname, "camera.html"),
        research: resolve(import.meta.dirname, "research.html"),
        activity: resolve(import.meta.dirname, "activity.html"),
        map: resolve(import.meta.dirname, "map.html"),
        diff: resolve(import.meta.dirname, "diff.html"),
        lab: resolve(import.meta.dirname, "lab.html"),
        life: resolve(import.meta.dirname, "life.html"),
        memory: resolve(import.meta.dirname, "memory.html"),
      },
    },
  },
  server: {
    port: 1420,
    strictPort: true,
    host: host || "127.0.0.1",
    hmr: host
      ? {
        protocol: "ws",
        host,
        port: 1421,
      }
      : undefined,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
}));
