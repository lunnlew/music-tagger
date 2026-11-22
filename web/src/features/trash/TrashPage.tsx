import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { trashApi } from "../../api/client";
import { Statusbar } from "../../components/Statusbar";

/** 回收区（对照 design/trash.html）。 */
export function TrashPage() {
  const qc = useQueryClient();
  const [msg, setMsg] = useState<string | null>(null);
  const q = useQuery({ queryKey: ["trash"], queryFn: trashApi.list, retry: 1 });
  const items = q.data?.items ?? [];
  const restore = async (i: number) => {
    const it = items[i];
    if (!it) {
      setMsg("演示数据：接上后端后可真实恢复");
      return;
    }
    try {
      await trashApi.restore(it.id);
      setMsg(`已恢复：${it.orig_path}`);
      void qc.invalidateQueries({ queryKey: ["trash"] });
    } catch {
      setMsg("恢复失败（后端不可达或文件已过期）");
    }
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
  const live = q.data !== undefined;
  const rows: [string, string][] = live
    ? (q.data?.items ?? []).map((t) => [
        t.orig_path,
        t.file_size > 0 ? `${(t.file_size / 1024 / 1024).toFixed(1)} MB` : "—",
      ])
    : [];
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>回收区</div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => void purge()}>清空回收区</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">批次</div>
            <a className="nav-item active" href="#/trash" onClick={(e) => e.preventDefault()}>今天 · 重复清理<span className="count">12</span></a>
            <a className="nav-item" href="#/trash" onClick={(e) => e.preventDefault()}>11-20 · 整理回滚<span className="count">3</span></a>
            <a className="nav-item" href="#/trash" onClick={(e) => e.preventDefault()}>11-18 · 手工删除<span className="count">8</span></a>
            <a className="nav-item" href="#/trash" onClick={(e) => e.preventDefault()}>11-15 · 去重<span className="count">24</span></a>
            <div className="side-divider" />
            <div className="side-title">统计</div>
            <div style={{ padding: "0 8px" }}>
              <div className="kv"><span>文件</span><b>47</b></div>
              <div className="kv"><span>占用</span><b>2.1 GB</b></div>
              <div className="kv"><span>最早到期</span><b>11-12</b></div>
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>今天 · 重复清理 · 12 个文件</h1>
            <div className="meta">来自「重复文件」的批量操作 · 2026-11-21 14:40 · 可整批恢复</div>
            {msg && <div className="meta" style={{ marginTop: 6, color: "var(--text)" }}>{msg}</div>}
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {rows.map(([p, size], i) => (
              <div className="trash-row" key={`${p}-${i}`}>
                <span className="p">{p}</span>
                <span className="days">{size}</span>
                <span className="days">还剩 30 天</span>
                <button className="btn btn-subtle" onClick={() => void restore(i)}>恢复</button>
              </div>
            ))}
          </div>

          <div className="table-foot">
            <span>12 个文件 · 118 MB</span>
            <span className="spacer" />
            <button className="btn btn-ghost" onClick={async () => {
              let ok = 0;
              for (const it of items) {
                try { await trashApi.restore(it.id); ok += 1; } catch { /* 继续 */ }
              }
              setMsg(`已恢复 ${ok} 个${ok < items.length ? "，其余失败（只读或文件已过期）" : ""}`);
              void qc.invalidateQueries({ queryKey: ["trash"] });
            }}>整批恢复</button>
          </div>
        </main>

        <aside className="panel">
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>容量</div>
          <div style={{ padding: "0 12px" }}>
            <div className="bar-row">
              <span className="lb">已用</span>
              <span className="bar-track"><i className="bar-fill" style={{ width: "21%" }} /></span>
              <span className="val">21%</span>
            </div>
            <div className="kv"><span>2.1 GB / 10 GB</span><b>47 个文件</b></div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>规则</div>
          <div style={{ padding: "0 12px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
            保留 30 天，超期自动清理；容量超过 10 GB 时先删最旧的整批。
            <br />
            恢复不会覆盖现有文件，重名会加后缀。
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 16 }}>
            <button className="btn btn-ghost" onClick={() => void purge()}>清空回收区（仅过期项）</button>
          </div>
          <div className="side-note" style={{ padding: "10px 12px 0" }}>
            清空需要输入 <code style={{ fontFamily: "var(--mono)" }}>DELETE</code> 二次确认。
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>回收区 · 不会自动删除</span>
            <span className="sep" />
            <span className="hide-sm">位于 D:\Music\.mt-trash</span>
          </>
        }
        right={<a className="link" href="#/settings-library">库设置 →</a>}
      />
    </>
  );
}