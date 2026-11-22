import { t } from "../../i18n";
import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { ApiError, locksApi, tracksApi } from "../../api/client";
import { confirmDialog } from "../../components/Dialog";

/**
 * 批量操作条：勾选多行后浮在曲库底部。
 * 动作全部走真实接口；危险操作二次确认；只读模式下给明确失败原因。
 */
export function BatchBar({
  selected,
  onClear,
}: {
  selected: number[];
  onClear: () => void;
}) {
  const qc = useQueryClient();
  const nav = useNavigate();
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  // 影响预览：选中项里已经加过锁的，执行时会被跳过
  const locks = useQuery({ queryKey: ["locks"], queryFn: locksApi.list, retry: 0 });
  const lockedTargets = new Set(
    (locks.data?.items ?? []).map((l) => (l.target_key ?? "").trim()).filter(Boolean),
  );
  const alreadyLocked = selected.filter((id) => lockedTargets.has(String(id))).length;
  const willLock = selected.length - alreadyLocked;

  if (selected.length === 0) return null;

  const lockAll = async () => {
    setBusy(true);
    setMsg(null);
    let ok = 0;
    let fail = 0;
    const todo = selected.filter((id) => !lockedTargets.has(String(id)));
    for (const id of todo) {
      try {
        await locksApi.create("business", "track", String(id));
        ok += 1;
      } catch {
        fail += 1;
      }
    }
    setBusy(false);
    setMsg(
      `已加锁 ${ok} 首` +
        (alreadyLocked ? `，跳过 ${alreadyLocked} 首（已有锁）` : "") +
        (fail ? `，${fail} 首失败（后端不可达）` : ""),
    );
    void qc.invalidateQueries({ queryKey: ["locks"] });
  };

  const trashAll = async () => {
    const go = await confirmDialog({
      title: `把选中的 ${selected.length} 首移入回收区？`,
      body:
        `共 ${selected.length} 首会移到回收区，保留 30 天，期间可以随时恢复。` +
        (alreadyLocked > 0 ? `\n其中 ${alreadyLocked} 首已加锁：锁不会阻止删除。` : ""),
      okText: "移入回收区",
      danger: true,
    });
    if (!go) return;
    setBusy(true);
    setMsg(null);
    let ok = 0;
    let fail = 0;
    for (const id of selected) {
      try {
        await tracksApi.remove(id);
        ok += 1;
      } catch (e) {
        fail += 1;
        if (e instanceof ApiError && e.status === 403) {
          setBusy(false);
          setMsg("只读模式不允许删除（服务端启动参数或音乐目录不可写）");
          return;
        }
      }
    }
    setBusy(false);
    setMsg(`已移入回收区 ${ok} 首${fail ? `，${fail} 首失败` : ""}`);
    void qc.invalidateQueries({ queryKey: ["tracks"] });
    void qc.invalidateQueries({ queryKey: ["trash"] });
    onClear();
  };

  return (
    <div className="batch-bar" role="region" aria-label="批量操作">
      <span className="batch-count">
        
        {t("已选")} <b>{selected.length}</b>  {t("首")}
        {alreadyLocked > 0 && (
          <span className="batch-pre">（其中 {alreadyLocked} 首已加锁）</span>
        )}
      </span>
      {msg && <span className="batch-msg">{msg}</span>}
      <span className="spacer" />
      <span className="batch-sep" />
      <button
        className="btn btn-ghost"
        disabled={busy}
        onClick={() => {
          if (selected.length === 1) {
            nav(`/match?track=${selected[0]}`, { state: { from: "/library" } });
            return;
          }
          nav(`/match?track=${selected[0]}`, { state: { from: "/library" } });
          setMsg("匹配按单首处理，已打开第一首；其余可逐首确认");
        }}
        title="匹配按单首处理"
      >
        
        {t("匹配")}
      </button>
      <button
        className="btn btn-ghost"
        disabled={busy || willLock === 0}
        onClick={() => void lockAll()}
        title={willLock === 0 ? "选中的曲目都已加锁" : `将给 ${willLock} 首加锁`}
      >
        {busy ? t("处理中…") : willLock === 0 ? "已全部加锁" : `批量加锁 ${willLock}`}
      </button>
      <button className="btn btn-ghost" disabled={busy} onClick={() => void trashAll()}>
        
        {t("移入回收区")}
      </button>
      <button className="btn btn-subtle" disabled={busy} onClick={onClear}>
        
        {t("清除选择")}
      </button>
    </div>
  );
}