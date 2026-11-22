import { useEffect, useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { useTransientMessage } from "../../components/useTransientMessage";
import { useLibrary } from "../../state/library";
import { ApiError, matchApi, tracksApi } from "../../api/client";

const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(Math.round(s % 60)).padStart(2, "0")}`;

/** 专辑匹配（真实 /api/match → MusicBrainz 候选；确认对齐写标签）。 */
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
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useTransientMessage(6000);
  const sel = cands[Math.min(picked, Math.max(cands.length - 1, 0))];

  useEffect(() => {
    setPicked(0);
  }, [trackId, match.dataUpdatedAt]);

  const adopt = async () => {
    if (!sel || !tags) return;
    const ok = window.confirm(
      `把曲目「${tags.title ?? "未命名"}」的专辑信息写成「${sel.title}」？\n来源：${sel.source}${sel.year ? ` · ${sel.year}` : ""}`,
    );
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

  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="/library" style={{ textDecoration: "none" }} onClick={(e) => { e.preventDefault(); nav("/library"); }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("title.match", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile" onClick={() => void match.refetch()} disabled={match.isFetching || trackId === 0}>
          {match.isFetching ? t("match.queryingShort", lang) : t("match.refresh", lang)}
        </button>
        <button className="btn btn-primary" onClick={() => void adopt()} disabled={!sel || busy || !tags}>
          {busy ? t("act.saving", lang) : t("match.confirm", lang)}
        </button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("match.candidates", lang)}（{cands.length}）</div>
            {msg && <div className="side-note" style={{ margin: "0 8px 8px" }}>{msg}</div>}
            {cands.length === 0 && (
              <div className="side-note" style={{ margin: "0 8px" }}>
                {match.isLoading
                  ? t("match.querying", lang)
                  : match.isError
                    ? t("match.failed", lang)
                    : t("match.none", lang)}
              </div>
            )}
            {cands.map((c, i) => (
              <button
                key={`${c.source}-${c.release_id}`}
                className={`cand${i === picked ? " active" : ""}`}
                style={{ marginBottom: 8, width: "100%", textAlign: "left", background: "none", border: 0 }}
                onClick={() => setPicked(i)}
              >
                <span className="name">
                  {c.title} — {c.artist}
                </span>
                <span className="score">{Math.round(c.score * 100)}</span>
                <span className="from">
                  {c.source} · {c.year ?? "年份未知"} · {c.track_count} 首
                  <br />
                  release: {c.release_id}
                </span>
              </button>
            ))}

            <div className="side-divider" />
            <div className="side-title">{t("match.alignHow", lang)}</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              {t("match.alignNote", lang)}
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="match-head">
            <div className="cover">{(tags?.album || tags?.title || "音").slice(0, 1)}</div>
            <div>
              <h1>{tags?.title || "未选择曲目"}</h1>
              <div className="meta">
                {tags
                  ? `${tags.artist ?? "未知艺术家"} · ${tags.year ?? "年份未知"} · ${fmtDur(detail.data?.track.duration_sec ?? 0)} · 曲目 #${trackId}`
                  : empty
                    ? "还没有库，先到设置里建库"
                    : "正在加载曲目…"}
              </div>
            </div>
            <div className="cands">
              {cands.slice(0, 4).map((c, i) => (
                <button key={`${c.release_id}-${i}`} className={`cand-pill${i === picked ? " on" : ""}`} onClick={() => setPicked(i)}>
                  <b>{c.source === "musicbrainz" ? "MB" : c.source}</b>
                  <span>{Math.round(c.score * 100)}</span>
                </button>
              ))}
            </div>
          </div>

          <div className="align">
            <div className="align-head">
              <span>本地曲目</span><span>时长</span><span></span><span>源候选</span><span>年份</span><span>状态</span>
            </div>
            {tags ? (
              <div className="align-row">
                <span className="t">{tags.title || "（无标题）"}</span>
                <span className="n">{fmtDur(detail.data?.track.duration_sec ?? 0)}</span>
                <span className="arrow">↔</span>
                <span className="t">{sel ? `${sel.title} — ${sel.artist}` : "未选择候选"}</span>
                <span className="n">{sel?.year ?? "—"}</span>
                <span>
                  <span className={`badge ${sel ? "ok" : "wait"}`}>{sel ? `${Math.round(sel.score * 100)} 分` : "无候选"}</span>
                </span>
              </div>
            ) : (
              <div className="align-row">
                <span className="t">—</span><span className="n">—</span><span className="arrow">↔</span>
                <span className="t">—</span><span className="n">—</span><span><span className="badge wait">无数据</span></span>
              </div>
            )}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>{t("match.result", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="al-card">
              <div className="al-head">
                <span className="al-num">
                  {sel ? Math.round(sel.score * 100) : 0}
                  <span>/100</span>
                </span>
                <span className={`badge ${sel ? "ok" : "none"}`}>{sel ? t("match.score", lang) : t("match.noCands", lang)}</span>
              </div>
              <div className="al-bar">
                <i style={{ width: `${sel ? Math.round(sel.score * 100) : 0}%` }} />
              </div>
              <div className="al-legend">
                <span>
                  <i className="dot ok" />
                  候选 {cands.length}
                </span>
                <span>
                  <i className="dot warn" />
                  选中 #{sel ? picked + 1 : 0}
                </span>
              </div>
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 0 4px" }}>{t("match.deviation", lang)}</div>
          <div className="side-note" style={{ margin: "0 12px" }}>
            {t("match.deviationNote", lang)}
          </div>

          <div style={{ padding: "0 12px" }}>
            <div className="kv" style={{ marginTop: 8 }}>
              <span>{t("match.count", lang)}</span>
              <b>{cands.length}</b>
            </div>
            <div className="kv">
              <span>{t("match.source", lang)}</span>
              <b>{sel?.source ?? "—"}</b>
            </div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            {t("match.adoptNote", lang)}
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 12 }}>
            <button className="btn btn-primary" onClick={() => void adopt()} disabled={!sel || busy}>
              {t("match.confirmReview", lang)}
            </button>
            <button
              className="btn btn-ghost"
              disabled={cands.length < 2}
              onClick={() => setPicked((p) => (cands.length ? (p + 1) % cands.length : 0))}
            >
              {t("match.changeRelease", lang)}
            </button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>
              曲目 #{trackId || "—"} · 候选 <b>{cands.length}</b>
            </span>
            <span className="sep" />
            <span className="hide-sm">来自 /api/match（MusicBrainz）</span>
          </>
        }
        right={<a className="link" href="/review">{t("act.goReview", lang)}</a>}
      />
    </>
  );
}