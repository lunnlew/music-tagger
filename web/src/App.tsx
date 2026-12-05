import type { ReactNode } from "react";
import { Navigate, Route, Routes } from "react-router-dom";
import { AuthGate } from "./components/AuthGate";
import { DocumentTitle } from "./components/DocumentTitle";
import { Placeholder } from "./pages/Placeholder";
import { LibraryPage } from "./features/library/LibraryPage";
import { LoginPage } from "./features/auth/LoginPage";
import { OnboardingPage } from "./features/onboarding/OnboardingPage";
import { MatchPage } from "./features/match/MatchPage";
import { EncodingPage } from "./features/encoding/EncodingPage";
import { OrganizePage } from "./features/organize/OrganizePage";
import { HistoryPage } from "./features/history/HistoryPage";
import { JobsPage } from "./features/jobs/JobsPage";
import { ImportPage } from "./features/import1/ImportPage";
import { ExportPage } from "./features/export1/ExportPage";
import { TrashPage } from "./features/trash/TrashPage";
import { GapsPage } from "./features/library/GapsPage";
import { DuplicatesPage } from "./features/library/DuplicatesPage";
import { SettingsGeneralPage } from "./features/settings/SettingsGeneralPage";
import { SettingsAutomationPage } from "./features/settings/SettingsAutomationPage";
import { LogsPage } from "./features/logs/LogsPage";
import { SettingsSourcesPage } from "./features/settings/SettingsSourcesPage";
import { SettingsTuningPage } from "./features/settings/SettingsTuningPage";
import { SettingsLibraryPage } from "./features/settings/SettingsLibraryPage";
import { PluginDetailPage } from "./features/plugins/PluginDetailPage";
import { TrackPage } from "./features/track/TrackPage";
import { ReviewPage } from "./features/review/ReviewPage";
import { aliasRoutes, placeholderRoutes, routes } from "./routes";

/** 设置类页面按设计不显示状态栏；登录页无外壳（T34 替换）。 */
function hasStatusbar(path: string) {
  return !path.startsWith("/settings") && path !== "/login";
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
  "/plugins/:id": <PluginDetailPage />,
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
  return (
    <>
      <DocumentTitle />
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
        </Route>
      </Routes>
    </>
  );
}
