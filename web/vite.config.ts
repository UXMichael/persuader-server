import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

const server = "http://localhost:8420";

export default defineConfig({
  plugins: [react()],
  // @uxmichael/glut is used from its source and must share the React of the app.
  resolve: { dedupe: ["react", "react-dom"] },
  clearScreen: false,
  // Small fonts stay files: the CSP allows no fonts in data: addresses.
  build: { assetsInlineLimit: 0, rolldownOptions: { input: ["index.html", "setup.html"] } },
  server: {
    // Fixed: desktop/tauri.conf.json names this address.
    port: 5180,
    strictPort: true,
    fs: { allow: [".."] },
    proxy: { "/api": { target: server, ws: true }, "/auth": server },
  },
  test: { environment: "jsdom" },
});
