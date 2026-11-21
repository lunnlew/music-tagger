import { createContext, useContext, useMemo, useState, type ReactNode } from "react";

export interface LibraryInfo {
  id: number;
  name: string;
  count: string;
  /** L0–L3 策略标签 */
  level: string;
  offline: boolean;
  offlineNote?: string;
}

export const LIBRARIES: LibraryInfo[] = [
  { id: 1, name: "主库", count: "12,480", level: "L1", offline: false },
  { id: 2, name: "古典", count: "3,120", level: "L0", offline: false },
  {
    id: 3,
    name: "老歌备份",
    count: "8,900",
    level: "L1",
    offline: true,
    offlineNote: "E: 未挂载 · 索引保留 28 天",
  },
];

interface Ctx {
  current: LibraryInfo;
  switchTo: (id: number) => void;
  libraries: LibraryInfo[];
}

const LibraryCtx = createContext<Ctx | null>(null);

export function LibraryProvider({ children }: { children: ReactNode }) {
  const [id, setId] = useState(() => {
    const saved = Number(localStorage.getItem("mt.library") ?? "1");
    return LIBRARIES.some((l) => l.id === saved) ? saved : 1;
  });
  const value = useMemo<Ctx>(
    () => ({
      libraries: LIBRARIES,
      current: LIBRARIES.find((l) => l.id === id) ?? LIBRARIES[0],
      switchTo: (next: number) => {
        if (!LIBRARIES.some((l) => l.id === next)) return;
        setId(next);
        localStorage.setItem("mt.library", String(next));
      },
    }),
    [id],
  );
  return <LibraryCtx.Provider value={value}>{children}</LibraryCtx.Provider>;
}

export function useLibrary(): Ctx {
  const ctx = useContext(LibraryCtx);
  if (!ctx) throw new Error("useLibrary 必须在 LibraryProvider 内使用");
  return ctx;
}