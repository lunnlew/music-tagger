import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { confirmDialog, formDialog, runConfirmedAction, runWriteFile } from "../../components/Dialog";
import { confirmLeave, installBeforeUnload, setDirty } from "../../guard";
import { t, useLang } from "../../i18n";
import { formatFromPath } from "../../lib/audioFormat";
import { FIELD_LABEL } from "../library/fieldLabels";
import { formatBytes } from "../library/duplicates";
import { ApiError, coverApi, fileWriteApi, locksApi, lyricsApi, scrapeApi, sidecarApi, tracksApi, waitJob, type TrackTagsDto } from "../../api/client";
import { recognizedAtText } from "./recognizedAt";
import { changeLock, invalidateLockQueries } from "./lockChange";
import { acceptSucceeded, selectHighConfidenceFields } from "../review/acceptTargets";
import { reasonLabel } from "../review/reasonLabel";

type Draft = {
  title: string;
  artist: string;
  album: string;
  album_artist: string;
  year: string;
  track_no: string;
  disc_no: string;
  genre: string;
  composer: string;
  /** 厂牌是 tag 表的一等列，但补丁字段名走 `extra:label`（#885） */
  label: string;
};

function draftOf(tags: TrackTagsDto | null | undefined): Draft {
  return {
    title: tags?.title ?? "",
    artist: tags?.artist ?? "",
    album: tags?.album ?? "",
    album_artist: tags?.album_artist ?? "",
    year: tags?.year == null ? "" : String(tags.year),
    track_no: tags?.track_no == null ? "" : String(tags.track_no),
    disc_no: tags?.disc_no == null ? "" : String(tags.disc_no),
    genre: tags?.genre ?? "",
    composer: tags?.composer ?? "",
    label: tags?.label ?? "",
  };
}

const FIELDS: [keyof Draft, string][] = [
  ["title", "title"],
  ["artist", "artist"],
  ["album", "album"],
  ["album_artist", "album_artist"],
  ["year", "year"],
  ["track_no", "track_no"],
  ["disc_no", "disc_no"],
  ["genre", "genre"],
  ["composer", "composer"],
  // 厂牌先落到 tag.label，补丁字段名带 `extra:` 前缀（后端 patches.rs 去前缀后走 set_extra）
  ["label", "extra:label"],
];

/** 字段 key → 界面中文名（对照表 / 字段面板共用）。 */
function diffChanges(draft: Draft, base: Draft) {
  return FIELDS.filter(([k]) => draft[k] !== base[k]).map(([k, field]) => ({
    field,
    from: base[k] === "" ? null : base[k],
    to: draft[k] === "" ? null : draft[k],
  }));
}

const fmtSec = (s: number) => {
  const m = Math.floor(s / 60);
  const r = Math.floor(s % 60);
  return `${m}:${String(r).padStart(2, "0")}`;
};

/**
 * 单曲编辑（对照 design/redesign/track.html）。
 *
 * 全应用唯一的「密集专业页」：darktable 式三栏 ——
 *   左字段面板 280px（分组 + 来源标记 ●）
 *   中三列对照（Picard 式：字段 / 当前值（删除线）/ 建议值（加粗））
 *   右操作台 340px（分页签：操作/来源/文件）
 * 底栏：← 回到曲库 · 第 N / M 首 · 下一首。
 *
 * 数据逻辑（q / lockQ / srcQ / pendingQ / scrape / cover…）与重排前一致，只动了 JSX。
 */
