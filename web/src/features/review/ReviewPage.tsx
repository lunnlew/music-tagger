import { useEffect, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { reviewApi } from "../../api/client";
import { Appbar } from "../../components/Appbar";
import { t, useLang } from "../../i18n";
import { SmartBack } from "../../components/SmartBack";

import { Statusbar } from "../../components/Statusbar";

/** {t("人工复核", lang)}（对照 design/review.html）。 */
export function ReviewPage() {
  
  const nav = useNavigate();
const lang = useLang();

  const [idx, setIdx] = useState(0);
  const [last, setLast] = useState<string>("");
  const q = useQuery({ queryKey: ["review"], queryFn: reviewApi.get, retry: 1 });
  const open = q.data?.open ?? 0;
  const qc = useQueryClient();
  const [kindFilter, setKindFilter] = useState<"all" | "conflict" | "sampling">("all");
  const allItems = q.data?.items ?? [];
  const list = allItems.filter((it) =>
    kindFilter === "all" ? true : kindFilter === "conflict" ? it.kind.includes("conflict") || it.kind.includes("冲突") : it.kind.includes("sampling") || it.kind.includes("抽检"),
  );
  const safeIdx = Math.min(idx, Math.max(list.length - 1, 0));
  const liveItem = list[safeIdx];

  /// 真实采纳/拒绝：live 模式下调用 /api/review/{id}/resolve 并刷新队列
  const act = (kind: "accept" | "reject" | "skip") => {
    if (!liveItem) {
      setLast(kind === "skip" ? "已跳过（队列为空）" : "队列为空，没有可处理的项");
      return;
    }
    if (kind === "skip") {
      setLast("已跳过");
      setIdx((i) => Math.min(i + 1, Math.max(list.length - 1, 0)));
      return;
    }
    const state = kind === "accept" ? "done" : "dismissed";
    void reviewApi
      .resolve(liveItem.id, state)
      .then(() => {
        setLast(kind === "accept" ? "已采纳（已写入评审结果）" : "已拒绝（已标记 dismissed）");
        void qc.invalidateQueries({ queryKey: ["review"] });
        setIdx(0);
      })
      .catch(() => setLast("操作失败：后端不可达或未登录"));
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const k = e.key.toLowerCase();
      if (k === "j") setIdx((i) => Math.min(i + 1, Math.max(list.length - 1, 0)));
      else if (k === "k") setIdx((i) => Math.max(i - 1, 0));
      else if (k === "a") act("accept");
      else if (k === "r") act("reject");
      else if (k === "s") act("skip");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });



  return (
    <>
      <Appbar>
        <SmartBack />

        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          
          {t("复核队列")}
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {t("第 {a} / {b} 张 · 待处理 {c}", { a: list.length ? Math.min(safeIdx + 1, list.length) : 0, b: list.length, c: open })}
        </span>
        <div className="spacer" />
        <button className="btn btn-subtle hide-mobile" onClick={() => setIdx((i) => Math.max(i - 1, 0))}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          {t("上一张", lang)}
        </button>
        <button className="btn btn-ghost" onClick={() => act("skip")}>{t("跳过", lang)}</button>
        <button className="btn btn-ghost" onClick={() => setIdx((i) => Math.min(i + 1, Math.max(list.length - 1, 0)))}>
          {t("下一个", lang)}
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m10 6 6 6-6 6" />
          </svg>
        </button>
      </Appbar>

      <div className="mchips">
        <button className={`chip${kindFilter === "all" ? " active" : ""}`} onClick={() => { setKindFilter("all"); setIdx(0); }}>{t("全部", lang)} {allItems.length}</button>
        <button className={`chip${kindFilter === "conflict" ? " active" : ""}`} onClick={() => { setKindFilter("conflict"); setIdx(0); }}>{t("冲突", lang)} {allItems.filter((i) => i.kind.includes("conflict") || i.kind.includes(t("冲突"))).length}</button>
        <button className={`chip${kindFilter === "sampling" ? " active" : ""}`} onClick={() => { setKindFilter("sampling"); setIdx(0); }}>{t("抽检", lang)} {allItems.filter((i) => i.kind.includes("sampling") || i.kind.includes(t("抽检"))).length}</button>
      </div>

      <div className="shell shell-review">
                <aside className="panel">
          <div style={{ padding: "10px 12px 6px", display: "flex", gap: 6 }}>
            <button className={`chip${kindFilter === "all" ? " active" : ""}`} onClick={() => { setKindFilter("all"); setIdx(0); }}>{t("全部", lang)} {allItems.length}</button>
            <button className={`chip${kindFilter === "conflict" ? " active" : ""}`} onClick={() => { setKindFilter("conflict"); setIdx(0); }}>
              {t("冲突", lang)} {allItems.filter((i) => i.kind.includes("conflict") || i.kind.includes(t("冲突"))).length}
            </button>
            <button className={`chip${kindFilter === "sampling" ? " active" : ""}`} onClick={() => { setKindFilter("sampling"); setIdx(0); }}>
              {t("抽检", lang)} {allItems.filter((i) => i.kind.includes("sampling") || i.kind.includes(t("抽检"))).length}
            </button>
          </div>
          <div className="queue">
            {list.length === 0 && (
              <div className="side-note" style={{ margin: 12 }}>
                {t("队列为空。匹配/写入产生冲突后会出现在这里。", lang)}
                <div style={{ marginTop: 8 }}>
                  <button className="btn btn-ghost" style={{ height: 26 }} onClick={() => nav("/match")}>
                    {t("去匹配一首")}
                  </button>
                </div>
              </div>
            )}
            {list.map((it, i) => (
              <a
                className={`queue-item${i === safeIdx ? " active" : ""}`}
                href="/review"
                key={it.id}
                onClick={(e) => {
                  e.preventDefault();
                  setIdx(i);
                }}
              >
                <div className="q-top">
                  <span className="q-sev warn" />
                  <span className="q-title">#{it.track_id} · {it.kind}</span>
                  <span className="q-count">{it.state}</span>
                </div>
                <div className="q-meta">{it.reason ?? t("无原因说明")}</div>
              </a>
            ))}
          </div>
        </aside>

                <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="review-head">
            <div className="cover">{liveItem ? String(liveItem.track_id).slice(-1) : "—"}</div>
            <div style={{ flex: 1, minWidth: 0 }}>
              <h1>{liveItem ? `曲目 #${liveItem.track_id}` : t("没有待复核项")}</h1>
              <div className="meta">
                {liveItem ? `${liveItem.kind} · ${liveItem.state} · 队列项 #${liveItem.id}` : t("队列为空时这里不显示任何演示内容")}
              </div>
              <div className="reason-row">
                <span className="reason hot">{liveItem ? liveItem.kind : "—"}</span>
                <span className="reason">{liveItem?.reason ?? t("无原因说明")}</span>
              </div>
            </div>
          </div>

          <div className="why">
            <b>{t("为什么进队列：", lang)}</b>
            {liveItem?.reason ?? t("当前没有待复核项。匹配/写入产生的冲突会出现在这里。")}
          </div>

          <div className="side-note" style={{ margin: "0 16px 12px" }}>
            {t("逐字段建议需要匹配引擎输出；当前队列项提供曲目、类型、原因与期望损失，可直接接受/拒绝。", lang)}
          </div>

          <div className="keys">
            <span><kbd>J</kbd><kbd>K</kbd>  {t("切换")}</span>
            <span><kbd>A</kbd>  {t("接受")}</span>
            <span><kbd>R</kbd>  {t("拒绝")}</span>
            <span><kbd>S</kbd>  {t("跳过")}</span>
          </div>
        </main>

                <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>{t("队列概览", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("待处理", lang)}</span><b>{q.data?.open ?? 0}</b></div>
            <div className="kv"><span>{t("每日预算", lang)}</span><b>{q.data?.budget ?? "—"}</b></div>
            <div className="kv"><span>{t("超出预算", lang)}</span><b>{q.data?.over_budget ? t("是", lang) : t("否", lang)}</b></div>
            <div className="kv"><span>{t("当前项", lang)}</span><b>{liveItem ? `#${liveItem.id}` : "—"}</b></div>
          </div>
          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("操作", lang)}</div>
          <div style={{ padding: "0 12px", display: "flex", flexDirection: "column", gap: 8 }}>
            <Link className="btn btn-ghost" to={liveItem ? `/match?track=${liveItem.track_id}` : "/match"}>{t("去匹配页看候选", lang)}</Link>
            <Link className="btn btn-ghost" to={`/track/${liveItem?.track_id ?? 0}`}>{t("打开曲目编辑", lang)}</Link>
          </div>
        </aside>
      </div>

      <div className="mbar">
        <button className="btn btn-ghost" onClick={() => act("skip")}>{t("跳过", lang)}</button>

        <button className="btn btn-primary" onClick={() => act("accept")}>{t("接受此条")}</button>
      </div>

      <Statusbar
        left={
          <>
            <span>
              {t("队列 {n} 张待确认", lang).replace("{n}", String(open))}
            </span>
            <span className="sep" />
            <span>{last || t("队列 {n} 张待确认", { n: open })}</span>
          </>
        }
        right={<a className="link" href="/jobs">{t("任务中心 →")}</a>}
      />
    </>
  );
}