import { t, useLang } from "../i18n";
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
  const lang = useLang();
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
    // 顶栏搜索框（无就地过滤的页面）点一下就打开同一个面板（#1010）
    const onTopbarSearch = () => {
      setOpen(true);
      setQ("");
      setIdx(0);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("mt:cmdk-open", onTopbarSearch);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mt:cmdk-open", onTopbarSearch);
    };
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
        // 按**当前语言**的文案匹配：导航表里存的是中文源文，英文/繁体界面下
        // 用户输入 "browse" 或 "瀏覽" 都该命中，不能只比中文原文。
        const hay = `${t(it.label)}${t(it.note)}${t(g.title)}`.toLowerCase();
        if (term && !hay.includes(term.toLowerCase())) continue;
        all.push({ kind: "page", to: it.to, label: it.label, note: it.note, needsTrack: it.needsTrack, group: g.title });
      }
    }
    return all;
  }, [term, lang]);

  const rows: Row[] = useMemo(() => {
    // 参数名不要用 `t`：它会遮蔽导入的翻译函数 `t()`，导致 `t("（无标题）")`
    // 变成「调用一个曲目对象」。曲目字段全用 `tr`。
    const tracks: Row[] = (tracksQ.data?.items ?? []).map((tr) => ({
      kind: "track",
      id: tr.id,
      title: tr.title || t("（无标题）"),
      artist: tr.artist || "",
      album: tr.album || "",
      path: tr.rel_path,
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
      <div className="cmdk" role="dialog" aria-modal="true" aria-label={t("命令面板")} onMouseDown={(e) => e.stopPropagation()}>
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
            placeholder={current.id
              ? t("搜曲目或功能…（当前库 {name}）", { name: current.name })
              : t("搜功能…（还没有库）")}
            aria-label={t("搜索曲目或功能")}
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
                {row.kind === "track" ? t("曲目 · 全库命中 {n}", { n: total }) : t("功能")}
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
                    <span className="cmdk-title">{t(row.label)}</span>
                    <span className="cmdk-sub">{t(row.note)}</span>
                  </span>
                  <span className="cmdk-tag">{t(row.group)}</span>
                </button>
              </Fragment>
            );
          })}
        </div>

        <div className="cmdk-foot">
          <span><kbd>↑</kbd><kbd>↓</kbd>  {t("选择")}</span>
          <span><kbd>Enter</kbd>  {t("打开")}</span>
          <span><kbd>Esc</kbd>  {t("关闭")}</span>
          {term && total > 0 && <span className="cmdk-count">{t("全库命中 {n}", { n: total })}  {t("首")}</span>}
        </div>
      </div>
    </div>
  );
}