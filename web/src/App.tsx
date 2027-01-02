import { Component, lazy, Suspense, type ComponentType, type ErrorInfo, type ReactNode } from "react";
import { Link, Navigate, Route, Routes, useLocation } from "react-router-dom";
import { AuthGate } from "./components/AuthGate";
import { DocumentTitle } from "./components/DocumentTitle";
import { ErrorState } from "./components/ui";
import { Placeholder } from "./pages/Placeholder";
import { NotFoundPage } from "./pages/NotFoundPage";
import { LoginPage } from "./features/auth/LoginPage";
import { OnboardingPage } from "./features/onboarding/OnboardingPage";
import { LibraryPage } from "./features/library/LibraryPage";
import { aliasRoutes, placeholderRoutes, routes } from "./routes";
import { t, useLang } from "./i18n";

/**
 * 非首屏页面按需加载（#1037）：首屏只带登录 / 曲库两块，
 * 其余页面各自成 chunk，避免单个 JS 包接近 1 MB（局域网与桌面端冷启动都受益）。
 */
function lazyNamed<M, K extends keyof M>(load: () => Promise<M>, name: K) {
  return lazy(async () => ({
    default: (await load())[name] as ComponentType,
  }));
}

const MatchPage = lazyNamed(() => import("./features/match/MatchPage"), "MatchPage");
const EncodingPage = lazyNamed(() => import("./features/encoding/EncodingPage"), "EncodingPage");
const OrganizePage = lazyNamed(() => import("./features/organize/OrganizePage"), "OrganizePage");
const HistoryPage = lazyNamed(() => import("./features/history/HistoryPage"), "HistoryPage");
const JobsPage = lazyNamed(() => import("./features/jobs/JobsPage"), "JobsPage");
const ImportPage = lazyNamed(() => import("./features/import1/ImportPage"), "ImportPage");
const ExportPage = lazyNamed(() => import("./features/export1/ExportPage"), "ExportPage");
const TrashPage = lazyNamed(() => import("./features/trash/TrashPage"), "TrashPage");
const GapsPage = lazyNamed(() => import("./features/library/GapsPage"), "GapsPage");
const DuplicatesPage = lazyNamed(() => import("./features/library/DuplicatesPage"), "DuplicatesPage");
const SettingsGeneralPage = lazyNamed(
  () => import("./features/settings/SettingsGeneralPage"),
  "SettingsGeneralPage",
);
const SettingsAutomationPage = lazyNamed(
  () => import("./features/settings/SettingsAutomationPage"),
  "SettingsAutomationPage",
);
const LogsPage = lazyNamed(() => import("./features/logs/LogsPage"), "LogsPage");
const SettingsSourcesPage = lazyNamed(
  () => import("./features/settings/SettingsSourcesPage"),
  "SettingsSourcesPage",
);
const SettingsTuningPage = lazyNamed(
  () => import("./features/settings/SettingsTuningPage"),
  "SettingsTuningPage",
);
const SettingsLibraryPage = lazyNamed(
  () => import("./features/settings/SettingsLibraryPage"),
  "SettingsLibraryPage",
);
const TrackPage = lazyNamed(() => import("./features/track/TrackPage"), "TrackPage");
const ReviewPage = lazyNamed(() => import("./features/review/ReviewPage"), "ReviewPage");

/** 路由懒加载期间的占位（复用现有 i18n 键，避免深链等待时整屏空白）。 */
function RouteFallback() {
  return (
    <div
      role="status"
      aria-live="polite"
      style={{
        minHeight: "100vh",
        display: "grid",
        placeItems: "center",
        color: "var(--color-text-muted)",
      }}
    >
      {t("加载中…")}
    </div>
  );
}

/** 设置类页面按设计不显示状态栏；登录页无外壳（T34 替换）。 */
function hasStatusbar(path: string) {
  return !path.startsWith("/settings") && path !== "/login";
}

function RouteErrorFallback({ onRetry }: { onRetry: () => void }) {
  const lang = useLang();
  return (
    <ErrorState
      testId="route-error"
      title={t("页面加载失败", lang)}
      desc={t("应用可能刚更新，或网络暂时中断；请重试加载这一页。", lang)}
      retryLabel={t("重试", lang)}
      onRetry={onRetry}
      action={
        <Link className="btn" to="/library" data-testid="route-error-home">
          {t("回到曲库", lang)}
        </Link>
      }
    />
  );
}

interface RouteErrorBoundaryProps {
  children: ReactNode;
  /** 路由变化（location.key）时清掉旧错误，回曲库/换页不会被旧错误困住。 */
  resetKey: string;
}

