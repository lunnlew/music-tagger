import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { t } from "../../i18n";
import {
  ApiError,
  reviewApi,
  scrapeApi,
  tracksApi,
  type ReviewItem,
  type ScrapeProposalItem,
} from "../../api/client";
import { useReadOnly } from "../library/useReadOnly";

/**
 * 复核确认页（S4a，照 design/redesign/review.html）。
 *
 * 数据：reviewApi（评审队列：歧义/低置信/编码/外部修改）为主体，
 * scrapeApi.proposals（按曲目聚合的 旧值→新值 建议）做逐字段对照。
 * 接受 = 写入数据库补丁 + 标记建议已应用 + 评审项记 done；**不碰音频文件**（D2）。
 */

/** 评审项 kind 的用户话术（后端是英文标识，界面不露出） */
const KIND_LABEL: Record<string, string> = {
  ambiguous: "候选歧义",
  low_score: "低置信度",
  encoding: "编码问题",
  external: "文件被外部修改",
};

const FIELD_LABEL: Record<string, string> = {
  title: "标题",
  artist: "艺术家",
  album: "专辑",
  year: "年份",
  track_no: "曲序",
  disc_no: "碟号",
  genre: "流派",
};

const fmt = (n: number) => n.toLocaleString("zh-CN");
const pct = (s: number | null | undefined) =>
  s === null || s === undefined ? null : Math.round(s * 100);
/** 简繁用字差异默认不改（MusicBrainz 多为繁体，照改会把简体标签全变繁体） */
const realChanges = (p: ScrapeProposalItem) => p.proposals.filter((x) => !x.script_only);

type Tab = "all" | "proposals" | "conflict" | "nomatch" | "handled";

