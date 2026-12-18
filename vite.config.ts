import { defineConfig } from "vite";

// https://vite.dev/config/
export default defineConfig(async () => ({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    // HMR: frontend edits hot-reload inside the Tauri window during
    // `npm run tauri dev` without rebuilding the Rust app.
    hmr: {
      protocol: "ws",
      host: "127.0.0.1",
      port: 1420,
    },
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
}));
