import { scrapeApi } from "../../api/client";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearchParams, Link } from "react-router-dom";
import { ApiError, albumsApi, artistsApi, countsApi, foldersApi, coverApi, jobsApi, libraryCountsView, locksApi, scanApi, tracksApi, waitJob } from "../../api/client";
import type { MockTrack } from "./mockTracks";
import { OfflineBanner } from "../../components/OfflineBanner";
import { ErrorState, Menu, MenuItem } from "../../components/ui";
import { useLibrary } from "../../state/library";
import { AppShell } from "../../components/AppShell";
import { t, useLang } from "../../i18n";
import { useTransientMessage } from "../../components/useTransientMessage";
import { takePendingScanJob } from "../jobs/jobResume";
import { DetailPanel } from "./DetailPanel";
import { BrowseView, browseCopy } from "./BrowseView";
import type { BrowseData, BrowseKind } from "./BrowseView";
import { tracksEmptyCopy, type SmartFilter } from "./Sidebar";
import { TrackTable } from "./TrackTable";
import { libraryIsLocked, lockedTrackIds } from "./lockMarks";
import { QueueBar } from "./QueueBar";
import { BatchBar } from "./BatchBar";
import { LocksDrawer } from "./LocksDrawer";
import { rowStatus } from "./trackStatus";
import { JobDrawer } from "./JobDrawer";
import { confirmDialog } from "../../components/Dialog";


/**
 * 曲库（对照 design/library.html）。
 * 默认展示设计稿的 11 首专辑；`?all=1` 载入 5 万行用于性能验收。
 */