export function ReviewPage() {
  const qc = useQueryClient();
  const readOnly = useReadOnly();
  const [tab, setTab] = useState<Tab>("all");
  const [highFirst, setHighFirst] = useState(false);
  const [checked, setChecked] = useState<Set<number>>(() => new Set());
  const [selId, setSelId] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  // 本次会话已处理的项：「已处理」tab 与底栏计数用它（后端没有已处理列表接口）
  // TODO(V2): 后端提供 resolved 列表后改走真实接口
  const [handled, setHandled] = useState<Map<number, { item: ReviewItem; how: "done" | "dismissed" }>>(
    () => new Map(),
  );

  const revQ = useQuery({ queryKey: ["review"], queryFn: () => reviewApi.get(), retry: 0 });
  const open = revQ.data?.open ?? 0;
  const budget = revQ.data?.budget ?? 0;
  const overBudget = revQ.data?.over_budget ?? false;
  const items = useMemo(() => revQ.data?.items ?? [], [revQ.data]);

  // 建议（旧值→新值）按曲目聚合，跟评审队列按 track_id 对上
  const propQ = useQuery({
    queryKey: ["scrape-proposals", "review-page"],
    queryFn: () => scrapeApi.proposals({ limit: 500 }),
    retry: 0,
  });
  const propMap = useMemo(
    () => new Map((propQ.data?.items ?? []).map((p) => [p.track_id, p])),
    [propQ.data],
  );

  const refresh = () => {
    void revQ.refetch();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
    void qc.invalidateQueries({ queryKey: ["counts"] });
  };

  /** 接受一项：先写库（有建议时），成功才把评审项记 done —— 失败不能让建议消失 */
  const acceptOne = async (it: ReviewItem) => {
    const p = propMap.get(it.track_id);
    if (p && realChanges(p).length > 0) {
      await tracksApi.patch({
        track_id: p.track_id,
        changes: realChanges(p).map((x) => ({ field: x.field, from: x.from, to: x.to })),
        source: { kind: "User" },
        request_id: `review-${it.id}-${Date.now()}`,
        // 手动接受：不走分级自动化，置信度不适用
        confidence: null,
      });
      await scrapeApi.markApplied(p.track_id);
    }
    await reviewApi.resolve(it.id, "done");
  };

  /** 跳过一项：这条结论用户不要 → dismissed，不改任何标签 */
  const skipOne = async (it: ReviewItem) => {
    await reviewApi.resolve(it.id, "dismissed");
  };

  const markHandled = (it: ReviewItem, how: "done" | "dismissed") => {
    setHandled((m) => new Map(m).set(it.id, { item: it, how }));
  };

  const accept = async (it: ReviewItem) => {
    try {
      await acceptOne(it);
      markHandled(it, "done");
      setMsg(`${t("已接受")}：${t("只写入数据库，音频文件不变")}`);
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("写入失败")}：HTTP ${e.status}` : `${t("写入失败")}：${t("后端不可达")}`);
    }
  };

  const skip = async (it: ReviewItem) => {
    try {
      await skipOne(it);
      markHandled(it, "dismissed");
      setMsg(t("已跳过，这条建议不再打扰"));
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("操作失败")}：HTTP ${e.status}` : `${t("操作失败")}：${t("后端不可达")}`);
    }
  };

  /** 批量接受：写标签走后台任务（scrape/apply-all），评审项逐条记 done */
  const acceptAll = async () => {
    const target = targetItems();
    if (target.length === 0) return;
    setBusy(true);
    setMsg(t("正在接受…"));
    try {
      const withTags = target.filter((it) => {
        const p = propMap.get(it.track_id);
        return p && realChanges(p).length > 0;
      });
      if (withTags.length > 0) {
        // 一次入队交给后台逐首写入，比前端循环发几百个补丁请求稳
        const r = await scrapeApi.applyAll();
        if (r.queued === 0) setMsg(t("没有需要写入的建议，直接处理评审项"));
      }
      let ok = 0;
      for (const it of target) {
        try {
          await reviewApi.resolve(it.id, "done");
          markHandled(it, "done");
          ok += 1;
        } catch {
          // 单条失败不中断整批
        }
      }
      setMsg(
        `${t("已接受 {n} 项", { n: ok })}` +
          (withTags.length > 0 ? ` · ${t("标签写入在后台进行，进度见任务中心")}` : ""),
      );
      refresh();
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("写入失败")}：HTTP ${e.status}` : `${t("写入失败")}：${t("后端不可达")}`);
    } finally {
      setBusy(false);
    }
  };

  const skipAll = async () => {
    const target = targetItems();
    if (target.length === 0) return;
    setBusy(true);
    setMsg(t("正在跳过…"));
    let ok = 0;
    for (const it of target) {
      try {
        await skipOne(it);
        markHandled(it, "dismissed");
        ok += 1;
      } catch {
        // 单条失败不中断整批
      }
    }
    setMsg(t("已跳过 {n} 项", { n: ok }));
    setBusy(false);
    refresh();
  };

  /** 只接受高置信度（≥90%）：逐首写入（数量少，不用后台任务） */
  const acceptHigh = async () => {
    const target = targetItems().filter((it) => {
      const s = pct(propMap.get(it.track_id)?.score);
      return s !== null && s >= 90;
    });
    if (target.length === 0) {
      setMsg(t("当前队列里没有置信度 ≥90% 的项"));
      return;
    }
    setBusy(true);
    setMsg(t("正在接受高置信度的 {n} 项…", { n: target.length }));
    let ok = 0;
    let fail = 0;
    for (const it of target) {
      try {
        await acceptOne(it);
        markHandled(it, "done");
        ok += 1;
      } catch {
        fail += 1;
      }
    }
    setMsg(
      t("已接受 {n} 项", { n: ok }) + (fail > 0 ? ` · ${t("{n} 项失败，建议已保留", { n: fail })}` : ""),
    );
    setBusy(false);
    refresh();
  };

  /** 批量条的作用范围：勾选了就作用于勾选的，否则作用于当前 tab 的全部 */
  const visibleItems = useMemo(() => {
    let list = items;
    if (tab === "proposals") list = list.filter((it) => propMap.has(it.track_id));
    else if (tab === "conflict") list = list.filter((it) => it.kind === "ambiguous");
    else if (tab === "nomatch") list = list.filter((it) => !propMap.has(it.track_id));
    else if (tab === "handled") list = [...handled.values()].map((h) => h.item);
    if (highFirst && tab !== "handled") {
      list = [...list].sort((a, b) => {
        const sa = pct(propMap.get(a.track_id)?.score) ?? -1;
        const sb = pct(propMap.get(b.track_id)?.score) ?? -1;
        return sb - sa;
      });
    }
    return list;
    // handled 是 Map，内容变化时 items 引用不变 —— 显式依赖 handled
  }, [items, tab, propMap, highFirst, handled]);

  const targetItems = () =>
    checked.size > 0 ? visibleItems.filter((it) => checked.has(it.id)) : visibleItems;

  const selItem = visibleItems.find((it) => it.id === selId) ?? null;

  const drawer =
    selItem && tab !== "handled" ? (
      <ReviewDrawer
        item={selItem}
        prop={propMap.get(selItem.track_id) ?? null}
        onClose={() => setSelId(null)}
        onAccept={() => void accept(selItem)}
        onSkip={() => void skip(selItem)}
        busy={busy}
        readOnly={readOnly}
      />
    ) : null;

  const tabDef: { key: Tab; label: string; count: number }[] = [
    { key: "all", label: "全部", count: items.length },
    { key: "proposals", label: "有建议值", count: items.filter((it) => propMap.has(it.track_id)).length },
    { key: "conflict", label: "多源冲突", count: items.filter((it) => it.kind === "ambiguous").length },
    { key: "nomatch", label: "没有匹配", count: items.filter((it) => !propMap.has(it.track_id)).length },
    { key: "handled", label: "已处理", count: handled.size },
  ];

  const acceptedCount = [...handled.values()].filter((h) => h.how === "done").length;
  const skippedCount = handled.size - acceptedCount;

  return (
    <AppShell
      drawer={drawer}
      statusLeft={
        <>
          <span>
            {t("复核队列")} <span className="num">{fmt(open)}</span> {t("首")}
          </span>
          <span>
            {t("已接受")} <span className="num">{fmt(acceptedCount)}</span>
          </span>
          <span>
            {t("已跳过")} <span className="num">{fmt(skippedCount)}</span>
          </span>
          {msg && <span className="truncate">{msg}</span>}
        </>
      }
      statusRight={
        <Link to="/jobs">{t("任务中心 →")}</Link>
      }
    >
      {/* 视图 tabs：复核队列的另一种看法 */}
        <div className="viewtabs">
          <div className="tabs">
            {tabDef.map((d) => (
              <button
                key={d.key}
                className={`vtab${tab === d.key ? " on" : ""}`}
                onClick={() => setTab(d.key)}
              >
                {t(d.label)}
                <span className="n num">{fmt(d.count)}</span>
              </button>
            ))}
          </div>
          <button className="btn btn-ghost" onClick={() => setHighFirst((v) => !v)}>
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
              disabled={busy || readOnly || targetItems().length === 0}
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
            <button className="btn" disabled={busy || targetItems().length === 0} onClick={() => void skipAll()}>
              {t("全部跳过")}
            </button>
            <button className="btn" disabled={busy || readOnly || targetItems().length === 0} onClick={() => void acceptHigh()}>
              {t("只接受高置信度")}
            </button>
          </div>
          <span className="hint">{t("删除线=原值 · 加粗=新值")}</span>
          <span className="sel">
            <span className="range">
              {t("已选")} <b>{fmt(checked.size)}</b> {t("首")} / {t("共")} <b>{fmt(open)}</b>
            </span>
          </span>
        </div>

        <div className="rv-body">
          {revQ.isError && (
            <div className="warnbar">
              <span>
                {t("未登录或后端不可达")} ·{" "}
                <Link to="/login">{t("去登录")}</Link>
              </span>
            </div>
          )}
          {overBudget && !revQ.isError && (
            <div className="warnbar">
              <span>
                {t("待复核 {n} 首，超过本批预算 {m}，自动化已暂停等待人工确认", {
                  n: open,
                  m: budget,
                })}
              </span>
            </div>
          )}

          {revQ.isSuccess && open === 0 && handled.size === 0 ? (
            <div className="shell-empty">
              <div>
                <div className="t">{t("复核队列为空")}</div>
                <div className="d">{t("所有建议都已处理。匹配新的曲目后，需要确认的建议会出现在这里。")}</div>
              </div>
            </div>
          ) : tab === "handled" && handled.size === 0 ? (
            <div className="shell-empty">
              <div>
                <div className="t">{t("本次会话还没有处理记录")}</div>
                <div className="d">{t("接受或跳过后，处理过的项会出现在这里。")}</div>
              </div>
            </div>
          ) : (
            <div className="rv-table">
              <div className="rv-head">
                <span>
                  <input
                    type="checkbox"
                    aria-label={t("全选")}
                    checked={visibleItems.length > 0 && visibleItems.every((it) => checked.has(it.id))}
                    onChange={(e) =>
                      setChecked(
                        e.target.checked
                          ? new Set([...checked, ...visibleItems.map((it) => it.id)])
                          : new Set([...checked].filter((id) => !visibleItems.some((it) => it.id === id))),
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
              {visibleItems.map((it) => (
                <ReviewRow
                  key={it.id}
                  item={it}
                  prop={propMap.get(it.track_id) ?? null}
                  selected={selId === it.id}
                  checked={checked.has(it.id)}
                  resolved={handled.has(it.id)}
                  onOpen={() => setSelId(it.id)}
                  onToggle={(on) =>
                    setChecked((s) => {
                      const next = new Set(s);
                      if (on) next.add(it.id);
                      else next.delete(it.id);
                      return next;
                    })
                  }
                  onAccept={() => void accept(it)}
                  onSkip={() => void skip(it)}
                  busy={busy}
                />
              ))}
              {visibleItems.length === 0 && (
                <div className="shell-empty" style={{ height: 240 }}>
                  <div className="t">{t("这个视图下没有待复核的项")}</div>
                </div>
              )}
            </div>
          )}

          {/* 底部警告条：只写库、不碰文件（D2） */}
          <div className="warnbar rv-warn-bottom">
            <svg className="icon" viewBox="0 0 24 24">
              <path d="M12 9v4M12 17h.01M10.3 3.9 2.4 17.5A2 2 0 0 0 4.1 20.5h15.8a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z" />
            </svg>
            <span>
              {t("接受后只写入数据库，不改动音频文件。要写到文件请到下一步")}{" "}
              <Link to="/organize">{t("「写入文件」")}</Link>
              {t("（整理归档）。")}
            </span>
          </div>
        </div>
      </AppShell>
    );
}

/* ---------- 单行 ---------- */

function ReviewRow({
  item,
  prop,
  selected,
  checked,
  resolved,
  onOpen,
  onToggle,
  onAccept,
  onSkip,
  busy,
}: {
  item: ReviewItem;
  prop: ScrapeProposalItem | null;
  selected: boolean;
  checked: boolean;
  resolved: boolean;
  onOpen: () => void;
  onToggle: (on: boolean) => void;
  onAccept: () => void;
  onSkip: () => void;
  busy: boolean;
}) {
  // 评审项没有建议时拿不到曲目名：这一行自己拉一次详情（队列 ≤ 预算 200，量小）
  const dq = useQuery({
    queryKey: ["track-detail", item.track_id],
    queryFn: () => tracksApi.get(item.track_id),
    enabled: prop === null,
    retry: 0,
  });
  const track = dq.data?.track ?? null;
  const title = prop?.current.title || track?.title || null;
  const artist = prop?.current.artist || track?.artist || null;
  // 曲库铁律（R1）：没有标题就显示文件名（用户认得），绝不露内部 ID
  const fileNm = track ? track.rel_path.split(/[\\/]/).pop() ?? "" : "";
  const titleNode = title ? (
    title
  ) : fileNm ? (
    <span className="mono">{fileNm}</span>
  ) : (
    <span className="muted">{dq.isLoading ? t("读取中…") : t("未知曲目")}</span>
  );
  const changes = prop ? realChanges(prop) : [];
  const shown = changes.slice(0, 2);
  const score = pct(prop?.score);
  const pillCls = score === null ? "pill-none" : score >= 90 ? "pill-ok" : score >= 70 ? "pill-done" : "pill-none";
  const coverChar = (title || artist || item.reason || "?").trim().charAt(0).toUpperCase() || "?";

  return (
    <div
      className={`rv-row${selected ? " sel" : ""}`}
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
              {artist || t("文件名")} · {t(KIND_LABEL[item.kind] ?? item.kind)}
            </div>
          </div>
        </div>
      </span>
      <span>
        <div className="rv-col">
          {shown.length > 0 ? (
            shown.map((x) => (
              <div className="diff" key={x.field}>
                <span className="old">{x.from || "—"}</span>
              </div>
            ))
          ) : (
            <div className="diff">
              <span className="muted">{item.reason || "—"}</span>
            </div>
          )}
        </div>
      </span>
      <span>
        <div className="rv-col">
          {changes.length > 0 ? (
            changes.slice(0, 2).map((x) => (
              <div className="diff" key={x.field}>
                <span className="new">{x.to}</span>
                {x.source && <span className="shell-src">{x.source}</span>}
              </div>
            ))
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
        <div className="rowacts">
          <button
            className="mini ok"
            disabled={busy || resolved || changes.length === 0 || score === null}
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
            disabled={busy || resolved}
            onClick={(e) => {
              e.stopPropagation();
              onSkip();
            }}
          >
            {t("跳过")}
          </button>
        </div>
      </span>
    </div>
  );
}

/* ---------- 抽屉：选中项的逐字段对照 ---------- */

function ReviewDrawer({
  item,
  prop,
  onClose,
  onAccept,
  onSkip,
  busy,
  readOnly,
}: {
  item: ReviewItem;
  prop: ScrapeProposalItem | null;
  onClose: () => void;
  onAccept: () => void;
  onSkip: () => void;
  busy: boolean;
  readOnly: boolean;
}) {
  const [tab, setTab] = useState<"fields" | "sources" | "file">("fields");
  const detailQ = useQuery({
    queryKey: ["track-detail", "drawer", item.track_id],
    queryFn: () => tracksApi.get(item.track_id),
    retry: 0,
  });
  const track = detailQ.data?.track ?? null;
  const changes = prop ? realChanges(prop) : [];
  const score = pct(prop?.score);
  const sources = [...new Set(changes.map((x) => x.source).filter(Boolean))] as string[];
  const fmtDur = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  const title = prop?.current.title || track?.title || t("(无标题)");

  return (
    <div className="drawer-inner">
      <div className="drawer-head">
        <span className="shell-cover" style={{ width: 32, height: 32 }}>
          {(title || "?").charAt(0)}
        </span>
        <div style={{ minWidth: 0, flex: 1 }}>
          <div style={{ fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {title}
          </div>
          <div className="muted" style={{ fontSize: "var(--f-xs)" }}>
            {[prop?.current.artist || track?.artist, prop?.current.album || track?.album, track?.year]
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
        <span className={`ti${tab === "fields" ? " on" : ""}`} onClick={() => setTab("fields")}>
          {t("字段对照")}
        </span>
        <span className={`ti${tab === "sources" ? " on" : ""}`} onClick={() => setTab("sources")}>
          {t("来源")}
        </span>
        <span className={`ti${tab === "file" ? " on" : ""}`} onClick={() => setTab("file")}>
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
                  <div className="shell-kv rv-kv" key={x.field}>
                    <span className="k">{t(FIELD_LABEL[x.field] ?? x.field)}</span>
                    <span className={`v${same ? " same" : ""}`}>
                      <span className="old">{x.from || "—"}</span>
                      <span className="muted">→</span>
                      <span className="new">{x.to}</span>
                      {x.source && <span className="shell-src">{x.source}</span>}
                    </span>
                  </div>
                );
              })
            ) : (
              <div className="side-note">
                {t("这一项来自流程检查（{kind}），不附带字段建议。处理方式：确认后跳过或接受记录。",
                  { kind: t(KIND_LABEL[item.kind] ?? item.kind) })}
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
                {t(KIND_LABEL[item.kind] ?? item.kind)}
                {item.reason ? ` · ${item.reason}` : ""}
              </span>
            </div>
          </div>
        )}
      </div>

      <div className="drawer-foot">
        <div style={{ display: "flex", gap: 8 }}>
          <button className="btn btn-primary" style={{ flex: 1, justifyContent: "center" }} disabled={busy || readOnly || changes.length === 0} onClick={onAccept}>
            {t("接受此项")}
          </button>
          <button className="btn" style={{ flex: 1, justifyContent: "center" }} disabled={busy} onClick={onSkip}>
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
