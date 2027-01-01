import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t } from "../../i18n";
import {
  ApiError,
  scrapeApi,
  shadowApi,
  tracksApi,
  type ScrapeProposalItem,
} from "../../api/client";
import { useLibrary } from "../../state/library";
import { useReadOnly } from "../library/useReadOnly";
import { groupHeadline } from "./groupHeadline";
import { groupProposals } from "./groupProposals";
import { reasonLabel } from "./reasonLabel";
import { riskText } from "./riskText";
import { selectAcceptable, canAcceptInline, selectHighConfidence, planReviewKey, runReviewPlan, conflictFields, conflictingAlternatives, canRestore, resolutionLabel, restoreRejectKey, applyRestored, signalSummary, acceptSucceeded } from "./acceptTargets";
import type { ReviewKeyPlan } from "./acceptTargets";
import { ConflictAlternatives } from "./ConflictAlternatives";
import { ReviewWhy } from "./ReviewWhy";
import { FIELD_LABEL } from "../library/fieldLabels";
import { splitFieldDiffs } from "./reviewFieldDiff";
import {
  RESOLVED_PAGE_SIZE,
  appendResolvedPage,
  resolvedMoreHint,
  resolvedNextOffset,
} from "./resolvedPaging";

/**
 * 复核确认页（S4a，照 design/redesign/review.html）。
 *
 * 数据源：**scrapeApi.proposals**（status='pending' 且带建议的行）——
 * 这就是复核队列本身（docs/06 §19.6），后端已按风险排序并分页。
 *
 * 曾经的 bug：这里用 reviewApi（review_item 表）当主数据源，而那张表在生产
 * 代码里无人写入、恒为空 → 队列有几百条建议时页面也显示「复核队列为空」。
 * review_item 与 /api/review 已废弃（Q9 裁决）。
 *
 * 「接受」只写入数据库（ADR-0001 已实现）：标签先进库并标「待写盘」，
 * 要落到音频文件须经「写入文件」（曲库页的待写盘视图 / 单曲页的按钮）。
 */

/**
 * 待确认队列的一页大小。
 *
 * **必须 ≤ 后端 clamp 上限**：`api_scrape_proposals` 把 `limit` 夹到
 * `review.queue_max`（默认 200、硬上限 500），发大了只会被静默夹小。
 * 与「已处理」的 `RESOLVED_PAGE_SIZE` 同一口径。
 */
const PENDING_PAGE_SIZE = 200;

/** 建议的种类（由建议内容派生，界面不露后端标识） */
type Kind = "conflict" | "changes" | "script";

/** 一条建议的种类：多源冲突 > 有实质改动 > 仅简繁差异 */
function kindOf(p: ScrapeProposalItem): Kind {
  if (conflictFields(p).length > 0) return "conflict";
  if (realChanges(p).length > 0) return "changes";
  return "script";
}

const fmt = (n: number) => n.toLocaleString("zh-CN");
const pct = (s: number | null | undefined) =>
  s === null || s === undefined ? null : Math.round(s * 100);
/** 简繁用字差异默认不改（MusicBrainz 多为繁体，照改会把简体标签全变繁体） */
const realChanges = (p: ScrapeProposalItem) => p.proposals.filter((x) => !x.script_only);

type Tab = "all" | "changes" | "conflict" | "script" | "handled";

/** 「已处理」里的一项：#493 之后它带着后端记录的真实状态（可回看 / 可恢复）。 */
type HandledEntry = { p: ScrapeProposalItem; how: "done" | "dismissed"; resolution: string };

/** `/api/scrape/resolved` 的一行。 */
type ResolvedRow = {
  track_id: number;
  score: number | null;
  current: { title: string; artist: string; album: string };
  proposals: ScrapeProposalItem["proposals"];
  /** accepted=已接受（写库未写盘）/ applied=已写入文件 / dismissed=已忽略 */
  resolution: string;
  resolved_at?: number;
};

