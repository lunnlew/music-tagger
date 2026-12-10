import { useEffect, useState } from "react";
import { useNavigate, useSearchParams, Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { confirmDialog } from "../../components/Dialog";
import { t, useLang } from "../../i18n";
import { useTransientMessage } from "../../components/useTransientMessage";
import { useLibrary } from "../../state/library";
import {
  ApiError,
  matchApi,
  matchPickView,
  matchSourceSummary,
  tracksApi,
  type ScoreBreakdown,
} from "../../api/client";
import { ScoreBreakdownTable } from "./ScoreBreakdownTable";
import { activeCandidateIndex } from "./candidatePicks";
import { hiddenCandidateCount, visibleCandidateIndexes } from "./candidatePicks";
import { FIELD_LABEL } from "../library/fieldLabels";

const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(Math.round(s % 60)).padStart(2, "0")}`;

/** 后端 ScoringWeights 的默认值（合计 1.0）：界面按同一套解释分数 */
type ScoreKey = Exclude<keyof ScoreBreakdown, "known" | "total">;
const WEIGHTS: { key: ScoreKey; w: number; label: string }[] = [
  { key: "title", w: 0.32, label: "标题" },
  { key: "artist", w: 0.18, label: "艺术家" },
  { key: "album", w: 0.14, label: "专辑" },
  { key: "duration", w: 0.16, label: "时长" },
  { key: "track", w: 0.1, label: "曲序" },
  { key: "trust", w: 0.06, label: "源可信度" },
  { key: "year", w: 0.04, label: "年份" },
];

/** 专辑匹配（真实 /api/match → 候选；来源取候选自身 source，确认对齐写标签）。 */
export function MatchPage() {
  const lang = useLang();
  const [sp] = useSearchParams();
  const nav = useNavigate();
  const qc = useQueryClient();
  const { current } = useLibrary();
  const paramId = Number(sp.get("track") ?? 0);

  const list = useQuery({
    queryKey: ["tracks-min", current.id],
    queryFn: () => tracksApi.list(current.id, 0, 200),
    enabled: current.id > 0,
  });
  const trackId = paramId > 0 ? paramId : list.data?.items[0]?.id ?? 0;
  const detail = useQuery({
    queryKey: ["track", trackId],
    queryFn: () => tracksApi.get(trackId),
    enabled: trackId > 0,
  });
  const match = useQuery({
    queryKey: ["match", trackId],
    queryFn: () => matchApi.run(trackId),
    enabled: trackId > 0,
    retry: 0,
  });

  const cands = match.data?.candidates ?? [];
  const tags = detail.data?.tags;
  const [picked, setPicked] = useState(0);
  // 用户是否**显式**选过候选。后端说「不确定」时，第一个候选不再是默认答案，
  // 必须让人自己选一次，否则等于把猜测当结果写进标签。
  const [chosen, setChosen] = useState(false);
  // #961：候选条默认只露前 4 个，剩下的用「加载更多 +N」展开——旧实现直接
  // `slice(0, 4)`，第 5 个以后没有任何入口，选不到更合适的候选。
  const [allCands, setAllCands] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useTransientMessage(6000);
  const pickInfo = match.data?.pick;
  const ambiguous = pickInfo?.ambiguous === true;
  const needChoice = ambiguous && !chosen;
  // 左栏列表 / 右上 pill / 打分构成表共用这一个下标（#967：判据抽到 candidatePicks，
  // 边界有单测：0 个候选与「分数接近且没选过」都不产生选中态）。
  const activeIdx = activeCandidateIndex({
    picked,
    chosen,
    ambiguous,
    count: cands.length,
  });
  const sel = activeIdx >= 0 ? cands[activeIdx] : undefined;
  // #490：来源标注与右栏卡片都从候选数据换算，不再写死 MusicBrainz / 0 分。
  const sourceSummary = matchSourceSummary(cands);
  const pickView = matchPickView(cands.length, activeIdx, sel?.score ?? null);

  useEffect(() => {
    setPicked(0);
    setChosen(false);
    // 换曲目 / 重新匹配后收起候选条，否则上一轮的「已展开」会带到新候选上。
    setAllCands(false);
  }, [trackId, match.dataUpdatedAt]);

  const adopt = async () => {
    if (!sel || !tags) return;
    const ok = await confirmDialog({
      title: `把「${tags.title ?? "未命名"}」的专辑信息写成「${sel.title}」？`,
      body: `来源：${sel.source}${sel.year ? ` · ${sel.year}` : ""}\n会写入专辑/艺术家/年份，并生成一条版本记录，可回退。`,
      okText: "写入标签",
    });
    if (!ok) return;
    setBusy(true);
    try {
      const changes = [{ field: "album", from: tags.album ?? "", to: sel.title }];
      if (sel.artist) changes.push({ field: "artist", from: tags.artist ?? "", to: sel.artist });
      if (sel.year) {
        const yearField = [{ field: "year", from: String(tags.year ?? ""), to: String(sel.year) }];
        changes.push(...yearField);
      }
      await tracksApi.patch({
        track_id: trackId,
        changes,
        source: { kind: "User" },
        request_id: `match-${trackId}-${Date.now()}`,
        // 手动写入：不走分级自动化，置信度不适用
        confidence: null,
        // 写入来源（#498 验收 3）：历史页显示「从哪个动作来的」，不是一律「手动编辑」
        origin: "match",
      });
      setMsg("已写入标签，跳到复核");
      void qc.invalidateQueries({ queryKey: ["track", trackId] });
      nav("/review");
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? `写入失败：HTTP ${e.status}${e.status === 403 ? "（只读模式不允许写入）" : ""}`
          : "写入失败：后端不可达",
      );
    } finally {
      setBusy(false);
    }
  };

  const empty = !current.id;

  // #495：曲目列表取不到时，trackId 会落到 0，detail / match 两个查询直接不启用——
  // 页面于是显示「候选 0 · 无候选 · 没有返回候选」，读起来像「这首没有候选」。
  // 那是把请求失败伪装成结果为空，所以这里直接给错误态。
  if (list.isError) {
    const listStatus = list.error instanceof ApiError ? list.error.status : null;
    return (
      <AppShell mainClassName="plain">
        <h1 className="visually-hidden">{t("匹配", lang)}</h1>
        <ErrorState
          testId="match-error"
          title={
            listStatus !== null
              ? t("匹配页加载失败（HTTP {status}）").replace("{status}", String(listStatus))
              : t("匹配页加载失败：后端不可达")
          }
          desc={t("这不是「没有候选」——曲目列表没取到。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
          retryLabel={t("重试")}
          onRetry={() => void list.refetch()}
          action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
        />
      </AppShell>
    );
  }

  return (
    <AppShell
      mainClassName="plain"
      barRight={
        <>
          <button className="btn btn-ghost hide-mobile" onClick={() => void match.refetch()} disabled={match.isFetching || trackId === 0}>
            {match.isFetching ? t("查询中…", lang) : t("换候选", lang)}
          </button>
          <button data-testid="match-adopt" className="btn btn-primary" onClick={() => void adopt()} disabled={!sel || busy || !tags}>
            {busy ? t("写入中…", lang) : t("确认对齐", lang)}
          </button>
        </>
      }
      statusLeft={
        <>
          <span>
            {t("曲目 #{n}", { n: trackId || "—" })}  {t("· 候选")} <b className="num">{cands.length.toLocaleString("zh-CN")}</b>
          </span>
          <span className="sep" />
          <span className="hide-sm">
            {cands.length > 0
              ? t("来源：{s}", { s: sourceSummary.sources.join(" + ") || "—" })
              : t("无候选", lang)}
          </span>
        </>
      }
      statusRight={<Link className="link" to="/review">{t("去复核 →", lang)}</Link>}
    >

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("候选 release", lang)} <span className="num">{cands.length.toLocaleString("zh-CN")}</span></div>
            {msg && <div data-testid="match-msg" className="side-note" style={{ margin: "0 8px 8px" }}>{msg}</div>}
            {cands.length === 0 && (
              <div className="side-note" style={{ margin: "0 8px" }}>
                {match.isLoading
                  ? t("正在查询候选…", lang)
                  : match.isError
                    ? match.error instanceof ApiError
                      ? t("查询失败：HTTP {status} · {msg}", { status: match.error.status, msg: match.error.body.slice(0, 120) })
                      : t("查询失败：后端不可达或未登录", lang)
                    : t("没有返回候选（标题/艺术家可能太独特，或候选源已禁用）", lang)}
              </div>
            )}
            {pickInfo && cands.length >= 2 && (
              <div className="side-note" style={{ margin: "0 0 8px" }}>
                {ambiguous
                  ? t("两个候选分数接近（差 {m} 分），系统不能确定是哪一个——请先手动选一个", {
                      m: pickInfo.margin.toFixed(2),
                    })
                  : t("第一名领先第二名 {m} 分；分差越小越需要人工确认", {
                      m: pickInfo.margin.toFixed(2),
                    })}
              </div>
            )}
            {cands.map((c, i) => (
              <button
                key={`${c.source}-${c.release_id}`}
                data-testid={`match-candidate-${i}`}
                className={`cand${i === activeIdx ? " active" : ""}`}
                onClick={() => {
                  setPicked(i);
                  setChosen(true);
                }}
              >
                <span className="name">
                  {c.title} — {c.artist}
                </span>
                <span className="score">{Math.round(c.score * 100)}</span>
                <span className="from">
                  {c.source} · {c.year ?? t("年份未知")} · {c.track_count}  {t("首")}
                  <br />
                  release: {c.release_id}
                </span>
              </button>
            ))}

            <div className="side-divider" />
            <div className="side-title">{t("对齐方式", lang)}</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--color-text-muted)", lineHeight: 1.8 }}>
              {t("当前只取候选级信息（专辑名/艺术家/年份）。逐轨对齐需要 release 详情（recordings），接口尚未接入——所以这里显示的是真实候选，不是编造的逐轨状态。", lang)}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="match-head">
            <div className="cover">{(tags?.album || tags?.title || "音").slice(0, 1)}</div>
            <div>
              <h1>{tags?.title || t("未选择曲目")}</h1>
              <div className="meta">
                {tags
                  ? t("{artist} · {year} · {dur} · 曲目 #{id}", { artist: tags.artist ?? t("未知艺术家"), year: tags.year ?? t("年份未知"), dur: fmtDur(detail.data?.track.duration_sec ?? 0), id: trackId })
                  : empty
                    ? t("还没有库，先到设置里建库")
                    : "正在加载曲目…"}
              </div>
            </div>
            <div className="cands" data-testid="match-cands">
              {visibleCandidateIndexes(cands.length, allCands).map((i) => {
                const c = cands[i];
                if (!c) return null;
                return (
                  <button
                    key={`${c.release_id}-${i}`}
                    className={`cand-pill${i === activeIdx ? " on" : ""}`}
                    aria-pressed={i === activeIdx}
                    title={`${c.title}${c.artist ? ` — ${c.artist}` : ""}`}
                    onClick={() => {
                      setPicked(i);
                      setChosen(true);
                    }}
                  >
                    <b>{c.source === "musicbrainz" ? "MB" : c.source}</b>
                    <span>{Math.round(c.score * 100)}</span>
                  </button>
                );
              })}
              {hiddenCandidateCount(cands.length, allCands) > 0 && (
                <button
                  type="button"
                  className="cand-pill cand-more"
                  data-testid="match-cands-more"
                  onClick={() => setAllCands(true)}
                >
                  <b>{t("更多 {n} 个候选", { n: hiddenCandidateCount(cands.length, allCands) }, lang)}</b>
                </button>
              )}
            </div>
          </div>

          <div className="align">
            <div className="align-head">
              <span>{t("本地曲目")}</span><span>{t("时长")}</span><span aria-label={t("对应")}>↔</span><span>{t("源候选")}</span><span>{t("年份")}</span><span>{t("状态")}</span>
            </div>
            {tags ? (
              <div className="align-row">
                <span className="t">{tags.title || t("（无标题）")}</span>
                <span className="n">{fmtDur(detail.data?.track.duration_sec ?? 0)}</span>
                <span className="arrow">↔</span>
                <span className="t">
                  {sel ? `${sel.title} — ${sel.artist}` : needChoice ? t("请先选一个候选") : t("未选择候选")}
                </span>
                <span className="n">{sel?.year ?? "—"}</span>
                <span>
                  <span className={`badge ${sel ? "ok" : "wait"}`}>{sel ? `${Math.round(sel.score * 100)} 分` : t("无候选")}</span>
                </span>
              </div>
            ) : (
              <div className="align-row">
                <span className="t">—</span><span className="n">—</span><span className="arrow">↔</span>
                <span className="t">—</span><span className="n">—</span><span><span className="badge wait">{t("无数据")}</span></span>
              </div>
            )}
          </div>

          <div className="sb-section">
            <ScoreBreakdownTable
              candidates={cands}
              t={(key, vars) => t(key, vars, lang)}
              activeIndex={activeIdx}
              onPick={(i) => {
                setPicked(i);
                setChosen(true);
              }}
            />
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>{t("对齐结果", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="al-card">
              <div className="al-head">
                <span className="al-num">
                  {pickView.scoreText}
                  {pickView.badge === "scored" && <span>/100</span>}
                </span>
                <span
                  className={`badge ${pickView.badge === "scored" ? "ok" : pickView.badge === "pick" ? "wait" : "none"}`}
                >
                  {pickView.badge === "scored"
                    ? t("候选分数", lang)
                    : pickView.badge === "pick"
                      ? t("请先选一个候选", lang)
                      : t("暂无候选", lang)}
                </span>
              </div>
              <div className="al-bar">
                <i style={{ width: `${pickView.barPct}%` }} />
              </div>
              <div className="al-legend">
                <span>
                  <i className="dot ok" />
                  
                  {t("候选")} <span className="num">{pickView.candidateCount.toLocaleString("zh-CN")}</span>
                </span>
                <span>
                  <i className="dot warn" />
                  
                  {t("选中 #")}<span className="num">{pickView.selectedNo.toLocaleString("zh-CN")}</span>
                </span>
              </div>
            </div>
          </div>

          {sel?.breakdown && (
            <>
              <div className="section-title" style={{ margin: "14px 0 4px" }}>
                {t("为什么是它", lang)}
              </div>
              <div style={{ padding: "0 12px" }}>
                {WEIGHTS.map(({ key, w, label }, i) => {
                  const v = sel.breakdown?.[key] ?? 0;
                  const unknown = sel.breakdown?.known?.[i] === false;
                  return (
                    <div className="kv" key={key} title={`${label}：${unknown ? "没有可比信息" : `贡献 ${(v * w).toFixed(2)}`}`}>
                      <span>{t(label, lang)}</span>
                      <b style={{ opacity: unknown ? 0.45 : 1 }}>
                        {(v * w).toFixed(2)}
                        <span style={{ opacity: 0.5, fontSize: "var(--t-xs)" }}> / {w}</span>
                      </b>
                    </div>
                  );
                })}
                <div className="side-note" style={{ padding: "6px 0 0", margin: 0 }}>
                  {t("半透明 = 这一项没有可比的信息（按中性计，不奖不罚）", lang)}
                </div>
              </div>
            </>
          )}

          {sel && (
            <div style={{ padding: "0 12px" }}>
              {sel.evidence && sel.evidence.length > 0 ? (
                <>
                  <div className="section-title" style={{ margin: "14px 0 4px" }}>
                    {t("来源证据", lang)}
                  </div>
                  {sel.evidence.map((e) => (
                    <div className="kv" key={e.field}>
                      <span>{t(FIELD_LABEL[e.field] ?? e.field, lang)}</span>
                      <b>{t("{a} 家一致 · {c} 家冲突", { a: e.agree, c: e.conflict })}</b>
                    </div>
                  ))}
                </>
              ) : (
                <div className="side-note" style={{ padding: "6px 0 0", margin: 0 }}>
                  {t("没有独立来源信号：高分只说明文字相似，不能当成已被证实", lang)}
                </div>
              )}
            </div>
          )}

          <div className="section-title" style={{ margin: "14px 0 4px" }}>{t("偏差项", lang)}</div>
          <div className="side-note" style={{ margin: "0 12px" }}>
            {t("逐轨偏差需要 release 详情，当前接口只到候选级。", lang)}
          </div>

          <div style={{ padding: "0 12px" }}>
            <div className="kv" style={{ marginTop: 8 }}>
              <span>{t("候选数", lang)}</span>
              <b className="num">{cands.length.toLocaleString("zh-CN")}</b>
            </div>
            <div className="kv">
              <span>{t("源", lang)}</span>
              <b>{sel?.source ?? (sourceSummary.sources.join(" + ") || "—")}</b>
            </div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            {t("确认对齐会把候选的专辑名/艺术家/年份写入本地标签，并生成一条版本记录，可回退。", lang)}
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 12 }}>
            <button
              className="btn btn-ghost"
              disabled={cands.length < 2}
              onClick={() => {
                setPicked((p) => (cands.length ? (p + 1) % cands.length : 0));
                setChosen(true);
              }}
            >
              {t("换一个 release", lang)}
            </button>
          </div>
        </aside>
      </div>
    </AppShell>
  );
}
