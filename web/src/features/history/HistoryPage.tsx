import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useSearchParams, Link } from "react-router-dom";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { ApiError, tracksApi, type TrackTagsDto } from "../../api/client";


const FIELDS: [keyof TrackTagsDto, string][] = [
  ["title", "标题"],
  ["artist", "艺术家"],
  ["album", "专辑"],
  ["album_artist", "专辑艺术家"],
  ["year", "年份"],
  ["track_no", "轨号"],
  ["genre", "流派"],
  ["composer", "作曲"],
];

function fmtTs(sec: number) {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function val(v: unknown) {
  return v == null || v === "" ? "—" : String(v);
}

/** 历史版本（对照 design/history.html）：?track=:id 时走真实版本链。 */
/** 写入来源徽标：让「回退」「批量」「按文件名」在历史里能一眼分开。 */
function originLabel(
  origin: string | null | undefined,
  lang: ReturnType<typeof useLang>,
): { text: string; tone: string } | null {
  if (!origin) return null;
  if (origin.startsWith("revert:")) {
    const ver = origin.slice("revert:".length);
    return { text: t("回退自 V-{v}", { v: ver }, lang), tone: "wait" };
  }
  if (origin === "batch") return { text: t("批量动作", lang), tone: "ok" };
  if (origin === "name-to-tag") return { text: t("按文件名补全", lang), tone: "ok" };
  if (origin === "scrape") return { text: t("刮削写入", lang), tone: "ok" };
  return { text: origin, tone: "none" };
}

export function HistoryPage() {
  const lang = useLang();
  const [sp] = useSearchParams();
  const trackId = Number(sp.get("track") ?? 0) || 0;
  const live = trackId > 0;
  const qc = useQueryClient();
  const q = useQuery({
    queryKey: ["versions", trackId],
    queryFn: () => tracksApi.versions(trackId),
    enabled: live,
    retry: 1,
  });
  const items = useMemo(() => q.data?.items ?? [], [q.data]);
  const [selId, setSelId] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const chosen = items.find((v) => v.id === selId) ?? items[0];
  const current = items[0];

  const revert = async () => {
    if (!live || !chosen) {
      setMsg("演示数据：接上后端后这里会真正回退");
      return;
    }
    try {
      const r = await tracksApi.revert(trackId, chosen.id);
      setMsg(r.outcome === "noop" ? "无变化（文件已是该版本内容）" : `已回退到版本 #${chosen.id}`);
      setSelId(null);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["track", trackId] });
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `回退失败：HTTP ${e.status}` : "回退失败：后端不可达");
    }
  };

  const changed = live
    ? FIELDS.filter(([k]) => val(current?.tags?.[k]) !== val(chosen?.tags?.[k]))
    : [];

  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("历史版本", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile" onClick={() => { if (items[1]) { setSelId(items[1].id); setMsg(`已选中 V-${items[1].id} 与当前版本对比`); } else { setMsg(t("至少需要两个版本才能对比", lang)); } }}>{t("对比任意两个版本", lang)}</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{live ? t("曲目 #{n}", { n: trackId }) : "—"}</div>
            {live ? (
              <div className="nav-item active">{t("曲目 #{n}", { n: trackId })}<span className="count">{items.length}</span></div>
            ) : (
              <div className="side-note" style={{ margin: 8 }}>{t("从曲库打开一首曲目再查看历史版本。", lang)}</div>
            )}
            <div className="side-divider" />
            <div className="side-title">{t("说明", lang)}</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              {t("回退不会删除历史，而是生成一条新的「回退」记录。", lang)}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>{live ? `#${trackId}` : t("历史版本", lang)}</h1>
            <div className="meta">
              {live
                ? t("真实版本链：{n} 个版本（点击选中后可回退）", { n: items.length })
                : t("未选择曲目：从曲库进入单曲后查看版本链", lang)}
            </div>
          </div>

          <div className="timeline">
            {live
              ? items.map((v, i) => (
                  <div
                    className={`tl-item${chosen?.id === v.id ? " sel" : ""}`}
                    key={v.id}
                    onClick={() => setSelId(v.id)}
                    style={{ cursor: "pointer" }}
                  >
                    <span className={`tl-dot ${i === 0 ? "scrape" : "user"}`} />
                    <div style={{ minWidth: 0 }}>
                      <div className="tl-top">
                        <span className="tl-op">{i === 0 ? t("当前版本", lang) : t("历史版本", lang)}</span>
                        <span className="tl-id">V-{v.id}</span>
                        <span className="tl-ts">{fmtTs(v.created_at)}</span>
                      </div>
                      <div className="tl-meta">
                        <span className={`badge ${i === 0 ? "wait" : "none"}`}>{v.tags_hash.slice(0, 8)}</span>
                        <span className="tl-reason">commit {v.commit_id ?? "—"}</span>
                      </div>
                      {v.decision && (
                        <div className="tl-meta" style={{ marginTop: 4 }}>
                          <span className={"badge " + (v.decision.source === "user" ? "none" : "ok")}>
                            {v.decision.source === "user"
                              ? t("人工写入", lang)
                              : t("自动写入 {lv}", { lv: v.decision.level_label ?? "" })}
                          </span>
                          {(() => {
                            const o = originLabel(v.decision.origin, lang);
                            return o ? (
                              <span className={"badge " + o.tone}>{o.text}</span>
                            ) : null;
                          })()}
                          {v.decision.confidence != null && (
                            <span className="tl-reason">
                              {t("置信度 {c}", {
                                c: (v.decision.confidence * 100).toFixed(0) + "%",
                              })}
                            </span>
                          )}
                          {v.decision.sampled && (
                            <span className="tl-reason">{t("已进抽检", lang)}</span>
                          )}
                          {v.decision.changes && v.decision.changes.length > 0 && (
                            <span className="tl-reason">
                              {t("改了 {n} 个字段", { n: v.decision.changes.length })}
                            </span>
                          )}
                        </div>
                      )}
                    </div>
                  </div>
                ))
              : null}
          </div>

          <div style={{ borderTop: "1px solid var(--line)", padding: "12px 16px 4px", fontSize: "var(--t-xs)", color: "var(--muted)" }}>
            {live
              ? chosen
                ? t("选中版本：V-{id} · {ts}（{m} 个字段与当前不同）", { id: chosen.id, ts: fmtTs(chosen.created_at), m: changed.length })
                : t("该曲目还没有版本记录")
              : t("未选择曲目")}
          </div>

          <div className="diff-table" style={{ padding: "0 0 12px" }}>
            {live
              ? changed.length === 0
                ? (
                    <div className="diff-row2" key="none">
                      <span /><span className="k">{t("无差异")}</span>
                      <span className="now">—</span><span className="arrow">=</span><span className="to">—</span>
                    </div>
                  )
                : changed.map(([k, label]) => (
                    <div className="diff-row2 changed" key={k}>
                      <span><span className="checkbox" /></span>
                      <span className="k">{label}</span>
                      <span className="now">{val(current?.tags?.[k])}</span>
                      <span className="arrow">→</span>
                      <span className="to">{val(chosen?.tags?.[k])}</span>
                    </div>
                  ))
              : (
                  <div className="side-note" style={{ padding: "0 16px 8px" }}>{t("未选择曲目时不显示字段差异；从曲库打开单曲后再看。", lang)}</div>
                )}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>{t("回退到选中版本", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="rv-card">
              <div className="rv-state">
                <span className="rv-label">{t("当前状态")}</span>
                <span className="rv-main">
                  {live ? val(current?.tags?.title) : "—"}
                  <em>{live ? `${val(current?.tags?.year)} · ${val(current?.tags?.genre)}` : "—"}</em>
                </span>
              </div>
              <div className="rv-arrow">{t("回退")}</div>
              <div className="rv-state target">
                <span className="rv-label">
                  
                  {t("选中版本")}{live && chosen ? ` · V-${chosen.id}` : ""}
                </span>
                <span className="rv-main">
                  {live ? val(chosen?.tags?.title) : "—"}
                  <em>{live ? `${val(chosen?.tags?.year)} · ${val(chosen?.tags?.genre)}` : "—"}</em>
                </span>
              </div>
            </div>

            {msg && <div className="err-banner" style={{ marginTop: 8 }}>{msg}</div>}

            <div className="kv"><span>{t("影响")}</span><b>{t("{n} 首", { n: 1 })} · {live ? t("{n} 个字段", { n: changed.length }) : "—"}</b></div>
            <div className="kv"><span>{t("文件快照")}</span><b style={{ color: "var(--success)" }}>{t("可用")}</b></div>
            <div className="kv"><span>{t("操作后")}</span><b>{t("新增一条记录，不删历史")}</b></div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void revert()}>{t("回退到此版本", lang)}</button>
            <button className="btn btn-ghost">{t("与当前版本对比", lang)}</button>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            
            {t("回退会生成一条")}<b>{t("新的")}</b>{t("版本记录，随时还能再回退；标签与文件都会还原到快照状态。")}
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span className="hide-sm">
              {live ? t("共 {n} 个版本", { n: items.length }) : t("保留 20 个版本/首 · 最早可追溯 2026-10-01")}
            </span>
            <span className="sep" />
            <span className="hide-sm">{live ? t("曲目 #{n}", { n: trackId }) : "—"}</span>
          </>
        }
        right={<Link className="link" to="/jobs">{t("任务中心 →")}</Link>}
      />
    </>
  );
}