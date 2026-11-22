import { t } from "../i18n";
import { useEffect, useRef, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { tracksApi } from "../api/client";
import { useLibrary } from "../state/library";
import { WORKBENCH_GROUPS as GROUPS, iconOf, pageNameOf, resolvePageTo, type NavItem as Item } from "../nav";
import { confirmLeave } from "../guard";

/** 顶栏全局导航：区分直接可达与依赖曲目上下文，避免跳到坏页面。 */
export function WorkbenchNav() {
  const loc = useLocation();
  const nav = useNavigate();
  const { current } = useLibrary();
  const [open, setOpen] = useState(false);
  const [hint, setHint] = useState<string | null>(null);
  const [recent, setRecent] = useState<string[]>(() => {
    try {
      const raw = JSON.parse(localStorage.getItem("mt.recent") ?? "[]");
      return Array.isArray(raw) ? raw.filter((x) => typeof x === "string").slice(0, 4) : [];
    } catch {
      return [];
    }
  });

  // 每次切页记录（只记功能页，不记单曲这类带 id 的页）
  useEffect(() => {
    const path = loc.pathname;
    if (!path || path === "/login") return;
    setRecent((prev) => {
      const next = [path, ...prev.filter((x) => x !== path)].slice(0, 4);
      localStorage.setItem("mt.recent", JSON.stringify(next));
      return next;
    });
  }, [loc.pathname]);
  const ref = useRef<HTMLDivElement>(null);

  // 只为「需要曲目」的分组准备第一首真实曲目（打开面板时才查，开销小）
  const tracks = useQuery({
    queryKey: ["tracks", current.id, 0, 1],
    queryFn: () => tracksApi.list(current.id, 0, 1),
    enabled: open && current.id > 0,
    retry: 0,
  });
  const firstId = tracks.data?.items[0]?.id;

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const resolveTo = (it: Item) =>
    resolvePageTo(it.to, current.id, !tracks.isLoading && !!tracks.data, firstId);

  const go = async (it: Item) => {
    if (!(await confirmLeave())) return;
    const to = resolveTo(it);
    if (to === null) {
      setHint(
        current.id
          ? "当前库还没有曲目，请先点顶栏「扫描」入库，或用「导入」填充。"
          : "还没有库，先添加音乐库并扫描。",
      );
      return;
    }
    setHint(null);
    setOpen(false);
    // 带来源，页面里的「返回」能回到这里
    nav(to, { state: { from: loc.pathname + loc.search } });
  };

  return (
    <div className="wb-wrap" ref={ref}>
      <button
        className="wb-trigger"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-label={t("打开工作台导航")}
        title="工作台导航"
      >
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
          <rect x="3" y="3" width="7" height="7" rx="1.5" />
          <rect x="14" y="3" width="7" height="7" rx="1.5" />
          <rect x="3" y="14" width="7" height="7" rx="1.5" />
          <rect x="14" y="14" width="7" height="7" rx="1.5" />
        </svg>
        <span className="wb-cur">{t(pageNameOf(loc.pathname))}</span>
        <svg className="wb-caret" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      {open && (
        <div className="wb-panel" role="menu">
          <div className="wb-panel-head">
            <b>{t("工作台")}</b>
            <span>{t("按任务分组 · 带 · 的会先选一首曲目 · Esc 关闭")}</span>
          </div>
          {hint && <div className="wb-hint">{hint}</div>}
          {recent.length > 0 && (
            <div className="wb-recent">
              <span className="wb-recent-label">{t("最近")}</span>
              {recent.map((path) => {
                const label = pageNameOf(path);
                return (
                  <button
                    key={path}
                    className="wb-recent-chip"
                    onClick={async () => {
                      if (!(await confirmLeave())) return;
                      setOpen(false);
                      nav(path, { state: { from: loc.pathname + loc.search } });
                    }}
                    title={path}
                  >
                    {t(label)}
                  </button>
                );
              })}
            </div>
          )}
          <div className="wb-groups">
            {GROUPS.map((g) => (
              <div className="wb-group" key={g.title}>
                <div className="wb-group-title">{t(g.title)}</div>
                <div className="wb-items">
                  {g.items.map((it) => {
                    const active = it.to === "/track/0"
                      ? loc.pathname.startsWith("/track/")
                      : it.to === "/plugins/x"
                        ? loc.pathname.startsWith("/plugins")
                        : loc.pathname === it.to || loc.pathname.startsWith(it.to + "/");
                    return (
                      <button
                        key={it.to}
                        className={`wb-item${active ? " on" : ""}`}
                        onClick={() => void go(it)}
                        title={it.needsTrack ? "会打开当前库的第一首曲目" : it.note}
                      >
                        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round">
                          <path d={iconOf(it.to)} />
                        </svg>
                        <span>
                          <span className="wb-item-label">
                            {t(it.label)}{it.needsTrack && <i className="wb-dep" title="需要曲目上下文">·</i>}
                          </span>
                          <span className="wb-item-note">{t(it.note)}</span>
                        </span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
          <div className="wb-panel-foot">
            <Link to="/settings" onClick={() => setOpen(false)}>{t("偏好设置")}</Link>
            <Link to="/library" onClick={() => setOpen(false)}>{t("回到曲库")}</Link>
          </div>
        </div>
      )}
    </div>
  );
}