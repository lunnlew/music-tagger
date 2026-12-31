import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, HashRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

import "./styles/tokens.css";
import "./styles/scrollbar.css";
import "./styles/app.css";
import "./styles/fix-mobile.css";
import "./styles/screens.css";
import "./styles/views.css";
import "./styles/responsive.css"; // 必须最后引入（handoff 坑 #2）
import "./styles/shell.css";
import "./styles/page-review.css"; // S4 复核+整理
import "./styles/page-flow.css"; // S5 首次使用/任务/单曲
import "./styles/page-misc.css"; // S6 导入/回收/历史
import "./styles/browse-view.css"; // 曲库浏览三视图（艺术家/专辑/文件夹）的卡片化视觉
import "./styles/page-match.css"; // U3 候选打分构成
// 控件基准层：最后引入，统一所有页面的按钮/输入/选择/开关/滑块/标签样式
import "./styles/components.css"; // 新外壳（界面重设计 V1）：必须最后，覆盖旧样式

// 设计令牌与状态层（自动生成 + 规范层）
// 顺序：生成令牌 → 旧变量名桥接 → 状态层规范 → 视觉打磨。四者都必须在 components.css 之后。
import "./styles/tokens.generated.css";
import "./styles/design-system.css";
import "./styles/visual-polish.css";
// unslop-dashboard 试点层（任务中心）：最后引入，仅作用于 .shell-main.uj-jobs
import "./styles/unslop.css";

import { App } from "./App";
import { bootTheme } from "./theme";
import { LibraryProvider } from "./state/library";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: { retry: 1, refetchOnWindowFocus: false },
  },
});

bootTheme();
const inTauri =
  typeof window !== "undefined" &&
  (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== undefined;
if (inTauri) {
  document.documentElement.classList.add("in-tauri");
}

// 桌面端的前端由 Tauri 协议提供（tauri://localhost），深链（/library）
// 会被资源协议判成 404 —— 桌面端改用 hash 路由，浏览器端保持 path 路由。
const Router = inTauri ? HashRouter : BrowserRouter;


createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <Router>
        <LibraryProvider>
        <App />
      </LibraryProvider>
      </Router>
    </QueryClientProvider>
  </StrictMode>,
);