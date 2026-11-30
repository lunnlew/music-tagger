import { scrapeApi } from "../../api/client";
import { useCallback, useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearchParams, Link } from "react-router-dom";
import { ApiError, albumsApi, artistsApi, countsApi, foldersApi, coverApi, jobsApi, scanApi, tracksApi, waitJob } from "../../api/client";
import type { MockTrack } from "./mockTracks";
import { OfflineBanner } from "../../components/OfflineBanner";
import { Menu, MenuItem } from "../../components/ui";
import { useLibrary } from "../../state/library";
import { AppShell } from "../../components/AppShell";
import { t, useLang } from "../../i18n";
import { useTransientMessage } from "../../components/useTransientMessage";
import { DetailPanel } from "./DetailPanel";
import type { SmartFilter } from "./Sidebar";
import { TrackTable } from "./TrackTable";
import { QueueBar } from "./QueueBar";
import { BatchBar } from "./BatchBar";


/**
 * 曲库（对照 design/library.html）。
 * 默认展示设计稿的 11 首专辑；`?all=1` 载入 5 万行用于性能验收。
 */
export function LibraryPage() {
  const lang = useLang();
  const [sp, setSp] = useSearchParams();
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
      "pending_write",
    ];
    if (!smartParam) return;
    if (!ok.includes(smartParam as SmartFilter)) return;
    setFilter(smartParam as SmartFilter);
    setPage(0);
  }, [smartParam]);
  const [term, setTerm] = useState("");
  const [filter, setFilter] = useState<SmartFilter>("all");
  // 主区视图：曲目表 / 按艺术家浏览（艺术家不进侧栏，数量会随库增长）
    // 浏览视图：左栏「浏览 → 艺术家 / 专辑 / 文件夹」直达（?view=）；
  // 三个视图都是曲库这张表的另一种看法，不是独立页面。
  // 必须从 URL 派生而不是 useState 快照：左栏是 <Link>，只改 URL、不重挂组件。
  const viewParam = sp.get("view");
  const view: "tracks" | "artists" | "albums" | "folders" =
    viewParam === "artists" || viewParam === "albums" || viewParam === "folders" ? viewParam : "tracks";
  const setView = (v: "tracks" | "artists" | "albums" | "folders") => {
    const next = new URLSearchParams(sp);
    if (v === "tracks") next.delete("view");
    else next.set("view", v);
    setSp(next);
  };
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
        filter === "suggested" ||
          filter === "locked" ||
          filter === "duplicate" ||
          filter === "no_cover" ||
          filter === "pending_write"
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
          // 无标签文件显示文件名（设计稿：未匹配时标题列是文件名，mono 弱化）
          title: t.title || (t.rel_path.split(/[\\/]/).pop() ?? "—"),
          file: t.rel_path.split(/[\\/]/).pop() ?? "",
          artist: t.artist || "",
          album: t.album || "",
          track: t.track_no || i + 1,
          durationSec: t.duration_sec,
          status: t.title && t.artist ? ("matched" as const) : ("none" as const),
          source: t.source ?? "",
          hasCover: t.has_cover,
          coverVer: t.cover_ver,
          pendingWrite: t.pending_write === true,
        }))
      : [];
  const live = q.data !== undefined;
  const total = q.data?.total ?? 0;
  const [selected, setSelected] = useState<Set<number>>(() => new Set());
  const allItems = q.data?.items ?? [];
  // 文本搜索由服务端完成（全库），这里只做「缺标签」视图筛选
  const realItems = allItems;
  // 缺标签数走服务端统计（只统计当前页会随分页漂移）
  const albumsQ = useQuery({
    queryKey: ["albums", current.id, artistQuery],
    queryFn: () => albumsApi.list(current.id, artistQuery, 0, 200),
    enabled: view === "albums" && current.id > 0,
    retry: 0,
  });
  const foldersQ = useQuery({
    queryKey: ["folders", current.id, artistQuery],
    queryFn: () => foldersApi.list(current.id, artistQuery, 0, 200),
    enabled: view === "folders" && current.id > 0,
    retry: 0,
  });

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

  // 待写盘（ADR-0001）数量：接受过的值还没落进音频文件的曲目
  const pendingWriteQ = useQuery({
    queryKey: ["tracks-pending-write-count", current.id],
    queryFn: () =>
      tracksApi.list(current.id, 0, 1, undefined, undefined, undefined, undefined, undefined, "pending_write"),
    enabled: current.id > 0,
    retry: 0,
  });
  const pendingWriteCount = pendingWriteQ.data?.total ?? 0;

  // 次要筛选：不常用的收进「筛选」菜单，选中后会在 chips 里显示成可关掉的标签
  const SECONDARY_FILTERS: { key: SmartFilter; label: string; count: () => number }[] = [
    { key: "no_cover", label: "缺封面", count: () => countsQ.data?.no_cover ?? 0 },
    { key: "duplicate", label: "重复", count: () => countsQ.data?.duplicate ?? 0 },
    { key: "locked", label: "已锁定", count: () => countsQ.data?.locked ?? 0 },
    { key: "pending_write", label: "待写盘", count: () => pendingWriteCount },
  ];
  const SORT_LABELS: { key: string; label: string }[] = [
    { key: "default", label: "默认" },
    { key: "added", label: "最近导入" },
  ];

  const suggestQ = useQuery({
    queryKey: ["scrape-state"],
    queryFn: () => scrapeApi.state(),
    refetchInterval: 15000,
    retry: 0,
  });
  const suggestedCount = suggestQ.data?.total ?? 0;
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

  // 刷新「与当前库相关的全部派生数据」。
  //
  // 真实事故：扫描结束时只 invalidate 了 ["tracks", id]，漏了 counts 与库列表 ——
  // 列表里已经有 434 首，左栏还写着「曲目 0」、筛选徽标全是 0、顶栏「0 首」。
  // 用户以为没扫到就去刷新页面，而 SPA 深链当时会被当文件下载，问题串成一条。
  // 所以这里收敛成一个函数：改名册就要一起改，别再逐个漏。
  const refreshLibraryData = useCallback(
    (libId: number | undefined) => {
      const keys: unknown[][] = [
        ["counts"],
        ["libraries"],
        ["scrape-state"],
        ["tracks-all-total"],
        ["tracks-no-match-count"],
        ["tracks-pending-write-count"],
        ["tracks-missing"],
      ];
      if (libId !== undefined) {
        keys.push(
          ["tracks", libId],
          ["albums", libId],
          ["folders", libId],
          ["artists", libId],
          ["counts", libId],
          ["tracks-all-total", libId],
          ["tracks-no-match-count", libId],
          ["tracks-pending-write-count", libId],
          ["tracks-missing", libId],
        );
      }
      for (const queryKey of keys) {
        void qc.invalidateQueries({ queryKey });
      }
    },
    [qc],
  );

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
              refreshLibraryData(current.id);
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
          }
          // 扫描结束（成功 / 取消 / 失败都一样）：counts、库列表、艺术家/专辑/文件夹
          // 全部要重取。只刷 tracks 的后果就是「列表有数据、统计全是 0」。
          refreshLibraryData(current.id);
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

  /** 补封面：先跑 dry_run 预览，告诉用户能补多少、哪些没来源，再决定要不要真写。 */
  const doFillCover = async () => {
    if (!current) {
      setCovMsg(t("先建一个库再补封面"));
      return;
    }
    setCovBusy(true);
    try {
      const r = await coverApi.fill({ library_id: current.id, only_missing: true, dry_run: true });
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
  };

  /** 补封面：真跑。后台任务轮询进度，界面能看见补到第几张。 */
  const doFillCoverRun = async () => {
    setCovBusy(true);
    try {
      const r = await coverApi.fill({
        library_id: current.id,
        only_missing: true,
        dry_run: false,
        embed: covEmbed,
      });
      const done = r.job_id
        ? await waitJob<{ truncated: boolean; report: NonNullable<typeof r.report> }>(
            r.job_id,
            (d, total) =>
              setCovMsg(t("正在补封面 {d}/{t}…").replace("{d}", String(d)).replace("{t}", String(total))),
          )
        : { truncated: r.truncated, report: r.report! };
      const p = done.report;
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
  };


  return (
    <AppShell
      search={{ value: query, onChange: setQuery }}
      drawer={view === "tracks" ? <DetailPanel track={realItems[0]} /> : undefined}
      statusLeft={
        <>
          {/* 方向 A：底栏用进度条讲清「到哪一步了」，不用纯数字 */}
          <span className="ft">
            <span className="pbar">
              <i
                style={{
                  width: `${libraryTotal > 0 ? Math.min(100, ((libraryTotal - missingCount) / libraryTotal) * 100) : 0}%`,
                }}
              />
            </span>
            <b className="num">{(libraryTotal - missingCount).toLocaleString()}</b> / {libraryTotal.toLocaleString()} {t("已补标签")}
          </span>
          <span className="ft">
            <span className="pbar teal">
              <i style={{ width: `${libraryTotal > 0 ? Math.min(100, (noMatchCount / libraryTotal) * 100) : 0}%` }} />
            </span>
            <b className="num">{noMatchCount.toLocaleString()}</b> {t("未匹配")}
          </span>
          <span className="ft">
            <span className="pbar amber">
              <i style={{ width: `${libraryTotal > 0 ? Math.min(100, (suggestedCount / libraryTotal) * 100) : 0}%` }} />
            </span>
            <b className="num">{suggestedCount.toLocaleString()}</b> {t("待复核")}
          </span>
        </>
      }
      statusRight={<Link className="link" to="/jobs">{t("任务中心 →")}</Link>}
    >
      <OfflineBanner />

      {/* 视图 tabs：这��张表的另一种看法，不是独立页面（Notion 式）*/}
      {/* 视图 chips 只在曲目表用；浏览视图不适用 */}
      {view === "tracks" && (
      <div className="viewtabs">
        {/* 常用 4 个常显，其余收进「筛选」 */}
        <div className="tabs">
          <button data-testid="viewtab-all" className={`vtab${filter === "all" && !scrapeFilter ? " on" : ""}`} onClick={() => { setFilter("all"); setScrapeFilter(""); }}>
            {t("全部", lang)}<span className="n num" data-testid="badge-all">{libraryTotal.toLocaleString()}</span>
          </button>
          <button data-testid="viewtab-missing" className={`vtab${filter === "missing" ? " on" : ""}`} onClick={() => setFilter("missing")}>
            {t("待补标签", lang)}<span className="n num" data-testid="badge-missing">{missingCount.toLocaleString()}</span>
          </button>
          <button
            data-testid="viewtab-suggested"
            className={`vtab${filter === "suggested" ? " on" : ""}`}
            onClick={() => setFilter(filter === "suggested" ? "all" : "suggested")}
          >
            {t("待复核", lang)}<span className="n num" data-testid="badge-suggested">{pendingSuggestions}</span>
          </button>
          <button
            data-testid="viewtab-no-match"
            className={`vtab${filter === "no_match" ? " on" : ""}`}
            onClick={() => setFilter(filter === "no_match" ? "all" : "no_match")}
          >
            {t("未匹配", lang)}<span className="n num" data-testid="badge-no-match">{noMatchCount}</span>
          </button>

          {/* 已选中的次要筛选显示成可关掉的 chip，避免「我开了什么筛选」看不见 */}
          {SECONDARY_FILTERS.map((f) =>
            filter === f.key ? (
              <button key={f.key} data-testid={`viewtab-${f.key}`} className="vtab on" onClick={() => setFilter("all")}>
                {t(f.label, lang)}
                <span className="n num" data-testid={`badge-${f.key}`}>{f.count()}</span>
                <svg className="vtab-x" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.4} strokeLinecap="round">
                  <path d="M6 6l12 12M18 6 6 18" />
                </svg>
              </button>
            ) : null,
          )}
          {scrapeFilter && (
            <button className="vtab on" onClick={() => setScrapeFilter("")}>
              {scrapeFilter === "noop" ? t("无需改动", lang) : t("只看失败", lang)}
              <span className="n num">{scrapeFilter === "noop" ? (countsQ.data?.noop ?? 0) : failedCount}</span>
              <svg className="vtab-x" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.4} strokeLinecap="round">
                <path d="M6 6l12 12M18 6 6 18" />
              </svg>
            </button>
          )}
        </div>

          <Menu
            align="right"
            label={
              <>
                {t("筛选", lang)}
                <svg data-testid="filter-menu-trigger" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
                  <path d="m6 9 6 6 6-6" />
                </svg>
              </>
            }
          >
            {SECONDARY_FILTERS.map((f) => (
              <MenuItem
                key={f.key}
                active={filter === f.key}
                count={f.count()}
                onClick={() => setFilter(filter === f.key ? "all" : f.key)}
              >
                <span data-testid={`filter-menu-item-${f.key}`}>{t(f.label, lang)}</span>
              </MenuItem>
            ))}
            <div className="menu-sep" />
            {(countsQ.data?.noop ?? 0) > 0 && (
              <MenuItem active={scrapeFilter === "noop"} count={countsQ.data?.noop} onClick={() => setScrapeFilter(scrapeFilter === "noop" ? "" : "noop")}>
                {t("无需改动", lang)}
              </MenuItem>
            )}
            {failedCount > 0 && (
              <MenuItem active={scrapeFilter === "failed"} count={failedCount} onClick={() => setScrapeFilter(scrapeFilter === "failed" ? "" : "failed")}>
                {t("只看失败", lang)}
              </MenuItem>
            )}
          </Menu>

        {/* 排序：原来「最近导入」被当成一个视图 chip，它其实是排序 */}
        <Menu
          align="right"
          label={
            <>
              {t("排序", lang)}：{SORT_LABELS.find((x) => x.key === (sortKey ?? "default")) ? t(SORT_LABELS.find((x) => x.key === (sortKey ?? "default"))!.label, lang) : t("默认", lang)}
              <svg data-testid="sort-menu-trigger" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
                <path d="m6 9 6 6 6-6" />
              </svg>
            </>
          }
        >
          {SORT_LABELS.map((x) => (
            <MenuItem
              key={x.key}
              active={(sortKey ?? "default") === x.key}
              onClick={() => {
                if (x.key === "default") {
                  setSortKey(null);
                  setSortDir("asc");
                } else {
                  setSortKey(x.key);
                  setSortDir("desc");
                }
                setPage(0);
              }}
            >
              <span data-testid={`sort-menu-item-${x.key}`}>{t(x.label, lang)}</span>
            </MenuItem>
          ))}
        </Menu>
      </div>
      )}

      {/* 操作行：范围永远可见（darktable 模式）*/}
      {/* 操作行：批量动作只对曲目表有意义，浏览视图下隐藏 */}
      {view === "tracks" && (
      <div className="ops">
        <span className="range">
          {t("对当前视图")} <b>{libraryTotal.toLocaleString()}</b> {t("首：")}
        </span>
        <button data-testid="fill-cover" className="btn" disabled={covBusy} onClick={() => void doFillCover()}>
          {covBusy ? t("处理中…") : t("补封面")}
        </button>
        <button
          className="btn"
          disabled={rechecking || noMatchCount === 0}
          title={t("把没匹配到的曲目忽略缓存再查一遍", lang)}
          onClick={() => void recheckAll()}
        >
          {rechecking ? t("重查中…", lang) : t("重新匹配")}
        </button>
        {failedCount > 0 && (
          <button className="btn" onClick={() => void retryFailed()}>
            {t("失败")} {failedCount} · {t("重试", lang)}
          </button>
        )}

        <span className="sel">
          <span className="range" data-testid="library-range">
            {t("已选")} <b data-testid="library-selected">{selected.size}</b> {t("首")} / {t("共")} <b data-testid="library-total">{libraryTotal.toLocaleString()}</b>
          </span>
        </span>
        {/* 这一行的主动作：整个页面只有这一处「查标签」 */}
        <span className="ops-primary">
          <button data-testid="scan-all" className="btn" onClick={() => void doScan()} disabled={scanning}>
            {scanning ? t("扫描中…", lang) : t("扫描全部", lang)}
          </button>
          <button
            data-testid="library-find-tags"
            className="btn btn-primary"
            onClick={() => navigate("/match", { state: { from: "/library" } })}
            disabled={!live || total === 0}
          >
            <svg className="icon" viewBox="0 0 24 24">
              <path d="m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9Z" />
            </svg>
            {t("查标签", lang)}
          </button>
        </span>
      </div>
      )}

      {/* 提示条 */}
      {q.isError && !all && (
        <div className="warnbar">
          {t("未登录或后端不可达")} ·{" "}
          <Link to="/login">{t("去登录")}</Link>
        </div>
      )}
      {/* 待写盘视图：说明这个状态是什么、怎么落盘（ADR-0001） */}
      {filter === "pending_write" && (
        <div className="warnbar">
          <span style={{ flex: 1 }}>
            {t("接受后只写入数据库，不改动音频文件。要写到文件请到下一步")} ·{" "}
            {t("勾选曲目后，在下方批量操作条点「写入文件」")}
          </span>
        </div>
      )}
      {/* 成功预演时 covMsg 会被清空：容器必须以 covPreview 为条件，
          否则「同时写入音频 / 执行」永远渲染不出来（E2E OL-22 抓到）。 */}
      {(covMsg || covPreview) && (
        <div className="warnbar">
          {covMsg && <span style={{ flex: 1 }}>{covMsg}</span>}
          {covPreview && (
            <>
              <label style={{ display: "flex", alignItems: "center", gap: 4, flex: "none" }}>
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
                data-testid="fill-cover-run"
                className="btn btn-ghost"
                style={{ height: 24, flex: "none" }}
                disabled={covBusy}
                onClick={() => void doFillCoverRun()}
              >
                {t("执行")}
              </button>
            </>
          )}
        </div>
      )}
      {scanMsg && (
        <div className="warnbar">
          <span style={{ flex: 1 }}>{scanMsg}</span>
          {scanning && scanJob && (
            <button className="btn btn-ghost" style={{ height: 24, flex: "none" }} onClick={() => void cancelScan()}>
              {t("取消扫描")}
            </button>
          )}
        </div>
      )}

      {/* 表格（主体）*/}
      {live && total === 0 && (
        <div className="shell-empty" data-testid="library-empty">
          {t("这个库还没有曲目。给它添加根目录并扫描后，曲目会出现在这里。", lang)}
        </div>
      )}
      {view !== "tracks" && (
        <div className="browse-head">
          <span className="bh-t">
            {view === "artists"
              ? t("按艺术家浏览", lang)
              : view === "albums"
                ? t("按专辑浏览", lang)
                : t("按文件夹浏览", lang)}
          </span>
          <span className="bh-n num">
            {view === "artists"
              ? (artistsQ.data?.total ?? 0)
              : view === "albums"
                ? (albumsQ.data?.total ?? 0)
                : (foldersQ.data?.total ?? 0)}{" "}
            {t("项", lang)}
          </span>
          <span className="spacer" />
          <button className="btn btn-ghost" onClick={() => setView("tracks")}>
            {t("返回曲目表", lang)}
          </button>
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
            <div className="shell-empty">{t("没有匹配的艺术家", lang)}</div>
          )}
          {(artistsQ.data?.items ?? []).length > 0 && (
            <div className="browse-foot">
              <span>
                {t("共", lang)} <b className="num">{(artistsQ.data?.total ?? 0).toLocaleString()}</b> {t("位艺术家", lang)}
              </span>
              <span className="sep" />
              <span>{t("点一位艺术家看他的曲目", lang)}</span>
            </div>
          )}
        </div>
      ) : view === "albums" ? (
        <div className="artist-list">
          <input
            className="dlg-input"
            style={{ margin: "8px 12px", width: 260 }}
            placeholder={t("搜索专辑", lang)}
            value={artistQuery}
            onChange={(e) => setArtistQuery(e.target.value)}
          />
          {(albumsQ.data?.items ?? []).map((a) => (
            <button
              key={a.name}
              className="artist-row"
              onClick={() => {
                setQuery(a.name);
                setView("tracks");
                setPage(0);
              }}
            >
              <span className="artist-name">{a.name}</span>
              <span className="artist-count">{a.count} {t("首", lang)}</span>
              <span className="artist-cov">{(a.coverage * 100).toFixed(0)}%</span>
            </button>
          ))}
          {(albumsQ.data?.items ?? []).length === 0 && (
            <div className="shell-empty">{t("没有匹配的专辑", lang)}</div>
          )}
          {(albumsQ.data?.items ?? []).length > 0 && (
            <div className="browse-foot">
              <span>
                {t("共", lang)} <b className="num">{(albumsQ.data?.total ?? 0).toLocaleString()}</b> {t("张专辑", lang)}
              </span>
              <span className="sep" />
              <span>{t("点一张专辑看它的曲目", lang)}</span>
            </div>
          )}
        </div>
      ) : view === "folders" ? (
        <div className="artist-list">
          <input
            className="dlg-input"
            style={{ margin: "8px 12px", width: 260 }}
            placeholder={t("搜索文件夹", lang)}
            value={artistQuery}
            onChange={(e) => setArtistQuery(e.target.value)}
          />
          {(foldersQ.data?.items ?? []).map((f) => (
            <button
              key={f.name || "__root__"}
              className="artist-row"
              onClick={() => {
                setQuery(f.name);
                setView("tracks");
                setPage(0);
              }}
            >
              <span className="artist-name">{f.name || t("(根目录)", lang)}</span>
              <span className="artist-count">{f.count} {t("首", lang)}</span>
            </button>
          ))}
          {(foldersQ.data?.items ?? []).length === 0 && (
            <div className="shell-empty">{t("没有匹配的文件夹", lang)}</div>
          )}
          {(foldersQ.data?.items ?? []).length > 0 && (
            <div className="browse-foot">
              <span>
                {t("共", lang)} <b className="num">{(foldersQ.data?.total ?? 0).toLocaleString()}</b> {t("个文件夹", lang)}
              </span>
              <span className="sep" />
              <span>{t("点一个文件夹看里面的曲目", lang)}</span>
            </div>
          )}
        </div>
      ) : (
        <>
          {filter === "suggested" && <QueueBar />}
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
          <div className="table-foot">
            <span>
              {filter === "missing" ? t("命中") : t("共")} <b data-testid="library-list-total">{total.toLocaleString()}</b> {t("首")}
            </span>
            <span className="shell-spacer" />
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
        </>
      )}
    </AppShell>
  );
}
