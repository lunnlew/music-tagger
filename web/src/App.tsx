import { Navigate, Route, Routes } from "react-router-dom";
import { Placeholder } from "./pages/Placeholder";
import { LibraryPage } from "./features/library/LibraryPage";
import { LoginPage } from "./features/auth/LoginPage";
import { OnboardingPage } from "./features/onboarding/OnboardingPage";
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
      {routes
        .filter((r) => r.path !== "/library" && r.path !== "/login" && r.path !== "/onboarding")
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