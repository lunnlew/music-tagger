import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { confirmLeave, installBeforeUnload, setDirty } from "../../guard";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { ApiError, coverApi, locksApi, scrapeApi, tracksApi, type TrackTagsDto } from "../../api/client";

const TRACKS = [
  "01 以父之名",
  "02 懦夫",
  "03 晴天",
  "04 三年二班",
  "05 东风破",
  "06 你听得到",
  "07 同一种调调",
  "08 她的睫毛",
  "09 爱情悬崖",
  "10 梯田",
  "11 双刀",
];

const DEMO_LYRICS = `故事的小黄花 从出生那年就飘着
童年的荡秋千 随记忆一直晃到现在
吹着前奏望着天空 我想起花瓣试着掉落`;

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
};

const DEMO: Draft = {
  title: "晴天",
  artist: "周杰伦",
  album: "叶惠美",
  album_artist: "周杰伦",
  year: "2003",
  track_no: "3",
  disc_no: "1",
  genre: "华语流行",
  composer: "周杰伦",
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
];

function diffChanges(draft: Draft, base: Draft) {
  return FIELDS.filter(([k]) => draft[k] !== base[k]).map(([k]) => ({
    field: k,
    from: base[k] === "" ? null : base[k],
    to: draft[k] === "" ? null : draft[k],
  }));
}

