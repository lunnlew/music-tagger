import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      "/api": "http://127.0.0.1:8080",
      // 设置页「关于」会拉 /healthz（systemApi.health）；
      // 不代理的话 dev 环境每次打开 /settings 都是一条 404 控制台错误。
      "/healthz": "http://127.0.0.1:8080",
    },
  },
  build: {
    outDir: "dist",
    sourcemap: false,
    rollupOptions: {
      output: {
        // #1037：页面已按路由懒加载；再把框架依赖与两套 i18n 词典拆成独立 chunk，
        // 让首屏主包稳定低于 Vite 的 500 kB 告警线（各 chunk 仍会被浏览器缓存）。
        manualChunks(id) {
          if (id.includes("node_modules")) return "vendor";
          if (/[\\/]src[\\/]i18n[\\/]/.test(id)) return "i18n";
          return undefined;
        },
      },
    },
  },
});