export function ReviewPage() {
  const qc = useQueryClient();
  const readOnly = useReadOnly();
  // #795 裁决 C：复核页顶部那行「会改 X 条」。数据是库里已存的影子记录
  // （批量刮削写进提案 payload 的那份 `album_shadow`），服务端只读汇总。
  const { current: lib } = useLibrary();
  const shadowQ = useQuery({
    queryKey: ["shadow-report", lib.id],
    queryFn: () => shadowApi.report(lib.id),
    enabled: lib.id > 0,
    retry: 0,
    staleTime: 5 * 60_000,
  });
  const shadow = shadowQ.data ?? null;
  const [tab, setTab] = useState<Tab>("all");
  const [highFirst, setHighFirst] = useState(false);
  const [checked, setChecked] = useState<Set<number>>(() => new Set());
  const [selId, setSelId] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  // 已处理列表来自后端真实记录（#493）：以前只读浏览器内存里的 Map，刷新一次就空了。
  // #536 第 4 条：以前固定 `limit: 200`，更早的处理记录在界面上永远看不到。
  // 病因是后端把 `limit` 夹在 1..200 且原本没有 `offset` ——「放大 limit」这条路
  // 走不通（400 也会被夹成 200，列表不会变长）。现在按页走 offset 追加。
  const [resolvedPages, setResolvedPages] = useState<ResolvedRow[][]>([]);
  const [loadingMore, setLoadingMore] = useState(false);
  const loadingMoreRef = useRef(false);
  const resolvedQ = useQuery<{ items: ResolvedRow[]; total: number }>({
    queryKey: ["scrape-resolved", "review-page"],
    queryFn: () => scrapeApi.resolved({ limit: RESOLVED_PAGE_SIZE }),
    retry: 0,
  });
  const resolvedRows = useMemo(
    () => appendResolvedPage(resolvedQ.data?.items ?? [], resolvedPages.flat()),
    [resolvedQ.data, resolvedPages],
  );
  // #613 R2：全量计数要用**最新一次响应**带回来的那份，不能一直用第一页那份。
  // 第一页的 total 会过期：翻页期间别的会话处理了新记录 → 这张表变长 → 第一页那份
  // 计数偏小 → 「加载更多」按 total - loaded 算出 0 → 按钮提前消失，用户漏看最后那
  // 几条，界面上还没有任何提示（「450 / 450」看着像已经全加载完了）。
  // 每次拿到响应都记下它当时给的计数（后写的那份更新 = 最后一次观察到的最真）。
  const [resolvedLatestTotal, setResolvedLatestTotal] = useState<number | undefined>(undefined);
  useEffect(() => {
    // 查询重新取回（刷新 / 处理后 invalidate）时，用服务端那一刻的计数覆盖
    const t = resolvedQ.data?.total;
    if (t !== undefined) setResolvedLatestTotal(t);
  }, [resolvedQ.data]);
  // 本次会话刚处理、后端列表还没刷新回来的项：只用来让反馈立即出现，不替代真实接口。
  const [justHandled, setJustHandled] = useState<Map<number, HandledEntry>>(() => new Map());
  const handled = useMemo(() => {
    const m = new Map<number, HandledEntry>();
    for (const it of resolvedRows) {
      m.set(it.track_id, {
        p: { track_id: it.track_id, score: it.score, current: it.current, proposals: it.proposals },
        how: it.resolution === "dismissed" ? "dismissed" : "done",
        // 恢复的判定看后端的状态，不看本地猜的 how（accepted 与 applied 都不可恢复）
        resolution: it.resolution,
      });
    }
    for (const [id, v] of justHandled) m.set(id, v);
    return m;
  }, [resolvedRows, justHandled]);

  // 复核队列 = 待确认且带建议的刮削建议（后端已按风险排序并分页）
  //
  // #860：后端早就支持 `offset`（`ORDER BY risk DESC, score DESC, track_id` + LIMIT/OFFSET，
  // 且 `proposals_page_beyond_queue_max_is_globally_risk_sorted` 已钉住「能翻过 queue_max」），
  // 但这里只发 `limit`，后端把它夹到 `review.queue_max`（默认 200）⇒ 第 201 条以后在界面上
  // 处理不到，只剩一句「超过本批预算」。现在按 offset 追加下一页。
  // 队列是**活表**：接受/跳过会让行消失、游标整体前移，所以第一页一变就丢掉追加页重来。
  const propQ = useQuery({
    queryKey: ["scrape-proposals", "review-page"],
    queryFn: () => scrapeApi.proposals({ limit: PENDING_PAGE_SIZE }),
    retry: 0,
  });
  const [pendingPages, setPendingPages] = useState<ScrapeProposalItem[][]>([]);
  const [pendingRawCount, setPendingRawCount] = useState(0);
  const [pendingHasMore, setPendingHasMore] = useState<boolean | null>(null);
  // 队列是活表：翻页期间后台又产出了新建议，`total` 会变大。第一页那份 `total` 会过期，
  // 用它算「还有没有更多」会让按钮提前消失（#613 R2 在「已处理」踩过同一个坑）。
  // 所以每次拿到响应都记下它当时给的全量计数，后写的覆盖先写的。
  const [pendingLatestTotal, setPendingLatestTotal] = useState<number | undefined>(undefined);
  const [loadingPending, setLoadingPending] = useState(false);
  const loadingPendingRef = useRef(false);
  // 第一页变了（刷新 / 处理后重取）⇒ 追加页与游标一起作废，否则 offset 会错位漏行。
  useEffect(() => {
    setPendingPages([]);
    setPendingRawCount(0);
    setPendingHasMore(null);
    setPendingLatestTotal(propQ.data?.total);
  }, [propQ.dataUpdatedAt, propQ.data?.total]);
  // 按 track_id 去重：翻页期间别的会话处理了一条，下一页可能与上一页重叠一行。
  const items = useMemo(
    () => appendResolvedPage(propQ.data?.items ?? [], pendingPages.flat()),
    [propQ.data, pendingPages],
  );
  const open = propQ.data?.total ?? 0;
  /** 已取回的行数（含重叠页）——offset 游标按它算，不能按去重后的 `items.length`。 */
  const pendingLoaded = (propQ.data?.items.length ?? 0) + pendingRawCount;
  /** 最新一次响应带回来的全量计数（可能比第一页那份新，翻页期间队列会变长）。 */
  const pendingTotal = pendingLatestTotal ?? open;
  /** 「待确认」还有没有没取回来的行（`has_more` 是后端按全表 total 算的，比前端猜的准）。 */
  const pendingMore = {
    show: (pendingHasMore ?? propQ.data?.has_more ?? false) && pendingLoaded < pendingTotal,
    remaining: Math.max(0, pendingTotal - pendingLoaded),
  };
  // #495：队列请求失败时，原先只有一条 warnbar，底栏仍写「复核队列 0 首」、
  // 正文照渲染空表——那与「队列真的空」分不开。失败就给可重试的错误态。
  const queueFailed = propQ.isError;
  const queueStatus = propQ.error instanceof ApiError ? propQ.error.status : null;
  const fmtN = (n: number) => (queueFailed ? "—" : fmt(n));
  // 队列上限（review.queue_max）由后端裁剪 limit；总数超过上限说明队列爆了
  const overBudget = (propQ.data?.total ?? 0) > (propQ.data?.limit ?? 0);

  const refresh = () => {
    void propQ.refetch();
    void qc.invalidateQueries({ queryKey: ["scrape-resolved"] });
    void qc.invalidateQueries({ queryKey: ["tracks"] });
    void qc.invalidateQueries({ queryKey: ["counts"] });
    // 处理/恢复过一条，这张表就变了：offset 游标会错位（少一行 → 后续页跳过一条）。
    // 丢掉追加页、回到第一页重取。用户再点「加载更多」时从正确的游标重新翻。
    setResolvedPages([]);
    // 追加页连同它们那份计数一起丢掉（列表回到第一页 ⇒ 计数也回到第一页那份）
    setResolvedLatestTotal(undefined);
  };

  /** 「已处理」翻到更早的记录：按 offset 取下一页并追加（后端上限 200/页）。 */
  const loadMoreResolved = async () => {
    // 用 ref 兜连点：`setLoadingMore` 是异步的，同一 tick 里两次点击都会读到
    // 旧的 `loadingMore=false`，于是同一个 offset 会被请求两次。
    if (loadingMoreRef.current) return;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    try {
      const next = await scrapeApi.resolved({
        limit: RESOLVED_PAGE_SIZE,
        offset: resolvedNextOffset(resolvedRows.length),
      });
      setResolvedPages((prev) => [...prev, next.items]);
      // #613 R2：这一页带回来的 total 才是服务端那一刻的真实计数（可能比第一页的新）
      setResolvedLatestTotal(next.total);
    } catch {
      // 失败保持现状：按钮还在，用户可再点；不要把已加载的内容清掉
    } finally {
      loadingMoreRef.current = false;
      setLoadingMore(false);
    }
  };

  /**
   * 「待确认」翻到第 201 条以后：按 `offset = 已取回行数` 取下一页并追加（#860）。
   *
   * 游标用**原始行数**而不是去重后的长度：两页重叠一行时若按去重长度算，
   * 下一页会从更靠前的位置开始，同一行被反复取回、后面的行永远翻不到。
   */
  const loadMorePending = async () => {
    // 用 ref 兜连点：`setLoadingPending` 是异步的，同一 tick 里两次点击都会读到旧值。
    if (loadingPendingRef.current) return;
    loadingPendingRef.current = true;
    setLoadingPending(true);
    try {
      const next = await scrapeApi.proposals({
        limit: PENDING_PAGE_SIZE,
        offset: pendingLoaded,
      });
      setPendingPages((prev) => [...prev, next.items]);
      setPendingRawCount((n) => n + next.items.length);
      setPendingHasMore(next.has_more);
      // 这一页带回来的 total 才是服务端那一刻的真实计数（可能比第一页的新）。
      setPendingLatestTotal(next.total);
    } catch {
      // 失败保持现状：按钮还在，用户可再点；已加载的行不清空
    } finally {
      loadingPendingRef.current = false;
      setLoadingPending(false);
    }
  };

  /** 接受一条建议：只写数据库（ADR-0001），成功才标记建议已接受 —— 失败不能让建议消失 */
  const acceptOne = async (p: ScrapeProposalItem): Promise<boolean> => {
    const res =
      realChanges(p).length > 0
        ? await tracksApi.patch({
            track_id: p.track_id,
            changes: realChanges(p).map((x) => ({ field: x.field, from: x.from, to: x.to })),
            source: { kind: "User" },
            request_id: `review-${p.track_id}-${Date.now()}`,
            // 迭代 11 / P1-2：交互式接受与「全部接受」/后台自动写同走一道写入门控。
            // source=User 只标记发起者（审计），不再豁免分级/置信度/锁；
            // 置信度以库里提案 score 为准（后端权威，防客户端自报高分绕过），这里带上仅作兜底。
            confidence: p.score ?? null,
            // 写入来源（#498 验收 3）：历史页显示「从哪个动作来的」，不是一律「手动编辑」
            origin: "review",
          })
        : null;
    // #1018：字段锁/引擎锁/分级把这次写入拦下时，后端返回 outcome=skipped，
    // 或部分写入但仍有被门控码拦下的字段。继续 mark-accepted 会让建议从队列消失，
    // 被拦下的字段一个字节没写却也没人再看到。
    if (!acceptSucceeded(res)) {
      const why = (res?.skipped ?? [])
        .map((s) => `${s.field}: ${reasonLabel(s.reason, t)}`)
        .join("；");
      setMsg(why ? `${t("写入被拦下，建议已保留")}：${why}` : t("写入被拦下，建议已保留"));
      return false;
    }
    await scrapeApi.markAccepted(p.track_id);
    return true;
  };

  /** 跳过一条建议：这条结论用户不要 → dismissed，不改任何标签 */
  const skipOne = async (p: ScrapeProposalItem) => {
    await scrapeApi.dismiss(p.track_id);
  };

  const markHandled = (p: ScrapeProposalItem, how: "done" | "dismissed") => {
    setJustHandled((m) =>
      new Map(m).set(p.track_id, {
        p,
        how,
        // 与后端 mark-accepted / dismiss 落的状态一致：接受=accepted，跳过=dismissed
        resolution: how === "dismissed" ? "dismissed" : "accepted",
      }),
    );
  };

  /** 把「忽略」掉的建议放回复核队列（#493 验收 2「可恢复」）。 */
  const restoreOne = async (p: ScrapeProposalItem) => {
    try {
      const res = await scrapeApi.restore(p.track_id);
      // 后端已经把这一行翻回 pending：本地也要从「已处理」里摘掉，否则界面比后端乐观
      setJustHandled((m) => {
        const next = new Map(m);
        next.delete(p.track_id);
        return next;
      });
      if (res.restored) {
        qc.setQueryData<{ items: ResolvedRow[]; total: number } | undefined>(
          ["scrape-resolved", "review-page"],
          (old) => {
            if (!old) return old;
            const items = applyRestored(old.items, p.track_id, true);
            return { ...old, items, total: Math.max(0, old.total - (old.items.length - items.length)) };
          },
        );
      }
      setMsg(res.restored ? t("已放回复核队列") : t("这一项本来就在待复核队列里"));
      refresh();
    } catch (e) {
      if (e instanceof ApiError) {
        let payload: unknown = null;
        try {
          payload = JSON.parse(e.body);
        } catch {
          // 后端没回 JSON：交给下面的通用文案
        }
        setMsg(t(restoreRejectKey(payload)));
      } else {
        setMsg(`${t("恢复失败")}：${t("后端不可达")}`);
      }
    }
  };
  const handledIds = useMemo(() => new Set(handled.keys()), [handled]);
  const hasRealChanges = (p: ScrapeProposalItem) => realChanges(p).length > 0;

  const accept = async (p: ScrapeProposalItem) => {
    try {
      const applied = await acceptOne(p);
      if (!applied) return; // 写入被门控拦下：提示已由 acceptOne 给出，不标已接受
      markHandled(p, "done");
      setMsg(t("已接受，尚未写入文件"));
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("写入失败")}：HTTP ${e.status}` : `${t("写入失败")}：${t("后端不可达")}`);
    }
  };

  /** 跳过 / 拒绝一条建议：动作相同（dismiss，不改任何标签），只有提示文案不同（S 键 / R 键） */
  const skip = async (p: ScrapeProposalItem, how: "skip" | "reject" = "skip") => {
    try {
      await skipOne(p);
      markHandled(p, "dismissed");
      setMsg(how === "reject" ? t("已拒绝，这条建议不再打扰") : t("已跳过，这条建议不再打扰"));
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("操作失败")}：HTTP ${e.status}` : `${t("操作失败")}：${t("后端不可达")}`);
    }
  };

  /** 逐首接受的公共循环：所有批量入口共用，单条失败隔离，逐首走 acceptOne 的写入门控 */
  const acceptMany = async (target: ScrapeProposalItem[], acting: string) => {
    setBusy(true);
    setMsg(acting);
    let ok = 0;
    let fail = 0;
    for (const p of target) {
      try {
        const applied = await acceptOne(p);
        if (applied) {
          markHandled(p, "done");
          ok += 1;
        } else {
          fail += 1; // 被写入门控拦下：建议保留，不计入已接受
        }
      } catch {
        fail += 1; // 单条失败不中断整批
      }
    }
    setBusy(false);
    refresh();
    return { ok, fail };
  };

  /** 批量接受：作用范围 = 勾选项，否则 = 当前视图全部 */
  const acceptAll = async () => {
    const target = selectAcceptable(targetItems(), handledIds, hasRealChanges);
    if (target.length === 0) {
      setMsg(t("当前没有可接受的项"));
      return;
    }
    const { ok, fail } = await acceptMany(target, t("正在接受…"));
    setMsg(
      fail > 0
        ? t("已接受 {n} 项，{m} 项失败，建议已保留", { n: ok, m: fail })
        : t("已接受 {n} 项", { n: ok }),
    );
  };

  /** 整张专辑一次处理：仍然逐首走 acceptOne，不批量绕过写入门控 */
  const acceptGroup = async (list: ScrapeProposalItem[]) => {
    const target = selectAcceptable(list, handledIds, hasRealChanges);
    if (target.length === 0) {
      setMsg(t("本组没有可接受的项"));
      return;
    }
    const { ok, fail } = await acceptMany(target, t("正在接受整张专辑…"));
    setMsg(
      fail > 0
        ? t("已接受 {n} 首，{m} 首失败，建议已保留", { n: ok, m: fail })
        : t("已接受 {n} 首", { n: ok }),
    );
  };

  const skipAll = async () => {
    const target = targetItems();
    if (target.length === 0) return;
    setBusy(true);
    setMsg(t("正在跳过…"));
    let ok = 0;
    for (const p of target) {
      try {
        await skipOne(p);
        markHandled(p, "dismissed");
        ok += 1;
      } catch {
        // 单条失败不中断整批
      }
    }
    setMsg(t("已跳过 {n} 项", { n: ok }));
    setBusy(false);
    refresh();
  };

  /** 只接受高置信度（≥90%）：先走统一可接受集合，再按置信度筛，逐首写入 */
  const acceptHigh = async () => {
    const target = selectHighConfidence(
      targetItems(),
      handledIds,
      hasRealChanges,
      pct,
    );
    if (target.length === 0) {
      setMsg(t("没有可接受的置信度 ≥90% 项"));
      return;
    }
    const { ok, fail } = await acceptMany(
      target,
      t("正在接受高置信度的 {n} 项…", { n: target.length }),
    );
    setMsg(
      fail > 0
        ? t("已接受 {n} 项，{m} 项失败，建议已保留", { n: ok, m: fail })
        : t("已接受 {n} 项", { n: ok }),
    );
  };

  /** 批量条的作用范围：勾选了就作用于勾选的，否则作用于当前 tab 的全部 */
  const visibleItems = useMemo(() => {
    let list = items;
    if (tab === "changes") list = list.filter((p) => realChanges(p).length > 0);
    else if (tab === "conflict") list = list.filter((p) => kindOf(p) === "conflict");
    else if (tab === "script") list = list.filter((p) => kindOf(p) === "script");
    else if (tab === "handled") list = [...handled.values()].map((h) => h.p);
    if (highFirst && tab !== "handled") {
      list = list.toSorted((a, b) => (pct(b.score) ?? -1) - (pct(a.score) ?? -1));
    }
    return list;
    // handled 是 Map，内容变化时 items 引用不变 —— 显式依赖 handled
  }, [items, tab, highFirst, handled]);

  // #11 专辑聚合：后端给的 album_key 是专辑级锁的规范键，null 表示无专辑可聚。
  // Object.groupBy 返回 null 原型对象，读桶必须用 ?? []；无专辑的条目各自成组，不硬凑一组。
  const groups = useMemo(
    () => groupProposals(visibleItems, t("未知专辑")),
    [visibleItems],
  );

  /** 当前视图是否已全选：批量条上的可见按钮与表头隐藏勾选共用同一判定 */
  const allVisibleChecked =
    visibleItems.length > 0 && visibleItems.every((p) => checked.has(p.track_id));
  /**
   * 全选/取消全选当前视图。
   *
   * 表头勾选在卡片布局里被 `.rv-head{display:none}` 隐藏（用户与读屏都够不到），
   * 所以批量条必须给一个可见入口；否则「全选」只存在于 DOM，不在界面上。
   */
  const toggleVisibleChecked = () => {
    setChecked((prev) => {
      const next = new Set(prev);
      const every =
        visibleItems.length > 0 && visibleItems.every((p) => next.has(p.track_id));
      for (const p of visibleItems) {
        if (every) next.delete(p.track_id);
        else next.add(p.track_id);
      }
      return next;
    });
  };

  const targetItems = () =>
    checked.size > 0 ? visibleItems.filter((p) => checked.has(p.track_id)) : visibleItems;

  const selItem = visibleItems.find((p) => p.track_id === selId) ?? null;
  /** 选中项是否已有结论（本会话接受过 / 「已处理」页签里的项）：决定 S/R 与底栏「跳过」能不能用 */
  const selResolved = selItem !== null && handled.has(selItem.track_id);

  // 键盘动作按 track_id 取条目：keydown / 底栏里用它把 plan 翻译成页面函数
  const itemById = useMemo(
    () => new Map(visibleItems.map((p) => [p.track_id, p] as const)),
    [visibleItems],
  );

  /** 计划判定要的状态快照：键位（J/K/A/R/S）与底栏按钮共用同一份 */
  const reviewKeyState = () => ({
    ids: visibleItems.map((p) => p.track_id),
    selectedId: selId,
    busy,
    readOnly,
    resolvedSelected: selResolved,
    canAcceptSelected:
      selItem !== null &&
      canAcceptInline(selItem, {
        readOnly,
        busy,
        resolved: handled.has(selItem.track_id),
        hasRealChanges,
      }),
  });

  // #216 缺口 1：键盘流与底栏共用这一个执行器。
  // 键位判定全在 planReviewKey，「哪个动作调哪个函数」在 runReviewPlan，
  // 这里只交出效果函数——页面不再散第二份条件判断。
  const applyPlan = (plan: ReviewKeyPlan | null): boolean =>
    runReviewPlan(plan, {
      move: setSelId,
      accept: (trackId) => {
        const target = itemById.get(trackId);
        if (target !== undefined) void accept(target);
      },
      dismiss: (trackId, how) => {
        const target = itemById.get(trackId);
        if (target !== undefined) void skip(target, how);
      },
      select: setSelId,
    });

  /** 底栏「上一条 / 下一条」= J / K，走同一套首尾停住与选中规则 */
  const stepSelection = (dir: "next" | "prev") => {
    applyPlan(planReviewKey({ key: dir === "next" ? "j" : "k" }, reviewKeyState()));
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const plan = planReviewKey(e, reviewKeyState());
      if (plan === null) return;
      // 只有真的接管了才阻止默认（否则保持浏览器自己的行为）
      e.preventDefault();
      // 写操作仍走行内 / 抽屉同一批函数，不绕过写入门控；抽屉随后停在下一条
      applyPlan(plan);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [visibleItems, itemById, selId, busy, readOnly, handled, selItem, accept, skip, hasRealChanges]);

  const drawer =
    selItem && tab !== "handled" ? (
      <ReviewDrawer
        item={selItem}
        onClose={() => setSelId(null)}
        onAccept={() => void accept(selItem)}
        onSkip={() => void skip(selItem)}
        busy={busy}
      />
    ) : null;

  const tabDef: { key: Tab; label: string; count: number }[] = [
    { key: "all", label: "全部", count: items.length },
    { key: "changes", label: "有改动", count: items.filter((p) => realChanges(p).length > 0).length },
    { key: "conflict", label: "多源冲突", count: items.filter((p) => kindOf(p) === "conflict").length },
    { key: "script", label: "仅简繁差异", count: items.filter((p) => kindOf(p) === "script").length },
    { key: "handled", label: "已处理", count: handled.size },
  ];

  const acceptedCount = [...handled.values()].filter((h) => h.how === "done").length;
  const skippedCount = handled.size - acceptedCount;
  // 「已处理」列表来自 /api/scrape/resolved：它失败时 handled 是空的，
  // 底栏「已接受 0 / 已跳过 0」也不能当成「确实没处理过」。
  const resolvedFailed = resolvedQ.isError;
  const resolvedStatus = resolvedQ.error instanceof ApiError ? resolvedQ.error.status : null;
  /** 「已处理」还有没有更早的记录没取回来（total 是全量计数，与已加载页无关）。 */
  const resolvedMore = resolvedMoreHint({
    loaded: resolvedRows.length,
    total: resolvedQ.data?.total,
    // #613 R2：翻页期间表变长时，用最新一页带回来的那份计数，别用过期的那份
    latestTotal: resolvedLatestTotal,
    loadingMore,
  });
  // #587 R3：请求还在途时是「未知」，不是「没有记录」——空态与 0 计数都等它落地。
  // 失败已经是未知（上一行处理），在途同理；否则用户会先读到「还没有处理记录」再突然变成列表。
  const resolvedLoading = resolvedQ.isLoading;
  const resolvedUnknown = resolvedFailed || resolvedLoading;
  const fmtHandled = (n: number) => (resolvedUnknown ? "—" : fmt(n));

  return (
    <AppShell
      drawer={drawer}
      statusLeft={
        <>
          <span>
            {t("复核队列")} <span className="num" data-testid="review-open-count">{fmtN(open)}</span> {t("首")}
          </span>
          <span>
            {t("已接受")} <span className="num" data-testid="review-accepted-count">{fmtHandled(acceptedCount)}</span>
          </span>
          <span>
            {t("已跳过")} <span className="num" data-testid="review-skipped-count">{fmtHandled(skippedCount)}</span>
          </span>
          {msg && <span className="truncate" data-testid="review-msg">{msg}</span>}
        </>
      }
      statusRight={
        <Link to="/jobs">{t("任务中心 →")}</Link>
      }
      mobileBarLabel={t("复核操作")}
      mobileBar={
        <>
          <button
            className="btn"
            data-testid="mbar-prev"
            aria-label={t("上一条")}
            disabled={visibleItems.length === 0}
            onClick={() => stepSelection("prev")}
          >
            ↑
          </button>
          <button
            className="btn"
            data-testid="mbar-next"
            aria-label={t("下一条")}
            disabled={visibleItems.length === 0}
            onClick={() => stepSelection("next")}
          >
            ↓
          </button>
          <button
            className="btn btn-primary"
            data-testid="mbar-accept"
            disabled={!reviewKeyState().canAcceptSelected}
            onClick={() => {
              if (selItem !== null) void accept(selItem);
            }}
          >
            {t("接受")}
          </button>
          <button
            className="btn"
            data-testid="mbar-skip"
            disabled={selItem === null || busy || selResolved}
            onClick={() => {
              if (selItem !== null) void skip(selItem);
            }}
          >
            {t("跳过")}
          </button>
        </>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("复核")}</h1>
      {/* #795 裁决 C：影子（专辑级对齐）结论一行。库里还没有影子记录时整行不出现——
          没有记录不等于「这库不用改」，所以不能写成 0 条。 */}
      {shadow && shadow.groups > 0 && (
        <div className="side-note" data-testid="review-shadow-line">
          {t("影子（专辑级对齐）：{groups} 组 / {tracks} 首中会改 {changed} 条", {
            groups: fmt(shadow.groups),
            tracks: fmt(shadow.tracks),
            changed: fmt(shadow.changed),
          })}
          {shadow.moved + shadow.unmatched > 0
            ? t("（轨号错位 {moved} 首 / 源里没有对应曲目 {unmatched} 首）", {
                moved: fmt(shadow.moved),
                unmatched: fmt(shadow.unmatched),
              })
            : null}
        </div>
      )}
      {/* 视图 tabs：复核队列的另一种看法 */}
        <div className="viewtabs">
          <div className="tabs">
            {tabDef.map((d) => (
              <button
                key={d.key}
                className={`vtab${tab === d.key ? " on" : ""}`}
                data-testid={`review-tab-${d.key}`}
                onClick={() => setTab(d.key)}
              >
                {t(d.label)}
                {/* #495 / #532 第 7 条：队列请求失败时这几个页签原先写「全部 0 / 有改动 0」，
                    与底栏的「—」同屏并存。未知不等于 0。
                    「已处理」的计数来自 /api/scrape/resolved —— 那个接口失败时同样写「—」。 */}
                <span className="n num">
                  {(d.key === "handled" ? resolvedUnknown : queueFailed) ? "—" : fmt(d.count)}
                </span>
              </button>
            ))}
          </div>
          <button className="btn btn-ghost" data-testid="review-sort" onClick={() => setHighFirst((v) => !v)}>
            {highFirst ? t("排序：置信度高") : t("排序：默认")}
            <svg className="icon" viewBox="0 0 24 24">
              <path d="m6 9 6 6 6-6" />
            </svg>
          </button>
        </div>

        {/* 批量操作条：范围常驻 + 三个批量动作 */}
        <div className="batch">
          <div className="acts">
            <button
              className="btn btn-primary"
              data-testid="review-accept-all"
              disabled={busy || tab === "handled" || targetItems().length === 0}
              title={
                checked.size > 0
                  ? t("作用于勾选的 {n} 首", { n: checked.size })
                  : t("作用于当前视图的全部 {n} 首", { n: visibleItems.length })
              }
              onClick={() => void acceptAll()}
            >
              <svg className="icon" viewBox="0 0 24 24">
                <path d="m5 12 5 5 9-11" />
              </svg>
              {t("接受全部")}
            </button>
            {/* 「已处理」里的项已经有结论：再点「全部跳过」会把已接受的项改写成忽略，
                所以这三个批量动作只在队列视图里可用（每个项的出口是行内的恢复/去回退）。 */}
            <button
              className="btn"
              data-testid="review-skip-all"
              disabled={busy || tab === "handled" || targetItems().length === 0}
              onClick={() => void skipAll()}
            >
              {t("全部跳过")}
            </button>
            <button
              className="btn"
              data-testid="review-accept-high"
              disabled={busy || tab === "handled" || targetItems().length === 0}
              onClick={() => void acceptHigh()}
            >
              {t("只接受高置信度")}
            </button>
          </div>
          {/* #484：图例以前误用了 .hint（15×15 的圆形帮助徽标），文字被压进圆里看不见 */}
          <span className="rv-legend" data-testid="review-legend">
            {t("删除线=原值 · 加粗=新值")}
          </span>
          <span className="sel">
            <button
              type="button"
              className="btn btn-subtle"
              data-testid="review-select-all-visible"
              disabled={busy || tab === "handled" || visibleItems.length === 0}
              onClick={toggleVisibleChecked}
            >
              {allVisibleChecked ? t("取消全选") : t("全选当前视图")}
            </button>
            <span className="range">
              {t("已选")} <b>{fmtN(checked.size)}</b> {t("首")} / {t("共")} <b>{fmtN(open)}</b>
            </span>
          </span>
        </div>

        <div className="rv-body">
          {queueFailed && (
            <ErrorState
              testId="review-error"
              title={
                queueStatus !== null
                  ? t("复核队列加载失败（HTTP {status}）").replace("{status}", String(queueStatus))
                  : t("复核队列加载失败：后端不可达")
              }
              desc={t("这不是「复核队列为空」——这次请求没拿到待复核的建议。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
              retryLabel={t("重试")}
              onRetry={() => void propQ.refetch()}
              action={
                <>
                  <Link className="link" to="/logs">{t("查看日志 →")}</Link>
                  <Link className="link" to="/login">{t("去登录")}</Link>
                </>
              }
            />
          )}
          {overBudget && !queueFailed && (
            <div className="warnbar">
              <span>
                {t("待复核 {n} 首，当前窗口显示 {m} 条；建议先处理高风险项", {
                  n: open,
                  m: propQ.data?.limit ?? 0,
                })}
              </span>
            </div>
          )}

          {/* 「复核队列为空」只跟着队列走：后端有历史处理记录时，队列空了仍然是「队列为空」，
              不能用 handled 把它顶掉（那会让空队列看起来像「这个视图下没有项」）。 */}
          {/* #495 / #536：「已处理」页签的数据源是 /api/scrape/resolved，与队列接口无关。
              ① 队列失败不该把「已处理」的列表一起藏掉（它不依赖队列）；
              ② resolved 失败时不得显示「还没有处理记录」——那是把请求失败说成了没有记录。
              两种失败都给可重试的错误态，一如其它 11 个取数页。 */}
          {!(queueFailed && tab !== "handled") && (
            tab === "handled" && resolvedFailed ? (
              <ErrorState
                testId="review-resolved-error"
                title={
                  resolvedStatus !== null
                    ? t("已处理记录加载失败（HTTP {status}）").replace("{status}", String(resolvedStatus))
                    : t("已处理记录加载失败：后端不可达")
                }
                desc={t("这不是「还没有处理记录」——这次请求没拿到处理历史。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
                retryLabel={t("重试")}
                onRetry={() => void resolvedQ.refetch()}
                action={
                  <>
                    <Link className="link" to="/logs">{t("查看日志 →")}</Link>
                    <Link className="link" to="/login">{t("去登录")}</Link>
                  </>
                }
              />
            ) : tab === "handled" && resolvedLoading && handled.size === 0 ? (
              // 请求在途：既不是「失败」也不是「没有记录」。不说这句的话，用户会读到
              // 「还没有处理记录」，数据一到又突然冒出列表——未知被说成了「没有」。
              <div className="side-note" data-testid="review-handled-loading">
                {t("读取中…")}
              </div>
            ) : tab === "handled" && handled.size === 0 ? (
              <div className="shell-empty" data-testid="review-handled-empty">
                <div>
                  <div className="t">{t("还没有处理记录")}</div>
                  <div className="d">{t("接受或跳过后，处理过的项会出现在这里。")}</div>
                </div>
              </div>
            ) : tab !== "handled" && !queueFailed && propQ.isSuccess && open === 0 ? (
              <div className="shell-empty" data-testid="review-empty">
                <div>
                  <div className="t">{t("复核队列为空")}</div>
                  <div className="d">{t("没有待复核的建议。匹配出新的建议后，它们会出现在这里。")}</div>
                </div>
              </div>
            ) : (
            <div className="rv-table">
              <div className="rv-head">
                <span>
                  <input
                    type="checkbox"
                    data-testid="review-select-all"
                    aria-label={t("全选")}
                    checked={visibleItems.length > 0 && visibleItems.every((p) => checked.has(p.track_id))}
                    onChange={(e) =>
                      setChecked(
                        e.target.checked
                          ? new Set([...checked, ...visibleItems.map((p) => p.track_id)])
                          : new Set([...checked].filter((id) => !visibleItems.some((p) => p.track_id === id))),
                      )
                    }
                  />
                </span>
                <span>{t("曲目")}</span>
                <span>{t("原值")}</span>
                <span>{t("新值")}</span>
                <span>{t("置信度")}</span>
                <span />
              </div>
              {groups.map((g) => {
                // #864 / 父单 #1 故事 27、spec §9：组头一次给出「N 首 / M 条建议 / 最高风险」，
                // 用户不必逐行扫完就能决定「要不要一次接受整张」。
                const head = groupHeadline(g.items);
                return (
                <div className="rv-group" key={g.key}>
                  {g.items.length > 1 && (
                    <div className="rv-group-head">
                      <span className="rv-album">{g.album}</span>
                      <span className="num">{t("{n} 首", { n: g.items.length })}</span>
                      <span
                        className="num"
                        data-testid={`review-group-headline-${g.items[0]?.track_id ?? g.key}`}
                      >
                        {t("{n} 条建议", { n: head.fields })}
                        {/* 全组都没有风险数值（旧 payload）⇒ 不渲染，不留「最高风险 —」占位 */}
                        {head.topRisk !== null && ` · ${t("最高风险")} ${riskText(head.topRisk)}`}
                      </span>
                      <button
                        type="button"
                        className="mini ok"
                        data-testid={`review-group-accept-${g.items[0]?.track_id ?? g.key}`}
                        disabled={busy}
                        aria-label={t("接受整张专辑：{album}", { album: g.album })}
                        onClick={() => void acceptGroup(g.items)}
                      >
                        {t("接受整张专辑")}
                      </button>
                    </div>
                  )}
                  {g.items.map((p) => (
                    <ReviewRow
                      key={p.track_id}
                      item={p}
                      selected={selId === p.track_id}
                      checked={checked.has(p.track_id)}
                      resolved={handled.has(p.track_id)}
                      canAccept={canAcceptInline(p, {
                        readOnly,
                        busy,
                        resolved: handled.has(p.track_id),
                        hasRealChanges,
                      })}
                      onOpen={() => setSelId(p.track_id)}
                      onToggle={(on) =>
                        setChecked((s) => {
                          const next = new Set(s);
                          if (on) next.add(p.track_id);
                          else next.delete(p.track_id);
                          return next;
                        })
                      }
                      onAccept={() => void accept(p)}
                      onSkip={() => void skip(p)}
                      onRestore={() => void restoreOne(p)}
                      handled={tab === "handled" ? handled.get(p.track_id) : undefined}
                      busy={busy}
                    />
                  ))}
                </div>
                );
              })}
              {visibleItems.length === 0 && (
                <div className="shell-empty" style={{ height: 240 }}>
                  <div className="t">{t("这个视图下没有待复核的项")}</div>
                </div>
              )}
              {/* #536 第 4 条：更早的处理记录以前根本取不到（后端没有 offset）。
                  #860：待确认队列同理——只发 limit 时第 201 条以后处理不到（见上方 pendingMore）。 */}
              {tab === "handled" && resolvedMore.show && (
                <div className="rv-more">
                  <button
                    type="button"
                    className="btn btn-ghost"
                    data-testid="review-resolved-more"
                    disabled={loadingMore}
                    onClick={() => void loadMoreResolved()}
                  >
                    {loadingMore ? (
                      t("读取中…")
                    ) : (
                      <>
                        {t("加载更多")}（{resolvedMore.remaining}）
                        {/* 已加载/总数用纯数字：「还有 N 条」分不清「真还有」「加载失败」
                            和「到头了按钮没消失」。数字不需要翻译，也不新增词条。 */}
                        <span className="num" data-testid="review-resolved-count">
                          {" "}
                          {resolvedRows.length} / {resolvedMore.total ?? "—"}
                        </span>
                      </>
                    )}
                  </button>
                </div>
              )}
              {/* #860：待确认队列超过一页时继续按 offset 追加——后端 total 是全量计数，
                  `review.queue_max` 只约束**单次请求**的大小，不该变成「第 201 条以后看不到」。 */}
              {tab !== "handled" && pendingMore.show && (
                <div className="rv-more">
                  <button
                    type="button"
                    className="btn btn-ghost"
                    data-testid="review-pending-more"
                    disabled={loadingPending}
                    onClick={() => void loadMorePending()}
                  >
                    {loadingPending ? (
                      t("读取中…")
                    ) : (
                      <>
                        {t("加载更多")}（{pendingMore.remaining}）
                        <span className="num" data-testid="review-pending-count">
                          {" "}
                          {items.length} / {pendingTotal}
                        </span>
                      </>
                    )}
                  </button>
                </div>
              )}
            </div>
          ))}

          {/* 底部警告条：接受只写库，不碰文件（ADR-0001 已落地） */}
          <div className="warnbar rv-warn-bottom" data-testid="review-warning">
            <svg className="icon" viewBox="0 0 24 24">
              <path d="M12 9v4M12 17h.01M10.3 3.9 2.4 17.5A2 2 0 0 0 4.1 20.5h15.8a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z" />
            </svg>
            <span>
              {t("接受后只写入数据库，不改动音频文件。要写到文件请到下一步")}{" "}
              <Link to="/library?smart=pending_write">{t("「写入文件」")}</Link>
            </span>
          </div>
        </div>
      </AppShell>
    );
}

/* ---------- 单行 ---------- */

export function ReviewRow({
  item,
  selected,
  checked,
  resolved,
  canAccept,
  onOpen,
  onToggle,
  onAccept,
  onSkip,
  onRestore,
  handled,
  busy,
}: {
  item: ScrapeProposalItem;
  selected: boolean;
  checked: boolean;
  resolved: boolean;
  canAccept: boolean;
  onOpen: () => void;
  onToggle: (on: boolean) => void;
  onAccept: () => void;
  onSkip: () => void;
  /** 已处理页签里把「忽略」的项放回复核队列 */
  onRestore: () => void;
  /** 传了就是「已处理」页签：露出状态与恢复/回退出口，而不是接受/跳过 */
  handled?: HandledEntry;
  busy: boolean;
}) {
  // 行内只需要曲目的相对路径来兜底显示文件名：拉一次详情（队列 ≤ 预算 200，量小）
  const dq = useQuery({
    queryKey: ["track-detail", item.track_id],
    queryFn: () => tracksApi.get(item.track_id),
    retry: 0,
  });
  const track = dq.data?.track ?? null;
  const title = item.current.title || track?.title || null;
  const artist = item.current.artist || track?.artist || null;
  // 曲库铁律（R1）：没有标题就显示文件名（用户认得），绝不露内部 ID
  const fileNm = track ? track.rel_path.split(/[\\/]/).pop() ?? "" : "";
  const titleNode = title ? (
    title
  ) : fileNm ? (
    <span className="mono">{fileNm}</span>
  ) : (
    <span className="muted">{dq.isLoading ? t("读取中…") : t("未知曲目")}</span>
  );
  const changes = realChanges(item);
  const { shown, hidden } = splitFieldDiffs(changes);
  const score = pct(item.score);
  const pillCls = score === null ? "pill-none" : score >= 90 ? "pill-ok" : score >= 70 ? "pill-done" : "pill-none";
  const coverChar = (title || artist || "?").trim().charAt(0).toUpperCase() || "?";

  return (
    <div
      className={`rv-row${selected ? " sel" : ""}`}
      data-testid={`review-row-${item.track_id}`}
      onClick={onOpen}
      role="button"
      tabIndex={0}
      onKeyDown={(e) => {
        if (e.key === "Enter") onOpen();
      }}
    >
      <span>
        <input
          type="checkbox"
          data-testid={`review-row-check-${item.track_id}`}
          aria-label={t("选中这一首")}
          checked={checked}
          onClick={(e) => e.stopPropagation()}
          onChange={(e) => onToggle(e.target.checked)}
        />
      </span>
      <span>
        <div className="cell2">
          <span className="shell-cover">{coverChar}</span>
          <div className="t2">
            <div>{titleNode}</div>
            <div className="sub2">
              {artist || t("文件名")} ·{" "}
              {kindOf(item) === "conflict"
                ? t("多源冲突")
                : kindOf(item) === "script"
                  ? t("仅简繁差异")
                  : t("有改动")}
              {item.priority && <span className="rv-prio"> · {item.priority}</span>}
              {/* data-testid 是 #11 AC3 的稳定断言挂点：只加挂点，不改渲染口径 */}
              {item.risk !== undefined && (
                <span className="rv-risk num" data-testid="rv-risk-value">
                  {" · "}{t("风险")} {riskText(item.risk)}
                </span>
              )}
              {/* #850（用户故事 17）：第一名比第二名强多少要看得见。
                  旧 payload 没有 margin ⇒ 不渲染，不留占位。 */}
              {typeof item.margin === "number" && (
                <span className="rv-margin num" data-testid="rv-margin-value">
                  {" · "}{t("分差")} {item.margin.toFixed(2)}
                </span>
              )}
              {item.reason && (
                <span className="rv-reason" data-testid="rv-skip-reason"> · {reasonLabel(item.reason, t)}</span>
              )}
            </div>
          </div>
        </div>
      </span>
      <span>
        <div className="rv-col" data-testid={`review-old-${item.track_id}`}>
          {shown.length > 0 ? (
            shown.map((x) => (
              <div className="diff" key={x.field} data-field={x.field}>
                {/* #484：写盘前最后一道确认必须能看出改的是哪个字段，
                    口径与写盘确认弹窗 / 抽屉的 FIELD_LABEL 一致 */}
                <span className="rv-fld">{t(FIELD_LABEL[x.field] ?? x.field)}</span>
                <span className="old">{x.from || "—"}</span>
              </div>
            ))
          ) : (
            <div className="diff">
              <span className="muted">{t("没有需要修改的字段")}</span>
            </div>
          )}
        </div>
      </span>
      <span>
        <div className="rv-col" data-testid={`review-new-${item.track_id}`}>
          {changes.length > 0 ? (
            <>
              {shown.map((x) => (
                <div className="diff" key={x.field} data-field={x.field}>
                  <span className="new">{x.to}</span>
                  {x.source && <span className="shell-src">{x.source}</span>}
                </div>
              ))}
              {/* #661 R2：只画前 N 条 diff 时，必须说出「还有几条」——
                  否则 3 个以上字段的提案在卡片上看起来就只改了 2 处。
                  点卡片任意位置即打开右侧抽屉（整行 role=button），所以这里只放提示。 */}
              {hidden > 0 && (
                <div className="diff">
                  <span className="muted rv-more" data-testid={`review-more-${item.track_id}`}>
                    {t("另有 {n} 个字段（点开看全部）", { n: hidden })}
                  </span>
                </div>
              )}
            </>
          ) : (
            <div className="diff">
              <span className="muted">{t("没有找到匹配")}</span>
            </div>
          )}
        </div>
      </span>
      <span>
        <span className={`pill ${pillCls} num`}>{score === null ? "—" : `${score}%`}</span>
      </span>
      <span>
        {handled ? (
          // 「已处理」：状态 + 出口。忽略是可逆的（恢复），接受/写盘要走版本回退。
          <div className="rowacts">
            <span className="muted" data-testid={`review-row-resolution-${item.track_id}`}>
              {t(resolutionLabel(handled.resolution))}
            </span>
            {canRestore(handled.resolution) ? (
              <button
                className="mini ok"
                data-testid={`review-row-restore-${item.track_id}`}
                disabled={busy}
                title={t("放回复核队列，重新出现在待复核建议里")}
                onClick={(e) => {
                  e.stopPropagation();
                  onRestore();
                }}
              >
                {t("恢复")}
              </button>
            ) : (
              <Link
                className="mini"
                data-testid={`review-row-revert-${item.track_id}`}
                to={`/track/${item.track_id}`}
                title={t("已经写入标签，回退要走单曲页的版本回退")}
                onClick={(e) => e.stopPropagation()}
              >
                {t("去回退")}
              </Link>
            )}
          </div>
        ) : (
          <div className="rowacts">
            <button
              data-accept-inline
              className="mini ok"
              data-testid={`review-row-accept-${item.track_id}`}
              disabled={!canAccept}
              title={changes.length === 0 ? t("这一项没有可接受的字段建议") : undefined}
              onClick={(e) => {
                e.stopPropagation();
                onAccept();
              }}
            >
              {t("接受")}
            </button>
            <button
              className="mini skip"
              data-testid={`review-row-skip-${item.track_id}`}
              disabled={busy || resolved}
              onClick={(e) => {
                e.stopPropagation();
                onSkip();
              }}
            >
              {t("跳过")}
            </button>
          </div>
        )}
      </span>
    </div>
  );
}

/* ---------- 抽屉：选中项的逐字段对照 ---------- */

function ReviewDrawer({
  item,
  onClose,
  onAccept,
  onSkip,
  busy,
}: {
  item: ScrapeProposalItem;
  onClose: () => void;
  onAccept: () => void;
  onSkip: () => void;
  busy: boolean;
}) {
  const [tab, setTab] = useState<"fields" | "sources" | "file">("fields");
  const detailQ = useQuery({
    queryKey: ["track-detail", "drawer", item.track_id],
    queryFn: () => tracksApi.get(item.track_id),
    retry: 0,
  });
  const track = detailQ.data?.track ?? null;
  const changes = realChanges(item);
  const score = pct(item.score);
  const sources = [...new Set(changes.map((x) => x.source).filter(Boolean))] as string[];
  // #655：分差与七维 known 都是「为什么」的证据。旧记录没有它们 → 整块不出现，
  // 而不是显示一堆「未知」，那样用户会以为系统坏了（判定在 ReviewWhy 里）。
  const margin = typeof item.margin === "number" ? item.margin : null;
  const known = item.known ?? null;
  // #706 / 父单 #7 AC3：逐字段置信度（旧记录整键缺席 → null，退回掩码文案）。
  const fieldConfidence = item.field_confidence ?? null;
  // 来源数与冲突字段数从 payload 的两个出口一起算（顶层源 + conflict_alternatives）：
  // 只数顶层会把真实的两源冲突判成单来源，进而说出「没有独立来源信号」（#655 验证反例）。
  const signals = signalSummary(item);
  const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  const title = item.current.title || track?.title || t("(无标题)");

  return (
    <div className="drawer-inner" data-testid="review-drawer">
      <div className="drawer-head">
        <span className="shell-cover" style={{ width: 32, height: 32 }}>
          {(title || "?").charAt(0)}
        </span>
        <div style={{ minWidth: 0, flex: 1 }}>
          <div style={{ fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {title}
          </div>
          <div className="muted" style={{ fontSize: "var(--f-xs)" }}>
            {[item.current.artist || track?.artist, item.current.album || track?.album, track?.year]
              .filter(Boolean)
              .join(" · ")}
          </div>
        </div>
        <button className="icon-btn" title={t("关闭")} onClick={onClose}>
          <svg className="icon" viewBox="0 0 24 24">
            <path d="M6 6l12 12M18 6 6 18" />
          </svg>
        </button>
      </div>

      <div className="tabs-inline">
        <span className={`ti${tab === "fields" ? " on" : ""}`} data-testid="review-drawer-tab-fields" onClick={() => setTab("fields")}>
          {t("字段对照")}
        </span>
        <span className={`ti${tab === "sources" ? " on" : ""}`} data-testid="review-drawer-tab-sources" onClick={() => setTab("sources")}>
          {t("来源")}
        </span>
        <span className={`ti${tab === "file" ? " on" : ""}`} data-testid="review-drawer-tab-file" onClick={() => setTab("file")}>
          {t("文件")}
        </span>
      </div>

      <div className="drawer-body">
        <div className="dr-meta">
          <span className={`pill ${score !== null && score >= 90 ? "pill-ok" : score !== null && score >= 70 ? "pill-done" : "pill-none"} num`}>
            {score === null ? "—" : `${score}%`}
          </span>
          <span className="mlabel">{t("置信度")}</span>
          {sources.map((s) => (
            <span className="shell-src" key={s}>
              {s}
            </span>
          ))}
        </div>
        {/* #655 / 父单 #7 AC3「为什么」：分差与七维 known 都是生产路径上已有的信号，
            这里只做透传展示，口径照 MatchPage 的「为什么是它」，不另算一套。 */}
        <ReviewWhy
          margin={margin}
          known={known}
          fieldConfidence={fieldConfidence}
          sourceCount={signals.sourceCount}
          conflictCount={signals.conflictCount}
          t={t}
        />
        {tab === "fields" && (
          <>
            <div className="dr-delta">
              <span className="delta">
                <span className="add">+{changes.length}</span> <span className="del">−0</span>
              </span>
              <span className="muted">
                {changes.length > 0
                  ? t("{n} 个字段有变化，无字段被清空", { n: changes.length })
                  : t("这一项没有字段建议")}
              </span>
            </div>
            {changes.length > 0 ? (
              changes.map((x) => {
                const same = x.from !== null && x.from === x.to;
                return (
                  <Fragment key={x.field}>
                    <div className="shell-kv rv-kv">
                      <span className="k">{t(FIELD_LABEL[x.field] ?? x.field)}</span>
                      <span className={`v${same ? " same" : ""}`}>
                        <span className="old">{x.from || "—"}</span>
                        <span className="muted">→</span>
                        <span className="new">{x.to}</span>
                        {x.source && <span className="shell-src">{x.source}</span>}
                      </span>
                    </div>
                    {/* 多源冲突：把落选来源的值摆在字段下面，用户才能判断该不该接受 */}
                    <ConflictAlternatives
                      alternatives={conflictingAlternatives(item, x.field)}
                      field={x.field}
                      label={t("候选 / 来源")}
                    />
                  </Fragment>
                );
              })
            ) : (
              <div className="side-note">
                {t("这一项没有实质字段改动（可能只是简繁用字差异）。可以直接跳过。")}
              </div>
            )}
          </>
        )}
        {tab === "sources" && (
          <>
            {sources.length > 0 ? (
              sources.map((s) => (
                <div className="shell-kv" key={s}>
                  <span className="k">{s}</span>
                  <span className="v">
                    {t("建议来源，置信度见上方整行评分")}
                  </span>
                </div>
              ))
            ) : (
              <div className="side-note">{t("这一项没有外部来源：它来自本地规则或扫描检查。")}</div>
            )}
          </>
        )}
        {tab === "file" && (
          <div>
            <div className="shell-kv">
              <span className="k">{t("路径")}</span>
              <span className="v mono" title={track?.rel_path}>
                {track?.rel_path || "—"}
              </span>
            </div>
            <div className="shell-kv">
              <span className="k">{t("时长")}</span>
              <span className="v num">{track ? fmtDur(track.duration_sec) : "—"}</span>
            </div>
            <div className="shell-kv">
              <span className="k">{t("类型")}</span>
              <span className="v">
                {kindOf(item) === "conflict"
                  ? t("多源冲突")
                  : kindOf(item) === "script"
                    ? t("仅简繁差异")
                    : t("有改动")}
              </span>
            </div>
          </div>
        )}
      </div>

      <div className="drawer-foot">
        <div style={{ display: "flex", gap: 8 }}>
          <button className="btn btn-primary" data-testid="review-drawer-accept" style={{ flex: 1, justifyContent: "center" }} disabled={busy || changes.length === 0} onClick={onAccept}>
            {t("接受此项")}
          </button>
          <button className="btn" data-testid="review-drawer-skip" style={{ flex: 1, justifyContent: "center" }} disabled={busy} onClick={onSkip}>
            {t("跳过")}
          </button>
        </div>
        <Link className="btn" to={`/track/${item.track_id}`} style={{ justifyContent: "center", textDecoration: "none" }}>
          {t("打开单曲编辑")}
        </Link>
        <p className="side-note" style={{ margin: 0, lineHeight: 1.5 }}>
          {t("接受只写入数据库，音频文件保持不变。文件名暂不改名——改名属于下一步「写入文件」的移动操作。")}
        </p>
      </div>
    </div>
  );
}