/**
 * 路由级错误边界（#1081/R135）：懒加载页面 chunk 拉取失败时，`Suspense` 在
 * `Routes` 外层、`AppShell` 里的 ErrorBoundary 抓不到；放在 Suspense 外层后
 * 显示可恢复错误页（重试/回到曲库），不再把整个 `#root` 清空成白屏。
 */
class RouteErrorBoundary extends Component<RouteErrorBoundaryProps, { error: Error | null }> {
  state = { error: null as Error | null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("[路由加载失败]", error, info.componentStack);
  }

  componentDidUpdate(prevProps: RouteErrorBoundaryProps) {
    if (prevProps.resetKey !== this.props.resetKey && this.state.error) {
      this.setState({ error: null });
    }
  }

  render() {
    if (this.state.error) {
      return <RouteErrorFallback onRetry={() => window.location.reload()} />;
    }
    return this.props.children;
  }
}

/**
 * **真实页面**的路径 → 元素（#497 验收 2）。
 *
 * 这里只放已经写好的页面。`placeholder` 路径不在这张表里 —— 表与这里对不上时
 * 下面的 `assertTableMatchesElements()` 会在启动时报错，而不是悄悄把真实页面
 * 和 `<Placeholder>` 同时注册到同一路径（哪个胜出取决于顺序）。
 * `/settings-tuning` 当年就是「页面写好了、路由却挂在占位页后面」。
 *
 * 注意：这是 `Partial<Record<string, …>>`，`tsc` **不会**因为「表里多一条、这里少一条」
 * 报错（路径是字符串，不是字面量联合）。覆盖性靠两处：下面的运行时断言，
 * 以及 `web/scripts/routes-sync.test.mjs` 对页面名单/别名名单的显式断言。
 */
const ROUTE_ELEMENTS: Partial<Record<string, ReactNode>> = {
  "/login": <LoginPage />,
  "/onboarding": <OnboardingPage />,
  "/library": <LibraryPage />,
  "/track/:id": <TrackPage />,
  "/match": <MatchPage />,
  "/review": <ReviewPage />,
  "/encoding": <EncodingPage />,
  "/organize": <OrganizePage />,
  "/history": <HistoryPage />,
  "/jobs": <JobsPage />,
  "/import": <ImportPage />,
  "/export": <ExportPage />,
  "/trash": <TrashPage />,
  "/duplicates": <DuplicatesPage />,
  "/gaps": <GapsPage />,
  "/logs": <LogsPage />,
  "/settings": <SettingsGeneralPage />,
  "/settings-automation": <SettingsAutomationPage />,
  "/settings-sources": <SettingsSourcesPage />,
  "/settings-tuning": <SettingsTuningPage />,
  "/settings-library": <SettingsLibraryPage />,
};

/** 路由表与实际渲染对不上时开屏就报错：开发期比静默占位好定位。 */
function assertTableMatchesElements(): void {
  for (const r of routes) {
    if (r.status === "alias") continue;
    const hasElement = ROUTE_ELEMENTS[r.path] !== undefined;
    if (r.status === "placeholder" && hasElement) {
      throw new Error(`routes.tsx 把 ${r.path} 标成 placeholder，但 App.tsx 又给了真实页面元素`);
    }
    if (r.status === "page" && !hasElement) {
      throw new Error(`routes.tsx 把 ${r.path} 标成 page，但 App.tsx 没有对应元素`);
    }
  }
}
assertTableMatchesElements();

export function App() {
  const location = useLocation();
  return (
    <>
      <DocumentTitle />
      <RouteErrorBoundary resetKey={location.key}>
        <Suspense fallback={<RouteFallback />}>
          <Routes>
            <Route path="/login" element={<LoginPage />} />
            <Route element={<AuthGate />}>
              {/* 别名一律走表里的 redirectTo：不再有第二份「别名 → 组件」映射，
                  否则 /import/map 的 redirectTo 会变成没人读的死数据（#497 验证残余 1）。 */}
              {aliasRoutes.map((r) => (
                <Route key={r.path} path={r.path} element={<Navigate to={r.redirectTo} replace />} />
              ))}
              {Object.entries(ROUTE_ELEMENTS).map(([path, el]) => (
                <Route key={path} path={path} element={el} />
              ))}
              {placeholderRoutes.map((r) => (
                <Route
                  key={r.path}
                  path={r.path}
                  element={
                    <Placeholder
                      name={r.name}
                      design={r.design ?? ""}
                      statusbar={hasStatusbar(r.path)}
                    />
                  }
                />
              ))}
              {/* 未知路径兜底（P4）：以前没有 `*` 路由，手输/旧书签整页空白。
                  放在 AuthGate 里：SPA 深链仍要先过登录，登录后看到 404 而不是白屏。 */}
              <Route path="*" element={<NotFoundPage />} />
            </Route>
          </Routes>
        </Suspense>
      </RouteErrorBoundary>
    </>
  );
}
