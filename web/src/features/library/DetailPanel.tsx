import { useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { t } from "../../i18n";
import { Btn } from "../../components/ui";
import { ApiError, coverApi, scrapeApi, tracksApi } from "../../api/client";
import { useReadOnly } from "./useReadOnly";

export interface DetailTrack {
  id: number;
  title: string | null;
  artist: string | null;
  album: string | null;
  year: number | null;
  duration_sec: number;
  rel_path: string;
  status: string;
}

const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

const FIELD_LABEL: Record<string, string> = {
  title: "标题",
  artist: "艺术家",
  album: "专辑",
  year: "年份",
  track_no: "曲序",
  disc_no: "碟号",
  genre: "流派",
};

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
    queryFn: () => scrapeApi.proposals(),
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
  const srcMap = new Map((srcQ.data?.items ?? []).map((it) => [it.field, it]));
  const extRows: [string, string][] = [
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

  if (!trk) {
    return (
      <aside className="panel">
        <div className="detail-scroll">
          <div className="side-note" style={{ margin: 16 }}>
            {t("还没有曲目。先在曲库点「扫描」，或到设置里添加库根。")}
          </div>
        </div>
      </aside>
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
    // 先写入，成功才标记已处理
    try {
      await tracksApi.patch({
        track_id: trk.id,
        changes: realChanges.map((p) => ({ field: p.field, from: p.from, to: p.to })),
        source: { kind: "User" },
        request_id: `detail-${trk.id}-${Date.now()}`,
      });
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}（建议已保留）` : "写入失败：后端不可达（建议已保留）");
      setBusy(false);
      return;
    }
    try {
      await scrapeApi.markApplied(trk.id);
      setMsg(`已写入 ${pending.proposals.length} 个字段`);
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
      await scrapeApi.markApplied(trk.id);
      setMsg("已忽略这条建议");
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `忽略失败：HTTP ${e.status}` : "忽略失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const query = async () => {
    setBusy(true);
    setMsg("正在查询 AcoustID + MusicBrainz…");
    try {
      const r = await scrapeApi.propose(trk.id);
      setMsg(
        r.ok
          ? `查到 ${r.proposals?.length ?? 0} 个字段差异，刷新后可在上方确认`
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
    <aside className="panel">
      <div className="detail-scroll">
        <div className="detail-head">
          <img
            className="cover"
            alt=""
            src={coverApi.url(trk.id)}
            onError={(e) => {
              (e.currentTarget as HTMLImageElement).style.visibility = "hidden";
            }}
          />
          <div style={{ minWidth: 0 }}>
            <div className="detail-title">{trk.title || t("(无标题)")}</div>
            <div className="detail-sub">
              {trk.artist || t("(无艺术家)")}
              {trk.year ? ` · ${trk.year}` : ""} · {fmtDur(trk.duration_sec)}
            </div>
            <div className="detail-path">{trk.rel_path}</div>
          </div>
        </div>

        <div className="section-title" style={{ margin: "12px 12px 6px" }}>
          {t("当前标签 · 含来源")}
        </div>
        {extNonEmpty.length === 0 ? (
          <div className="side-note" style={{ padding: "0 12px 6px" }}>
            {t("这位曲目还没有扩展字段（厂牌 / ISRC / 调号等）。刮削命中后会显示在这里。")}
          </div>
        ) : (
          <div className="tag-ext">
            {extNonEmpty.map(([k, label, v]) => {
              const src = srcMap.get(k);
              return (
                <div className="tag-ext-row" key={k}>
                  <span className="tag-ext-k">{t(label)}</span>
                  <span className="tag-ext-v" title={v}>
                    {v}
                  </span>
                  {src ? (
                    <span
                      className="tag-ext-badge"
                      title={`${src.source} · ${src.confidence === null ? "—" : (src.confidence * 100).toFixed(0) + "%"} · ${new Date(src.updated_at * 1000).toLocaleString()}`}
                    >
                      {src.source}
                      {src.confidence !== null ? ` ${(src.confidence * 100).toFixed(0)}%` : ""}
                    </span>
                  ) : (
                    <span className="tag-ext-badge tag-ext-unknown">—</span>
                  )}
                </div>
              );
            })}
          </div>
        )}

        <div className="section-title" style={{ margin: "12px 12px 6px" }}>
          {t("刮削建议")}
        </div>

        {pending ? (
          <>
            <div className="diff-head">
              <span className="src-tag">MusicBrainz</span>
              {pending.score !== null && (
                <span className="conf-badge">{(pending.score * 100).toFixed(0)}%</span>
              )}
            </div>
            <div className="diff-list">
              {pending.proposals.map((p) => (
                <div className="diff-row" key={p.field}>
                  <span className="diff-k">{t(FIELD_LABEL[p.field] ?? p.field)}</span>
                  <span className="diff-now">{p.from || "—"}</span>
                  <span className="diff-arrow">→</span>
                  <span className="diff-to">
                    {p.to}
                    {p.script_only && <span className="diff-script">{t("简繁")}</span>}
                  </span>
                </div>
              ))}
            </div>
            <div className="detail-actions">
              <Btn
                variant="primary"
                onClick={() => void accept()}
                disabled={busy || readOnly}
                title={readOnly ? t("只读模式：不能写入文件") : undefined}
              >
                {t("接受")}
              </Btn>
              <button className="btn btn-ghost" onClick={() => void ignore()} disabled={busy}>
                {t("忽略")}
              </button>
            </div>
          </>
        ) : (
          <div style={{ padding: "0 12px" }}>
            <div className="side-note" style={{ marginBottom: 8 }}>
              {t("这首还没有建议。可以主动查一次（只提案，不会自动写入）。")}
            </div>
            <button
              className="btn btn-ghost"
              style={{ width: "100%", justifyContent: "center", height: 30 }}
              onClick={() => void query()}
              disabled={busy}
            >
              {busy ? t("查询中…") : t("查询 AcoustID + MusicBrainz")}
            </button>
          </div>
        )}

        {msg && (
          <div className="side-note" style={{ margin: "8px 12px" }}>
            {msg}
          </div>
        )}

        <div className="section-title" style={{ margin: "16px 12px 6px" }}>
          {t("当前标签")}
        </div>
        <div className="diff-list">
          {[
            ["标题", trk.title],
            ["艺术家", trk.artist],
            ["专辑", trk.album],
            ["年份", trk.year],
          ].map(([k, v]) => (
            <div className="diff-row" key={String(k)}>
              <span className="diff-k">{t(String(k))}</span>
              <span className="diff-now" style={{ gridColumn: "2 / -1" }}>
                {(v === null || v === "" ? "—" : String(v)) as string}
              </span>
            </div>
          ))}
        </div>

        <div className="detail-actions" style={{ marginTop: 12 }}>
          <Link
            className="btn btn-ghost"
            to={`/track/${trk.id}`}
            style={{ textDecoration: "none", justifyContent: "center" }}
          >
            {t("打开单曲编辑")}
          </Link>
        </div>
      </div>
    </aside>
  );
}
