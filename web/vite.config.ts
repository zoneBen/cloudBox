import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// 同时被 Linux 内嵌 Web 与 Tauri 桌面端使用：相对 base + 单 dist 输出
export default defineConfig({
  plugins: [react()],
  base: "./",
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2020",
  },
  server: {
    port: 5173,
    proxy: {
      "/api": "http://127.0.0.1:8787",
    },
  },
});
