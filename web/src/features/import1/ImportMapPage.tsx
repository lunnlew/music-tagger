import { Navigate } from "react-router-dom";

/** 列映射已并入 /import（真实预演页），旧入口直接重定向。 */
export function ImportMapPage() {
  return <Navigate to="/import" replace />;
}