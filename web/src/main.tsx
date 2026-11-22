import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

import "./styles/tokens.css";
import "./styles/scrollbar.css";
import "./styles/app.css";
import "./styles/fix-mobile.css";
import "./styles/screens.css";
import "./styles/views.css";
import "./styles/responsive.css"; // 必须最后引入（handoff 坑 #2）

import { App } from "./App";
import { bootTheme } from "./theme";
import { LibraryProvider } from "./state/library";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: { retry: 1, refetchOnWindowFocus: false },
  },
});

bootTheme();
if (typeof window !== "undefined" && (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__) {
  document.documentElement.classList.add("in-tauri");
}


createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <BrowserRouter>
        <LibraryProvider>
        <App />
      </LibraryProvider>
      </BrowserRouter>
    </QueryClientProvider>
  </StrictMode>,
);