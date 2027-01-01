import { useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { t } from "../../i18n";
import { Btn } from "../../components/ui";
import { confirmDialog, runWriteFile } from "../../components/Dialog";
import { ApiError, coverApi, fileWriteApi, scrapeApi, tracksApi } from "../../api/client";
import { acceptSucceeded } from "../review/acceptTargets";
import { reasonLabel } from "../review/reasonLabel";
import { useReadOnly } from "./useReadOnly";
import { FIELD_LABEL } from "./fieldLabels";

export interface DetailTrack {
  id: number;
  title: string | null;
  artist: string | null;
  album: string | null;
  year: number | null;
  duration_sec: number;
  rel_path: string;
  status: string;
  genre?: string | null;
  track_no?: number | null;
  has_cover?: boolean;
  fp_status?: string;
}

const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

/**
 * 曲库右栏：刮削决策面板。
 * 只回答三件事：这条建议从哪来、改哪些字段、我要不要接受。
 */
export function DetailPanel({ track }: { track?: DetailTrack | null }) {
  const qc = useQueryClient();
  const trk = track ?? null;
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const readOnly = useReadOnly();

  const pendingQ = useQuery({
    queryKey: ["scrape-proposals", "detail", trk?.id],
    queryFn: () => scrapeApi.proposals({ trackId: trk!.id }),
    enabled: !!trk,
    retry: 0,
  });
  const pending = (pendingQ.data?.items ?? []).find((it) => it.track_id === trk?.id) ?? null;

  // 扩展字段 + 来源：让用户看见"每个值从哪来、多可信"。
  const fieldsQ = useQuery({
    queryKey: ["track-fields", trk?.id],
    queryFn: () => tracksApi.get(trk!.id),
    enabled: !!trk,
    retry: 0,
  });
  const srcQ = useQuery({
    queryKey: ["field-sources", trk?.id],
    queryFn: () => tracksApi.fieldSources(trk!.id),
    enabled: !!trk,
    retry: 0,
  });
  const tags = (fieldsQ.data as { tags?: Record<string, unknown> } | undefined)?.tags ?? {};
  // 待写盘（ADR-0001）：接受过的值还没落进音频文件
  const pendingWrite =
    ((fieldsQ.data as { track?: { pending_write?: boolean } } | undefined)?.track?.pending_write ??
      false) === true;
  const srcMap = new Map((srcQ.data?.items ?? []).map((it) => [it.field, it]));
  const extRows: [string, string][] = [
    // 核心字段与扩展字段合成一张表：原「当前标签」区块已并入这里，
    // 避免同一首曲子出现两个内容重叠的「当前标签」。
    ["title", "标题"],
    ["artist", "艺术家"],
    ["album_artist", "专辑艺术家"],
    ["album", "专辑"],
    ["year", "年份"],
    ["track_no", "曲序"],
    ["disc_no", "碟号"],
    ["genre", "流派"],
    ["composer", "作曲"],
    ["label", "厂牌"],
    ["catalog_no", "发行编号"],
    ["isrc", "ISRC"],
    ["barcode", "条码"],
    ["language", "语言"],
    ["script", "文字"],
    ["media", "介质"],
    ["bpm", "BPM"],
    ["initial_key", "调号"],
    ["disc_total", "总碟数"],
    ["track_total", "总曲目数"],
    ["release_date", "发行日期"],
    ["release_country", "发行地区"],
    ["genres", "风格"],
    ["external_ids", "外部 id"],
  ];
  const fmtVal = (v: unknown): string => {
    if (v === null || v === undefined || v === "") return "";
    if (Array.isArray(v)) return v.join(" / ");
    if (typeof v === "object") {
      return Object.entries(v as Record<string, string>)
        .map(([k, val]) => `${k}:${val}`)
        .join(" ");
    }
    return String(v);
  };
  const extNonEmpty = extRows
    .map(([k, label]) => [k, label, fmtVal(tags[k])] as [string, string, string])
    .filter(([, , v]) => v !== "");
  // 默认不改简繁用字（源站多为繁体，照改会把简体标签全变繁体）
  const realChanges = (pending?.proposals ?? []).filter((p) => !p.script_only);

  // 文件信息（设计稿：右栏默认页签就是一张信息网格，不再留白）
  const fileInfo = (() => {
    const ext = (trk?.rel_path ?? "").split(".").pop()?.toUpperCase() || "—";
    const versions = (fieldsQ.data as { versions?: number } | undefined)?.versions ?? 0;
    const fpLabel: Record<string, string> = {
      pending: t("待计算"), running: t("计算中"), done: t("已完成"), failed: t("失败"),
    };
    return {
      format: ext,
      cover: trk?.has_cover ? t("已缓存") : t("无"),
      fingerprint: fpLabel[trk?.fp_status ?? "pending"] ?? t("待计算"),
      versions,
    };
  })();
  // 核心字段完整度：让「还差什么」一眼可见
  const coreKeys = ["title", "artist", "album", "year", "genre", "track_no"];
  const filledCore = coreKeys.filter((k) => fmtVal(tags[k]) !== "").length;
  const completeness = Math.round((filledCore / coreKeys.length) * 100);

  // 抽屉分页签（设计稿 R0-d：按关注点分栏，不堆一起）
  // 注意：useState 必须在所有条件 return 之前（hooks 规则）
  const [tab, setTab] = useState<"fields" | "suggest" | "file">("fields");

  if (!trk) {
    return (
      <div className="drawer-inner" data-testid="detail-drawer">
        <div className="drawer-body">
          <div className="side-note" data-testid="detail-empty">{t("在表格里点一首曲目，这里会显示它的标签、来源和建议。")}</div>
        </div>
      </div>
    );
  }

  const refresh = () => {
    void pendingQ.refetch();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
    void qc.invalidateQueries({ queryKey: ["counts"] });
  };

  const accept = async () => {
    if (!pending) return;
    setBusy(true);
    // 先写入，成功才标记已处理（迭代 11 / P1-2：与全部接受同一道写入门控）
    let res: Awaited<ReturnType<typeof tracksApi.patch>> | null = null;
    try {
      res = await tracksApi.patch({
        track_id: trk.id,
        changes: realChanges.map((p) => ({ field: p.field, from: p.from, to: p.to })),
        source: { kind: "User" },
        request_id: `detail-${trk.id}-${Date.now()}`,
        // 置信度以库里提案 score 为准（后端权威，防绕过），这里带上仅作兜底。
        confidence: pending.score ?? null,
        // 写入来源（#498 验收 3）：历史页显示「从哪个动作来的」，不是一律「手动编辑」
        origin: "review",
      });
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}（建议已保留）` : "写入失败：后端不可达（建议已保留）");
      setBusy(false);
      return;
    }
    // 被字段锁/引擎锁/分级/置信度拦下：不能标已接受，建议保留在复核队列并给出原因。
    if (!acceptSucceeded(res)) {
      const why = (res?.skipped ?? [])
        .map((s) => `${s.field}: ${reasonLabel(s.reason, t)}`)
        .join("；");
      setMsg(why ? `${t("写入被拦下，建议已保留")}：${why}` : t("写入被拦下，建议已保留"));
      setBusy(false);
      return;
    }
    try {
      await scrapeApi.markAccepted(trk.id);
      setMsg(t("已接受 {n} 个字段（尚未写入文件）", { n: pending.proposals.length }));
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const ignore = async () => {
    setBusy(true);
    try {
      // 「忽略」= 用户不要这条建议 → dismissed，不改任何标签
      await scrapeApi.dismiss(trk.id);
      setMsg("已忽略这条建议");
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `忽略失败：HTTP ${e.status}` : "忽略失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  /** 写入文件（GLOSSARY）：把库值刷进音频文件；成功后待写盘标记清除。
   *  #487：落盘前必须走统一确认闸——取消时不动 busy 之外的任何状态。 */
  const writeNow = async () => {
    setBusy(true);
    try {
      const out = await runWriteFile(
        { confirm: confirmDialog, apply: fileWriteApi.apply, wait: fileWriteApi.wait },
        {
          ids: [trk.id],
          title: t("写入文件"),
          body: t("把「{t}」的标签写进音频文件？会改动音频文件；写盘前会先留快照，可回退。", {
            t: trk.title || t("（无标题）"),
          }),
          okText: t("写入文件"),
        },
      );
      if (!out.confirmed) return;
      setMsg(
        out.written > 0
          ? t("已写入文件 {n} 首", { n: out.written })
          : t("没有待写盘的改动：库与文件一致"),
      );
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const query = async () => {
    setBusy(true);
    setMsg("正在查询 AcoustID + MusicBrainz…");
    try {
      const r = await scrapeApi.propose(trk.id);
      const n = r.proposals?.length ?? 0;
      setMsg(
        n > 0
          ? r.ok
            ? `查到 ${n} 个字段差异，刷新后可在上方确认`
            : `已进复核（不自动写入）：${n} 个字段差异，可在「建议」页确认`
          : (r.reason ?? "没有查到建议"),
      );
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `查询失败：HTTP ${e.status}` : "查询失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="drawer-inner" data-testid="detail-drawer">
      <div className="drawer-head">
        <span className="shell-cover-box">
          <span className="shell-cover-ph" aria-hidden="true">
            {(trk.title || "?").slice(0, 1).toUpperCase()}
          </span>
          <img
            className="shell-cover-img"
            alt=""
            src={coverApi.url(trk.id)}
            onError={(e) => {
              (e.currentTarget as HTMLImageElement).style.display = "none";
            }}
          />
        </span>
        <div style={{ minWidth: 0, flex: 1 }}>
          <div className="detail-title">{trk.title || t("(无标题)")}</div>
          <div className="detail-sub">
            {trk.artist || t("(无艺术家)")}
            {trk.album ? ` · ${trk.album}` : ""}
          </div>
          <div className="detail-tags">
            {trk.year ? <span className="dt-tag num">{trk.year}</span> : null}
            {trk.genre ? <span className="dt-tag">{trk.genre}</span> : null}
            <span className="dt-tag num">{fmtDur(trk.duration_sec)}</span>
            {trk.track_no ? <span className="dt-tag num">track {trk.track_no}</span> : null}
          </div>
        </div>
        {pending && (
          <span className={`pill ${(pending.score ?? 0) >= 0.9 ? "pill-ok" : "pill-done"} num`}>
            {((pending.score ?? 0) * 100).toFixed(0)}%
          </span>
        )}
        {pendingWrite && (
          <span className="pill pill-pending" title={t("库里的标签值比音频文件新，尚未落到文件")}>
            {t("待写盘")}
          </span>
        )}
      </div>

      <div className="tabs-inline" data-testid="detail-tabs">
        <span data-testid="detail-tab-fields" className={`ti${tab === "fields" ? " on" : ""}`} onClick={() => setTab("fields")}>
          {t("曲目")}
        </span>
        <span data-testid="detail-tab-suggest" className={`ti${tab === "suggest" ? " on" : ""}`} onClick={() => setTab("suggest")}>
          {t("建议")} {pending ? <span className="num">{realChanges.length}</span> : null}
        </span>
        <span data-testid="detail-tab-file" className={`ti${tab === "file" ? " on" : ""}`} onClick={() => setTab("file")}>
          {t("文件")}
        </span>
      </div>

      <div className="drawer-body">
        {tab === "fields" && (
          <>
            <div className="file-info-block" data-testid="detail-file-info">
              <div className="blk-t">{t("文件信息")}</div>
              <div className="file-info-grid">
                <div><span className="k">{t("格式")}</span><span className="v">{fileInfo.format}</span></div>
                <div><span className="k">{t("时长")}</span><span className="v num">{fmtDur(trk.duration_sec)}</span></div>
                <div><span className="k">{t("封面")}</span><span className="v">{fileInfo.cover}</span></div>
                <div><span className="k">{t("指纹")}</span><span className="v">{fileInfo.fingerprint}</span></div>
                <div><span className="k">{t("版本")}</span><span className="v num">{fileInfo.versions}</span></div>
                <div><span className="k">{t("状态")}</span><span className="v">{trk.status}{pendingWrite ? ` · ${t("待写盘")}` : ""}</span></div>
              </div>
              <div className="completeness">
                <span className="cb-track"><i style={{ width: `${completeness}%` }} /></span>
                <span className="pct num">{completeness}%</span>
              </div>
              <div className="comp-note">{t("已填 {n} / {m} 个核心字段", { n: filledCore, m: coreKeys.length })}</div>
            </div>
            {extNonEmpty.length === 0 ? (
              <div className="side-note" data-testid="detail-ext-empty">
                {t("这首还没有扩展字段（厂牌 / ISRC / 调号等）。刮削命中后会显示在这里。")}
              </div>
            ) : (
              <div data-testid="detail-ext-fields">
                {extNonEmpty.map(([k, label, v]) => {
                  const src = srcMap.get(k);
                  return (
                    <div className="shell-kv" key={k}>
                      <span className="k">{t(label)}</span>
                      <span className="v" title={v}>
                        {v}
                        {src && (
                          <span className="shell-src">
                            {src.source}
                            {src.confidence !== null ? ` ${(src.confidence * 100).toFixed(0)}%` : ""}
                          </span>
                        )}
                      </span>
                    </div>
                  );
                })}
              </div>
            )}
            {msg && <div className="side-note" style={{ marginTop: 8 }}>{msg}</div>}
          </>
        )}

        {tab === "suggest" && (
          <>
            {pending ? (
              <>
                <div className="diff-head" style={{ marginBottom: 6 }}>
                  <span className="shell-src">MusicBrainz</span>
                  {pending.score !== null && (
                    <span className={`pill num ${(pending.score ?? 0) >= 0.9 ? "pill-ok" : "pill-done"}`}>
                      {(pending.score * 100).toFixed(0)}%
                    </span>
                  )}
                </div>
                <div className="diff-rows" data-testid="detail-proposal-rows">
                  {realChanges.map((p) => {
                    const conflict = !!p.from && p.from !== p.to;
                    return (
                      <div className={`diff-row${conflict ? " conflict" : ""}`} key={p.field}>
                        <span className="f">{t(FIELD_LABEL[p.field] ?? p.field)}</span>
                        <span className="old">{p.from || "—"}</span>
                        <span className="new">{p.to}</span>
                        <span className="mark">{conflict ? "⚠" : "✓"}</span>
                      </div>
                    );
                  })}
                </div>
                <div style={{ display: "flex", gap: 8, marginTop: 12 }}>
                  <Btn variant="primary" onClick={() => void accept()} disabled={busy}>
                    {t("接受")}
                  </Btn>
                  <button className="btn" onClick={() => void ignore()} disabled={busy}>
                    {t("忽略")}
                  </button>
                </div>
              </>
            ) : (
              <>
                <div className="side-note" style={{ marginBottom: 8 }} data-testid="detail-suggest-empty">
                  {t("这首还没有建议。主动查一次（只提案，不自动写入）。")}
                </div>
                <button
                  data-testid="detail-query"
                  className="btn"
                  style={{ width: "100%", justifyContent: "center" }}
                  onClick={() => void query()}
                  disabled={busy}
                >
                  {busy ? t("查询中…") : t("查询 AcoustID + MusicBrainz")}
                </button>
              </>
            )}
            {msg && <div className="side-note" style={{ marginTop: 8 }}>{msg}</div>}
          </>
        )}

        {tab === "file" && (
          <div data-testid="detail-file-pane">
            <div className="shell-kv">
              <span className="k">{t("路径")}</span>
              <span className="v mono" data-testid="detail-file-path" title={trk.rel_path}>{trk.rel_path}</span>
            </div>
            <div className="shell-kv">
              <span className="k">{t("时长")}</span>
              <span className="v num">{fmtDur(trk.duration_sec)}</span>
            </div>
            <div className="shell-kv">
              <span className="k">{t("状态")}</span>
              <span className="v">
                {trk.status}
                {pendingWrite && ` · ${t("待写盘")}`}
              </span>
            </div>
            {/* 待写盘的曲目在这里就能写进文件（ADR-0001：写入文件是独立动作） */}
            <button
              className="btn btn-primary"
              style={{ width: "100%", justifyContent: "center", marginTop: 12 }}
              disabled={busy || readOnly || !pendingWrite}
              title={
                pendingWrite
                  ? t("把数据库里的标签真值刷进音频文件")
                  : t("没有待写盘的改动：库与文件一致")
              }
              onClick={() => void writeNow()}
            >
              {t("写入文件")}
            </button>
            {msg && <div className="side-note" style={{ marginTop: 8 }}>{msg}</div>}
          </div>
        )}
      </div>

      <div className="drawer-foot">
        <Link className="btn" to={`/track/${trk.id}`} style={{ justifyContent: "center", textDecoration: "none" }}>
          {t("打开单曲编辑")}
        </Link>
        <Link className="btn" to="/library?smart=suggested" style={{ justifyContent: "center", textDecoration: "none" }}>
          {t("去复核队列")}
        </Link>
        <p className="side-note" style={{ textAlign: "center" }}>
          {t("接受后只写入数据库，不改动音频文件。要写到文件请到下一步")}
        </p>
      </div>
    </div>
  );
}
