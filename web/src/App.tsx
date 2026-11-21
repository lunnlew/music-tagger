import { Navigate, Route, Routes } from "react-router-dom";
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
import { routes } from "./routes";

/** 设置类页面按设计不显示状态栏；登录页无外壳（T34 替换）。 */
function hasStatusbar(path: string) {
  return !path.startsWith("/settings") && path !== "/login";
}

export function App() {
  return (
    <Routes>
      <Route path="/" element={<Navigate to="/library" replace />} />
      <Route path="/library" element={<LibraryPage />} />
      <Route path="/login" element={<LoginPage />} />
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
      {routes
        .filter((r) => !["/library", "/login", "/onboarding", "/match", "/review", "/encoding", "/organize", "/history", "/jobs", "/import", "/import/map", "/export", "/locks", "/duplicates", "/trash"].includes(r.path))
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
    </Routes>
  );
}