import { Navigate, Route, Routes } from "react-router-dom";
import { Placeholder } from "./pages/Placeholder";
import { LibraryPage } from "./features/library/LibraryPage";
import { routes } from "./routes";

export function App() {
  return (
    <Routes>
      <Route path="/" element={<Navigate to="/library" replace />} />
      <Route path="/library" element={<LibraryPage />} />
      {routes
        .filter((r) => r.path !== "/library")
        .map((r) => (
          <Route
            key={r.path}
            path={r.path}
            element={<Placeholder name={r.name} design={r.design} />}
          />
        ))}
    </Routes>
  );
}