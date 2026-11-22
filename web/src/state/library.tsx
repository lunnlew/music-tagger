import { t } from "../i18n";
import { createContext, useContext, useMemo, useState, type ReactNode } from "react";
import { useLocation } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { librariesApi } from "../api/client";

export interface LibraryInfo {
  id: number;
  name: string;
  count: string;
  level: string;
  /** 排除目录（通配符），由服务端持久化 */
  excludes: string[];
  offline: boolean;
  offlineNote?: string;
  roots: string[];
  trackCount: number;
}

interface Ctx {
  current: LibraryInfo;
  switchTo: (id: number) => void;
  libraries: LibraryInfo[];
  loading: boolean;
  error: boolean;
  reload: () => void;
}

const LibraryCtx = createContext<Ctx | null>(null);

const EMPTY: LibraryInfo = {
  id: 0,
  name: t("未建库"),
  count: "0",
  level: "—",
  excludes: [],
  offline: false,
  roots: [],
  trackCount: 0,
};

export function LibraryProvider({ children }: { children: ReactNode }) {
  const loc = useLocation();
  const q = useQuery({ queryKey: ["libraries"], queryFn: librariesApi.list, retry: 1, enabled: loc.pathname !== "/login" });
  const [pickedId, setPickedId] = useState<number | null>(() => {
    const saved = Number(localStorage.getItem("mt.library") ?? "0");
    return saved > 0 ? saved : null;
  });

  const items = q.data ?? [];
  const libraries: LibraryInfo[] = useMemo(
    () =>
      items.map((l) => ({
        id: l.id,
        name: l.name,
        count: l.track_count.toLocaleString(),
        level: l.level ?? "—",
        excludes: l.excludes ?? [],
        offline: l.offline,
        offlineNote: l.offline ? "当前离线" : undefined,
        roots: l.roots,
        trackCount: l.track_count,
      })),
    [items],
  );

  const current =
    libraries.find((l) => l.id === pickedId) ?? libraries[0] ?? EMPTY;

  const value = useMemo<Ctx>(
    () => ({
      current,
      libraries,
      loading: q.isLoading,
      error: q.isError,
      reload: () => void q.refetch(),
      switchTo: (next: number) => {
        if (!libraries.some((l) => l.id === next)) return;
        setPickedId(next);
        localStorage.setItem("mt.library", String(next));
      },
    }),
    [current, libraries, pickedId, q.isLoading, q.isError, q],
  );
  return <LibraryCtx.Provider value={value}>{children}</LibraryCtx.Provider>;
}

export function useLibrary(): Ctx {
  const ctx = useContext(LibraryCtx);
  if (!ctx) throw new Error("useLibrary 必须在 LibraryProvider 内使用");
  return ctx;
}