export function LibraryPage() {
  const lang = useLang();
  const [sp, setSp] = useSearchParams();
  // 侧栏点艺术家 → /library?artist=Farland，这里把它落成搜索词
  const artistParam = sp.get("artist") ?? "";
  // ?smart= 让「复核 / 重复 / 已锁定」能有直达链接。
  // 这三个功能本来就是曲库内的原地筛选（见 Sidebar 注释），
  // 不需要单独的页面——之前 /review、/duplicates、/locks 是占位页，
  // 任务中心、回收区、匹配页里指向它们的链接点进去就是死路。
  const smartParam = sp.get("smart") ?? "";
  const { current, select, loading: libLoading, error: libError } = useLibrary();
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
          status: rowStatus(t),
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

  // #971：库页列表的「已锁定」标识。
  // 查询键与锁管理台（`LocksDrawer`）一致 ⇒ 共享同一次响应，抽屉里的数字与
  // 行上的徽标不会各说一套。锁的增删由抽屉 invalidate 该键，列表跟着更新。
  const locksQ = useQuery({
    queryKey: ["locks", current.id > 0 ? current.id : "all"],
    queryFn: () => locksApi.list(current.id > 0 ? current.id : undefined),
    enabled: current.id > 0,
    retry: 0,
    staleTime: 20_000,
  });
  const lockItems = useMemo(() => locksQ.data?.items ?? [], [locksQ.data]);
  const lockedIds = useMemo(() => lockedTrackIds(lockItems), [lockItems]);
  // 库级锁整库生效：列表每一行都要标（dir / album 锁不在行上标，理由见 lockMarks.ts）
  const libraryLocked = useMemo(() => libraryIsLocked(lockItems, current.id), [lockItems, current.id]);

  // 浏览三视图的数据源集中在这一张表：加一种视角只改这里。
  // （原先 items / total 是两组嵌套三元分派，每加一种视角要改两处。）
  const browseData: Record<BrowseKind, BrowseData> = {
    artists: { items: artistsQ.data?.items ?? [], total: artistsQ.data?.total ?? 0 },
    albums: { items: albumsQ.data?.items ?? [], total: albumsQ.data?.total ?? 0 },
    folders: { items: foldersQ.data?.items ?? [], total: foldersQ.data?.total ?? 0 },
  };

  // #495：接口失败不许降级成空态。列表 / 浏览 / 统计各自失败时给可重试的错误态——
  // 之前失败会渲染出 0 行表格 + 底栏「共 0 首」、或浏览视图的「没有匹配的艺术家」，
  // 这几句都在告诉用户「库里没有东西」，而真相是请求没成功。
  // 三视角的查询按 kind 建表取（与 browseData 同一个约定），不要再写三元链。
  const browseQueries: Record<BrowseKind, { isError: boolean; error: unknown; refetch: () => unknown }> = {
    artists: artistsQ,
    albums: albumsQ,
    folders: foldersQ,
  };
  const currentViewQuery = view === "tracks" ? q : browseQueries[view];
  const viewFailed = currentViewQuery.isError;
  const viewErrorStatus = currentViewQuery.error instanceof ApiError ? currentViewQuery.error.status : null;
  const retryView = () => void currentViewQuery.refetch();

  const countsQ = useQuery({
    queryKey: ["counts", current.id],
    queryFn: () => countsApi.get(current.id),
    enabled: current.id > 0,
    staleTime: 30_000,
    retry: 0,
  });

  // #481 现象 3 / 验收 1：曲库页同屏出现的每个计数都只从 counts 取，
  // 不再各自再查一次 `/api/tracks?limit=1`（那是第二份来源：谁先回来谁先显示，
  // 「徽标待补标签 16 / 侧栏待补 0」就是这么来的）。
  const counts = countsQ.data;
  const countsReady = counts !== undefined;
  const lv = libraryCountsView(counts);
  // 未知不等于 0：counts 还在路上时写「—」，等它到达后各处一起变成同一个数。
  const num = (n: number) => (countsReady ? n.toLocaleString() : "—");
  // 库总量与筛选无关；counts 不可用时退回列表总数，至少不谎称「这个库还没有曲目」。
  const libraryTotal = countsReady ? lv.tracks : total;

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

  // 底栏进度条与筛选徽标同源（#481）：待复核只认 counts.suggested。
  // 强制重查：把此前没匹配到的曲目忽略缓存再查一遍。
  // 后端一直有这个接口（/api/scrape/recheck），但界面没有入口——
  // 识别不出的那批曲目，用户没有任何办法再试一次。
  const [rechecking, setRechecking] = useState(false);
  const [opMsg, setOpMsg] = useTransientMessage(6000);
  const recheckAll = async () => {
    setRechecking(true);
    try {
      const r = await scrapeApi.recheckAll();
      setOpMsg(
        r.queued > 0
          ? `已把 ${r.queued} 首放回重查队列（进度见任务中心）`
          : (r.note ?? "没有需要重查的曲目"),
      );
      void countsQ.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch {
      setOpMsg("重查失败：后端不可达");
    } finally {
      setRechecking(false);
    }
  };
  // 写入失败的建议：放回队列重走一遍
  const failedCount = countsQ.data?.failed ?? 0;
  const retryFailed = async () => {
    try {
      const r = await countsApi.retryFailed();
      setOpMsg(t("已把 {n} 首放回待复核队列", { n: r.requeued }));
      void countsQ.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch {
      setOpMsg("重试失败：后端不可达");
    }
  };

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
  // 轮询里要用「此刻」的库 id：建库后接作业时，这一帧的 current 还是旧库（或「未建库」），
  // 拿它去 invalidate 会刷错库，列表就停在「0 首」—— 正是 #482 的症状。
  const libIdRef = useRef(current.id);
  useEffect(() => {
    libIdRef.current = current.id;
  }, [current.id]);
  const stopPoll = useCallback(() => {
    if (pollRef.current !== null) {
      window.clearInterval(pollRef.current);
      pollRef.current = null;
    }
  }, []);
  useEffect(() => stopPoll, [stopPoll]);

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
        ["tracks-pending-write-count"],
      ];
      if (libId !== undefined) {
        keys.push(
          ["tracks", libId],
          ["albums", libId],
          ["folders", libId],
          ["artists", libId],
          ["counts", libId],
          ["tracks-pending-write-count", libId],
        );
      }
      for (const queryKey of keys) {
        void qc.invalidateQueries({ queryKey });
      }
    },
    [qc],
  );

  // 扫描走后台任务：POST 拿 job_id，再轮询进度，可随时取消。
  //
  // 轮询抽成 attachScan：曲库页自己的「开始扫描」与「建库时启动的扫描」（#482）
  // 必须共用同一段，否则后者跳转过来后没人取进度和结果，界面停在 0 首。
  const attachScan = useCallback(
    (jobId: number) => {
      setScanning(true);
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
              refreshLibraryData(libIdRef.current);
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
          refreshLibraryData(libIdRef.current);
        } catch {
          stopPoll();
          setScanning(false);
          setScanJob(null);
          setScanMsg("扫描状态读取失败：后端不可达");
        }
      }, 600);
    },
    [refreshLibraryData, setScanMsg, stopPoll],
  );

  // 建库时启动的扫描（#482）：Onboarding 只留下了 job id，这里挂载后接上。
  // 只接一次 —— takePendingScanJob 已经取过一次就删，ref 再兜一层并发重挂。
  const attachedPendingRef = useRef(false);
  useEffect(() => {
    if (attachedPendingRef.current) return;
    const pending = takePendingScanJob();
    if (!pending) return;
    attachedPendingRef.current = true;
    // 建库时选中的是新库；这里再 select 一次，别让 switchTo 的「必须在列表里」守卫吞掉
    libIdRef.current = pending.libraryId;
    select(pending.libraryId);
    attachScan(pending.jobId);
  }, [attachScan, select]);

  const doScan = async () => {
    setScanning(true);
    try {
      const r = await scanApi.run({ library_id: current.id });
      const jobId = r.job_id;
      if (!jobId) throw new Error("no job id");
      attachScan(jobId);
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
    // 勾了「写入音频」= 这次会让很多音频文件被改动 → 先确认（#487 验收 1）。
    // 没勾时只写封面库、不动音频文件，走的是预览 + 显式「执行」两步，不再叠弹窗。
    if (covEmbed) {
      const ok = await confirmDialog({
        title: t("补封面并写入音频"),
        body: t(
          "这次补封面会给每首内嵌封面，会逐个改动音频文件（约 {n} 首）。写盘前会先留快照，可回退。",
          { n: covPreview?.applied ?? 0 },
        ),
        okText: t("继续"),
        danger: true,
      });
      if (!ok) return;
    }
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


  // #480：空态分语境——库是空的才引导加根目录，筛选 0 命中时提示「没有符合当前筛选」并给清除入口。
  const clearFilters = () => {
    setFilter("all");
    setScrapeFilter("");
    setQuery("");
    setTerm("");
    const next = new URLSearchParams(sp);
    next.delete("smart");
    next.delete("artist");
    setSp(next);
    setPage(0);
  };
  const tracksEmpty = tracksEmptyCopy({ total, libraryTotal, filter }, lang);

  // P3：首次使用 / 还没建库时，页面不能只显示「未建库 + 一堆 —/0」。
  // 库列表加载完且确实为空 → 给空态与明确入口（去引导页添加音乐库 / 导入曲目 / 库与根）。
  // 加载中、加载失败不冒充空态（#495：请求失败不能降级成「还没有音乐库」）。
  if (!libLoading && !libError && current.id === 0) {
    return (
      <AppShell
        statusLeft={<span className="ft">{t("还没有音乐库", lang)}</span>}
        statusRight={
          <Link className="link" to="/jobs">
            {t("任务中心 →")}
          </Link>
        }
        mobileBarLabel={t("曲库操作")}
      >
        <h1 className="visually-hidden">{t("曲库")}</h1>
        <OfflineBanner />
        <div className="shell-empty" data-testid="library-empty" data-empty-kind="no-library">
          <div>
            <div className="t">{t("还没有音乐库", lang)}</div>
            <div className="d">
              {t("先添加一个音乐库（选本地文件夹或已挂载的 NAS 目录作为库根），扫描后曲目会出现在这里。", lang)}
            </div>
          </div>
          <div
            style={{
              display: "flex",
              gap: "var(--s2)",
              alignItems: "center",
              justifyContent: "center",
              flexWrap: "wrap",
            }}
          >
            <Link className="btn btn-primary" to="/onboarding" data-testid="library-empty-onboarding">
              {t("添加音乐库", lang)}
            </Link>
            <Link className="btn" to="/import" data-testid="library-empty-import">
              {t("导入曲目", lang)}
            </Link>
            <Link className="link" to="/settings-library" data-testid="library-empty-settings">
              {t("库与根", lang)}
            </Link>
          </div>
        </div>
      </AppShell>
    );
  }

  return (
    <AppShell
      search={{ value: query, onChange: setQuery }}
      drawer={view === "tracks" ? <DetailPanel track={realItems[0]} /> : undefined}
      statusLeft={
        <>
          {/* 方向 A：底栏用进度条讲清「到哪一步了」，不用纯数字。
              三个数字与上头徽标同源（counts 接口），同一事实只算一次（#481）。 */}
          <span className="ft" data-testid="status-tagged">
            <span className="pbar">
              <i
                style={{
                  width: `${lv.tracks > 0 ? Math.min(100, (lv.tagged / lv.tracks) * 100) : 0}%`,
                }}
              />
            </span>
            <b className="num">{num(lv.tagged)}</b> / {num(lv.tracks)} {t("已补标签")}
          </span>
          <span className="ft" data-testid="status-no-match">
            <span className="pbar teal">
              <i style={{ width: `${lv.tracks > 0 ? Math.min(100, (lv.noMatch / lv.tracks) * 100) : 0}%` }} />
            </span>
            <b className="num">{num(lv.noMatch)}</b> {t("未匹配")}
          </span>
          <span className="ft" data-testid="status-suggested">
            <span className="pbar amber">
              <i style={{ width: `${lv.tracks > 0 ? Math.min(100, (lv.suggested / lv.tracks) * 100) : 0}%` }} />
            </span>
            <b className="num">{num(lv.suggested)}</b> {t("待复核")}
          </span>
        </>
      }
      statusRight={<Link className="link" to="/jobs">{t("任务中心 →")}</Link>}
      mobileBarLabel={t("曲库操作")}
      mobileBar={
        <>
          <button
            className="btn"
            data-testid="mbar-scan"
            disabled={scanning}
            onClick={() => void doScan()}
          >
            {scanning ? t("扫描中…") : t("扫描")}
          </button>
          <button
            className="btn"
            data-testid="mbar-fill-cover"
            disabled={covBusy || covReadOnly}
            onClick={() => void doFillCover()}
          >
            {t("补封面")}
          </button>
        </>
      }
    >
      {/* #486 验收 3：曲库页的页面身份在左栏/视图 tabs 上，没有视觉页标题；
          补一个只给读屏的 h1，保证每屏有且只有一个语义标题。 */}
      <h1 className="visually-hidden">{t("曲库")}</h1>
      <OfflineBanner />

      {/* 锁管理台（#492）：/locks 与「已锁定」筛选会把它直接展开——
          之前这个组件写好了却没有任何页面挂它，用户根本看不到锁在哪。
          组件自己负责收起；这里只在「刚进锁定视图」时给一次打开信号。 */}
      <LocksDrawer libraryId={current.id > 0 ? current.id : undefined} openSignal={filter === "locked"} />

      {/* 任务抽屉（#966）：与锁管理台同一个姿势——组件早就写好了（
          「之前必须跳 /jobs，一有任务就丢失浏览位置」），却**没有任何页面挂它**，
          于是扫描 / 刮削的进度只能在任务页看，曲库页完全不显示。
          `.job-drawer` 与 `.job-drawer.locks-drawer`（bottom 44 / 80px）本就是
          给两个抽屉同时挂着用的层叠，挂回来不需要改样式。 */}
      <JobDrawer />

      {/* 视图 tabs：这��张表的另一种看法，不是独立页面（Notion 式）*/}
      {/* 视图 chips 只在曲目表用；浏览视图不适用 */}
      {view === "tracks" && (
      <div className="viewtabs">
        {/* 常用 4 个常显，其余收进「筛选」 */}
        <div className="tabs">
          <button data-testid="viewtab-all" className={`vtab${filter === "all" && !scrapeFilter ? " on" : ""}`} onClick={() => { setFilter("all"); setScrapeFilter(""); }}>
            {t("全部", lang)}<span className="n num" data-testid="badge-all">{num(lv.tracks)}</span>
          </button>
          <button data-testid="viewtab-missing" className={`vtab${filter === "missing" ? " on" : ""}`} onClick={() => setFilter("missing")}>
            {t("待补标签", lang)}<span className="n num" data-testid="badge-missing">{num(lv.missing)}</span>
          </button>
          <button
            data-testid="viewtab-suggested"
            className={`vtab${filter === "suggested" ? " on" : ""}`}
            onClick={() => setFilter(filter === "suggested" ? "all" : "suggested")}
          >
            {t("待复核", lang)}<span className="n num" data-testid="badge-suggested">{num(lv.suggested)}</span>
          </button>
          <button
            data-testid="viewtab-no-match"
            className={`vtab${filter === "no_match" ? " on" : ""}`}
            onClick={() => setFilter(filter === "no_match" ? "all" : "no_match")}
          >
            {t("未匹配", lang)}<span className="n num" data-testid="badge-no-match">{num(lv.noMatch)}</span>
          </button>
          {/* 失败筛选的唯一入口：原来「失败 N · 重试」按钮和筛选菜单的「只看失败」各出现一次，
              功能重叠。现在这里一个 chip 管筛选，重试只在筛选激活后作为操作出现（见 ops 行）。 */}
          <button
            data-testid="viewtab-failed"
            className={`vtab${scrapeFilter === "failed" ? " on" : ""}`}
            onClick={() => setScrapeFilter(scrapeFilter === "failed" ? "" : "failed")}
          >
            {t("失败", lang)}<span className="n num" data-testid="badge-failed">{num(failedCount)}</span>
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
          {scrapeFilter === "noop" && (
            <button className="vtab on" onClick={() => setScrapeFilter("")}>
              {t("无需改动", lang)}
              <span className="n num">{countsQ.data?.noop ?? 0}</span>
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
          disabled={rechecking || lv.noMatch === 0}
          title={t("把没匹配到的曲目忽略缓存再查一遍", lang)}
          onClick={() => void recheckAll()}
        >
          {rechecking ? t("重查中…", lang) : t("重新匹配")}
        </button>
        {scrapeFilter === "failed" && failedCount > 0 && (
          <button className="btn" data-testid="retry-failed" onClick={() => void retryFailed()}>
            {t("重试失败项")} {failedCount}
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
      {/* 统计失败（#495）：徽标与底栏此刻写的是「—」，但不说原因用户只会以为坏了；
          给一条带重试的说明，别让它和「库里确实没有曲目」混为一谈。 */}
      {countsQ.isError && (
        <div className="warnbar" data-testid="library-stats-error">
          <span style={{ flex: 1 }}>
            {t("统计读取失败：本页的计数暂时不可用（不是 0）")}
          </span>
          <button
            className="btn btn-ghost"
            style={{ height: 24, flex: "none" }}
            data-testid="library-stats-retry"
            onClick={() => void countsQ.refetch()}
          >
            {t("重试")}
          </button>
          <Link className="link" to="/logs">{t("查看日志")}</Link>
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
      {opMsg && (
        <div className="warnbar" data-testid="library-op-msg">
          <span style={{ flex: 1 }}>{opMsg}</span>
        </div>
      )}

      {/* 表格（主体）*/}
      {view === "tracks" && live && !viewFailed && tracksEmpty && (
        <div className="shell-empty" data-testid="library-empty" data-empty-kind={tracksEmpty.kind}>
          <span>{tracksEmpty.text}</span>
          {tracksEmpty.showClear && (
            <button className="btn btn-ghost" data-testid="library-empty-clear" onClick={clearFilters}>
              {t("清除筛选", lang)}
            </button>
          )}
        </div>
      )}
      {view !== "tracks" && (
        <div className="browse-head">
          <span className="bh-t">{browseCopy(view, lang).title}</span>
          <span className="bh-n num" data-testid="browse-total">
            {viewFailed ? "—" : browseData[view].total}
            {" "}
            {t("项", lang)}
          </span>
          <span className="spacer" />
          <button className="btn btn-ghost" onClick={() => setView("tracks")}>
            {t("返回曲目表", lang)}
          </button>
        </div>
      )}
      {/* #495：请求失败 → 可重试的错误态，而不是空表格 / 「没有匹配的艺术家」/「共 0」 */}
      {viewFailed && (
        <ErrorState
          testId={view === "tracks" ? "library-error" : `browse-error-${view}`}
          title={
            viewErrorStatus !== null
              ? t("列表加载失败（HTTP {status}）").replace("{status}", String(viewErrorStatus))
              : t("列表加载失败：后端不可达")
          }
          desc={t("这不是「库里没有曲目」——这次请求没拿到数据。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
          retryLabel={t("重试")}
          onRetry={retryView}
          action={
            <>
              <Link className="link" to="/logs">{t("查看日志 →")}</Link>
              <Link className="link" to="/login">{t("去登录")}</Link>
            </>
          }
        />
      )}
      {!viewFailed && view !== "tracks" && (
        <BrowseView
          kind={view}
          items={browseData[view].items}
          total={browseData[view].total}
          query={artistQuery}
          onQuery={setArtistQuery}
          onPick={(name) => {
            // 保留原行为：艺术家落到 artist 精确筛选，专辑/文件夹落到文本搜索
            if (view === "artists") setArtist(name);
            else setQuery(name);
            setView("tracks");
            setPage(0);
          }}
          lang={lang}
        />
      )}
      {!viewFailed && view === "tracks" && (
        <>
          {filter === "suggested" && <QueueBar />}
          <TrackTable
            tracks={tracks}
            selected={selected}
            onSelectionChange={setSelected}
            sortKey={sortKey}
            sortDir={sortDir}
            onSort={onSort}
            lockedIds={lockedIds}
            libraryLocked={libraryLocked}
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
