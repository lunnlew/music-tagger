import { t } from "../i18n";
import { useEffect } from "react";
import { Outlet, useLocation, useNavigate } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ApiError, api } from "../api/client";
import { CommandPalette } from "./CommandPalette";
import { DialogHost } from "./Dialog";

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
    refetchOnWindowFocus: true,
    staleTime: 0,
    refetchOnMount: "always",
  });
  const unauthorized = q.error instanceof ApiError && q.error.status === 401;

  useEffect(() => {
    if (unauthorized) {
      nav("/login", { replace: true, state: { from: loc.pathname + loc.search } });
    }
  }, [unauthorized, nav, loc.pathname, loc.search]);

  if (q.isLoading) {
    return (
      <div style={{ minHeight: "100vh", display: "grid", placeItems: "center", color: "var(--color-text-muted)" }}>
        
        {t("正在连接本地服务…")}
      </div>
    );
  }
  if (q.isError) {
    return (
      <div style={{ minHeight: "100vh", display: "grid", placeItems: "center", gap: 12 }}>
        <div>无法连接本地服务（{q.error instanceof Error ? q.error.message : "未知错误"}）</div>
        <button className="btn btn-primary" onClick={() => void q.refetch()}>
          
          {t("重试")}
        </button>
      </div>
    );
  }
  return (
    <>
      <Outlet />
      <CommandPalette />
      <DialogHost />
    </>
  );
}