/** 单曲编辑（对照 design/track.html）：/track/0 是设计演示，/track/:id 走真实数据。 */
export function TrackPage() {
  const lang = useLang();
  const { id } = useParams();
  const nav = useNavigate();
    const raw = parseInt(id || "0", 10) || 0;
  const live = raw > 0;
  const q = useQuery({
    queryKey: ["track", raw],
    queryFn: () => tracksApi.get(raw),
    enabled: live,
    retry: 1,
  });
  const data = q.data;

  // 锁状态（SPEC-lock-console / T71）：曲目页要显示🔒，并支持加解锁。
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
      if (ownLock) {
        await locksApi.release(ownLock.id);
        setMsg(t("已解锁 · 自动流程现在可以更新这首", lang));
      } else {
        await locksApi.create("business", "track", String(raw));
        setMsg(t("已锁定 · 自动流程将跳过这首", lang));
      }
      await lockQ.refetch();
    } catch (e) {
      setMsg(e instanceof ApiError ? `锁操作失败：HTTP ${e.status}` : "锁操作失败：后端不可达");
    } finally {
      setLockBusy(false);
    }
  };

  // 字段级锁（SPEC-field-lock）：target_key 编码为 `<track_id>:<field>`。
  // 这是「这个值是定稿」——对任何来源的写入都生效（包括手动），
  // 所以锁定字段的输入框要置为只读，否则用户会以为能改。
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

  // 操作审计（op_log）：被锁/分级跳过的记录。这张表之前**只写不读**，
  // 用户「点了保存却没变」时无从查起。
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
      if (lockId) {
        await locksApi.release(lockId);
        setMsg(t("已解锁字段 · 自动流程可以改它了", lang));
      } else {
        await locksApi.create("business", "field", `${raw}:${field}`);
        setMsg(t("已锁定字段 · 任何写入都会跳过它", lang));
      }
      await lockQ.refetch();
    } catch (e) {
      setMsg(e instanceof ApiError ? `字段锁操作失败：HTTP ${e.status}` : "字段锁操作失败：后端不可达");
    } finally {
      setLockBusy(false);
    }
  };

  // 带字段锁的输入框：右侧贴一个锁图标按钮，锁定时输入框只读。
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
          className={className}
          readOnly={locked || rest.readOnly}
          aria-readonly={locked || undefined}
        />
        <button
          type="button"
          className={`field-lock${locked ? " on" : ""}`}
          aria-pressed={locked}
          disabled={lockBusy}
          onClick={() => void toggleFieldLock(field, lockId)}
          title={
            locked
              ? t("已锁定：任何写入都会跳过这个字段，点此解锁", lang)
              : t("锁定这个字段：自动流程与批量操作都不会改它", lang)
          }
          aria-label={
            locked ? t("解锁字段 {f}", { f: field }, lang) : t("锁定字段 {f}", { f: field }, lang)
          }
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
  // 之前这个 API 只有定义、界面 0 调用——用户看不到「这个标题是谁写的」。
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

  /** 字段来源：**只在悬停时出现**，不占横向空间。
   *
   * 手动填写是绝大多数字段的常态，行内每行都挂「源：手动 100%」是纯噪音
   * （而且手动置信度恒为 1.0，百分比也不带信息）。真正需要知道的是
   * 「这个值不是我自己填的」。所以：
   * - 行内不显示任何来源文字；
   * - 悬停字段标签看完整来源（含置信度与写入日期）；
   * - 机器来源的标签加一条点状下划线，暗示「这里可以悬停看更多」。
   */
  const srcInfo = (fields: string[]) => {
    for (const f of fields) {
      const v = srcMap.get(f);
      if (v) return { v, field: f };
    }
    return null;
  };

  const srcTitle = (fields: string[]): string | undefined => {
    const hit = srcInfo(fields);
    if (!hit) return undefined;
    const { v } = hit;
    const isManual = v.source === "user" || v.source === "manual";
    const level = v.source.startsWith("policy-L") ? v.source.slice("policy-L".length) : "";
    const label = isManual
      ? t("手动确认", lang)
      : v.source.startsWith("policy")
        ? level
          ? t("自动 L{n}", { n: level }, lang)
          : t("自动", lang)
        : v.source === "import"
          ? t("导入", lang)
          : v.source === "filename"
            ? t("文件名", lang)
            : v.source;
    // 手动恒为满分，不报百分比（报也等于没说）
    const pct =
      !isManual && v.confidence != null && v.confidence < 0.999
        ? ` · ${Math.round(v.confidence * 100)}%`
        : "";
    const when = v.updated_at
      ? ` · ${new Date(v.updated_at * 1000).toLocaleDateString()}`
      : "";
    return t("来源：{s}", { s: `${label}${pct}${when}` }, lang);
  };

  /** 机器来源才加下划线提示（手动的没必要——没什么可看的）。 */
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
    items: { field: string; from: string | null; to: string }[];
  }>({ busy: false, msg: null, score: null, items: [] });
  // 后台 worker 已经产出的建议：直接展示并可处置，不用重新查询
  const pendingQ = useQuery({
    queryKey: ["scrape-proposals", "track", raw],
    queryFn: () => scrapeApi.proposals({ trackId: raw }),
    retry: 0,
  });
  const pending = (pendingQ.data?.items ?? []).find((it) => it.track_id === raw) ?? null;
  // 只简繁差异的建议默认跳过：一次点击不该把整库的简体标签改成繁体
  const realPending = (pending?.proposals ?? []).filter((p) => !p.script_only);
  const acceptPending = async () => {
    if (!pending) return;
    if (realPending.length === 0) {
      setMsg("只有简繁差异，默认跳过");
      return;
    }
    setBusy(true);
    try {
      await tracksApi.patch({
        track_id: raw,
        changes: realPending.map((p) => ({ field: p.field, from: p.from, to: p.to })),
        source: { kind: "User" },
        request_id: `track-accept-${raw}-${Date.now()}`,
        // 手动写入：不走分级自动化，置信度不适用
        confidence: null,
      });
      // 写成功了才标 applied；dismiss 的语义是「用户忽略了它」
      await scrapeApi.markApplied(raw);
      setMsg(`已写入 ${realPending.length} 个字段（可到历史回退）`);
      void pendingQ.refetch();
      void qc.invalidateQueries({ queryKey: ["track", raw] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };
  const dismissPending = async () => {
    try {
      await scrapeApi.dismiss(raw);
      setMsg("已忽略这条建议（不会再次出现）");
      void pendingQ.refetch();
    } catch (e) {
      setMsg(e instanceof ApiError ? `忽略失败：HTTP ${e.status}` : "忽略失败：后端不可达");
    }
  };

  const runScrape = async (force = false) => {
    setScrape((s) => ({ ...s, busy: true, msg: null }));
    try {
      const r = await scrapeApi.propose(raw, undefined, force);
      if (!r.ok) {
        setScrape({ busy: false, score: r.score ?? null, items: [], msg: r.message ?? r.reason ?? "没有可用建议" });
        return;
      }
      setScrape({
        busy: false,
        score: r.acoustid?.score ?? null,
        items: r.proposals ?? [],
        msg: (r.proposals ?? []).length === 0 ? "与 MusicBrainz 一致，无需修改" : null,
      });
    } catch (e) {
      setScrape({
        busy: false,
        score: null,
        items: [],
        msg: e instanceof ApiError ? `查询失败：HTTP ${e.status}` : "查询失败：后端不可达",
      });
    }
  };
  const applyScrape = () => {
    const upd: Partial<typeof draft> = {};
    for (const it of scrape.items) {
      if (it.field === "title") upd.title = it.to;
      else if (it.field === "artist") upd.artist = it.to;
      else if (it.field === "album") upd.album = it.to;
      else if (it.field === "year") upd.year = it.to;
    }
    setDraft((d) => ({ ...d, ...upd }));
    setScrape((s) => ({ ...s, items: [], msg: "已填入表单，检查后点「保存更改」写入（会生成版本记录）" }));
  };
  // 封面历史：每次覆盖前服务端会归档上一版，这里列出来可回退
  const coverHist = useQuery({
    queryKey: ["cover-history", raw, coverVer],
    queryFn: () => coverApi.history(raw),
    enabled: raw > 0,
    retry: 0,
  });
  const restoreCover = async (version: string) => {
    try {
      const r = await coverApi.restore(raw, version);
      setCoverVer((v) => v + 1);
      const size = r.bytes < 1024 ? `${r.bytes} B` : `${(r.bytes / 1024).toFixed(0)} KB`;
      if (r.embedded) setCoverMsg(`已恢复到历史封面并写入音频文件（${size}）`);
      else setCoverMsg(`已恢复历史封面到封面库（${size}）${r.note ? ` · ${r.note}` : ""}`);
    } catch (e) {
      setCoverMsg(e instanceof ApiError ? `恢复失败：HTTP ${e.status}` : "恢复失败：后端不可达");
    }
  };
  const fileRef = useRef<HTMLInputElement>(null);
  const [lyricsEdit, setLyricsEdit] = useState(false);
  const originalLyrics = data?.tags?.lyrics ?? "";
  const [lyrics, setLyrics] = useState(originalLyrics);
  useEffect(() => {
    setLyrics(data?.tags?.lyrics ?? "");
  }, [data]);
  const qc = useQueryClient();

  const base = useMemo(() => (live ? draftOf(data?.tags) : DEMO), [data, live]);
  const changes = useMemo(() => (live ? diffChanges(draft, base) : []), [draft, base, live]);
  const changedCount = live ? changes.length + (lyrics !== originalLyrics ? 1 : 0) : 1;
  // 有未保存改动时，离开页面（返回/工作台/命令面板/刷新）都要拦一下
  useEffect(() => {
    setDirty(changedCount > 0, `曲目「${draft.title || "未命名"}」还有 ${changedCount} 处修改未保存`);
    return () => setDirty(false);
  }, [changedCount, draft.title]);
  useEffect(() => installBeforeUnload(), []);

  const set = (k: keyof Draft) => (e: React.ChangeEvent<HTMLInputElement>) =>
    setDraft((d) => ({ ...d, [k]: e.target.value }));

  const save = async () => {
    if (!live || !data) {
      setMsg("演示数据：接上后端后这里会真正写入并生成版本");
      return;
    }
    const lyricChanges =
      lyrics !== originalLyrics
        ? [{ field: "lyrics", from: originalLyrics || null, to: lyrics || null }]
        : [];
    const allChanges = [...changes, ...lyricChanges];
    if (allChanges.length === 0) {
      setMsg("没有改动");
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
      });
      setMsg(
        r.outcome === "noop"
          ? "无变化（未写盘）"
          : `已写入 ${r.fields} 个字段${r.version_id ? `（版本 #${r.version_id}）` : ""}`,
      );
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
      void qc.invalidateQueries({ queryKey: ["trackOps", raw] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const reset = () => {
    setDraft(live ? draftOf(data?.tags) : DEMO);
    setLyrics(originalLyrics);
    setLyricsEdit(false);
    setMsg(null);
  };
  const uploadCover = async (f: File | null) => {
    if (!f) return;
    try {
      const r = await coverApi.upload(raw, f);
      setCoverVer((v) => v + 1);
      const size = r.bytes < 1024 ? `${r.bytes} B` : `${(r.bytes / 1024).toFixed(0)} KB`;
      if (r.embedded) setCoverMsg(`封面已保存并写入音频文件（${size}）`);
      else setCoverMsg(`封面已保存到封面库（${size}）${r.note ? ` · ${r.note}` : ""}`);
    } catch (e) {
      setCoverMsg(e instanceof ApiError ? `封面上传失败：HTTP ${e.status}` : "封面上传失败：后端不可达");
    }
  };
  const removeCover = async () => {
    try {
      const r = await coverApi.remove(raw);
      setCoverVer((v) => v + 1);
      const parts: string[] = [];
      if (r.removed) parts.push("封面库已清空");
      if (r.unembedded) parts.push(`已从音频文件移除 ${r.unembedded} 张内嵌封面`);
      setCoverMsg(parts.length ? parts.join("；") : (r.note || "本来就没有封面"));
    } catch {
      setCoverMsg("移除失败：后端不可达");
    }
  };

  if (!live) {
    return (
      <div style={{ minHeight: "100vh", display: "grid", placeItems: "center", color: "var(--muted)" }}>
        
        {t("曲目不存在 ·")} <Link to="/library" className="link">{t("回到曲库")}</Link>
      </div>
    );
  }
  const idx = Math.max((data?.tags?.track_no ?? 1) - 1, 0);
  const title = live ? draft.title || t("（无标题）") : "晴天";
  const albumTitle = live ? draft.album || t("未命名专辑") : "叶惠美";
  const lyricText = data?.tags?.lyrics ?? (live ? "" : DEMO_LYRICS);

  return (
    <>
      <Appbar>
        <SmartBack />

        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          {t("单曲编辑", lang)}
        </div>
        <div className="spacer" />
        {live && (
          <button
            className={`btn ${ownLock ? "btn-primary" : "btn-ghost"} hide-mobile`}
            onClick={() => void toggleLock()}
            disabled={lockBusy}
            title={ownLock ? t("解锁后自动流程可继续更新这首" , lang) : t("锁定后自动刮削会跳过这首，手动编辑不受影响", lang)}
            aria-pressed={!!ownLock}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round" width="16" height="16">
              {ownLock ? (
                <>
                  <rect x="5" y="11" width="14" height="10" rx="2" />
                  <path d="M8 11V7a4 4 0 0 1 7.5-2" />
                </>
              ) : (
                <>
                  <rect x="5" y="11" width="14" height="10" rx="2" />
                  <path d="M8 11V7a4 4 0 0 1 8 0v4" />
                </>
              )}
            </svg>
            {ownLock ? t("已锁定", lang) : t("锁定", lang)}
          </button>
        )}
        <button
          className="btn btn-ghost hide-mobile"
          onClick={async () => {
            if (!(await confirmLeave())) return;
            nav(`/match?track=${raw}`, { state: { from: `/track/${raw}` } });
          }}
          title="到匹配页查询候选并写入"
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
            <path d="m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9Z" />
          </svg>
          
          {t("去匹配")}
        </button>
        <span className="badge wait hide-mobile" style={{ marginRight: 8 }}>{changedCount}  {t("处改动")}</span>
        <button className="btn btn-ghost hide-mobile" onClick={reset}>{t("放弃修改", lang)}</button>
        <button className="btn btn-primary" onClick={() => void save()} disabled={busy}>
          {busy ? t("写入中…", lang) : t("保存更改", lang)}
        </button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">
              {albumTitle} · {live ? 1 : TRACKS.length}  {t("首")}
            </div>
            {(live ? [`${String(idx + 1).padStart(2, "0")} ${title}`] : TRACKS).map((t, i) => (
              <Link
                className={`nav-item${i === (live ? 0 : idx) ? " active" : ""}`}
                to={live ? `/track/${raw}` : `/track/${i + 1}`}
                key={t}
              >
                {t}
              </Link>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="review-head" style={{ padding: "14px 16px", borderBottom: "1px solid var(--line)", alignItems: "center" }}>
            <div>
              <h1 style={{ fontSize: "var(--t-lg)", marginBottom: 2 }}>
                {String(idx + 1).padStart(2, "0")} {title}
              </h1>
              <div className="meta">
                {live && data
                  ? `#${data.track.id} · ${data.track.status} · ${data.track.rel_path}`
                  : "FLAC · 44.1 kHz / 16 bit · 5:42 · 38.4 MB"}
              </div>
            </div>
            <div className="reason-row" style={{ marginLeft: "auto" }}>
              <span className="reason info">
                {live ? t("{n} 条版本历史", { n: data?.versions ?? 0 }) : t("1 个字段与源不一致")}
              </span>
              <span className="reason">{t("已锁定：封面")}</span>
            </div>
          </div>

          <div className="track-edit">
            {data?.tags?.extras?.InferredFrom === "filename" && (
              <div className="side-note" style={{ marginBottom: 8 }}>
                这个文件里没有可读的标签（如 WMA），标题/艺术家/曲号是从文件名推断的；
                保存改动会正常写入版本记录。
              </div>
            )}
            <div className="track-fields">
            {msg && <div className="err-banner" style={{ marginBottom: 8 }}>{msg}</div>}
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["title"]) ? " has-src" : ""}`}
                title={srcTitle(["title"])}
              >
                {t("标题")}
              </span>
              <div className="v">
                <LockedInput className="dup" field="title" value={draft.title} onChange={set("title")} aria-label={t("标题")} />
              </div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["artist"]) ? " has-src" : ""}`}
                title={srcTitle(["artist"])}
              >
                {t("艺术家")}
              </span>
              <div className="v"><LockedInput field="artist" value={draft.artist} onChange={set("artist")} aria-label={t("艺术家")} /></div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["album"]) ? " has-src" : ""}`}
                title={srcTitle(["album"])}
              >
                {t("专辑")}
              </span>
              <div className="v"><LockedInput field="album" value={draft.album} onChange={set("album")} aria-label={t("专辑")} /></div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["album_artist"]) ? " has-src" : ""}`}
                title={srcTitle(["album_artist"])}
              >
                {t("专辑艺术家")}
              </span>
              <div className="v"><LockedInput field="album_artist" value={draft.album_artist} onChange={set("album_artist")} aria-label={t("专辑艺术家")} /></div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["year"]) ? " has-src" : ""}`}
                title={srcTitle(["year"])}
              >
                {t("年份")}
              </span>
              <div className="v"><LockedInput field="year" value={draft.year} onChange={set("year")} aria-label={t("年份")} maxWidth={96} /></div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["track_no", "disc_no"]) ? " has-src" : ""}`}
                title={srcTitle(["track_no", "disc_no"])}
              >
                {t("轨号 / 碟号")}
              </span>
              <div className="v">
                <LockedInput field="track_no" value={draft.track_no} onChange={set("track_no")} aria-label="轨号" maxWidth={72} />
                <span style={{ color: "var(--muted)" }}>/</span>
                <input value={live ? "" : String(TRACKS.length)} readOnly aria-label="轨号总数" style={{ maxWidth: 72 }} />
                <span style={{ color: "var(--muted)", margin: "0 4px" }}>·</span>
                <LockedInput field="disc_no" value={draft.disc_no} onChange={set("disc_no")} aria-label="碟号" maxWidth={72} />
              </div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["genre"]) ? " has-src" : ""}`}
                title={srcTitle(["genre"])}
              >
                {t("流派")}
              </span>
              <div className="v"><LockedInput field="genre" value={draft.genre} onChange={set("genre")} aria-label={t("流派")} /></div>
            </div>
            <div className="edit-row">
              <span
                className={`k${isMachineSrc(["composer"]) ? " has-src" : ""}`}
                title={srcTitle(["composer"])}
              >
                {t("作曲")}
              </span>
              <div className="v"><LockedInput field="composer" value={draft.composer} onChange={set("composer")} aria-label={t("作曲")} /></div>
            </div>
            <div className="edit-row">
              <span className="k">ISRC</span>
              <div className="v">
                <input
                  value={data?.tags?.isrc ?? (live ? "" : "TW-A21-03-00003")}
                  readOnly
                  aria-label="ISRC"
                  style={{ fontFamily: "var(--mono)", fontSize: 12 }}
                />
              </div>
            </div>

            </div>

            <div className="track-lyrics">
              <div className="section-title" style={{ margin: "0 0 8px" }}>
              
              {t("歌词")}{" "}
              <span className="link" style={{ fontWeight: 500, cursor: "pointer" }} onClick={() => setLyricsEdit((v) => !v)}>
                {lyricsEdit ? t("完成") : t("编辑")}
              </span>
            </div>
            {lyricsEdit ? (
              <textarea
                value={lyrics}
                onChange={(e) => setLyrics(e.target.value)}
                aria-label={t("歌词")}
                className="lyrics-edit"
              />
            ) : (
              <div className="lyrics-box" style={{ whiteSpace: "pre-line" }}>
                {lyricText || (live ? t("（这个文件没有内嵌歌词）") : "")}
              </div>
            )}
            {coverMsg && <div className="side-note" style={{ marginTop: 6 }}>{coverMsg}</div>}

              <div className="side-note" style={{ margin: "10px 0 0" }}>{t("保存后生成一条版本记录，可回退；放弃则不留痕迹。")}</div>
            </div>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div style={{ padding: "14px 12px 0" }}>
            <div className="cover" style={{ width: "100%", height: 150, fontSize: 44, borderRadius: 12, overflow: "hidden", position: "relative" }}>
              {(draft.album || "叶").slice(0, 1)}
              <img
                src={coverApi.url(raw, coverVer)}
                alt="封面"
                style={{ position: "absolute", inset: 0, width: "100%", height: "100%", objectFit: "cover" }}
                onError={(e) => {
                  (e.currentTarget as HTMLImageElement).style.display = "none";
                }}
              />
            </div>
            {/* 面板只有 ~260px 宽：4 个按钮横排会溢出被裁，改成 2×2 网格 */}
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6, marginTop: 8 }}>
              <input
                ref={fileRef}
                type="file"
                accept="image/jpeg,image/png,image/webp"
                style={{ display: "none" }}
                onChange={(e) => void uploadCover(e.target.files?.[0] ?? null)}
              />
              <button className="btn btn-ghost" style={{ justifyContent: "center", fontSize: 12 }} onClick={() => fileRef.current?.click()}>{t("更换封面", lang)}</button>
              <button
                className="btn btn-subtle"
                style={{ fontSize: 12 }}
                disabled={covBusy}
                onClick={async () => {
                  setCovBusy(true);
                  setCovCands(null);
                  setCoverMsg(null);
                  try {
                    const r = await coverApi.candidates(raw);
                    setCovCands(r.items.slice(0, 8));
                    if (!r.items.length) setCoverMsg(t("两个来源都没找到封面：可以先用「更换封面」手动选一张"));
                  } catch (e) {
                    setCoverMsg(
                      e instanceof ApiError
                        ? `${t("查找封面失败")}：HTTP ${e.status}${e.status === 400 ? `（${t("需要先有专辑名")}）` : ""}`
                        : `${t("查找封面失败")}：${t("后端不可达")}`,
                    );
                  } finally {
                    setCovBusy(false);
                  }
                }}
              >
                {covBusy ? t("查找中…") : t("查找封面")}
              </button>
              <button className="btn btn-subtle" style={{ fontSize: 12 }} onClick={() => void removeCover()}>{t("移除", lang)}</button>
              <button
                className="btn btn-subtle"
                style={{ fontSize: 12 }}
                onClick={async () => {
                  try {
                    const r = await coverApi.embed(raw);
                    const v = await coverApi.embedded(raw).catch(() => null);
                    setCoverMsg(
                      `已写入音频封面：${(r.bytes_before / 1024).toFixed(0)} KB → ${(r.bytes_after / 1024).toFixed(0)} KB` +
                        (v ? ` · 校验：内嵌 ${v.cover_front} 张 CoverFront` : ""),
                    );
                  } catch (e) {
                    setCoverMsg(e instanceof ApiError ? `写入音频失败：HTTP ${e.status}${e.status === 403 ? "（只读模式）" : ""}` : "写入音频失败：后端不可达");
                  }
                }}
              >
                {t("写入音频", lang)}
              </button>
            </div>

            {covCands && covCands.length > 0 && (
              <div className="cover-cand" style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: 6, marginTop: 8 }}>
                {covCands.map((c) => (
                  <button
                    key={c.url}
                    title={`${c.source}${c.album ? " · " + c.album : ""}${c.year ? " (" + c.year + ")" : ""}`}
                    style={{ padding: 0, border: "1px solid var(--line)", borderRadius: 8, overflow: "hidden", background: "none", cursor: "pointer", aspectRatio: "1" }}
                    disabled={covBusy}
                    onClick={async () => {
                      setCovBusy(true);
                      try {
                        const r = await coverApi.fromUrl(raw, c.url, true);
                        setCoverVer((v) => v + 1);
                        setCoverMsg(
                          `${t("已应用封面")} (${c.source}, ${(r.bytes / 1024).toFixed(0)} KB)` +
                            (r.embedded ? ` · ${t("已写入音频")}` : ` · ${t("只保存未写入")}`),
                        );
                        setCovCands(null);
                      } catch (e) {
                        setCoverMsg(
                          e instanceof ApiError
                            ? `${t("应用封面失败")}：HTTP ${e.status}${e.status === 403 ? ` (${t("只读模式")})` : ""}`
                            : `${t("应用封面失败")}：${t("后端不可达")}`,
                        );
                      } finally {
                        setCovBusy(false);
                      }
                    }}
                  >
                    <img
                      src={c.thumb ?? c.url}
                      alt={c.album ?? "cover"}
                      style={{ width: "100%", height: "100%", objectFit: "cover", display: "block" }}
                      loading="lazy"
                    />
                  </button>
                ))}
              </div>
            )}

            {(coverHist.data?.items.length ?? 0) > 0 && (
              <>
                <div className="section-title" style={{ margin: "12px 0 4px", fontSize: 12 }}>
                  {t("封面历史")} · {coverHist.data?.items.length} {t("版")}
                </div>
                <div className="cover-hist">
                  {coverHist.data?.items.map((it) => {
                    const ms = Number(it.version.split(".")[0]);
                    const when = Number.isFinite(ms) && ms > 0
                      ? new Date(ms).toLocaleString(undefined, {
                          month: "2-digit",
                          day: "2-digit",
                          hour: "2-digit",
                          minute: "2-digit",
                        })
                      : it.version;
                    return (
                      <div className="cover-hist-row" key={it.version}>
                        <span className="cover-hist-when">{when}</span>
                        <span className="cover-hist-size">
                          {it.bytes < 1024 ? `${it.bytes} B` : `${(it.bytes / 1024).toFixed(0)} KB`}
                        </span>
                        <button
                          className="btn btn-ghost cover-hist-btn"
                          onClick={() => void restoreCover(it.version)}
                        >
                          {t("恢复")}
                        </button>
                      </div>
                    );
                  })}
                </div>
              </>
            )}
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("AcoustID 刮削")}</div>
          {pending && (
            <div style={{ padding: "0 12px 8px" }}>
              <div className="side-note" style={{ marginBottom: 6 }}>
                {t("后台已为这首产出建议（不必重查）：", lang)}
              </div>
              <div className="scrape-list">
                {pending.proposals.map((p) => (
                  <div className="scrape-row" key={p.field}>
                    <span className="scrape-field">{p.field}</span>
                    <span className="scrape-from">{p.from || "—"}</span>
                    <span className="scrape-arrow">→</span>
                    <span className="scrape-to">{p.to}</span>
                  </div>
                ))}
              </div>
              <div style={{ display: "flex", gap: 6, marginTop: 6 }}>
                <button
                  className="btn btn-primary"
                  style={{ flex: 1, justifyContent: "center", height: 26, fontSize: 12 }}
                  disabled={busy}
                  onClick={() => void acceptPending()}
                >
                  {t("接受建议", lang)}
                </button>
                <button
                  className="btn btn-ghost"
                  style={{ flex: 1, justifyContent: "center", height: 26, fontSize: 12 }}
                  onClick={() => void dismissPending()}
                >
                  {t("忽略", lang)}
                </button>
              </div>
            </div>
          )}
          <div style={{ padding: "0 12px" }}>
            <button
              className="btn btn-ghost"
              style={{ width: "100%", justifyContent: "center", height: 28, fontSize: 12 }}
              onClick={() => void runScrape(false)}
              disabled={scrape.busy}
            >
              {scrape.busy ? t("查询中…") : t("查询 AcoustID + MusicBrainz")}
            </button>
            <button
              className="btn btn-ghost"
              style={{ width: "100%", justifyContent: "center", height: 26, fontSize: 12, marginTop: 4 }}
              onClick={() => void runScrape(true)}
              disabled={scrape.busy}
              title={t("忽略本地缓存（含「没匹配到」）重新请求 AcoustID")}
            >
              {t("强制重查（不走缓存）")}
            </button>
            {scrape.score !== null && (
              <div className="side-note" style={{ marginTop: 6 }}>
                {t("AcoustID 置信度")} {(scrape.score * 100).toFixed(1)}%
              </div>
            )}
            {scrape.msg && (
              <div className="side-note" style={{ marginTop: 6 }}>
                {scrape.msg}
              </div>
            )}
            {scrape.items.length > 0 && (
              <>
                <div className="scrape-list">
                  {scrape.items.map((it) => (
                    <div className="scrape-row" key={it.field}>
                      <span className="scrape-field">{it.field}</span>
                      <span className="scrape-from">{it.from || "—"}</span>
                      <span className="scrape-arrow">→</span>
                      <span className="scrape-to">{it.to}</span>
                    </div>
                  ))}
                </div>
                <button
                  className="btn btn-primary"
                  style={{ width: "100%", justifyContent: "center", height: 28, fontSize: 12, marginTop: 6 }}
                  onClick={applyScrape}
                >
                  {t("填入表单并检查")}
                </button>
              </>
            )}
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("文件")}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("格式")}</span><b>{live ? t("按文件实测") : "FLAC 16/44.1"}</b></div>
            <div className="kv"><span>{t("大小")}</span><b>{live ? t("见数据库") : "38.4 MB"}</b></div>
            <div className="kv">
              <span>{t("路径")}</span>
              <b style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>
                {live ? data?.track.rel_path ?? "—" : "周杰伦/叶惠美/03.flac"}
              </b>
            </div>
          </div>

          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("最近修改")}</div>
          <div className="timeline" style={{ padding: "0 12px" }}>
            <div className="tl-item" style={{ paddingBottom: 12 }}>
              <span className="tl-dot scrape" />
              <div>
                <div className="tl-top">
                  <span className="tl-op">{live ? t("扫描入库") : "刮削 MusicBrainz"}</span>
                  <span className="tl-ts">{live ? t("刚刚") : "14:02"}</span>
                </div>
                <div className="tl-meta">{live ? t("{n} 个版本", { n: data?.versions ?? 0 }) : "3 个字段"}</div>
              </div>
            </div>
            <div className="tl-item">
              <span className="tl-dot ext" />
              <div>
                <div className="tl-top"><span className="tl-op">{t("外部修改")}</span><span className="tl-ts">{t("昨天")}</span></div>
                <div className="tl-meta">{t("2 个字段")}</div>
              </div>
            </div>
          </div>

          {skippedOps.length > 0 && (
            <div style={{ padding: "0 12px", marginTop: 10 }}>
              <div className="section-title" style={{ margin: "8px 0 4px", fontSize: 12 }}>
                {t("最近被跳过", lang)}
              </div>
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
                  <div
                    key={o.id}
                    className="side-note"
                    style={{ display: "flex", gap: 6, marginBottom: 2 }}
                    title={fields || label}
                  >
                    <span style={{ color: "var(--primary)", flex: "none" }}>{label}</span>
                    <span
                      style={{
                        minWidth: 0,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {fields || "—"}
                    </span>
                  </div>
                );
              })}
            </div>
          )}

          <div className="actions" style={{ padding: "0 12px", marginTop: 8 }}>
            <Link
              className="btn btn-ghost"
              to={live ? `/history?track=${raw}` : "/history"}
              state={{ from: `/track/${raw}` }}
              style={{ textDecoration: "none" }}
            >
              
              {t("查看完整历史")}
            </Link>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>
              {t("第 {a} 首 / 共 {b} 首", { a: idx + 1, b: live ? 1 : TRACKS.length })}
            </span>
            <span className="sep" />
            <span className="hide-sm">{t("保存前可随时放弃")}</span>
          </>
        }
        right={<Link className="link" to="/review">{t("逐首核对 →")}</Link>}
      />
    </>
  );
}