import { t } from "../../i18n";
import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { ApiError, locksApi, nametagApi, scrapeApi, tracksApi } from "../../api/client";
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
  const locks = useQuery({ queryKey: ["locks"], queryFn: () => locksApi.list(), retry: 0 });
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


  /** 按文件名补空字段：解析是猜的，所以只补**空**的，不动已有值。 */
  const nameToTag = async () => {
    setBusy(true);
    setMsg("正在解析文件名…");
    try {
      const pv = await nametagApi.preview(selected);
      const withFill = pv.items.filter((i) => i.fillable.length > 0);
      if (withFill.length === 0) {
        const conflicts = pv.items.filter((i) => i.conflicts.length > 0).length;
        setMsg(
          conflicts > 0
            ? `没有可补的空字段（${conflicts} 首的文件名与现有值不同，未改）`
            : "没有可从文件名推断出的字段",
        );
        return;
      }
      const totalFields = withFill.reduce((n, i) => n + i.fillable.length, 0);
      const sample = withFill
        .slice(0, 3)
        .map((i) => `#${i.track_id} ${i.fillable.map((f) => f.field).join("/")}`)
        .join("；");
      const go = await confirmDialog({
        title: `按文件名补 ${withFill.length} 首的空字段？`,
        body:
          `会把文件名推断出的值写入标签（共 ${totalFields} 个字段），` +
          "每首都会生成一条版本记录，可回退。只补**空**字段，不覆盖已有值。" +
          `\n\n例如：${sample}`,
        okText: "开始补齐",
      });
      if (!go) {
        setMsg(null);
        return;
      }
      const r = await nametagApi.apply(withFill.map((i) => i.track_id));
      setMsg(
        `已补 ${r.applied} 首` +
          (r.skipped ? `，跳过 ${r.skipped} 首` : "") +
          (r.failed ? `，${r.failed} 首失败` : ""),
      );
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `解析失败：HTTP ${e.status}` : "解析失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  /** 批量刮削：先取建议，再逐首走补丁接口（带版本记录，可回退） */
  const scrapeAll = async () => {
    // 锁定的曲目不参与批量刮削（SPEC-lock-console / T73）。
    //
    // 之前这里直接用 source:{kind:"User"} 逐首写入——而手动写入**绕过**写准入闸门，
    // 于是界面上说「已锁定会被跳过」，实际却照样把标签改了。
    // 现在在提交前就把锁定的剔掉，并在确认框里说清跳过几首。
    const candidates = selected.slice(0, 10);
    const locked = candidates.filter((id) => lockedTargets.has(String(id)));
    const ids = candidates.filter((id) => !lockedTargets.has(String(id)));
    if (ids.length === 0) {
      setMsg(`选中的 ${candidates.length} 首都已被锁定，未执行`);
      return;
    }
    const go = await confirmDialog({
      title: `批量刮削 ${ids.length} 首？`,
      body:
        "会用 AcoustID + MusicBrainz 查询，只保留置信度 ≥85% 的建议；" +
        "每首写入都会生成版本记录，可在单曲历史里回退。最多一次 10 首。" +
        (locked.length ? `\n\n将跳过 ${locked.length} 首已锁定项。` : "") +
        (selected.length > 10 ? `\n本次只处理前 10 首，其余请分批。` : ""),
      okText: "开始查询",
    });
    if (!go) return;
    setBusy(true);
    setMsg("正在查询 AcoustID + MusicBrainz…");
    try {
      const r = await scrapeApi.batch(ids);
      let applied = 0;
      let skipped = 0;
      let failed = 0;
      for (const it of r.items) {
        if (!it.ok || it.proposals.length === 0) {
          skipped += 1;
          continue;
        }
        try {
          await tracksApi.patch({
            track_id: it.track_id,
            changes: it.proposals.map((p) => ({ field: p.field, from: p.from, to: p.to })),
            source: { kind: "User" },
            request_id: `scrape-${it.track_id}-${Date.now()}`,
            // 手动写入：不走分级自动化，置信度不适用
            confidence: null,
          });
          applied += 1;
        } catch {
          failed += 1;
        }
      }
      setMsg(
        `已刮削 ${applied} 首` +
          (skipped ? `，跳过 ${skipped} 首（无建议或置信度不足）` : "") +
          (failed ? `，${failed} 首写入失败` : "") +
          (locked.length ? `；另有 ${locked.length} 首已锁定未动` : "") +
          (selected.length > 10 ? `；每次最多 10 首，其余请分批` : ""),
      );
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `批量刮削失败：HTTP ${e.status}` : "批量刮削失败：后端不可达");
    } finally {
      setBusy(false);
    }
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
        disabled={busy}
        onClick={() => void scrapeAll()}
        title="AcoustID + MusicBrainz 批量刮削（每次最多 10 首）"
      >
        批量刮削
      </button>
      <button
        className="btn btn-ghost"
        disabled={busy}
        onClick={() => void nameToTag()}
        title="用文件名推断缺失字段（只补空字段，不覆盖已有值）"
      >
        按文件名补全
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