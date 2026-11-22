import { useEffect } from "react";
import { Outlet, useLocation, useNavigate } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api } from "../api/client";

/**
 * 登录态守卫：刷新/直链先探测 /api/me；
 * 401（未登录）直接跳登录页，绝不展示任何演示数据。
 */
export function AuthGate() {
  const nav = useNavigate();
  const loc = useLocation();
  const q = useQuery({
    queryKey: ["me"],
    queryFn: () => api<{ ok: boolean }>("/api/me"),
    retry: false,
    refetchOnWindowFocus: false,
    staleTime: 10_000,
  });

  useEffect(() => {
    if (q.isError) {
      nav("/login", { replace: true, state: { from: loc.pathname + loc.search } });
    }
  }, [q.isError, nav, loc.pathname, loc.search]);

  if (q.isLoading) {
    return (
      <div style={{ minHeight: "100vh", display: "grid", placeItems: "center", color: "var(--muted)" }}>
        正在连接本地服务…
      </div>
    );
  }
  if (q.isError) return null;
  return <Outlet />;
}