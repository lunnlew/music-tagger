import { Navigate, Route, Routes } from "react-router-dom";
import { AuthGate } from "./components/AuthGate";
import { Placeholder } from "./pages/Placeholder";
import { LibraryPage } from "./features/library/LibraryPage";
import { LoginPage } from "./features/auth/LoginPage";
import { OnboardingPage } from "./features/onboarding/OnboardingPage";
import { MatchPage } from "./features/match/MatchPage";
import { ReviewPage } from "./features/review/ReviewPage";
import { EncodingPage } from "./features/encoding/EncodingPage";
import { OrganizePage } from "./features/organize/OrganizePage";
import { HistoryPage } from "./features/history/HistoryPage";
import { JobsPage } from "./features/jobs/JobsPage";
import { ImportPage } from "./features/import1/ImportPage";
import { ImportMapPage } from "./features/import1/ImportMapPage";
import { ExportPage } from "./features/export1/ExportPage";
import { LocksPage } from "./features/locks/LocksPage";
import { DuplicatesPage } from "./features/duplicates/DuplicatesPage";
import { TrashPage } from "./features/trash/TrashPage";
import { SettingsGeneralPage } from "./features/settings/SettingsGeneralPage";
import { SettingsAutomationPage } from "./features/settings/SettingsAutomationPage";
import { LogsPage } from "./features/logs/LogsPage";
import { ScrapePage } from "./features/scrape/ScrapePage";
import { SettingsSourcesPage } from "./features/settings/SettingsSourcesPage";
import { SettingsLibraryPage } from "./features/settings/SettingsLibraryPage";
import { PluginDetailPage } from "./features/plugins/PluginDetailPage";
import { TrackPage } from "./features/track/TrackPage";
import { routes } from "./routes";

/** 设置类页面按设计不显示状态栏；登录页无外壳（T34 替换）。 */
function hasStatusbar(path: string) {
  return !path.startsWith("/settings") && path !== "/login";
}

export function App() {
  return (
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      <Route element={<AuthGate />}>
      <Route path="/" element={<Navigate to="/library" replace />} />
      <Route path="/library" element={<LibraryPage />} />
      <Route path="/onboarding" element={<OnboardingPage />} />
      <Route path="/match" element={<MatchPage />} />
      <Route path="/review" element={<ReviewPage />} />
      <Route path="/encoding" element={<EncodingPage />} />
      <Route path="/organize" element={<OrganizePage />} />
      <Route path="/history" element={<HistoryPage />} />
      <Route path="/jobs" element={<JobsPage />} />
      <Route path="/import" element={<ImportPage />} />
      <Route path="/import/map" element={<ImportMapPage />} />
      <Route path="/export" element={<ExportPage />} />
      <Route path="/locks" element={<LocksPage />} />
      <Route path="/duplicates" element={<DuplicatesPage />} />
      <Route path="/trash" element={<TrashPage />} />
      <Route path="/track/:id" element={<TrackPage />} />
      <Route path="/plugins/x" element={<PluginDetailPage />} />
      <Route path="/settings" element={<SettingsGeneralPage />} />
      <Route path="/settings-automation" element={<SettingsAutomationPage />} />
      <Route path="/logs" element={<LogsPage />} />
      <Route path="/suggestions" element={<ScrapePage />} />
      <Route path="/settings-sources" element={<SettingsSourcesPage />} />
      <Route path="/settings-library" element={<SettingsLibraryPage />} />
      {routes
        .filter((r) => !["/library", "/login", "/onboarding", "/match", "/review", "/encoding", "/organize", "/history", "/jobs", "/import", "/import/map", "/export", "/locks", "/duplicates", "/trash", "/track/1", "/track/1", "/plugins/x", "/settings", "/settings-automation", "/settings-sources", "/settings-library", "/logs", "/suggestions"].includes(r.path))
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
  );
}