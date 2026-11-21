import { Route, Routes } from "react-router-dom";
import { Placeholder } from "./pages/Placeholder";
import { routes } from "./routes";

export function App() {
  return (
    <Routes>
      {routes.map((r) => (
        <Route
          key={r.path}
          path={r.path}
          element={<Placeholder name={r.name} design={r.design} />}
        />
      ))}
    </Routes>
  );
}