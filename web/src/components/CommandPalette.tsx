import { t } from "../i18n";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { tracksApi } from "../api/client";
import { useLibrary } from "../state/library";
import { WORKBENCH_GROUPS, iconOf, resolvePageTo } from "../nav";
import { confirmLeave } from "../guard";

type Row =
  | { kind: "track"; id: number; title: string; artist: string; album: string; path: string }
  | { kind: "page"; to: string; label: string; note: string; needsTrack?: boolean; group: string };

/** 全局命令面板：⌘/Ctrl K 唤起，搜曲目或跳功能，键盘上下 + Enter。 */
export function CommandPalette() {
  const nav = useNavigate();
  const { current } = useLibrary();
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState("");
  const [idx, setIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  // 全局快捷键
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setOpen((v) => !v);
        setQ("");
        setIdx(0);
      } else if (e.key === "Escape" && open) {
        e.preventDefault();
        setOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  useEffect(() => {
    if (open) {
      const t = window.setTimeout(() => inputRef.current?.focus(), 30);
      return () => window.clearTimeout(t);
    }
  }, [open]);

  const term = q.trim();
  const tracksQ = useQuery({
    queryKey: ["cmd-tracks", current.id, term],
    queryFn: () => tracksApi.list(current.id, 0, 30, term || undefined),
    enabled: open && current.id > 0 && term.length > 0,
    retry: 0,
  });

  const pages = useMemo(() => {
    const all: Row[] = [];
    for (const g of WORKBENCH_GROUPS) {
      for (const it of g.items) {
        if (term && !`${it.label}${it.note}${g.title}`.toLowerCase().includes(term.toLowerCase())) continue;
        all.push({ kind: "page", to: it.to, label: it.label, note: it.note, needsTrack: it.needsTrack, group: g.title });
      }
    }
    return all;
  }, [term]);

  const rows: Row[] = useMemo(() => {
    const tracks: Row[] = (tracksQ.data?.items ?? []).map((t) => ({
      kind: "track",
      id: t.id,
      title: t.title || "（无标题）",
      artist: t.artist || "",
      album: t.album || "",
      path: t.rel_path,
    }));
    if (!term) return pages.slice(0, 12);
    return [...tracks, ...pages].slice(0, 24);
  }, [tracksQ.data, pages, term]);

  useEffect(() => {
    setIdx((i) => Math.min(i, Math.max(rows.length - 1, 0)));
  }, [rows.length]);

  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>(`[data-row="${idx}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, [idx]);

  const choose = async (row: Row) => {
    if (!(await confirmLeave())) return;
    setOpen(false);
    if (row.kind === "track") {
      nav(`/track/${row.id}`, { state: { from: "/library" } });
      return;
    }
    const to = resolvePageTo(row.to, current.id, false);
    if (to) nav(to, { state: { from: "/library" } });
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setIdx((i) => Math.min(i + 1, Math.max(rows.length - 1, 0)));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setIdx((i) => Math.max(i - 1, 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      // 搜索框用输入法输入中文时，确认候选字的 Enter 不能跳转。
      if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
      const row = rows[idx];
      if (row) choose(row);
    }
  };

  if (!open) return null;

  const total = tracksQ.data?.total ?? 0;

  return (
    <div className="cmdk-backdrop" onMouseDown={() => setOpen(false)}>
      <div className="cmdk" role="dialog" aria-modal="true" aria-label="命令面板" onMouseDown={(e) => e.stopPropagation()}>
        <div className="cmdk-input">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round">
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.2-3.2" />
          </svg>
          <input
            ref={inputRef}
            value={q}
            onChange={(e) => { setQ(e.target.value); setIdx(0); }}
            onKeyDown={onKeyDown}
            placeholder={current.id ? `搜曲目或功能…（当前库 ${current.name}）` : "搜功能…（还没有库）"}
            aria-label="搜索曲目或功能"
          />
          <kbd className="cmdk-kbd">Esc</kbd>
        </div>

        <div className="cmdk-list" ref={listRef}>
          {term && tracksQ.isFetching && <div className="cmdk-hint">{t("正在搜全库…")}</div>}
          {term && !tracksQ.isFetching && total === 0 && rows.length === 0 && (
            <div className="cmdk-hint">{t("没有匹配的曲目或功能")}</div>
          )}
          {rows.map((row, i) => {
            const active = i === idx;
            const prevKind = i > 0 ? rows[i - 1].kind : null;
            const section = prevKind !== row.kind ? (
              <div className="cmdk-section" key={`sec-${row.kind}-${i}`}>
                {row.kind === "track" ? `曲目 · 全库命中 ${total}` : "功能"}
              </div>
            ) : null;
            if (row.kind === "track") {
              return (
                <Fragment key={`sec-t-${row.id}`}>
                  {section}
                  <button
                    data-row={i}
                    className={`cmdk-row${active ? " on" : ""}`}
                    onMouseEnter={() => setIdx(i)}
                    onClick={() => void choose(row)}
                  >
                    <span className="cmdk-ico">
                      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round">
                        <path d="M9 18V6l10-2v12M9 18a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm10-2a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z" />
                      </svg>
                    </span>
                    <span className="cmdk-main">
                      <span className="cmdk-title">{row.title}</span>
                      <span className="cmdk-sub">
                        {[row.artist, row.album].filter(Boolean).join(" · ") || row.path}
                      </span>
                    </span>
                    <span className="cmdk-tag">{t("曲目")}</span>
                  </button>
                </Fragment>
              );
            }
            return (
              <Fragment key={`sec-p-${row.to}`}>
                {section}
                <button
                  data-row={i}
                  className={`cmdk-row${active ? " on" : ""}`}
                  onMouseEnter={() => setIdx(i)}
                  onClick={() => void choose(row)}
                >
                  <span className="cmdk-ico">
                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.75} strokeLinecap="round" strokeLinejoin="round">
                      <path d={iconOf(row.to)} />
                    </svg>
                  </span>
                  <span className="cmdk-main">
                    <span className="cmdk-title">{row.label}</span>
                    <span className="cmdk-sub">{row.note}</span>
                  </span>
                  <span className="cmdk-tag">{row.group}</span>
                </button>
              </Fragment>
            );
          })}
        </div>

        <div className="cmdk-foot">
          <span><kbd>↑</kbd><kbd>↓</kbd>  {t("选择")}</span>
          <span><kbd>Enter</kbd>  {t("打开")}</span>
          <span><kbd>Esc</kbd>  {t("关闭")}</span>
          {term && total > 0 && <span className="cmdk-count">全库命中 {total}  {t("首")}</span>}
        </div>
      </div>
    </div>
  );
}