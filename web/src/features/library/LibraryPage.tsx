import { scrapeApi } from "../../api/client";
import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearchParams, Link } from "react-router-dom";
import { ApiError, artistsApi, countsApi, coverApi, jobsApi, scanApi, tracksApi, waitJob } from "../../api/client";
import type { MockTrack } from "./mockTracks";
import { LibrarySwitcher } from "../../components/LibrarySwitcher";
import { OfflineBanner } from "../../components/OfflineBanner";
import { useLibrary } from "../../state/library";
import { Appbar } from "../../components/Appbar";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { Btn } from "../../components/ui";
import { useTransientMessage } from "../../components/useTransientMessage";
import { DetailPanel } from "./DetailPanel";
import { Sidebar, type SmartFilter } from "./Sidebar";
import { TrackTable } from "./TrackTable";
import { QueueBar } from "./QueueBar";
import { JobDrawer } from "./JobDrawer";
import { LocksDrawer } from "./LocksDrawer";
import { BatchBar } from "./BatchBar";


/**
 * 曲库（对照 design/library.html）。
 * 默认展示设计稿的 11 首专辑；`?all=1` 载入 5 万行用于性能验收。
 */
export function LibraryPage() {
  const lang = useLang();
  const [sp] = useSearchParams();
  // 侧栏点艺术家 → /library?artist=Beyond，这里把它落成搜索词
  const artistParam = sp.get("artist") ?? "";
  // ?smart= 让「复核 / 重复 / 已锁定」能有直达链接。
  // 这三个功能本来就是曲库内的原地筛选（见 Sidebar 注释），
  // 不需要单独的页面——之前 /review、/duplicates、/locks 是占位页，
  // 任务中心、回收区、匹配页里指向它们的链接点进去就是死路。
  const smartParam = sp.get("smart") ?? "";
  const { current } = useLibrary();
  const all = false;
  // 真实数据优先：/api/tracks?library_id；失败（未登录/开发环境）回退设计演示
  const [query, setQuery] = useState("");
  // 参数变化时同步到搜索框（点不同艺术家要能看到变化）
  useEffect(() => {
    if (!artistParam) return;
    setQuery(artistParam);
    setFilter("all");
    setPage(0);
  }, [artistParam]);
  // ?smart= 只接受白名单里的值，别让乱写的参数把列表筛空
  useEffect(() => {
    const ok: SmartFilter[] = [
      "all",
      "missing",
      "no_match",
      "suggested",
      "locked",
      "duplicate",
      "no_cover",
    ];
    if (!smartParam) return;
    if (!ok.includes(smartParam as SmartFilter)) return;
    setFilter(smartParam as SmartFilter);
    setPage(0);
  }, [smartParam]);
  const [term, setTerm] = useState("");
  const [filter, setFilter] = useState<SmartFilter>("all");
  // 主区视图：曲目表 / 按艺术家浏览（艺术家不进侧栏，数量会随库增长）
  const [view, setView] = useState<"tracks" | "artists">("tracks");
  const [artist, setArtist] = useState("");
  // 按刮削状态看曲目：无需改动 / 失败 / 待确认
  const [scrapeFilter, setScrapeFilter] = useState<"" | "noop" | "failed" | "pending">("");
  const [artistQuery, setArtistQuery] = useState("");
  const [page, setPage] = useState(0);
  const [pageSize, setPageSize] = useState(200);
  const [sortKey, setSortKey] = useState<string | null>(null);
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");
  const onSort = (key: string) => {
    if (sortKey === key) setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    else {
      setSortKey(key);
      setSortDir("asc");
    }
  };
  // 搜索防抖：输入停下 300ms 后才查全库（服务端 q 参数），避免每个字符一个请求
  useEffect(() => {
    const t = window.setTimeout(() => setTerm(query.trim()), 300);
    return () => window.clearTimeout(t);
  }, [query]);

  // 换库/改搜索/改排序都回到第一页
  useEffect(() => {
    setPage(0);
    setSelected(new Set());
  }, [current.id, term, sortKey, sortDir, filter]);

  const q = useQuery({
    queryKey: ["tracks", current.id, term, sortKey, sortDir, page, pageSize, filter, artist, scrapeFilter],
    queryFn: () =>
      tracksApi.list(
        current.id,
        page * pageSize,
        pageSize,
        term || undefined,
        sortKey ?? undefined,
        sortDir,
        filter === "missing",
        filter === "no_match",
        filter === "suggested" || filter === "locked" || filter === "duplicate" || filter === "no_cover"
          ? filter
          : undefined,
        artist || undefined,
        scrapeFilter || undefined,
      ),
    retry: 1,
    // 库列表还没回来时 current.id=0，先别发请求，避免 library_id=0 的无效调用
    enabled: current.id > 0,
    placeholderData: (prev) => prev,
  });
  const real = q.data?.items ?? null;
  const tracks: MockTrack[] = real
      ? real.map((t, i) => ({
          id: t.id,
          title: t.title || "—",
          artist: t.artist || "",
          album: t.album || "",
          track: t.track_no || i + 1,
          durationSec: t.duration_sec,
          status: t.title && t.artist ? ("matched" as const) : ("none" as const),
          source: t.source ?? "",
          hasCover: t.has_cover,
          coverVer: t.cover_ver,
        }))
      : [];
  const live = q.data !== undefined;
  const total = q.data?.total ?? 0;
  const [selected, setSelected] = useState<Set<number>>(() => new Set());
  const allItems = q.data?.items ?? [];
  // 文本搜索由服务端完成（全库），这里只做「缺标签」视图筛选
  const realItems = allItems;
  // 缺标签数走服务端统计（只统计当前页会随分页漂移）
  const artistsQ = useQuery({
    queryKey: ["artists", current.id, artistQuery],
    queryFn: () => artistsApi.list(current.id, artistQuery, 0, 200),
    enabled: view === "artists" && current.id > 0,
    retry: 0,
  });

  const countsQ = useQuery({
    queryKey: ["counts", current.id],
    queryFn: () => countsApi.get(current.id),
    enabled: current.id > 0,
    staleTime: 30_000,
    retry: 0,
  });

  const noMatchQ = useQuery({
    queryKey: ["tracks-no-match-count", current.id],
    queryFn: () => tracksApi.list(current.id, 0, 1, undefined, undefined, undefined, undefined, true),
    enabled: current.id > 0,
    retry: 0,
  });
  const noMatchCount = countsQ.data?.no_match ?? noMatchQ.data?.total ?? 0;

  const suggestQ = useQuery({
    queryKey: ["scrape-state"],
    queryFn: () => scrapeApi.state(),
    refetchInterval: 15000,
    retry: 0,
  });
  const pendingSuggestions = countsQ.data?.suggested ?? suggestQ.data?.with_proposals ?? 0;
  // 强制重查：把此前没匹配到的曲目忽略缓存再查一遍。
  // 后端一直有这个接口（/api/scrape/recheck），但界面没有入口——
  // 识别不出的那批曲目，用户没有任何办法再试一次。
  const [rechecking, setRechecking] = useState(false);
  const recheckAll = async () => {
    setRechecking(true);
    try {
      const r = await scrapeApi.recheckAll();
      alert(
        r.queued > 0
          ? `已把 ${r.queued} 首放回重查队列（进度见任务中心）`
          : (r.note ?? "没有需要重查的曲目"),
      );
      void countsQ.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch {
      alert("重查失败：后端不可达");
    } finally {
      setRechecking(false);
    }
  };
  // 写入失败的建议：放回队列重走一遍
  const failedCount = countsQ.data?.failed ?? 0;
  const retryFailed = async () => {
    try {
      const r = await countsApi.retryFailed();
      alert(`已把 ${r.requeued} 首放回待确认队列`);
      void countsQ.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch {
      alert("重试失败：后端不可达");
    }
  };

  const missingQ = useQuery({
    queryKey: ["tracks-missing", current.id, term],
    queryFn: () => tracksApi.list(current.id, 0, 1, term || undefined, undefined, undefined, true),
    enabled: current.id > 0,
  });
  const missingCount = missingQ.data?.total ?? 0;
  // 全库总数：与当前筛选无关，避免「缺标签」视图里「共/已入库」跟着变成筛选命中数
  const allTotalQ = useQuery({
    queryKey: ["tracks-all-total", current.id],
    queryFn: () => tracksApi.list(current.id, 0, 1),
    enabled: current.id > 0,
  });
  const libraryTotal = allTotalQ.data?.total ?? total;
  const qc = useQueryClient();
  const navigate = useNavigate();
  const [scanMsg, setScanMsg] = useTransientMessage(4000);
  const [scanning, setScanning] = useState(false);
  // 批量补封面：先 dry-run 预览，再确认执行
  const [covBusy, setCovBusy] = useState(false);
  const [covPreview, setCovPreview] = useState<{ applied: number; groups: number; skipped: number; missing: number } | null>(null);
  // 同时写入音频：默认关（批量重写几十 GB 很慢，且要用户显式同意）
  const [covEmbed, setCovEmbed] = useState(false);
  const [covReadOnly, setCovReadOnly] = useState(false);
  const [covMsg, setCovMsg] = useTransientMessage(8000);
  useEffect(() => {
    let alive = true;
    fetch("/api/me", { credentials: "include" })
      .then((r) => (r.ok ? r.json() : null))
      .then((d) => {
        if (alive && d) setCovReadOnly(Boolean(d.read_only));
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);
  const [scanJob, setScanJob] = useState<{ id: number; done: number; total: number } | null>(null);
  const pollRef = useRef<number | null>(null);
  const stopPoll = () => {
    if (pollRef.current !== null) {
      window.clearInterval(pollRef.current);
      pollRef.current = null;
    }
  };
  useEffect(() => stopPoll, []);

  // 扫描走后台任务：POST 拿 job_id，再轮询进度，可随时取消
  const doScan = async () => {
    setScanning(true);
    try {
      const r = await scanApi.run({ library_id: current.id });
      const jobId = r.job_id;
      if (!jobId) throw new Error("no job id");
      setScanJob({ id: jobId, done: 0, total: 0 });
      setScanMsg("扫描已开始…");
      stopPoll();
      let ticks = 0;
      pollRef.current = window.setInterval(async () => {
        try {
          const job = await jobsApi.get(jobId);
          setScanJob({ id: jobId, done: job.progress, total: job.total });
          if (job.status === "running" || job.status === "queued") {
            // 遍历阶段就已经在写库了：每 5 拍刷一次列表，
            // 用户能看着曲目一条条冒出来，而不是等整库扫完。
            if (++ticks % 5 === 0) {
              void qc.invalidateQueries({ queryKey: ["tracks", current.id] });
              void qc.invalidateQueries({ queryKey: ["counts"] });
            }
            const found = job.total === 0 ? job.progress : job.total;
            setScanMsg(
              job.total === 0
                ? `正在收录曲目…已发现 ${found} 个文件（马上就能在列表里看到）`
                : `扫描中 ${job.progress}/${job.total}（${Math.round((job.progress / job.total) * 100)}%）`,
            );
            return;
          }
          stopPoll();
          setScanning(false);
          setScanJob(null);
          if (job.status === "cancelled") {
            setScanMsg(`扫描已取消（已处理 ${job.progress} 个文件）`);
          } else if (job.status === "failed") {
            setScanMsg(`扫描失败：${job.error ?? "未知错误"}`);
          } else {
            let rep: { audio?: number; added?: number; updated?: number; unchanged?: number; read_failed?: number; elapsed_ms?: number; case_aliases?: number } | undefined;
            try {
              rep = JSON.parse(job.payload ?? "{}")?.reports?.[0]?.report;
            } catch {
              rep = undefined;
            }
            // 同名但大小写不同的目录：遍历只算了一份，得让用户知道，
            // 否则「文件数比资源管理器少」永远是个谜
            const aliasWarn =
              rep?.case_aliases && rep.case_aliases > 0
                ? ` · ${t("库里有 {n} 对同名但大小写不同的目录（只算了一份）").replace("{n}", String(rep.case_aliases))}`
                : "";
            setScanMsg(
              rep
                ? `扫描完成：音频 ${rep.audio}，新增 ${rep.added}，更新 ${rep.updated}，未变 ${rep.unchanged}，读失败 ${rep.read_failed}，用时 ${rep.elapsed_ms}ms` +
                    aliasWarn
                : "扫描完成",
            );
            void qc.invalidateQueries({ queryKey: ["tracks", current.id] });
          }
        } catch {
          stopPoll();
          setScanning(false);
          setScanJob(null);
          setScanMsg("扫描状态读取失败：后端不可达");
        }
      }, 600);
    } catch (e) {
      setScanMsg(e instanceof ApiError ? `扫描失败：HTTP ${e.status}` : "扫描失败：后端不可达");
      setScanning(false);
    }
  };

  const cancelScan = async () => {
    if (!scanJob) return;
    try {
      await jobsApi.cancel(scanJob.id);
      setScanMsg("正在取消…");
    } catch {
      setScanMsg("取消失败：后端不可达");
    }
  };

  const benchRef = useRef(false);
  useEffect(() => {
    if (!sp.has("bench") || benchRef.current) return;
    benchRef.current = true;
    const scroller = document.querySelector<HTMLElement>(".table-scroll");
    if (!scroller) return;
    const frames: number[] = [];
    let last = performance.now();
    const start = last;
    const step = (now: number) => {
      frames.push(now - last);
      last = now;
      scroller.scrollTop += 40;
      if (now - start < 3000) requestAnimationFrame(step);
      else {
        const avg = frames.reduce((a, b) => a + b, 0) / frames.length;
        const max = Math.max(...frames);
        const bench = { frames: frames.length, avgMs: Number(avg.toFixed(2)), maxMs: Number(max.toFixed(2)), fps: Number((1000 / avg).toFixed(1)) };
        (window as unknown as { __BENCH?: typeof bench }).__BENCH = bench;
        console.table(bench);
      }
    };
    requestAnimationFrame(step);
  }, [sp]);

  return (
    <>
      <Appbar>
        <LibrarySwitcher />

        <div className="search">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round">
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.2-3.2" />
          </svg>
          <input
            placeholder={t("搜索 标题、艺术家、专辑…", lang)}
            aria-label="搜索"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <span className="kbd">Ctrl K</span>
        </div>

        <div className="spacer" />

        <Btn className="hide-mobile" onClick={() => void doScan()} disabled={scanning}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round">
            <path d="M20 11a8 8 0 1 0-2.3 5.7" />
            <path d="M20 5v6h-6" />
          </svg>
          {scanning ? t("扫描中…", lang) : t("扫描", lang)}
        </Btn>
        <Btn
          className="hide-mobile"
          disabled={covBusy}
          onClick={async () => {
            if (!current) {
              setCovMsg(t("先建一个库再补封面"));
              return;
            }
            setCovBusy(true);
            try {
              const r = await coverApi.fill({ library_id: current?.id, only_missing: true, dry_run: true });
              // 预览走同步返回，report 一定有
              const p = r.report!;
              if (p.applied === 0) {
                setCovMsg(t("没有需要补的封面（每一首都有封面或找不到来源）"));
                setCovPreview(null);
              } else {
                const fillable = (p.groups_detail ?? []).filter((g) => g.source !== null).length;
                setCovPreview({
                  applied: p.applied,
                  groups: fillable,
                  skipped: p.skipped_existing,
                  missing: (p.groups_detail ?? []).filter((g) => g.source === null && g.need > 0).length,
                });
                setCovMsg(null);
              }
            } catch (e) {
              setCovMsg(
                e instanceof ApiError
                  ? `${t("预览失败")}：HTTP ${e.status}`
                  : `${t("预览失败")}：${t("后端不可达")}`,
              );
            } finally {
              setCovBusy(false);
            }
          }}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <path d="m3 16 5-5 4 4 3-3 6 6" />
            <circle cx="9" cy="9" r="1.4" />
          </svg>
          {covBusy ? t("处理中…") : t("补封面")}
        </Btn>
        <Btn className="hide-mobile" onClick={() => navigate(realItems[0] ? `/match?track=${realItems[0].id}` : "/match", { state: { from: "/library" } })}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
            <path d="m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9Z" />
          </svg>
          {t("匹配", lang)}
        </Btn>
        <Btn variant="primary" onClick={() => navigate("/review", { state: { from: "/library" } })}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="M5 12.5 10 17.5 19 7" />
          </svg>
          {t("写入", lang)}
        </Btn>
        <button className="icon-btn hide-mobile" aria-label={t("设置")} onClick={() => navigate("/settings")}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.7} strokeLinecap="round">
            <circle cx="12" cy="12" r="3" />
            <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-2.9 1.2 2 2 0 1 1-4 0 1.7 1.7 0 0 0-2.9-1.2l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1A1.7 1.7 0 0 0 4.6 15a2 2 0 1 1 0-4 1.7 1.7 0 0 0 1.2-2.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 2.9-1.2 2 2 0 1 1 4 0 1.7 1.7 0 0 0 2.9 1.2l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0 1.2 2.9 2 2 0 0 1 0 4Z" />
          </svg>
        </button>
      </Appbar>

      <OfflineBanner />

      <div className="mchips">
        <button className={`chip${filter === "all" ? " active" : ""}`} onClick={() => setFilter("all")}>
          {t("全部", lang)} {libraryTotal.toLocaleString()}
        </button>
        <button className={`chip${filter === "missing" ? " active" : ""}`} onClick={() => setFilter("missing")}>
          {t("缺标签", lang)} {missingCount.toLocaleString()}
        </button>
      </div>

      {q.isError && !all && (
        <div className="err-banner" style={{ position: "fixed", top: 56, left: "50%", transform: "translateX(-50%)", zIndex: 40, maxWidth: 640, margin: 0, boxShadow: "0 6px 24px rgba(0,0,0,.12)" }}>
          未登录或后端不可达 ·{" "}
          <Link className="link" to="/login">{t("去登录")}</Link>
        </div>
      )}

      {covPreview && (
        <div className="err-banner" style={{ position: "fixed", top: 56, left: "50%", transform: "translateX(-50%)", zIndex: 41, maxWidth: 640, margin: 0, boxShadow: "0 6px 24px rgba(0,0,0,.12)", display: "flex", alignItems: "center", gap: 10 }}>
          <span style={{ flex: 1 }}>
            {t("可补 {n} 首（{g} 张专辑），已有封面跳过 {k} 首。只保存到本地，不写入音频。")
              .replace("{n}", String(covPreview.applied))
              .replace("{g}", String(covPreview.groups))
              .replace("{k}", String(covPreview.skipped))}
            {covPreview.missing > 0 && (
              <span style={{ opacity: 0.75 }}>
                {" "}
                {t("另有 {m} 张专辑没找到封面").replace("{m}", String(covPreview.missing))}
              </span>
            )}
          </span>
          <label
            style={{ display: "flex", alignItems: "center", gap: 4, flex: "none", fontSize: 12, opacity: covReadOnly ? 0.5 : 1 }}
            title={covReadOnly ? t("只读模式：可以保存封面，但不能写入音频") : t("逐首把封面写进音频文件，比只存本地慢很多")}
          >
            <input
              type="checkbox"
              data-testid="fill-embed"
              checked={covEmbed}
              disabled={covReadOnly}
              onChange={(e) => setCovEmbed(e.target.checked)}
            />
            {t("同时写入音频")}
          </label>
          <button
            className="btn btn-ghost"
            style={{ height: 24, flex: "none" }}
            onClick={() => {
              setCovPreview(null);
              setCovMsg(t("已取消"));
            }}
          >
            {t("取消")}
          </button>
          <button
            className="btn btn-ghost"
            style={{ height: 24, flex: "none" }}
            disabled={covBusy}
            onClick={async () => {
              setCovBusy(true);
              try {
                const r = await coverApi.fill({
                  library_id: current?.id,
                  only_missing: true,
                  dry_run: false,
                  embed: covEmbed,
                });
                // 真跑是后台任务：轮询进度，界面能看见补到第几张
                const done = r.job_id
                  ? await waitJob<{ truncated: boolean; report: NonNullable<typeof r.report> }>(
                      r.job_id,
                      (d, total) => setCovMsg(t("正在补封面 {d}/{t}…").replace("{d}", String(d)).replace("{t}", String(total))),
                    )
                  : { truncated: r.truncated, report: r.report! };
                const p = done.report;
                // 把「没找到封面」的专辑列出来：用户才知道哪几张要手动处理
                const miss = (p.groups_detail ?? [])
                  .filter((g) => g.source === null && g.need > 0)
                  .map((g) => g.album);
                const missNote = miss.length
                  ? ` · ${t("没找到封面：{list}").replace("{list}", miss.slice(0, 3).join("、"))}` +
                    (miss.length > 3 ? ` ${t("等 {n} 张").replace("{n}", String(miss.length))}` : "")
                  : "";
                setCovMsg(
                  t("已补 {n} 首（失败 {f}，无来源 {s}）")
                    .replace("{n}", String(p.applied))
                    .replace("{f}", String(p.failed))
                    .replace("{s}", String(p.no_source)) +
                    (p.embedded > 0 ? ` · ${t("已写入音频 {n} 首").replace("{n}", String(p.embedded))}` : "") +
                    missNote +
                    (done.truncated ? t("；本次达到上限，再点一次继续") : ""),
                );
                setCovPreview(null);
                void qc.invalidateQueries({ queryKey: ["tracks"] });
              } catch (e) {
                setCovMsg(
                  e instanceof ApiError
                    ? `${t("补封面失败")}：HTTP ${e.status}`
                    : `${t("补封面失败")}：${t("后端不可达")}`,
                );
              } finally {
                setCovBusy(false);
              }
            }}
          >
            {t("执行")}
          </button>
        </div>
      )}

      {covMsg && (
        <div className="err-banner" style={{ position: "fixed", top: 56, left: "50%", transform: "translateX(-50%)", zIndex: 41, maxWidth: 640, margin: 0, boxShadow: "0 6px 24px rgba(0,0,0,.12)" }}>
          {covMsg}
        </div>
      )}

      {scanMsg && (
        <div className="err-banner" style={{ position: "fixed", top: 56, left: "50%", transform: "translateX(-50%)", zIndex: 40, maxWidth: 640, margin: 0, boxShadow: "0 6px 24px rgba(0,0,0,.12)", display: "flex", alignItems: "center", gap: 10 }}>
          <span style={{ flex: 1 }}>{scanMsg}</span>
          {scanning && scanJob && (
            <button className="btn btn-ghost" style={{ height: 24, flex: "none" }} onClick={() => void cancelScan()}>
              取消扫描
            </button>
          )}
        </div>
      )}

      <div className="shell">
        <JobDrawer />
        <LocksDrawer libraryId={current.id} />
        <Sidebar
          stats={{ total: libraryTotal, missing: missingCount }}
          pendingSuggestions={pendingSuggestions}
          noMatchCount={noMatchCount}
          noCoverCount={countsQ.data?.no_cover ?? 0}
          lockedCount={countsQ.data?.locked ?? 0}
          recentActive={sortKey === "added" && sortDir === "desc" && filter === "all"}
          activeFilter={filter}
          onFilter={(f) => {
            setFilter(f);
            // 智能列表是单选：选其它项时清掉「最近导入」的排序
            if (f !== "no_match") {
              setSortKey(null);
              setSortDir("asc");
            }
            setPage(0);
          }}
          onRecent={() => {
            setSortKey("added");
            setSortDir("desc");
            setFilter("all");
            setPage(0);
          }}
        />

        <main className="panel panel-solid">
          {filter === "suggested" && <QueueBar />}
          <div className="table-head">
            <div>
              <h1>{live ? `${current.name} · ${t("{n} 首", { n: total })}` : current.id > 0 ? t("加载中…") : t("未建库")}</h1>
              <div className="sub">{live ? t("库 ID {n} · 来自 /api/tracks", { n: current.id }) : current.id > 0 ? t("正在读取当前库…") : t("去设置里添加一个根目录开始")}</div>
            </div>
            <div className="viewswitch">
              <button className={view === "tracks" ? "on" : ""} onClick={() => setView("tracks")}>
                {t("曲目", lang)}
              </button>
              <button
                className={view === "artists" ? "on" : ""}
                onClick={() => {
                  setView("artists");
                  void artistsQ.refetch();
                }}
              >
                {t("艺术家", lang)}
              </button>
            </div>
            <div className="filters">
              <button className={`chip${filter === "all" ? " active" : ""}`} onClick={() => setFilter("all")}>{t("全部", lang)} {libraryTotal.toLocaleString()}</button>
              <button className={`chip${filter === "missing" ? " active" : ""}`} onClick={() => setFilter("missing")}>{t("缺标签", lang)} {missingCount.toLocaleString()}</button>
              {sortKey === "added" && (
                <button
                  className="chip active"
                  title={t("按入库时间倒序，点此恢复默认排序", lang)}
                  onClick={() => {
                    setSortKey(null);
                    setSortDir("asc");
                    setPage(0);
                  }}
                >
                  {t("最近导入", lang)} ×
                </button>
              )}
              <button
                className={`chip${filter === "no_match" ? " active" : ""}`}
                onClick={() => {
                  setFilter("no_match");
                  setPage(0);
                }}
              >
                {t("未匹配", lang)} {noMatchCount}
              </button>
              {noMatchCount > 0 && (
                <button
                  className="chip"
                  disabled={rechecking}
                  title={t("把没匹配到的曲目忽略缓存再查一遍（最多 200 首，进度见任务中心）", lang)}
                  onClick={() => void recheckAll()}
                >
                  {rechecking ? t("重查中…", lang) : t("强制重查", lang)}
                </button>
              )}
              {failedCount > 0 && (
                <button
                  className="chip"
                  title={t("把写入失败的建议放回待确认队列", lang)}
                  onClick={() => void retryFailed()}
                >
                  {t("失败", lang)} {failedCount} · {t("重试", lang)}
                </button>
              )}
              {(countsQ.data?.noop ?? 0) > 0 && (
                <button
                  className={`chip${scrapeFilter === "noop" ? " active" : ""}`}
                  title={t("只看已匹配到 AcoustID、但没有需要修改字段的曲目", lang)}
                  onClick={() => setScrapeFilter(scrapeFilter === "noop" ? "" : "noop")}
                >
                  {t("无需改动", lang)} {countsQ.data?.noop}
                </button>
              )}
              {failedCount > 0 && (
                <button
                  className={`chip${scrapeFilter === "failed" ? " active" : ""}`}
                  title={t("只看刮削失败的曲目；再点一次取消", lang)}
                  onClick={() => setScrapeFilter(scrapeFilter === "failed" ? "" : "failed")}
                >
                  {t("失败", lang)} {failedCount}
                </button>
              )}
              {scrapeFilter === "failed" && failedCount > 0 && (
                <button className="chip" onClick={() => void retryFailed()}>
                  {t("重试失败", lang)}
                </button>
              )}
              {(countsQ.data?.tag_pending ?? 0) > 0 && (
                <span className="chip chip-muted" title={t("后台正在补这些曲目的标签（网络盘上较慢）", lang)}>
                  {t("待补标签", lang)} {countsQ.data?.tag_pending}
                </span>
              )}
              {(countsQ.data?.unreadable ?? 0) > 0 && (
                <span className="chip chip-muted" title={t("文件本身没有可读标签（wav / 损坏文件），已用文件名推断", lang)}>
                  {t("文件异常", lang)} {countsQ.data?.unreadable}
                </span>
              )}
              <button
                className={`chip${filter === "suggested" ? " active" : ""}`}
                title={t("只看有建议待确认的曲目；再点一次取消", lang)}
                onClick={() => setFilter(filter === "suggested" ? "all" : "suggested")}
              >
                {t("待确认", lang)} {pendingSuggestions}
              </button>
              {suggestQ.data?.eta_minutes ? (
                <span className="chip chip-muted" title={t("受 MusicBrainz 每秒 1 次限流约束", lang)}>
                  {t("刮削预计", lang)}{}
                  {suggestQ.data.eta_minutes >= 60
                    ? `${Math.round(suggestQ.data.eta_minutes / 60)} ${t("小时", lang)}`
                    : `${suggestQ.data.eta_minutes} ${t("分钟", lang)}`}
                </span>
              ) : null}
            </div>
          </div>

          {live && total === 0 && (
            <div className="table-empty">
              {t("这个库还没有曲目。给它添加根目录并扫描后，曲目会出现在这里。", lang)}
            </div>
          )}
          {view === "artists" ? (
            <div className="artist-list">
              <input
                className="dlg-input"
                style={{ margin: "8px 12px", width: 260 }}
                placeholder={t("搜索艺术家", lang)}
                value={artistQuery}
                onChange={(e) => setArtistQuery(e.target.value)}
              />
              {(artistsQ.data?.items ?? []).map((a) => (
                <button
                  key={a.name}
                  className="artist-row"
                  onClick={() => {
                    setArtist(a.name);
                    setView("tracks");
                    setPage(0);
                  }}
                >
                  <span className="artist-name">{a.name}</span>
                  <span className="artist-count">{a.count} {t("首", lang)}</span>
                  <span className="artist-cov">{(a.coverage * 100).toFixed(0)}%</span>
                </button>
              ))}
              {(artistsQ.data?.items ?? []).length === 0 && (
                <div className="table-empty">{t("没有匹配的艺术家", lang)}</div>
              )}
            </div>
          ) : (
          <>
          <TrackTable
            tracks={tracks}
            selected={selected}
            onSelectionChange={setSelected}
            sortKey={sortKey}
            sortDir={sortDir}
            onSort={onSort}
            onOpen={live ? (id) => navigate(`/track/${id}`, { state: { from: "/library" } }) : undefined}
          />

          <BatchBar selected={[...selected]} onClear={() => setSelected(new Set())} />
          </>
          )}
          <div className="table-foot">
            <span>
              
              {filter === "missing" ? t("命中") : t("共")} <b style={{ color: "var(--text)" }}>{total}</b>  {t("首")}{filter === "missing" ? ` · ${t("全库")} ${libraryTotal} ${t("首")}` : ""}
            </span>
            <span>{t("缺标签")} {missingCount} {t("首")} · {t("已入库")} {libraryTotal}  {t("首")}</span>
            <span className="spacer" />
            <div className="pager">
              <select
                className="pager-size"
                value={pageSize}
                onChange={(e) => {
                  setPageSize(Number(e.target.value));
                  setPage(0);
                }}
                aria-label={t("每页")}
              >
                {[100, 200, 500].map((n) => (
                  <option key={n} value={n}>
                    {n} / {t("页")}
                  </option>
                ))}
              </select>
              <button
                className="btn btn-ghost pager-btn"
                disabled={page === 0 || q.isFetching}
                onClick={() => {
                  setPage((v) => Math.max(0, v - 1));
                  setSelected(new Set());
                }}
                aria-label={t("上一页")}
              >
                ‹
              </button>
              <span className="pager-info">
                {page + 1} / {Math.max(1, Math.ceil(total / pageSize))}
              </span>
              <button
                className="btn btn-ghost pager-btn"
                disabled={(page + 1) * pageSize >= total || q.isFetching}
                onClick={() => {
                  setPage((v) => v + 1);
                  setSelected(new Set());
                }}
                aria-label={t("下一页")}
              >
                ›
              </button>
            </div>
          </div>
        </main>

        <DetailPanel track={realItems[0]} />
      </div>

      <Statusbar
        left={
          <>
            <span>
              {t("库内 {n} 首 · 来自 /api/tracks", lang).replace("{n}", total.toLocaleString())}
            </span>
            <span className="progress" style={live ? { display: "none" } : undefined}>
              <i />
            </span>
            <span style={live ? { display: "none" } : undefined}>{t("匹配 3 / 120")}</span>
            <span className="sep" />
            <span style={live ? { display: "none" } : undefined}>{t("队列 2 个任务")}</span>
            <span className="sep" />
            <span style={live ? { display: "none" } : undefined}>{t("上次同步 15:02")}</span>
          </>
        }
        right={<Link className="link" to="/jobs">{t("任务中心 →")}</Link>}
      />
    </>
  );
}