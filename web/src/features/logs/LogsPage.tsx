import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { Statusbar } from "../../components/Statusbar";
import { t, useLang } from "../../i18n";
import { logsApi } from "../../api/client";

type Level = "all" | "error" | "warn" | "info";

interface Row {
  raw: string;
  time: string;
  level: string;
  target: string;
  message: string;
}

/**
 * 解析 tracing 的一行：`2026-11-22T19:41:20.123Z  INFO mt_server: 消息 字段=值`
 * 解析不出来就整行当正文，保证任何日志都能看见。
 */
function parseLine(raw: string): Row {
  const m = raw.match(
    /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?)\s+([A-Z]+)\s+([^\s:]+)(?::)?\s*(.*)$/,
  );
  if (!m) return { raw, time: "", level: "", target: "", message: raw };
  const time = m[1].slice(11, 23).replace("Z", "");
  return { raw, time, level: m[2], target: m[3], message: m[4] };
}

const levelClass = (lv: string) =>
  lv === "ERROR" ? "lv-error" : lv === "WARN" ? "lv-warn" : lv === "DEBUG" || lv === "TRACE" ? "lv-quiet" : "lv-info";

/** 日志中心：服务端落盘日志的实时视图（2 秒轮询，暂停即停）。 */
export function LogsPage() {
  const lang = useLang();
  const [level, setLevel] = useState<Level>("all");
  const [follow, setFollow] = useState(true);
  const [paused, setPaused] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const boxRef = useRef<HTMLDivElement | null>(null);

  const q = useQuery({
    queryKey: ["logs"],
    queryFn: () => logsApi.tail(500),
    refetchInterval: paused ? false : 2000,
    retry: 0,
  });

  const rows = useMemo(() => (q.data?.lines ?? []).map(parseLine), [q.data]);

  const counts = useMemo(() => {
    let error = 0;
    let warn = 0;
    for (const r of rows) {
      if (r.level === "ERROR") error += 1;
      else if (r.level === "WARN") warn += 1;
    }
    return { all: rows.length, error, warn };
  }, [rows]);

  const shown = useMemo(() => {
    if (level === "all") return rows;
    const want = level.toUpperCase();
    return rows.filter((r) => r.level === want);
  }, [rows, level]);

  useEffect(() => {
    if (!follow || !boxRef.current) return;
    boxRef.current.scrollTop = boxRef.current.scrollHeight;
  }, [shown.length, follow]);

  const copyAll = async () => {
    try {
      await navigator.clipboard.writeText(shown.map((r) => r.raw).join("\n"));
      setMsg(`已复制 ${shown.length} 行`);
    } catch {
      setMsg("复制失败：浏览器拒绝了剪贴板权限");
    }
  };

  const fileName = q.data?.file ?? null;

  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          {t("日志", lang)}
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => setPaused((v) => !v)}>
          {paused ? t("继续", lang) : t("暂停", lang)}
        </button>
        <button className="btn btn-ghost hide-mobile" onClick={() => setFollow((v) => !v)}>
          {follow ? t("跟随底部", lang) : t("自由滚动", lang)}
        </button>
        <button className="btn btn-primary" onClick={() => void copyAll()}>
          {t("复制", lang)}
        </button>
      </Appbar>

      {msg && (
        <div className="err-banner" style={{ margin: "8px 16px 0" }}>
          {msg}
        </div>
      )}

      <div className="shell shell-log">
        <main className="panel panel-solid log-main">
          <div className="log-toolbar">
            <div className="log-seg" role="tablist" aria-label={t("级别筛选", lang)}>
              {(
                [
                  ["all", t("全部", lang), counts.all],
                  ["error", "ERROR", counts.error],
                  ["warn", "WARN", counts.warn],
                  ["info", "INFO", null],
                ] as const
              ).map(([key, label, n]) => (
                <button
                  key={key}
                  role="tab"
                  aria-selected={level === key}
                  className={`log-seg-btn${level === key ? " on" : ""}`}
                  onClick={() => setLevel(key as Level)}
                >
                  {label}
                  {n !== null && <span className="log-seg-n">{n}</span>}
                </button>
              ))}
            </div>
            <span className="log-file" title={fileName ?? ""}>
              {fileName ?? t("还没有日志文件", lang)}
            </span>
            <span className={`log-live${paused ? " off" : ""}`}>
              <i />
              {paused ? t("已暂停", lang) : t("实时", lang)}
            </span>
          </div>

          <div className="log-box" ref={boxRef}>
            {shown.length === 0 ? (
              <div className="log-empty">
                <b>{rows.length === 0 ? t("还没有日志", lang) : t("当前筛选没有匹配的行", lang)}</b>
                <span>
                  {rows.length === 0
                    ? t("服务刚启动还没有输出；日志写在 data 目录的 logs/ 下。", lang)
                    : t("切到「全部」看看，或者等新日志进来。", lang)}
                </span>
              </div>
            ) : (
              shown.map((r, i) => (
                <div className="log-row" key={`${i}-${r.raw.slice(0, 20)}`}>
                  <span className="log-time">{r.time || "—"}</span>
                  <span className={`log-level ${levelClass(r.level)}`}>{r.level || "LOG"}</span>
                  <span className="log-target">{r.target}</span>
                  <span className="log-msg">{r.message}</span>
                </div>
              ))
            )}
          </div>
        </main>

        <aside className="panel log-side">
          <div className="section-title" style={{ margin: "12px 0 8px" }}>{t("概览", lang)}</div>
          <div className="log-stats">
            <div className="log-stat">
              <b>{counts.all}</b>
              <span>{t("行", lang)}</span>
            </div>
            <div className={`log-stat${counts.error ? " bad" : ""}`}>
              <b>{counts.error}</b>
              <span>ERROR</span>
            </div>
            <div className={`log-stat${counts.warn ? " warn" : ""}`}>
              <b>{counts.warn}</b>
              <span>WARN</span>
            </div>
          </div>

          <div className="section-title" style={{ margin: "16px 0 8px" }}>{t("说明", lang)}</div>
          <div className="log-note">
            <p>{t("只读最近 500 行，实时刷新不会写日志本身。", lang)}</p>
            <p>{t("文件按天滚动，位于 data 目录的 logs/ 下；容器里可直接挂载出来。", lang)}</p>
            <p>{t("暂停后停止请求，适合盯着某一段排查。", lang)}</p>
          </div>

          <div className="section-title" style={{ margin: "16px 0 8px" }}>{t("操作", lang)}</div>
          <div className="log-actions">
            <button className="btn btn-ghost" onClick={() => void q.refetch()}>
              {t("立即刷新", lang)}
            </button>
            <button className="btn btn-ghost" onClick={() => void copyAll()}>
              {t("复制当前筛选", lang)}
            </button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <span>
            {paused ? t("已暂停自动刷新", lang) : t("每 2 秒自动刷新", lang)}
            {" · "}
            {t("来源：data/logs", lang)}
          </span>
        }
      />
    </>
  );
}
