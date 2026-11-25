import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { trashApi } from "../../api/client";

const dayLabel = (ts: number) => {
  const d = new Date(ts * 1000);
  const today = new Date();
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  const y = new Date(today);
  y.setDate(today.getDate() - 1);
  if (sameDay(d, today)) return "今天";
  if (sameDay(d, y)) return "昨天";
  return `${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};

const fmtDT = (ts: number) => {
  const d = new Date(ts * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

const daysLeft = (expires: number) => Math.max(Math.ceil((expires - Date.now() / 1000) / 86400), 0);

/** 回收区（对照 design/trash.html）：按真实删除时间分组，可恢复/清理。 */
export function TrashPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const [msg, setMsg] = useState<string | null>(null);
  const [flt, setFlt] = useState<string>("all");
  const q = useQuery({ queryKey: ["trash"], queryFn: trashApi.list, retry: 1 });
  const items = q.data?.items ?? [];

  const groups = useMemo(() => {
    const m = new Map<string, typeof items>();
    for (const it of items) {
      const k = dayLabel(it.deleted_at ?? Math.floor(Date.now() / 1000));
      const cur = m.get(k) ?? [];
      cur.push(it);
      m.set(k, cur);
    }
    return [...m.entries()];
  }, [items]);

  const shown = flt === "all" ? items : groups.find(([k]) => k === flt)?.[1] ?? [];
  const totalBytes = shown.reduce((s, t) => s + t.file_size, 0);

  const restore = async (id: number) => {
    const it = items.find((x) => x.id === id);
    if (!it) return;
    try {
      await trashApi.restore(id);
      setMsg(`已恢复：${it.orig_path}`);
      void qc.invalidateQueries({ queryKey: ["trash"] });
    } catch {
      setMsg("恢复失败（后端不可达或文件已过期）");
    }
  };

  const restoreAll = async () => {
    let ok = 0;
    for (const it of shown) {
      try {
        await trashApi.restore(it.id);
        ok += 1;
      } catch {
        /* 单条失败继续 */
      }
    }
    setMsg(`已恢复 ${ok} 个${ok < shown.length ? "，其余失败（只读或文件已过期）" : ""}`);
    void qc.invalidateQueries({ queryKey: ["trash"] });
  };

  const purge = async () => {
    try {
      const r = await trashApi.purge();
      setMsg(`已清理过期条目 ${r.purged} 个`);
      void qc.invalidateQueries({ queryKey: ["trash"] });
    } catch {
      setMsg("清理失败（后端不可达）");
    }
  };

  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("回收区", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => void purge()}>{t("清理过期", lang)}</button>
        <button className="btn btn-ghost" onClick={() => void restoreAll()} disabled={shown.length === 0}>{t("整批恢复", lang)}</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("按删除日期")}</div>
            <button
              className={`nav-item${flt === "all" ? " active" : ""}`}
              style={{ width: "100%", border: 0, background: "none", textAlign: "left" }}
              onClick={() => setFlt("all")}
            >
              
              {t("全部")}<span className="count">{items.length}</span>
            </button>
            {groups.map(([k, list]) => (
              <button
                key={k}
                className={`nav-item${flt === k ? " active" : ""}`}
                style={{ width: "100%", border: 0, background: "none", textAlign: "left" }}
                onClick={() => setFlt(k)}
              >
                {k}<span className="count">{list.length}</span>
              </button>
            ))}
            <div className="side-divider" />
            <div className="side-title">{t("统计")}</div>
            <div style={{ padding: "0 8px" }}>
              <div className="kv"><span>{t("当前显示")}</span><b>{shown.length}</b></div>
              <div className="kv"><span>{t("占用")}</span><b>{(totalBytes / 1024 / 1024).toFixed(1)} MB</b></div>
              <div className="kv"><span>{t("保留期")}</span><b>{t("30 天")}</b></div>
            </div>
            {shown[0] && (
              <div className="side-note" style={{ margin: "8px 8px 0" }}>
                最早删除：{fmtDT(Math.min(...shown.map((x) => x.deleted_at ?? 0)))}
              </div>
            )}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>{flt === "all" ? t("全部 {n} 个文件", { n: shown.length }) : `${flt} · ${t("{n} 个文件", { n: shown.length })}`}</h1>
            <div className="meta">
              {msg ?? t("合计 {size} MB · 保留 30 天 · 可用「整批恢复」一次拿回", lang).replace("{size}", (totalBytes / 1024 / 1024).toFixed(1))}
            </div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {shown.length === 0 && (
              <div className="trash-row">
                <span className="p">{t("回收区是空的", lang)}</span>
                <span className="days">—</span>
                <span className="days">—</span>
                <span />
              </div>
            )}
            {shown.map((it) => (
              <div className="trash-row" key={it.id}>
                <span className="p">{it.orig_path}</span>
                <span className="days">{it.file_size > 0 ? `${(it.file_size / 1024 / 1024).toFixed(1)} MB` : "—"}</span>
                <span className="days">{it.expires_at ? `还剩 ${daysLeft(it.expires_at)} 天` : "保留 30 天"}</span>
                <button className="btn btn-subtle" onClick={() => void restore(it.id)}>{t("恢复", lang)}</button>
              </div>
            ))}
          </div>
        </main>

        <aside className="panel">
          <div className="help-card">
            <h3>{t("回收区规则", lang)}</h3>
            <p>{t("删除先进回收区，保留 30 天；过期后由「清理过期」释放。恢复会回到原路径，重名自动加后缀。", lang)}</p>
          </div>
          <div className="help-card">
            <h3>{t("整批恢复", lang)}</h3>
            <p>{t("只恢复当前筛选里的条目；单条失败不会中断其他恢复。", lang)}</p>
          </div>
        </aside>
      </div>

      <Statusbar
        left={<><span>{t("回收区 {n} 个文件", lang).replace("{n}", String(items.length))}</span><span className="sep" /><span className="hide-sm">{t("来自 /api/trash（含删除时间与到期时间）", lang)}</span></>}
        right={<Link className="link" to="/duplicates">{t("去重页 →", lang)}</Link>}
      />
    </>
  );
}