export function TrackPage() {
  const lang = useLang();
  const { id } = useParams();
  const nav = useNavigate();
  const qc = useQueryClient();
  const raw = parseInt(id || "0", 10) || 0;
  const live = raw > 0;
  const q = useQuery({
    queryKey: ["track", raw],
    queryFn: () => tracksApi.get(raw),
    enabled: live,
    retry: 1,
  });
  const data = q.data;

  // 锁状态（SPEC-lock-console / T71）：曲目页要显示锁定态，并支持加解锁。
  // 业务锁挡的是自动流程，不挡用户自己——所以这里加解锁不影响手动保存。
  const lockQ = useQuery({
    queryKey: ["locks"],
    queryFn: () => locksApi.list(),
    enabled: live,
    retry: 1,
  });
  const ownLock = useMemo(
    () =>
      (lockQ.data?.items ?? []).find(
        (l) => l.kind === "business" && l.scope === "track" && l.target_key === String(raw),
      ),
    [lockQ.data, raw],
  );
  const [lockBusy, setLockBusy] = useState(false);

  const toggleLock = async () => {
    setLockBusy(true);
    try {
      const outcome = await changeLock(
        {
          create: locksApi.create,
          release: locksApi.release,
          invalidate: () => invalidateLockQueries(qc),
        },
        { scope: "track", trackId: raw },
        ownLock?.id,
      );
      setMsg(
        outcome === "unlocked"
          ? t("已解锁 · 自动流程现在可以更新这首", lang)
          : t("已锁定 · 自动流程将跳过这首", lang),
      );
    } catch (e) {
      setMsg(e instanceof ApiError ? t("锁操作失败：HTTP {s}", { s: e.status }, lang) : t("锁操作失败：后端不可达", lang));
    } finally {
      setLockBusy(false);
    }
  };

  // 字段级锁（SPEC-field-lock）：target_key 编码为 `<track_id>:<field>`。
  const fieldLocks = useMemo(() => {
    const m = new Map<string, number>();
    const prefix = `${raw}:`;
    for (const l of lockQ.data?.items ?? []) {
      if (l.kind === "business" && l.scope === "field" && l.target_key?.startsWith(prefix)) {
        m.set(l.target_key.slice(prefix.length), l.id);
      }
    }
    return m;
  }, [lockQ.data, raw]);

  // 操作审计（op_log）：被锁/分级跳过的记录。
  const opsQ = useQuery({
    queryKey: ["trackOps", raw],
    queryFn: () => tracksApi.ops(raw),
    enabled: live,
    retry: 1,
  });
  const skippedOps = useMemo(
    () => (opsQ.data?.items ?? []).filter((o) => o.op === "write_skipped").slice(0, 5),
    [opsQ.data],
  );

  const toggleFieldLock = async (field: string, lockId?: number) => {
    setLockBusy(true);
    try {
      const outcome = await changeLock(
        {
          create: locksApi.create,
          release: locksApi.release,
          invalidate: () => invalidateLockQueries(qc),
        },
        { scope: "field", trackId: raw, field },
        lockId,
      );
      setMsg(
        outcome === "unlocked"
          ? t("已解锁字段 · 自动流程可以改它了", lang)
          : t("已锁定字段 · 自动流程不会改它", lang),
      );
    } catch (e) {
      setMsg(e instanceof ApiError ? t("字段锁操作失败：HTTP {s}", { s: e.status }, lang) : t("字段锁操作失败：后端不可达", lang));
    } finally {
      setLockBusy(false);
    }
  };

  // 带字段锁的输入框（Q14）：业务锁只挡自动流程，手动编辑照常可写，
  // 因此这里不再把输入框设为只读；只有页面自身的只读模式才置 readOnly。
  const LockedInput = ({
    field,
    maxWidth,
    className,
    ...rest
  }: { field: string; maxWidth?: number; className?: string } & Omit<
    React.InputHTMLAttributes<HTMLInputElement>,
    "className" | "style"
  >) => {
    const lockId = fieldLocks.get(field);
    const locked = !!lockId;
    return (
      <span className="field-lock-wrap" style={maxWidth ? { maxWidth } : undefined}>
        <input
          {...rest}
          data-testid={`track-field-${field}`}
          className={className}
          readOnly={rest.readOnly}
          aria-readonly={rest.readOnly || undefined}
        />
        <button
          type="button"
          className={`field-lock${locked ? " on" : ""}`}
          aria-pressed={locked}
          disabled={lockBusy}
          onClick={() => void toggleFieldLock(field, lockId)}
          title={
            locked
              ? t("已锁定：自动流程会跳过这个字段，点此解锁", lang)
              : t("锁定这个字段：自动流程与批量操作都不会改它", lang)
          }
          aria-label={locked ? t("解锁字段 {f}", { f: field }, lang) : t("锁定字段 {f}", { f: field }, lang)}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <rect x="5" y="11" width="14" height="10" rx="2" />
            {locked ? <path d="M8 11V7a4 4 0 0 1 8 0v4" /> : <path d="M8 11V7a4 4 0 0 1 7.5-2" />}
          </svg>
        </button>
      </span>
    );
  };

  // 字段级来源（T77）：每个字段的值来自哪个源、置信度多少、什么时候写的。
  const srcQ = useQuery({
    queryKey: ["fieldSources", raw],
    queryFn: () => tracksApi.fieldSources(raw),
    enabled: live,
    retry: 1,
  });
  const srcMap = useMemo(() => {
    const m = new Map<string, { source: string; confidence: number | null; updated_at: number }>();
    for (const it of srcQ.data?.items ?? []) m.set(it.field, it);
    return m;
  }, [srcQ.data]);

  const srcInfo = (fields: string[]) => {
    for (const f of fields) {
      const v = srcMap.get(f);
      if (v) return { v, field: f };
    }
    return null;
  };

  /** 来源名 → 界面文案；保留来源名（MusicBrainz 等）但配中文解释。 */
  const srcLabel = (s?: string | null): string | null => {
    if (!s) return null;
    if (s === "user" || s === "manual") return t("手动确认", lang);
    const level = s.startsWith("policy-L") ? s.slice("policy-L".length) : "";
    if (s.startsWith("policy")) return level ? t("自动 L{n}", { n: level }, lang) : t("自动", lang);
    if (s === "import") return t("导入", lang);
    if (s === "filename") return t("文件名", lang);
    return s;
  };

  const srcTitle = (fields: string[]): string | undefined => {
    const hit = srcInfo(fields);
    if (!hit) return undefined;
    const { v } = hit;
    const isManual = v.source === "user" || v.source === "manual";
    const label = srcLabel(v.source) ?? v.source;
    const pct =
      !isManual && v.confidence != null && v.confidence < 0.999
        ? ` · ${Math.round(v.confidence * 100)}%`
        : "";
    const when = v.updated_at ? ` · ${new Date(v.updated_at * 1000).toLocaleDateString()}` : "";
    return t("来源：{s}", { s: `${label}${pct}${when}` }, lang);
  };

  /** 机器来源才加 ● 标记（手动是常态，不用标）。 */
  const isMachineSrc = (fields: string[]): boolean => {
    const hit = srcInfo(fields);
    if (!hit) return false;
    return hit.v.source !== "user" && hit.v.source !== "manual";
  };

  const [draft, setDraft] = useState<Draft>(draftOf(null));
  useEffect(() => {
    if (data) setDraft(draftOf(data.tags));
  }, [data]);
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [coverVer, setCoverVer] = useState(0);
  const [covCands, setCovCands] = useState<{ source: string; url: string; thumb: string | null; album: string | null; artist: string | null; year: number | null }[] | null>(null);
  const [covBusy, setCovBusy] = useState(false);
  const [coverMsg, setCoverMsg] = useState<string | null>(null);
  // AcoustID 刮削建议（只提案，填入表单后由现有保存流程写入）
  const [scrape, setScrape] = useState<{
    busy: boolean;
    msg: string | null;
    score: number | null;
    items: { field: string; from: string | null; to: string; source?: string }[];
  }>({ busy: false, msg: null, score: null, items: [] });
  // 后台 worker 已经产出的建议：直接展示并可处置，不用重新查询
  const pendingQ = useQuery({
    queryKey: ["scrape-proposals", "track", raw],
    queryFn: () => scrapeApi.proposals({ trackId: raw }),
    retry: 0,
  });
  const pending = (pendingQ.data?.items ?? []).find((it) => it.track_id === raw) ?? null;
  // 只简繁差异的建议默认跳过：一次点击不该把整库的简体标签改成繁体
  const realPending = useMemo(
    () => (pending?.proposals ?? []).filter((p) => !p.script_only),
    [pending],
  );
  // ---- 对照行：后台建议 + 手动查询结果合并（按字段去重，后台建议优先） ----
  const proposals = useMemo(() => {
    const map = new Map<string, { field: string; from: string | null; to: string; source?: string }>();
    for (const p of realPending) map.set(p.field, { field: p.field, from: p.from, to: p.to, source: p.source });
    for (const it of scrape.items) if (!map.has(it.field)) map.set(it.field, { field: it.field, from: it.from, to: it.to, source: it.source });
    return [...map.values()];
  }, [realPending, scrape.items]);
  const score = pending?.score ?? scrape.score;
  const matchSource = srcLabel(proposals[0]?.source ?? null);
  // 「只接受高置信度字段」按**逐字段**置信度筛（#854 / 父单 #1 故事 18）：
  // 整条 score 高不代表每个字段都可信（专辑 0.42 也会被一起写进去）。
  const highConfidence = useMemo(
    () => selectHighConfidenceFields(proposals, pending?.field_confidence ?? null, score),
    [proposals, pending?.field_confidence, score],
  );

  const acceptPending = async (target = proposals, opts: { markAccepted?: boolean } = {}) => {
    if (target.length === 0) {
      setMsg(t("没有可接受的建议", lang));
      return;
    }
    setBusy(true);
    try {
      // 迭代 11 / P1-2：交互式接受与「全部接受」/后台自动写同走一道写入门控。
      // source=User 只标记发起者（审计），不再豁免分级/置信度/锁；origin=review 表明
      // 这次写入从提案派生（后端据此挂上提案 score/分差/来源/冲突证据）。
      const res = await tracksApi.patch({
        track_id: raw,
        changes: target.map((p) => ({ field: p.field, from: p.from, to: p.to })),
        source: { kind: "User" },
        request_id: `track-accept-${raw}-${Date.now()}`,
        // 置信度以库里提案 score 为准（后端权威，防绕过），这里带上仅作兜底。
        confidence: score ?? null,
        // 写入来源（#498 验收 3）：接受刮削建议 = 复核接受（不是手工改字段）
        origin: "review",
      });
      // 被字段锁/引擎锁/分级/置信度拦下：不能标 accepted，建议保留在复核队列并给出原因。
      if (!acceptSucceeded(res)) {
        const why = (res?.skipped ?? [])
          .map((s) => `${s.field}: ${reasonLabel(s.reason, (k) => t(k, undefined, lang))}`)
          .join("；");
        setMsg(
          why
            ? `${t("写入被拦下，建议已保留", lang)}：${why}`
            : t("写入被拦下，建议已保留", lang),
        );
        void pendingQ.refetch();
        void qc.invalidateQueries({ queryKey: ["track", raw] });
        return;
      }
      // 写成功了才标 applied；dismiss 的语义是「用户忽略了它」。
      // 部分接受（只剩低置信字段）**不能**标 accepted —— 那会把还没处理的
      // 建议从待确认队列里抹掉，用户再也看不到它们。
      if (opts.markAccepted !== false) {
        await scrapeApi.markAccepted(raw);
        setMsg(t("已接受 {n} 个字段（尚未写入文件）", { n: target.length }, lang));
      } else {
        setMsg(
          t("已接受 {n} 个高置信度字段；其余 {m} 条置信度不足，仍在待确认", {
            n: target.length,
            m: proposals.length - target.length,
          }, lang),
        );
      }
      void pendingQ.refetch();
      void qc.invalidateQueries({ queryKey: ["track", raw] });
    } catch (e) {
      setMsg(e instanceof ApiError ? t("写入失败：HTTP {s}", { s: e.status }, lang) : t("写入失败：后端不可达", lang));
    } finally {
      setBusy(false);
    }
  };
  /** 只接受逐字段置信度 ≥90% 的字段；整条建议分只作为「没有逐字段数据」时的兜底。 */
  const acceptHighConfidence = async () => {
    if (highConfidence.length === 0) {
      setMsg(t("没有置信度 ≥90% 的字段可接受", lang));
      return;
    }
    await acceptPending(highConfidence, {
      markAccepted: highConfidence.length === proposals.length,
    });
  };
  const dismissPending = async () => {
    try {
      await scrapeApi.dismiss(raw);
      setMsg(t("已忽略这条建议（不会再次出现）", lang));
      void pendingQ.refetch();
    } catch (e) {
      setMsg(e instanceof ApiError ? t("忽略失败：HTTP {s}", { s: e.status }, lang) : t("忽略失败：后端不可达", lang));
    }
  };

  /** 写入文件（GLOSSARY）：把数据库的标签真值刷进音频文件。
   *  #487：落盘前必须走统一确认闸——取消时不写盘，也不污染提示。 */
  const writeNow = async () => {
    if (!live) return;
    setBusy(true);
    try {
      const out = await runWriteFile(
        { confirm: confirmDialog, apply: fileWriteApi.apply, wait: fileWriteApi.wait },
        {
          ids: [raw],
          title: t("写入文件", lang),
          body: t(
            "把「{t}」的标签写进音频文件？会改动音频文件；写盘前会先留快照，可回退。",
            { t: draft.title || data?.tags?.title || t("（无标题）", lang) },
            lang,
          ),
          okText: t("写入文件", lang),
        },
      );
      if (!out.confirmed) return;
      setMsg(
        out.written > 0
          ? t("已写入文件 {n} 首", { n: out.written }, lang)
          : t("没有待写盘的改动：库与文件一致", lang),
      );
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? t("写入失败：HTTP {s}", { s: e.status }, lang) : t("写入失败：后端不可达", lang));
    } finally {
      setBusy(false);
    }
  };

  const exportSidecar = async () => {
    if (!live) return;
    setBusy(true);
    try {
      const queued = await sidecarApi.export([raw]);
      const r = await waitJob<{
        written: string[];
        skipped: { path: string; reason: string }[];
        missing: { track_id: number; reason: string; path?: string }[];
      }>(queued.job_id);
      const skipped = r.skipped.length + r.missing.length;
      setMsg(
        r.written.length > 0
          ? t("已导出 sidecar {n} 个文件", { n: r.written.length }, lang) +
              (skipped > 0 ? t("，跳过 {n} 项", { n: skipped }, lang) : "")
          : skipped > 0
            ? t("没有可导出的 sidecar（{n} 项被跳过）", { n: skipped }, lang)
            : t("没有可导出的 sidecar", lang),
      );
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? t("导出 sidecar 失败：HTTP {s}", { s: e.status }, lang)
          : t("导出 sidecar 失败：后端不可达", lang),
      );
    } finally {
      setBusy(false);
    }
  };

  const searchLyrics = async () => {
    if (!live) return;
    setBusy(true);
    try {
      const r = await lyricsApi.search(raw);
      if (r.items.length === 0) {
        setMsg(t("没有找到歌词候选", lang));
        return;
      }
      const options = r.items.map((c, i) => ({
        value: String(i),
        label:
          `${c.track_name || t("（无标题）", lang)} — ${c.artist_name || "?"}` +
          (c.synced_lyrics ? t(" · 带时间轴", lang) : ""),
      }));
      const pick = await formDialog({
        title: t("选择歌词候选", lang),
        body: t("来自 LRCLIB 社区歌词库；请确认可用后再写入。选中后先写库，不会改音频文件。", lang),
        fields: [
          {
            name: "idx",
            label: t("候选", lang),
            type: "select",
            options,
            defaultValue: "0",
            required: true,
          },
        ],
        okText: t("使用这份歌词", lang),
      });
      if (!pick) return;
      const c = r.items[Number(pick.idx)];
      const lyrics = c?.synced_lyrics ?? c?.plain_lyrics ?? "";
      if (!lyrics) {
        setMsg(t("没有找到歌词候选", lang));
        return;
      }
      const out = await lyricsApi.apply(raw, lyrics, "lrclib", Number(c.id));
      setMsg(t("已写入歌词（{s}），尚未写文件", { s: out.outcome }, lang));
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? t("歌词搜索失败：HTTP {s}", { s: e.status }, lang)
          : t("歌词搜索失败：后端不可达", lang),
      );
    } finally {
      setBusy(false);
    }
  };

  const runScrape = async (force = false) => {
    setScrape((s) => ({ ...s, busy: true, msg: null }));
    try {
      const r = await scrapeApi.propose(raw, undefined, force);
      const items = r.proposals ?? [];
      const why = r.message ?? r.reason ?? "";
      // ok=false 且没有建议：说明这次查询没进复核队列，界面上必须写清原因
      // （#493 验收 1 后半：用户要能看到「为什么没进复核」）。
      if (!r.ok && items.length === 0) {
        setScrape({
          busy: false,
          score: r.score ?? null,
          items: [],
          msg: (t("未进复核：", lang) + why) || t("没有可用建议", lang),
        });
        return;
      }
      setScrape({
        busy: false,
        score: r.acoustid?.score ?? r.score ?? null,
        items,
        msg:
          items.length === 0
            ? t("与 MusicBrainz 一致，无需修改", lang)
            : !r.ok
              ? t("已进复核，不会自动写入：", lang) + why
              : null,
      });
    } catch (e) {
      setScrape({
        busy: false,
        score: null,
        items: [],
        msg: e instanceof ApiError ? t("查询失败：HTTP {s}", { s: e.status }, lang) : t("查询失败：后端不可达", lang),
      });
    }
  };
  // 封面历史：每次覆盖前服务端会归档上一版，这里列出来可回退
  const coverHist = useQuery({
    queryKey: ["cover-history", raw, coverVer],
    queryFn: () => coverApi.history(raw),
    enabled: live,
    retry: 0,
  });
  // 封面是否已嵌入（字段面板「文件」组用）
  //
  // 这条请求要读音频文件：库根在网络盘上、盘不可达时，服务端要 60~70 秒才回。
  // 以前它跟着每次翻页发出去且没有上限，几次「下一首」就把同源连接占满，
  // 连下一首的详情都发不出去 —— 界面表现为「第 — / — 首」+ 按钮点不动。
  // 现在 4 秒拿不到就放弃（这一行显示空态即可），连接立刻释放。
  const embeddedQ = useQuery({
    queryKey: ["cover-embedded", raw, coverVer],
    queryFn: ({ signal }) =>
      coverApi.embedded(raw, {
        signal: AbortSignal.any([signal, AbortSignal.timeout(4000)]),
      }),
    enabled: live,
    retry: 0,
  });
  /** 恢复历史封面：会改写封面库，开了「写入音频」时还会改音频文件 → 先确认（#487 验收 1）。 */
  const restoreCover = async (version: string) => {
    try {
      await runConfirmedAction(
        { confirm: confirmDialog },
        {
          title: t("恢复历史封面", lang),
          body: t(
            "恢复到这一版封面？若已开启「写入音频」，会同时改动音频文件；改动前会先归档当前封面，可回退。",
            lang,
          ),
          okText: t("恢复", lang),
        },
        async () => {
          const r = await coverApi.restore(raw, version);
          setCoverVer((v) => v + 1);
          const size = r.bytes < 1024 ? `${r.bytes} B` : `${(r.bytes / 1024).toFixed(0)} KB`;
          if (r.embedded) setCoverMsg(t("已恢复到历史封面并写入音频文件（{s}）", { s: size }, lang));
          else setCoverMsg(t("已恢复历史封面到封面库（{s}）", { s: size }, lang) + (r.note ? ` · ${r.note}` : ""));
        },
      );
    } catch (e) {
      setCoverMsg(e instanceof ApiError ? t("恢复失败：HTTP {s}", { s: e.status }, lang) : t("恢复失败：后端不可达", lang));
    }
  };
  const fileRef = useRef<HTMLInputElement>(null);
  const [lyricsEdit, setLyricsEdit] = useState(false);
  const originalLyrics = data?.tags?.lyrics ?? "";
  const [lyrics, setLyrics] = useState(originalLyrics);
  useEffect(() => {
    setLyrics(data?.tags?.lyrics ?? "");
  }, [data]);

  const base = useMemo(() => draftOf(data?.tags), [data]);
  const changes = useMemo(() => diffChanges(draft, base), [draft, base]);
  const changedCount = changes.length + (lyrics !== originalLyrics ? 1 : 0);
  // 有未保存改动时，离开页面（返回/工作台/命令面板/刷新）都要拦一下
  useEffect(() => {
    setDirty(changedCount > 0, t("曲目「{t}」还有 {n} 处修改未保存", { t: draft.title || t("未命名"), n: changedCount }, lang));
    return () => setDirty(false);
  }, [changedCount, draft.title, lang]);
  useEffect(() => installBeforeUnload(), []);

  const set = (k: keyof Draft) => (e: React.ChangeEvent<HTMLInputElement>) =>
    setDraft((d) => ({ ...d, [k]: e.target.value }));

  const save = async () => {
    if (!live || !data) return;
    const lyricChanges =
      lyrics !== originalLyrics
        ? [{ field: "lyrics", from: originalLyrics || null, to: lyrics || null }]
        : [];
    const allChanges = [...changes, ...lyricChanges];
    if (allChanges.length === 0) {
      setMsg(t("没有改动", lang));
      return;
    }
    setBusy(true);
    try {
      const r = await tracksApi.patch({
        track_id: raw,
        changes: allChanges,
        source: { kind: "User" },
        request_id: `ui-${raw}-${Date.now()}`,
        // 手动写入：不走分级自动化，置信度不适用
        confidence: null,
        // 写入来源（#498 验收 3）：这里是「手动编辑字段 → 保存更改」，
        // 就是手工改字段本身 → 不传来源（null 渲染为「手动编辑」）。
        // 传 null 而不是省略字段，是为了让「本入口确认过来源」这件事在代码里显式。
        origin: null,
      });
      setMsg(
        r.outcome === "noop"
          ? t("无变化（未写盘）", lang)
          : t("已接受 {n} 个字段（尚未写入文件）", { n: r.fields }, lang) + (r.version_id ? t("（版本 #{v}）", { v: r.version_id }, lang) : ""),
      );
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
      void qc.invalidateQueries({ queryKey: ["trackOps", raw] });
    } catch (e) {
      setMsg(e instanceof ApiError ? t("写入失败：HTTP {s}", { s: e.status }, lang) : t("写入失败：后端不可达", lang));
    } finally {
      setBusy(false);
    }
  };

  const reset = () => {
    setDraft(draftOf(data?.tags));
    setLyrics(originalLyrics);
    setLyricsEdit(false);
    setMsg(null);
  };
  /** 换封面：会写封面库，开了「写入音频」时还会改音频文件 → 先确认（#487 验收 1）。
   *  取消时把 file input 清空，否则同一个文件再选一次不触发 onChange。 */
  const uploadCover = async (f: File | null) => {
    if (!f) return;
    try {
      await runConfirmedAction(
        { confirm: confirmDialog },
        {
          title: t("更换封面", lang),
          body: t(
            "用这张图片替换封面？若已开启「写入音频」，会同时改动音频文件；改动前会先归档当前封面，可回退。",
            lang,
          ),
          okText: t("更换封面", lang),
        },
        async () => {
          const r = await coverApi.upload(raw, f);
          setCoverVer((v) => v + 1);
          const size = r.bytes < 1024 ? `${r.bytes} B` : `${(r.bytes / 1024).toFixed(0)} KB`;
          if (r.embedded) setCoverMsg(t("封面已保存并写入音频文件（{s}）", { s: size }, lang));
          else setCoverMsg(t("封面已保存到封面库（{s}）", { s: size }, lang) + (r.note ? ` · ${r.note}` : ""));
        },
      );
    } catch (e) {
      setCoverMsg(e instanceof ApiError ? t("封面上传失败：HTTP {s}", { s: e.status }, lang) : t("封面上传失败：后端不可达", lang));
    } finally {
      if (fileRef.current) fileRef.current.value = "";
    }
  };
  /** 移除封面：会清封面库，音频文件里有内嵌封面时还会一起删 → 先确认（#487 验收 1）。 */
  const removeCover = async () => {
    try {
      await runConfirmedAction(
        { confirm: confirmDialog },
        {
          title: t("移除封面", lang),
          body: t("移除这首曲目的封面？音频文件里的内嵌封面会一起删掉；删之前会先归档，可回退。", lang),
          okText: t("移除", lang),
          danger: true,
        },
        async () => {
          const r = await coverApi.remove(raw);
          setCoverVer((v) => v + 1);
          const parts: string[] = [];
          if (r.removed) parts.push(t("封面库已清空", lang));
          if (r.unembedded) parts.push(t("已从音频文件移除 {n} 张内嵌封面", { n: r.unembedded }, lang));
          setCoverMsg(parts.length ? parts.join(t("；", lang)) : r.note || t("本来就没有封面", lang));
        },
      );
    } catch {
      setCoverMsg(t("移除失败：后端不可达", lang));
    }
  };
  /** 写入音频：把封面库里的图内嵌进音频文件（真落盘）→ 先确认（#487 验收 1）。 */
  const embedCover = async () => {
    try {
      await runConfirmedAction(
        { confirm: confirmDialog },
        {
          title: t("写入音频", lang),
          body: t("把封面内嵌进音频文件？会改动音频文件本身；写盘前会先留快照，可回退。", lang),
          okText: t("写入音频", lang),
        },
        async () => {
          const r = await coverApi.embed(raw);
          const v = await coverApi.embedded(raw).catch(() => null);
          setCoverMsg(
            `${t("已写入音频封面", lang)}：${(r.bytes_before / 1024).toFixed(0)} KB → ${(r.bytes_after / 1024).toFixed(0)} KB` +
              (v ? ` · ${t("校验：内嵌 {n} 张封面", { n: v.cover_front }, lang)}` : ""),
          );
          setCoverVer((x) => x + 1);
        },
      );
    } catch (e) {
      setCoverMsg(
        e instanceof ApiError
          ? `${t("写入音频失败", lang)}：HTTP ${e.status}${e.status === 403 ? `（${t("只读模式", lang)}）` : ""}`
          : t("写入音频失败：后端不可达", lang),
      );
    }
  };
  /** 应用候选封面：下载并落盘，开了「写入音频」时还会改音频文件 → 先确认（#487 验收 1）。 */
  const applyCandidate = async (cd: { source: string; url: string; album: string | null }) => {
    setCovBusy(true);
    try {
      await runConfirmedAction(
        { confirm: confirmDialog },
        {
          title: t("应用这张封面", lang),
          body: t(
            "用这张候选封面替换当前封面？若已开启「写入音频」，会同时改动音频文件；改动前会先归档当前封面，可回退。",
            lang,
          ),
          okText: t("应用", lang),
        },
        async () => {
          const r = await coverApi.fromUrl(raw, cd.url, true);
          setCoverVer((v) => v + 1);
          setCoverMsg(
            `${t("已应用封面", lang)} (${cd.source}, ${(r.bytes / 1024).toFixed(0)} KB)` +
              (r.embedded ? ` · ${t("已写入音频", lang)}` : ` · ${t("只保存未写入", lang)}`),
          );
          setCovCands(null);
        },
      );
    } catch (e) {
      setCoverMsg(
        e instanceof ApiError
          ? `${t("应用封面失败", lang)}：HTTP ${e.status}${e.status === 403 ? `（${t("只读模式", lang)}）` : ""}`
          : `${t("应用封面失败", lang)}：${t("后端不可达", lang)}`,
      );
    } finally {
      setCovBusy(false);
    }
  };

  // 「手动编辑」展开区与右栏页签
  const [editOpen, setEditOpen] = useState(false);
  const [sideTab, setSideTab] = useState<"ops" | "src" | "file">("ops");

  // 底栏「第 N / M 首 · 下一首」
  //
  // N / M 来自详情接口在**库里**算的整库位置（#871）：以前拿首页 500 条 findIndex，
  // >500 首的库 N 恒为「—」——「看得到总数、定位不到自己在哪」。
  // 「下一首」优先用详情接口的 `pos.next`（#873）：它和位置共用同一个排序，
  // 首页列表只留给老服务端（没有 `pos`，或 `pos` 里没有 `next` 字段）。
  const posQ = useQuery({
    queryKey: ["track-pos", data?.track.library_id],
    queryFn: () => tracksApi.list(data!.track.library_id, 0, 500),
    enabled: live && !!data && data.pos?.next === undefined,
    // 这条请求是「下一首」唯一的退路（大库例外，见下），抖动一次就重试一次，
    // 不再因为一次失败把底栏钉在「第 — / — 首」。
    retry: 1,
  });
  const listItems = posQ.data?.items ?? [];
  const pos = listItems.findIndex((it) => it.id === raw);
  // 老服务端不返回 pos 时退回旧口径（首页 500 条里的位置），不留「—」回归
  const posN = data?.pos?.index ?? (pos >= 0 ? pos + 1 : null);
  const totalN = data?.pos?.total ?? posQ.data?.total ?? null;
  const nextId =
    data?.pos?.next !== undefined
      ? data.pos.next
      : pos >= 0 && pos + 1 < listItems.length
        ? listItems[pos + 1].id
        : null;
  // 「位置口径未知」：详情不带 pos，首页列表也没定位到 —— 此时 nextId 为 null 只是
  // **没问到**，不等于「到头了」。区分这两种情况很关键：早先两者都渲成禁用按钮，
  // 于是读库抖一下（pos 缺失）用户看到的就是「点了两下就再也点不动」，只能退出页面重进。
  const nextUnknown = nextId === null && !!data && data.pos == null;
  const [nextBusy, setNextBusy] = useState(false);
  const goNext = async () => {
    if (nextBusy) return;
    let target = nextId;
    if (target === null) {
      // 现场补一次：先重取详情（pos 是随详情算的），仍缺就自己按首页列表定位。
      setNextBusy(true);
      try {
        const fresh = await q.refetch();
        const d = fresh.data;
        target = d?.pos?.next ?? null;
        if (target === null && d) {
          if (d.pos && d.pos.next === null) {
            setMsg(t("已经是最后一首", lang));
            return;
          }
          const page = await tracksApi.list(d.track.library_id, 0, 500).catch(() => null);
          const items = page?.items ?? [];
          const i = items.findIndex((it) => it.id === d.track.id);
          if (i >= 0 && i + 1 < items.length) target = items[i + 1].id;
        }
        if (target === null) {
          setMsg(t("暂时定位不到下一首，请再点一次或刷新页面", lang));
          return;
        }
      } finally {
        setNextBusy(false);
      }
    }
    if (await confirmLeave()) nav(`/track/${target}`);
  };

  if (!live) {
    return (
      <AppShell rail={false}>
        <h1 className="visually-hidden">{t("编辑曲目", lang)}</h1>
        <div className="onb-page">
          <div className="shell-empty">
            <div>
              <div className="t">{t("这首曲目不存在或还没有选中")}</div>
              <div className="d">
                {t("在曲库里点一首歌就能进来。这里会左右对照它的当前值和建议值，确认后再写进数据库。")}
              </div>
              <div style={{ marginTop: "var(--s3)" }}>
                <Link className="btn btn-primary" to="/library" style={{ textDecoration: "none" }}>
                  {t("← 回到曲库")}
                </Link>
              </div>
            </div>
          </div>
        </div>
      </AppShell>
    );
  }

  // #495：曲目详情取不到时，原先会渲染成一首「（无标题）/ 未匹配 / 全部未设置」的空曲目——
  // 用户看到的结论是「这首没标签」，真因是请求失败（404 也走这里）。
  if (q.isError) {
    const detailErrorStatus = q.error instanceof ApiError ? q.error.status : null;
    return (
      <AppShell rail={false}>
        <h1 className="visually-hidden">{t("编辑曲目", lang)}</h1>
        <div className="onb-page">
          <ErrorState
            testId="track-error"
            title={
              detailErrorStatus !== null
                ? t("曲目详情加载失败（HTTP {status}）").replace("{status}", String(detailErrorStatus))
                : t("曲目详情加载失败：后端不可达")
            }
            desc={t("这不是「这首没有标签」——这次请求没拿到曲目详情。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
            retryLabel={t("重试")}
            onRetry={() => void q.refetch()}
            action={
              <>
                <Link className="link" to="/logs">{t("查看日志 →")}</Link>
                <Link className="link" to="/library">{t("← 回到曲库")}</Link>
              </>
            }
          />
        </div>
      </AppShell>
    );
  }

  const title = draft.title || t("（无标题）");
  const matched = !!draft.title && !!draft.artist;
  const lyricText = data?.tags?.lyrics ?? "";
  const relPath = data?.track.rel_path ?? "";
  const embeddedN = embeddedQ.data?.cover_front ?? null;

  /** 左栏字段行 */
  const FRow = ({ k, v, fields, mono, testId }: { k: string; v: string; fields: string[]; mono?: boolean; testId?: string }) => (
    <div className="frow" title={srcTitle(fields)} data-testid={testId}>
      <span className="fk">{k}</span>
      <span className={`fv${v ? "" : " empty"}${mono ? " mono" : ""}`}>{v || t("未设置", lang)}</span>
      <span className="mark">{isMachineSrc(fields) ? "●" : ""}</span>
    </div>
  );

  return (
    <AppShell
      statusLeft={
        <>
          <Link to="/library" style={{ textDecoration: "none" }}>
            {t("← 回到曲库")}
          </Link>
          <span>
            {t("第 {a} / {b} 首", { a: posN == null ? "—" : posN.toLocaleString("zh-CN"), b: totalN == null ? "—" : totalN.toLocaleString("zh-CN") }, lang)}
          </span>
          {msg ? <span className="truncate">{msg}</span> : null}
        </>
      }
      statusRight={
        <button
          className="btn btn-ghost"
          style={{ height: 24, fontSize: "var(--f-xs)" }}
          onClick={() => void goNext()}
          disabled={nextBusy || (nextId === null && !nextUnknown)}
        >
          {t("下一首", lang)}
        </button>
      }
    >
      <div className="track-page">
        {/* 左：字段面板（darktable 式，每项带来源标记 ●） */}
        <aside className="tp-fields">
          <div className="fgroup">{t("基本", lang)}</div>
          <FRow k={t("标题", lang)} v={draft.title} fields={["title"]} testId="track-view-title" />
          <FRow k={t("艺术家", lang)} v={draft.artist} fields={["artist"]} />
          <FRow k={t("专辑艺术家", lang)} v={draft.album_artist} fields={["album_artist"]} />
          <FRow k={t("专辑", lang)} v={draft.album} fields={["album"]} />
          <FRow k={t("年份", lang)} v={draft.year} fields={["year"]} />
          <FRow k={t("音轨号", lang)} v={draft.track_no} fields={["track_no", "disc_no"]} />
          <FRow k={t("碟片号", lang)} v={draft.disc_no} fields={["track_no", "disc_no"]} />
          <div className="fgroup">{t("流派与描述", lang)}</div>
          <FRow k={t("流派", lang)} v={draft.genre} fields={["genre"]} />
          {/* 语言随扫描进库（LANGUAGE 帧 → TagSet.language），详情接口的 tags 里就有（#881）；
              设计稿 track.html 有这一行，以前没实现。只读展示，写盘键是 extra:language。 */}
          <FRow k={t("语言", lang)} v={data?.tags?.language ?? ""} fields={["language"]} testId="track-view-language" />
          <FRow k={t("作曲", lang)} v={draft.composer} fields={["composer"]} testId="track-view-composer" />
          {/* 作词是 tag 表的一等列（扫描 ItemKey::Lyricist → tag.lyricist），#881 补上展示 */}
          <FRow k={t("作词", lang)} v={data?.tags?.lyricist ?? ""} fields={["lyricist"]} testId="track-view-lyricist" />
          <FRow k={t("简介", lang)} v={data?.tags?.comment ?? ""} fields={["comment"]} />
          <FRow k={t("歌词", lang)} v={lyricText ? t("有歌词", lang) : ""} fields={["lyrics"]} />
          <div className="fgroup">{t("标识", lang)}</div>
          <FRow k={t("ISRC", lang)} v={data?.tags?.isrc ?? ""} fields={["isrc"]} />
          {/* 厂牌早就随扫描进了库（tag.label），旧注释说「数据库暂未存」是过时的；
              这里读 /api/tracks/{id} 的 tags.label（#877）。只读展示，写盘键是 extra:label。 */}
          <FRow k={t("厂牌", lang)} v={data?.tags?.label ?? ""} fields={["label", "extra:label"]} testId="track-view-label" />
          <FRow k={t("MusicBrainz", lang)} v={data?.tags?.mbid ?? ""} fields={["mbid"]} mono />
          <div className="fgroup">{t("文件", lang)}</div>
          {/* #498 验收 6：格式从 rel_path 的扩展名推，与右栏抽屉同一个函数、同一个答案 */}
          <FRow k={t("格式", lang)} v={formatFromPath(data?.track.rel_path)} fields={["format"]} />
          <FRow k={t("时长", lang)} v={data && data.track.duration_sec > 0 ? fmtSec(data.track.duration_sec) : ""} fields={["duration"]} />
          {/* #884：大小来自 `track.file_size`（扫描时写入，没测到是 0）。
              以前这行写死空串，于是永远「未设置」；0 仍显示空态，别显示成「0 B」。 */}
          <FRow
            k={t("大小", lang)}
            v={data && data.track.file_size > 0 ? formatBytes(data.track.file_size) : ""}
            fields={["size"]}
            testId="track-view-size"
          />
          <FRow
            k={t("封面", lang)}
            v={embeddedN == null ? "" : embeddedN > 0 ? t("已嵌入", lang) : t("未嵌入", lang)}
            fields={["cover"]}
          />
        </aside>

        {/* 中：三列对照（Picard 式） */}
        <main className="tp-main">
          <div className="tp-head">
            <h1>
              <span className="truncate">{title}</span>
              {ownLock ? (
                <span className="pill pill-warn">{t("已锁定", lang)}</span>
              ) : (
                <>
                  <span className={`pill ${matched ? "pill-ok" : "pill-pending"}`}>
                    {matched ? t("已匹配", lang) : t("未匹配", lang)}
                  </span>
                  {data?.track.pending_write && (
                    <span
                      className="pill pill-warn"
                      title={t("库里的标签值比音频文件新，尚未落到文件", lang)}
                    >
                      {t("待写盘", lang)}
                    </span>
                  )}
                </>
              )}
            </h1>
            <div className="path">{relPath}</div>
          </div>

          <div className="tp-cmp">
            <div className="tp-section">
              <div className="t">{t("当前值 vs 建议值", lang)}</div>
              {/* #493：这次查询「进复核」还是「没进复核」必须写出来，
                  否则低置信/侧车口径的用户只能看到空列表，不知道发生了什么 */}
              {scrape.msg && (
                <div className="tp-note" role="status" data-testid="track-scrape-msg">
                  {scrape.msg}
                </div>
              )}
              {proposals.length === 0 ? (
                <div className="shell-empty">
                  <div>
                    <div className="t">{t("还没有建议值")}</div>
                    <div className="d">
                      {t("点右侧的「重新匹配」，音橱会为这首找一次标签建议；也可以打开「手动编辑字段」自己填。")}
                    </div>
                  </div>
                </div>
              ) : (
                <>
                  <div className="tp-cmphead">
                    <span>{t("字段", lang)}</span>
                    <span>{t("当前值", lang)}</span>
                    <span>{t("建议值", lang)}</span>
                  </div>
                  {proposals.map((p) => {
                    const cur = p.from ?? (draft as Record<string, string>)[p.field] ?? "";
                    return (
                      <div className="tp-row" key={p.field} data-testid={`track-proposal-${p.field}`}>
                        <span className="k">{t(FIELD_LABEL[p.field] ?? p.field, lang)}</span>
                        <span className="orig">{cur || t("—", lang)}</span>
                        <span className="prop">{p.to}</span>
                      </div>
                    );
                  })}
                </>
              )}
            </div>

            <div className="tp-section">
              <div className="t">{t("来源与置信度", lang)}</div>
              <div className="tp-row">
                <span className="k">{t("来源", lang)}</span>
                <span className="none">{t("—", lang)}</span>
                <span className="prop">{matchSource ?? t("—", lang)}</span>
              </div>
              <div className="tp-row">
                <span className="k">{t("置信度", lang)}</span>
                <span className="none">{t("—", lang)}</span>
                <span className="prop">
                  {score != null ? (
                    <span className="pill pill-ok num">{Math.round(score * 100)}%</span>
                  ) : (
                    t("—", lang)
                  )}
                </span>
              </div>
              <div className="tp-row">
                <span className="k">{t("识别时间", lang)}</span>
                <span className="none">{t("—", lang)}</span>
                {/* #842：待确认建议的产出时间由 `/api/scrape/proposals` 的 `updated_at` 带来。
                    旧后端没有这个字段（或当前没有建议）时继续显示 `—`，不编时间。 */}
                <span className="prop" data-testid="track-recognized-at">
                  {recognizedAtText(pending?.updated_at) ?? t("—", lang)}
                </span>
              </div>
            </div>

            {editOpen && (
              <div className="tp-edit">
                <div className="edit-actions">
                  <button className="btn btn-primary" data-testid="track-save" onClick={() => void save()} disabled={busy}>
                    {busy ? t("写入中…", lang) : t("保存更改", lang)}
                  </button>
                  <button className="btn btn-ghost" data-testid="track-reset" onClick={reset}>
                    {t("放弃修改", lang)}
                  </button>
                </div>
                {msg && (
                  <div className="onb-err" style={{ marginBottom: "var(--s3)" }} role="status" data-testid="track-msg">
                    {msg}
                  </div>
                )}
                <div className="tp-row" style={{ borderBottom: "none", paddingBottom: 0 }}>
                  <span className="k">{t("标题", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="title" value={draft.title} onChange={set("title")} aria-label={t("标题", lang)} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("艺术家", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="artist" value={draft.artist} onChange={set("artist")} aria-label={t("艺术家", lang)} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("专辑", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="album" value={draft.album} onChange={set("album")} aria-label={t("专辑", lang)} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("专辑艺术家", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="album_artist" value={draft.album_artist} onChange={set("album_artist")} aria-label={t("专辑艺术家", lang)} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("年份", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="year" value={draft.year} onChange={set("year")} aria-label={t("年份", lang)} maxWidth={96} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("音轨号 / 碟片号", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4", display: "flex", gap: "var(--s2)", alignItems: "center" }}>
                    <LockedInput field="track_no" value={draft.track_no} onChange={set("track_no")} aria-label={t("音轨号", lang)} maxWidth={72} />
                    <span style={{ color: "var(--color-text-muted)" }}>/</span>
                    <LockedInput field="disc_no" value={draft.disc_no} onChange={set("disc_no")} aria-label={t("碟片号", lang)} maxWidth={72} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("流派", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="genre" value={draft.genre} onChange={set("genre")} aria-label={t("流派", lang)} />
                  </span>
                </div>
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("作曲", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="composer" value={draft.composer} onChange={set("composer")} aria-label={t("作曲", lang)} />
                  </span>
                </div>
                {/* 厂牌：#877 只补了左栏展示，写盘键是 extra:label。这里给它一个编辑框，
                    用户不必再靠重刮或外部工具改厂牌（#885）。 */}
                <div className="tp-row" style={{ borderBottom: "none" }}>
                  <span className="k">{t("厂牌", lang)}</span>
                  <span className="prop" style={{ gridColumn: "2 / 4" }}>
                    <LockedInput field="extra:label" value={draft.label} onChange={set("label")} aria-label={t("厂牌", lang)} />
                  </span>
                </div>

                <div className="tp-lyrics">
                  <div className="t" style={{ fontSize: "var(--f-xs)", color: "var(--color-text-muted)", fontWeight: 600, marginBottom: "var(--s2)" }}>
                    {t("歌词", lang)}{" "}
                    <span
                      className="link"
                      data-testid="track-lyrics-toggle"
                      style={{ cursor: "pointer", fontWeight: 500 }}
                      onClick={() => setLyricsEdit((v) => !v)}
                    >
                      {lyricsEdit ? t("完成", lang) : t("编辑", lang)}
                    </span>
                  </div>
                  {lyricsEdit ? (
                    <textarea data-testid="track-field-lyrics" value={lyrics} onChange={(e) => setLyrics(e.target.value)} aria-label={t("歌词", lang)} />
                  ) : (
                    <div className="lyrics-box">{lyricText || t("（这个文件没有内嵌歌词）", lang)}</div>
                  )}
                  {coverMsg && <div className="tp-note" style={{ marginTop: "var(--s2)" }}>{coverMsg}</div>}
                  <div className="tp-note" style={{ marginTop: "var(--s2)" }}>
                    {t("保存后生成一条版本记录，可回退；放弃则不留痕迹。", lang)}
                  </div>
                </div>
              </div>
            )}
          </div>
        </main>

        {/* 右：操作台（分页签：操作 / 来源 / 文件） */}
        <aside className="tp-side">
          <div className="tp-side-head">
            <div className="tabs-inline">
              <button className={`ti${sideTab === "ops" ? " on" : ""}`} data-testid="track-tab-ops" onClick={() => setSideTab("ops")}>
                {t("操作", lang)}
              </button>
              <button className={`ti${sideTab === "src" ? " on" : ""}`} data-testid="track-tab-src" onClick={() => setSideTab("src")}>
                {t("来源", lang)}
              </button>
              <button className={`ti${sideTab === "file" ? " on" : ""}`} data-testid="track-tab-file" onClick={() => setSideTab("file")}>
                {t("文件", lang)}
              </button>
            </div>
          </div>

          {sideTab === "ops" && (
            <div className="tp-acts">
              <button className="btn" data-testid="track-accept-all" onClick={() => void acceptPending()} disabled={busy || realPending.length === 0}>
                {t("接受全部建议值", lang)}
              </button>
              {pending && (
                <button className="btn btn-ghost" data-testid="track-dismiss" onClick={() => void dismissPending()} disabled={busy}>
                  {t("忽略这条建议", lang)}
                </button>
              )}
              <button
                className="btn"
                data-testid="track-accept-high"
                disabled={busy || highConfidence.length === 0}
                title={t("只接受字段置信度 ≥90% 的字段；整条建议分高不代表每个字段都可信。", lang)}
                onClick={() => void acceptHighConfidence()}
              >
                {t("只接受高置信度字段", lang)}
              </button>
              <button className="btn" data-testid="track-scrape" onClick={() => void runScrape(false)} disabled={scrape.busy}>
                {scrape.busy ? t("查询中…", lang) : t("重新匹配", lang)}
              </button>
              <button
                className="btn"
                data-testid="track-scrape-force"
                onClick={() => void runScrape(true)}
                disabled={scrape.busy}
                title={t("忽略本地缓存（含「没匹配到」）重新请求 AcoustID", lang)}
              >
                {t("强制重查（不走缓存）", lang)}
              </button>
              <div className="tp-div" />
              <button className="btn" data-testid="track-edit-toggle" aria-pressed={editOpen} onClick={() => setEditOpen((v) => !v)}>
                {editOpen ? t("收起手动编辑", lang) : t("手动编辑字段", lang)}
              </button>
              <Link className="btn" to={`/history?track=${raw}`} state={{ from: `/track/${raw}` }} style={{ textDecoration: "none" }}>
                {t("查看历史版本", lang)}
              </Link>
              <button className="btn" onClick={() => void toggleLock()} disabled={lockBusy} aria-pressed={!!ownLock}>
                {ownLock ? t("解锁这首（自动流程可更新）", lang) : t("锁定这首（不再自动匹配）", lang)}
              </button>
              <div className="tp-div" />
              {/* ADR-0001：写入文件是独立动作——把数据库的标签真值刷进音频文件 */}
              <button
                className="btn btn-primary"
                disabled={busy || !data?.track.pending_write}
                title={
                  data?.track.pending_write
                    ? t("把数据库里的标签真值刷进音频文件", lang)
                    : t("没有待写盘的改动：库与文件一致", lang)
                }
                onClick={() => void writeNow()}
              >
                {t("写入文件", lang)}
              </button>
              <button className="btn" data-testid="track-export-sidecar" onClick={() => void exportSidecar()} disabled={busy}>
                {t("导出 sidecar", lang)}
              </button>
              <button className="btn" data-testid="track-lyrics-search" onClick={() => void searchLyrics()} disabled={busy}>
                {t("搜索歌词", lang)}
              </button>
              <p className="tp-note">
                {t("接受只写数据库；点「写入文件」才会改动音频文件。写文件前会先留快照，可回退。", lang)}
              </p>
            </div>
          )}

          {sideTab === "src" && (
            <div className="tp-block">
              <div className="t">{t("字段来源", lang)}</div>
              {(srcQ.data?.items ?? []).length === 0 && (
                <p className="tp-note">{t("还没有来源记录。识别或手动保存后，这里会显示每个字段来自哪里。", lang)}</p>
              )}
              {(srcQ.data?.items ?? []).map((it) => {
                const manual = it.source === "user" || it.source === "manual";
                return (
                  <div className="shell-kv" key={it.field}>
                    <span className="k">{t(FIELD_LABEL[it.field] ?? it.field, lang)}</span>
                    <span className="v">
                      {srcLabel(it.source) ?? it.source}
                      {!manual && it.confidence != null ? (
                        <span className="num"> · {Math.round(it.confidence * 100)}%</span>
                      ) : null}
                      {it.updated_at ? (
                        <span className="num mono"> · {new Date(it.updated_at * 1000).toLocaleDateString()}</span>
                      ) : null}
                    </span>
                  </div>
                );
              })}

              {skippedOps.length > 0 && (
                <>
                  <div className="t" style={{ marginTop: "var(--s4)" }}>{t("最近被跳过", lang)}</div>
                  {skippedOps.map((o) => {
                    const d = typeof o.detail === "object" && o.detail ? o.detail : {};
                    const reason = (d as { reason?: string }).reason ?? "";
                    const fields = ((d as { fields?: string[] }).fields ?? []).join(" / ");
                    const label = reason.startsWith("locked:field")
                      ? t("字段已锁定", lang)
                      : reason.startsWith("locked")
                        ? t("曲目已锁定", lang)
                        : reason === "low_confidence"
                          ? t("置信度不足", lang)
                          : reason === "no_confidence"
                            ? t("未带置信度", lang)
                            : reason.startsWith("policy")
                              ? t("被分级拦下", lang)
                              : reason || o.op;
                    return (
                      <div key={o.id} className="tp-note" style={{ display: "flex", gap: "var(--s2)" }} title={fields || label}>
                        <span style={{ color: "var(--color-primary)", flex: "none" }}>{label}</span>
                        <span className="truncate">{fields || t("—", lang)}</span>
                      </div>
                    );
                  })}
                </>
              )}
            </div>
          )}

          {sideTab === "file" && (
            <div className="tp-block">
              <div className="t">{t("封面", lang)}</div>
              <div className="tp-cover">
                {(draft.album || "?").slice(0, 1)}
                <img
                  src={coverApi.url(raw, coverVer)}
                  alt={t("封面", lang)}
                  onError={(e) => {
                    (e.currentTarget as HTMLImageElement).style.display = "none";
                  }}
                />
              </div>
              <div className="tp-btn2">
                <input
                  ref={fileRef}
                  type="file"
                  accept="image/jpeg,image/png,image/webp"
                  style={{ display: "none" }}
                  onChange={(e) => void uploadCover(e.target.files?.[0] ?? null)}
                />
                <button className="btn btn-ghost" data-testid="track-cover-upload" onClick={() => fileRef.current?.click()}>
                  {t("更换封面", lang)}
                </button>
                <button
                  className="btn"
                  data-testid="track-cover-find"
                  disabled={covBusy}
                  onClick={async () => {
                    setCovBusy(true);
                    setCovCands(null);
                    setCoverMsg(null);
                    try {
                      const r = await coverApi.candidates(raw);
                      setCovCands(r.items.slice(0, 8));
                      if (!r.items.length) setCoverMsg(t("两个来源都没找到封面：可以先用「更换封面」手动选一张", lang));
                    } catch (e) {
                      setCoverMsg(
                        e instanceof ApiError
                          ? `${t("查找封面失败", lang)}：HTTP ${e.status}${e.status === 400 ? `（${t("需要先有专辑名", lang)}）` : ""}`
                          : `${t("查找封面失败", lang)}：${t("后端不可达", lang)}`,
                      );
                    } finally {
                      setCovBusy(false);
                    }
                  }}
                >
                  {covBusy ? t("查找中…", lang) : t("查找封面", lang)}
                </button>
                <button className="btn" data-testid="track-cover-remove" onClick={() => void removeCover()}>
                  {t("移除", lang)}
                </button>
                <button className="btn" data-testid="track-cover-embed" onClick={() => void embedCover()}>
                  {t("写入音频", lang)}
                </button>
              </div>

              {covCands && covCands.length > 0 && (
                <div className="tp-cover-grid">
                  {covCands.map((cd) => (
                    <button
                      key={cd.url}
                      data-testid="track-cover-cand"
                      title={`${cd.source}${cd.album ? " · " + cd.album : ""}${cd.year ? " (" + cd.year + ")" : ""}`}
                      disabled={covBusy}
                      onClick={() => void applyCandidate(cd)}
                    >
                      <img src={cd.thumb ?? cd.url} alt={cd.album ?? "cover"} loading="lazy" />
                    </button>
                  ))}
                </div>
              )}

              {(coverHist.data?.items.length ?? 0) > 0 && (
                <>
                  <div className="t" style={{ marginTop: "var(--s4)" }}>
                    {t("封面历史", lang)} · {coverHist.data?.items.length} {t("版", lang)}
                  </div>
                  {coverHist.data?.items.map((it) => {
                    const ms = Number(it.version.split(".")[0]);
                    const when =
                      Number.isFinite(ms) && ms > 0
                        ? new Date(ms).toLocaleString(undefined, { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" })
                        : it.version;
                    return (
                      <div className="shell-kv" key={it.version}>
                        <span className="k num">{when}</span>
                        <span className="v num">
                          {it.bytes < 1024 ? `${it.bytes} B` : `${(it.bytes / 1024).toFixed(0)} KB`}
                          <button className="btn btn-ghost" data-testid="track-cover-restore" style={{ height: 22, fontSize: "var(--f-2xs)", marginLeft: "var(--s2)" }} onClick={() => void restoreCover(it.version)}>
                            {t("恢复", lang)}
                          </button>
                        </span>
                      </div>
                    );
                  })}
                </>
              )}

              <div className="t" style={{ marginTop: "var(--s4)" }}>{t("文件", lang)}</div>
              <div className="shell-kv">
                <span className="k">{t("路径", lang)}</span>
                <span className="v mono truncate">{relPath || t("—", lang)}</span>
              </div>
              <div className="shell-kv">
                <span className="k">{t("时长", lang)}</span>
                <span className="v num">
                  {data && data.track.duration_sec > 0 ? fmtSec(data.track.duration_sec) : t("—", lang)}
                </span>
              </div>
              <div className="shell-kv">
                <span className="k">{t("格式", lang)}</span>
                {/* #498 验收 6：与编辑栏同一个推导入口（rel_path 扩展名），不再各写各的 */}
                <span className="v">{formatFromPath(relPath) || t("—", lang)}</span>
              </div>
              <div className="shell-kv">
                <span className="k">{t("大小", lang)}</span>
                {/* #892：与左栏同一口径（`track.file_size` → formatBytes）。
                    0 = 扫描没测到大小，这里保持「—」，与左栏空态一致。 */}
                <span className="v num" data-testid="track-file-size">
                  {data && data.track.file_size > 0 ? formatBytes(data.track.file_size) : t("—", lang)}
                </span>
              </div>
            </div>
          )}
        </aside>
      </div>
    </AppShell>
  );
}
