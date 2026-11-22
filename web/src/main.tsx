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
import { applyDomI18n } from "./i18n/dom";
import { LibraryProvider } from "./state/library";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: { retry: 1, refetchOnWindowFocus: false },
  },
});

bootTheme();
applyDomI18n();
window.addEventListener("mt-lang", () => applyDomI18n());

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