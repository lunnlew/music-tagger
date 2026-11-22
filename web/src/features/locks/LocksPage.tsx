import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";
import { ApiError, locksApi } from "../../api/client";

const LockIco = () => (
  <svg width={13} height={13} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
    <rect x="5" y="11" width="14" height="9" rx="2" />
    <path d="M8 11V8a4 4 0 0 1 8 0v3" />
  </svg>
);

/** 锁管理（对照 design/locks.html）。 */
export function LocksPage() {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["locks"], queryFn: locksApi.list, retry: 1 });
  const live = q.data !== undefined;
  const items = q.data?.items ?? [];
  const [msg, setMsg] = useState<string | null>(null);
  const rows: [string, string, string, number | null][] = live
    ? items.map((l) => [
        l.target_key ?? l.scope,
        l.kind,
        `owner ${l.owner}${l.expires_at ? "" : " · 永久"}`,
        l.id,
      ])
    : [];
  const release = async (id: number | null) => {
    if (id === null) {
      setMsg("演示数据：接上后端后可解锁");
      return;
    }
    try {
      await locksApi.release(id);
      setMsg(`已释放锁 #${id}`);
      void qc.invalidateQueries({ queryKey: ["locks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `释放失败：HTTP ${e.status}` : "释放失败：后端不可达");
    }
  };
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>锁</div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={async () => {
          const target = window.prompt("锁定的目标（曲目 id 或库名）");
          if (!target) return;
          const kind = window.prompt("锁类型：business / engine / selfprotect", "business");
          if (!kind) return;
          try {
            await locksApi.create(kind, "track", target);
            setMsg(`已创建锁：${target}`);
            void qc.invalidateQueries({ queryKey: ["locks"] });
          } catch {
            setMsg("创建锁失败（同目标已有锁或后端不可达）");
          }
        }}>新建锁</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">范围</div>
            <a className="nav-item active" href="#/locks" onClick={(e) => e.preventDefault()}>全部<span className="count">24</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>库<span className="count">1</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>目录<span className="count">6</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>专辑<span className="count">9</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>曲目<span className="count">7</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>字段<span className="count">1</span></a>
            <div className="side-divider" />
            <div className="side-title">类型</div>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>只读<span className="count">18</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>禁止移动<span className="count">4</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>禁止覆盖<span className="count">2</span></a>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>{live ? `${items.length} 个锁` : "24 个锁"}{msg ? ` · ${msg}` : ""}</h1>
            <div className="meta">锁会阻止自动任务写入或移动；批量操作前会显示「将跳过 N 个已锁定项」。</div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {rows.map(([target, kind, meta, id], i) => (
              <div className="lock-row" key={`${target}-${i}`}>
                <span className="lock-ico"><LockIco /></span>
                <span className="lock-target">{target}</span>
                <span className="badge none">{kind}</span>
                <span className="lock-meta">{meta}</span>
                <button className="btn btn-subtle" onClick={() => void release(id)}>解锁</button>
              </div>
            ))}
            {live && items.length === 0 && (
              <div className="lock-row">
                <span className="lock-ico"><LockIco /></span>
                <span className="lock-target">当前没有锁</span>
                <span className="badge ok">正常</span>
                <span className="lock-meta">写入/移动不会被拦截</span>
                <span />
              </div>
            )}
          </div>

          <div className="table-foot">
            <span>因锁跳过：本月 <b style={{ color: "var(--text)" }}>312</b> 次</span>
            <span className="spacer" />
            <span>跳过项会出现在任务报告里</span>
          </div>
        </main>

        <aside className="panel">
          <div className="help-card">
            <h3>继承规则</h3>
            <p>库 → 目录 → 专辑 → 曲目 → 字段。父级加锁，子级全部继承；子级只能加更严的锁，不能解除父级的锁。</p>
            <p>想解锁必须回到加锁的那一层。</p>
          </div>
          <div className="help-card">
            <h3>新建锁</h3>
            <p style={{ marginBottom: 10 }}>先在曲库或目录里选中对象，再选锁的类型。</p>
            <button className="btn btn-ghost" style={{ width: "100%", justifyContent: "center" }}>
              从选中项新建锁
            </button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{live ? `${items.length} 个锁` : "24 个锁 · 18 个只读"}</span>
            <span className="sep" />
            <span className="hide-sm">锁的增删都会进操作记录</span>
          </>
        }
        right={<a className="link" href="#/settings-library">库设置 →</a>}
      />
    </>
  );
}