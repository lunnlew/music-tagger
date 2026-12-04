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
import { ImportMapPage } from "./features/import1/ImportMapPage";
import { ExportPage } from "./features/export1/ExportPage";
import { TrashPage } from "./features/trash/TrashPage";
import { GapsPage } from "./features/library/GapsPage";
import { SettingsGeneralPage } from "./features/settings/SettingsGeneralPage";
import { SettingsAutomationPage } from "./features/settings/SettingsAutomationPage";
import { LogsPage } from "./features/logs/LogsPage";
import { SettingsSourcesPage } from "./features/settings/SettingsSourcesPage";
import { SettingsTuningPage } from "./features/settings/SettingsTuningPage";
import { SettingsLibraryPage } from "./features/settings/SettingsLibraryPage";
import { PluginDetailPage } from "./features/plugins/PluginDetailPage";
import { TrackPage } from "./features/track/TrackPage";
import { ReviewPage } from "./features/review/ReviewPage";
import { routes } from "./routes";

/** 设置类页面按设计不显示状态栏；登录页无外壳（T34 替换）。 */
function hasStatusbar(path: string) {
  return !path.startsWith("/settings") && path !== "/login";
}

export function App() {
  return (
    <>
      <DocumentTitle />
      <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route element={<AuthGate />}>
      <Route path="/" element={<Navigate to="/library" replace />} />
      <Route path="/library" element={<LibraryPage />} />
      <Route path="/onboarding" element={<OnboardingPage />} />
      <Route path="/match" element={<MatchPage />} />
      <Route path="/encoding" element={<EncodingPage />} />
      <Route path="/organize" element={<OrganizePage />} />
      <Route path="/history" element={<HistoryPage />} />
      <Route path="/jobs" element={<JobsPage />} />
      <Route path="/import" element={<ImportPage />} />
      <Route path="/import/map" element={<ImportMapPage />} />
      <Route path="/export" element={<ExportPage />} />
      <Route path="/trash" element={<TrashPage />} />
      <Route path="/gaps" element={<GapsPage />} />
      <Route path="/track/:id" element={<TrackPage />} />
      <Route path="/plugins/x" element={<PluginDetailPage />} />
      <Route path="/settings" element={<SettingsGeneralPage />} />
      <Route path="/settings-automation" element={<SettingsAutomationPage />} />
      <Route path="/logs" element={<LogsPage />} />
      <Route path="/settings-sources" element={<SettingsSourcesPage />} />
      <Route path="/settings-tuning" element={<SettingsTuningPage />} />
      <Route path="/settings-library" element={<SettingsLibraryPage />} />
      {/* 复核 / 重复 / 已锁定：这三个功能是曲库内的原地筛选，
          没有独立页面。重定向过去，别让指向它们的链接落到占位页上。 */}
      {/* 复核队列：S4a 独立页面（批量决策）；曲库页的「待复核」tab 保持原地筛选 */}
      <Route path="/review" element={<ReviewPage />} />
      <Route path="/duplicates" element={<Navigate to="/library?smart=duplicate" replace />} />
      <Route path="/locks" element={<Navigate to="/library?smart=locked" replace />} />
      {routes
        .filter((r) => !["/library", "/login", "/onboarding", "/match", "/encoding", "/organize", "/history", "/jobs", "/import", "/import/map", "/export", "/trash", "/review", "/duplicates", "/locks", "/track/1", "/track/1", "/plugins/x", "/settings", "/settings-automation", "/settings-sources", "/settings-library", "/logs"].includes(r.path))
        .map((r) => (
          <Route
            key={r.path}
            path={r.path}
            element={
              <Placeholder
                name={r.name}
                design={r.design}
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