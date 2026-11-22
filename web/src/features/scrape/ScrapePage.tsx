import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { Statusbar } from "../../components/Statusbar";
import { confirmDialog } from "../../components/Dialog";
import { t, useLang } from "../../i18n";
import { ApiError, scrapeApi, tracksApi } from "../../api/client";

const FIELD_LABEL: Record<string, string> = {
  title: "标题",
  artist: "艺术家",
  album: "专辑",
  year: "年份",
};

/**
 * 刮削建议：后台 worker 产出的字段建议在这里逐条确认。
 * 接受走 /api/patches（生成版本记录，可回退）；忽略只删建议、不改标签。
 * 语言策略：建议保留源站原文（如繁体），归一化不覆盖原始标签。
 */
export function ScrapePage() {
  const lang = useLang();
  const qc = useQueryClient();
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState<number | null>(null);

  const q = useQuery({
    queryKey: ["scrape-proposals"],
    queryFn: scrapeApi.proposals,
    retry: 0,
  });

  const items = q.data?.items ?? [];
  const totalFields = useMemo(
    () => items.reduce((n, it) => n + it.proposals.length, 0),
    [items],
  );

  const accept = async (trackId: number) => {
    const item = items.find((i) => i.track_id === trackId);
    if (!item) return;
    setBusy(trackId);
    try {
      await tracksApi.patch({
        track_id: trackId,
        changes: item.proposals.map((p) => ({ field: p.field, from: p.from, to: p.to })),
        source: { kind: "User" },
        request_id: `suggest-${trackId}-${Date.now()}`,
      });
      await scrapeApi.dismiss(trackId);
      setMsg(`已写入 ${item.proposals.length} 个字段（可到单曲历史回退）`);
      void qc.invalidateQueries({ queryKey: ["scrape-proposals"] });
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    } finally {
      setBusy(null);
    }
  };

  const dismiss = async (trackId: number) => {
    setBusy(trackId);
    try {
      await scrapeApi.dismiss(trackId);
      void qc.invalidateQueries({ queryKey: ["scrape-proposals"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `忽略失败：HTTP ${e.status}` : "忽略失败：后端不可达");
    } finally {
      setBusy(null);
    }
  };

  const acceptAll = async () => {
    const go = await confirmDialog({
      title: `全部接受 ${items.length} 首？`,
      body:
        `共 ${totalFields} 个字段会被写入，每首都生成版本记录可回退；` +
        `交给后台任务逐首执行，可在任务中心暂停或取消。建议保留源站原文，不转简体。`,
      okText: "全部接受",
    });
    if (!go) return;
    try {
      const r = await scrapeApi.applyAll();
      setMsg(`已入队 ${r.queued} 首，后台执行中；进度见任务中心，几秒后本页自动刷新`);
      setTimeout(() => void qc.invalidateQueries({ queryKey: ["scrape-proposals"] }), 4000);
      setTimeout(() => void qc.invalidateQueries({ queryKey: ["scrape-proposals"] }), 12000);
    } catch (e) {
      setMsg(e instanceof ApiError ? `入队失败：HTTP ${e.status}` : "入队失败：后端不可达");
    }
  };

  const onRecheckAll = async () => {
    const go = await confirmDialog({
      title: "重查此前没匹配到的曲目？",
      body:
        "会忽略 AcoustID 本地缓存（含「没匹配到」的 7 天缓存）重新查询，并在后台逐首执行。" +
        "已有建议或已处理的曲目不会重复查询。",
      okText: "开始重查",
    });
    if (!go) return;
    try {
      const r = await scrapeApi.recheckAll();
      setMsg(
        r.queued === 0
          ? "没有需要重查的曲目"
          : `已入队 ${r.queued} 首，后台重查中；结果会作为新建议出现在列表里`,
      );
      setTimeout(() => void qc.invalidateQueries({ queryKey: ["scrape-proposals"] }), 6000);
      setTimeout(() => void qc.invalidateQueries({ queryKey: ["scrape-proposals"] }), 20000);
    } catch (e) {
      setMsg(e instanceof ApiError ? `重查入队失败：HTTP ${e.status}` : "重查入队失败：后端不可达");
    }
  };

  const recheck = async (trackId: number) => {
    setBusy(trackId);
    try {
      await scrapeApi.propose(trackId, undefined, true);
      setMsg("已强制重查（忽略缓存），结果稍后刷新");
      setTimeout(() => void qc.invalidateQueries({ queryKey: ["scrape-proposals"] }), 4000);
    } catch (e) {
      setMsg(e instanceof ApiError ? `重查失败：HTTP ${e.status}` : "重查失败：后端不可达");
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          {t("刮削建议", lang)}
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {items.length} 首 · {totalFields} 个字段
        </span>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => void q.refetch()}>
          {t("刷新", lang)}
        </button>
        <button className="btn btn-ghost" onClick={() => void onRecheckAll()}>
          {t("重查无匹配", lang)}
        </button>
        <button className="btn btn-primary" disabled={items.length === 0} onClick={() => void acceptAll()}>
          {t("全部接受", lang)}
        </button>
      </Appbar>

      {msg && (
        <div className="err-banner" style={{ margin: "8px 16px 0" }}>
          {msg}
        </div>
      )}

      <div className="shell" style={{ padding: "0 16px 12px", flex: 1, minHeight: 0, display: "flex" }}>
        <main className="panel panel-solid" style={{ flex: 1, minHeight: 0, overflow: "auto" }}>
          {q.isLoading ? (
            <div className="side-note" style={{ padding: 24 }}>{t("加载中…", lang)}</div>
          ) : items.length === 0 ? (
            <div className="log-empty" style={{ padding: 32 }}>
              <b>{t("没有待确认的建议", lang)}</b>
              <span>
                {t(
                  "后台任务会自动查询 AcoustID + MusicBrainz，有差异时出现在这里。也可到单曲页手动查询。",
                  lang,
                )}
              </span>
            </div>
          ) : (
            <div className="suggest-list">
              {items.map((it) => (
                <div className="suggest-card" key={it.track_id}>
                  <div className="suggest-head">
                    <span className="suggest-track">#{it.track_id}</span>
                    <span className="suggest-title">
                      {it.current.title || t("(无标题)", lang)}
                      <span className="suggest-sub">
                        {" · "}
                        {it.current.artist || t("(无艺术家)", lang)}
                        {it.score !== null && ` · ${(it.score * 100).toFixed(1)}%`}
                      </span>
                    </span>
                    <div className="spacer" />
                    <button
                      className="btn btn-ghost"
                      style={{ height: 24, fontSize: 11 }}
                      disabled={busy === it.track_id}
                      onClick={() => void recheck(it.track_id)}
                      title={t("忽略缓存重新查询", lang)}
                    >
                      {t("重查", lang)}
                    </button>
                    <button
                      className="btn btn-ghost"
                      style={{ height: 24, fontSize: 11 }}
                      disabled={busy === it.track_id}
                      onClick={() => void dismiss(it.track_id)}
                    >
                      {t("忽略", lang)}
                    </button>
                    <button
                      className="btn btn-primary"
                      style={{ height: 24, fontSize: 11 }}
                      disabled={busy === it.track_id}
                      onClick={() => void accept(it.track_id)}
                    >
                      {t("接受", lang)}
                    </button>
                  </div>
                  <div className="suggest-fields">
                    {it.proposals.map((p) => (
                      <div className="suggest-row" key={p.field}>
                        <span className="suggest-field">{t(FIELD_LABEL[p.field] ?? p.field, lang)}</span>
                        <span className="suggest-from">{p.from || "—"}</span>
                        <span className="suggest-arrow">→</span>
                        <span className="suggest-to">{p.to}</span>
                      </div>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )}
        </main>
      </div>

      <Statusbar
        left={<span>{t("接受会生成版本记录，可在单曲历史回退；建议保留源站原文语言", lang)}</span>}
      />
    </>
  );
}
