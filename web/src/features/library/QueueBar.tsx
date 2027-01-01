import { useEffect, useMemo, useState } from "react";
import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { t } from "../../i18n";
import { TERM_SUGGESTION_REVIEW } from "../../i18n/terms";
import { ApiError, scrapeApi, tracksApi } from "../../api/client";
import { useReadOnly } from "./useReadOnly";
import { riskText } from "../review/riskText";
import { reasonLabel } from "../review/reasonLabel";
import { acceptSucceeded } from "../review/acceptTargets";
import { mergeProposalPages, nextQueueOffset } from "./queuePaging";
import { FIELD_LABEL } from "./fieldLabels";

/**
 * 队列条：筛选到「待复核」时浮在表格上方，键盘处理一条接一条。
 * ↑↓ 切换 · ⏎ 接受并前进 · I 忽略并前进
 */
export function QueueBar() {
  const qc = useQueryClient();
  const [idx, setIdx] = useState(0);
  const [msg, setMsg] = useState<string | null>(null);

  // 队列原来一次拉 200 条就没了：第 201 条起既不能接受也不能忽略，
  // 而侧栏显示的是真实待确认数。现在按 offset 分页，显示「已加载 N / 总数」（#1020）。
  const PAGE = 100;
  const q = useInfiniteQuery({
    queryKey: ["scrape-proposals", "queue"],
    queryFn: ({ pageParam }) => scrapeApi.proposals({ limit: PAGE, offset: pageParam }),
    initialPageParam: 0,
    getNextPageParam: (last) => nextQueueOffset(last),
    retry: 0,
  });
  const pages = q.data?.pages ?? [];
  const items = useMemo(() => mergeProposalPages(pages), [pages]);
  const total = pages[0]?.total ?? items.length;
  const cur = items[idx] ?? null;
  const readOnly = useReadOnly();
  // 默认不改简繁用字：MusicBrainz 多为繁体，整库照改会把简体标签全变成繁体
  const realChanges = (cur?.proposals ?? []).filter((p) => !p.script_only);
  const scriptOnlyCount = (cur?.proposals.length ?? 0) - realChanges.length;

  // 翻页/接受后列表会变短；索引越界时回到最后一条，避免队列条空着。
  useEffect(() => {
    if (idx >= items.length) setIdx(Math.max(0, items.length - 1));
  }, [idx, items.length]);

  // 整队交后台：不把上万条 ID 塞进请求体，服务端按 status 自己挑
  const acceptAllInBackground = async () => {
    try {
      const r = await scrapeApi.applyAll();
      setMsg(
        r.queued === 0
          ? t("没有待复核的建议")
          : `已入队 ${r.queued} 首，后台执行中（进度见任务中心）`,
      );
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `入队失败：HTTP ${e.status}` : "入队失败：后端不可达");
    }
  };

  const advance = () => {
    setIdx((i) => (i + 1 < items.length ? i + 1 : Math.max(0, items.length - 1)));
  };

  const refresh = () => {
    void q.refetch();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
    void qc.invalidateQueries({ queryKey: ["counts"] });
  };

  const accept = async () => {
    if (!cur) return;
    // 先写入，成功才标记已处理：写入失败却 dismiss，会让建议静默消失
    let res: Awaited<ReturnType<typeof tracksApi.patch>> | null = null;
    try {
      res =
        realChanges.length > 0
          ? await tracksApi.patch({
              track_id: cur.track_id,
              changes: realChanges.map((p) => ({ field: p.field, from: p.from, to: p.to })),
              source: { kind: "User" },
              request_id: `queue-${cur.track_id}-${Date.now()}`,
              // 迭代 11 / P1-2：与复核页/全部接受同一道写入门控；置信度以库里提案 score 为准
              // （后端权威，防绕过），这里带上仅作兜底。
              confidence: cur.score ?? null,
              // 写入来源（#498 验收 3）：历史页显示「从哪个动作来的」，不是一律「手动编辑」
              origin: "review",
            })
          : null;
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}（建议已保留）` : "写入失败：后端不可达（建议已保留）");
      return;
    }
    // #1018：被字段锁/引擎锁/分级拦下时后端返回 outcome=skipped（或部分写入但仍有
    // 门控码拦下的字段），不能继续标记已接受，建议保留在队列。
    if (!acceptSucceeded(res)) {
      const why = (res?.skipped ?? [])
        .map((s) => `${s.field}: ${reasonLabel(s.reason, t)}`)
        .join("；");
      setMsg(why ? `${t("写入被拦下，建议已保留")}：${why}` : t("写入被拦下，建议已保留"));
      return;
    }
    try {
      await scrapeApi.markAccepted(cur.track_id);
      setMsg(
        scriptOnlyCount > 0
          ? `${t("已接受 {n} 个字段（尚未写入文件）", { n: realChanges.length })} · ${t("跳过简繁差异 {n} 项", { n: scriptOnlyCount })}，${t("下一条")}`
          : `${t("已接受 {n} 个字段（尚未写入文件）", { n: realChanges.length })}，${t("下一条")}`,
      );
      advance();
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    }
  };

  const ignore = async () => {
    if (!cur) return;
    try {
      // 「忽略」是「用户不要这条建议」，语义是 dismissed，不改任何标签
      await scrapeApi.dismiss(cur.track_id);
      setMsg("已忽略，下一条");
      advance();
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `忽略失败：HTTP ${e.status}` : "忽略失败：后端不可达");
    }
  };

  // 键盘流：只在队列条可见时生效
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA") return;
      if (e.key === "ArrowDown" || e.key === "j") {
        e.preventDefault();
        setIdx((i) => Math.min(i + 1, Math.max(0, items.length - 1)));
      } else if (e.key === "ArrowUp" || e.key === "k") {
        e.preventDefault();
        setIdx((i) => Math.max(0, i - 1));
      } else if (e.key === "Enter") {
        e.preventDefault();
        void accept();
      } else if (e.key === "i" || e.key === "I") {
        e.preventDefault();
        void ignore();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  if (q.isPending) {
    return (
      <div className="queue-bar">
        <span className="queue-empty">{t("加载中…")}</span>
      </div>
    );
  }

  if (items.length === 0) {
    return (
      <div className="queue-bar">
        <span className="queue-empty">{t("没有待复核的建议")}</span>
      </div>
    );
  }

  return (
    <div className="queue-bar">
      <div className="queue-head">
        <b>
          {t(TERM_SUGGESTION_REVIEW)} {idx + 1} / {items.length}
        </b>
        {total > items.length && (
          <button
            className="btn btn-ghost"
            disabled={q.isFetchingNextPage}
            onClick={() => void q.fetchNextPage()}
          >
            {q.isFetchingNextPage
              ? t("加载中…")
              : `${t("加载更多")}（${total - items.length}）`}
          </button>
        )}
        <span className="queue-sub">
          {t("已加载 {n} / {m}", { n: items.length, m: total })}
        </span>
        <span className="queue-hint">↑↓ 切换 · ⏎ 接受并前进 · I 忽略</span>
        <span className="spacer" />
        {cur.priority && (
          <span
            className={"conf-badge" + (cur.priority === "P0" ? " danger" : "")}
            title={t("优先级：P0 最急（置信度低还要覆盖已有值）")}
          >
            {cur.priority}
          </span>
        )}
        {cur.score !== null && <span className="conf-badge">{(cur.score * 100).toFixed(0)}%</span>}
        {cur.risk !== undefined && (
          // data-testid 是 #11 AC3 的稳定断言挂点：只加挂点，不改渲染口径
          <span className="conf-badge" data-testid="queue-risk-value">{t("风险")} {riskText(cur.risk)}</span>
        )}
      </div>
      {cur && (
        <div className="queue-body">
          <div className="queue-track">
            #{cur.track_id} {cur.current.title || t("(无标题)")}
            <span className="queue-sub"> · {cur.current.artist || t("(无艺术家)")}</span>
            {cur.reason && (
              <span className="queue-sub" data-testid="review-queue-skip-reason">
                {" · "}
                {reasonLabel(cur.reason, t)}
              </span>
            )}
          </div>
          <div className="diff-list" style={{ padding: 0 }}>
            {cur.proposals.map((p) => (
              <div className="diff-row" key={p.field}>
                <span className="diff-k">{t(FIELD_LABEL[p.field] ?? p.field)}</span>
                <span className="diff-now">{p.from || "—"}</span>
                <span className="diff-arrow">→</span>
                <span className="diff-to">{p.to}</span>
              </div>
            ))}
          </div>
        </div>
      )}
      <div className="queue-actions">
        <button
          className="btn btn-primary"
          onClick={() => void accept()}
        >
          {t("接受 ⏎")}
        </button>
        <button className="btn btn-ghost" onClick={() => void ignore()}>
          {t("忽略 I")}
        </button>
        <button
          className="btn btn-ghost"
          title={t("整队交给后台任务逐首写入，可在任务中心暂停或取消")}
          onClick={() => void acceptAllInBackground()}
        >
          {t("全部接受（后台）")}
        </button>
        {readOnly && !msg && (
          <span className="queue-msg">{t("只读模式：接受会写库、不会写文件")}</span>
        )}
        {scriptOnlyCount > 0 && !msg && !readOnly && (
          <span className="queue-msg">{scriptOnlyCount} 项仅简繁差异，默认跳过</span>
        )}
        {total > items.length && !msg && (
          <span className="queue-msg">
            {t("已加载 {n} / {total} 条待复核", { n: items.length, total })}
          </span>
        )}
        {msg && <span className="queue-msg">{msg}</span>}
      </div>
    </div>
  );
}
