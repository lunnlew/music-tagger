import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { SmartBack } from "../../components/SmartBack";
import { ErrorState } from "../../components/ui";
import { t, useLang } from "../../i18n";
import { ApiError, api, tracksApi, type TrackTagsDto, type VersionDto } from "../../api/client";
import { timelineOrigin, versionOrigin } from "./versionOrigin";
import { timelineChangeSummary } from "./timelineChanged";
import {
  HISTORY_PAGE_SIZE,
  appendTimelinePage,
  historyMoreHint,
  historyNextOffset,
} from "./timelinePaging";

const FIELDS: [keyof TrackTagsDto, string][] = [
  ["title", "标题"],
  ["artist", "艺术家"],
  ["album", "专辑"],
  ["album_artist", "专辑艺术家"],
  ["year", "年份"],
  ["track_no", "轨号"],
  ["genre", "流派"],
  ["composer", "作曲"],
];

const fmtTs = (sec: number) => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

const fmtShort = (sec: number) => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

const val = (v: unknown) => (v == null || v === "" ? "—" : String(v));

/** 全库写入时间线的一行（`GET /api/versions`，见 `routes/history.rs`）。 */
interface TimelineRow {
  version_id: number;
  track_id: number;
  created_at: number;
  title: string | null;
  artist: string | null;
  /** 写入来源码（scrape / batch / revert:N …）；老数据为 null。 */
  actor: string | null;
  reason: string | null;
  /** 相对同一曲目上一版变化的字段 key（#984）；老后端不返回时为 undefined。 */
  changed?: string[];
  /** 该曲目没有更早的版本（首版，#984）；老后端不返回时为 undefined。 */
  baseline?: boolean;
}

/** 写入来源 → pill（见 `versionOrigin.ts`：映射与兜底词都在那里，可单独断言）。 */
function originPill(
  v: VersionDto,
  lang: ReturnType<typeof useLang>,
): { text: string; tone: string } {
  return versionOrigin(v.decision?.origin, (key, vars) => t(key, vars, lang));
}

/** 历史版本（保留 /history 路由与逻辑）：
 *  左＝该曲目的版本链（倒序）；右＝选中版本的变更明细（旧值/新值）+ 回退二次确认。
 *  TODO(V2): 设计稿是全库版本时间线（198 条）；后端只有单曲版本链
 *  （tracksApi.versions(trackId)），要出全库列表需要新的全局版本接口。 */
export function HistoryPage() {
  const lang = useLang();
  const [sp] = useSearchParams();
  const trackId = Number(sp.get("track") ?? 0) || 0;
  const live = trackId > 0;
  const qc = useQueryClient();
  const nav = useNavigate();

  // 全库写入时间线（#875）：没有 ?track= 时的默认视图，与单曲版本链互斥。
  // 接口只读、按版本 id 倒序；`retry` 与版本链一致，失败时界面给错误态而不是空状态。
  // #939：以前只取一次 200 条（后端 MAX_LIMIT），再早的写入没有任何出口；
  // 现在第一页仍是 200 条，之后按 `offset = 已加载行数` 一页页往更早翻。
  const timelineQ = useQuery({
    queryKey: ["versions-timeline"],
    queryFn: () =>
      api<{ items: TimelineRow[]; total: number }>(
        `/api/versions?limit=${HISTORY_PAGE_SIZE}`,
      ),
    enabled: !live,
    retry: 1,
  });
  const timeline = timelineQ.data;
  // #939：追加页与第一页分开存。第一页重取（切到单曲视图再回来 / 手动刷新）时追加页作废，
  // 否则拿旧游标取新一页，翻出来的记录与页面对不上。
  const [timelineMore, setTimelineMore] = useState<TimelineRow[][]>([]);
  const [timelineLoadingMore, setTimelineLoadingMore] = useState(false);
  const timelineLoadingMoreRef = useRef(false);
  useEffect(() => {
    setTimelineMore([]);
  }, [timelineQ.dataUpdatedAt]);
  const timelineRows = useMemo(
    () => appendTimelinePage<TimelineRow>(timeline?.items ?? [], timelineMore.flat()),
    [timeline, timelineMore],
  );
  /** 已取回的条数（含追加页）—— offset 游标按它算，不按去重后的行数。 */
  const timelineLoaded =
    (timeline?.items.length ?? 0) + timelineMore.reduce((n, p) => n + p.length, 0);
  const timelineMoreState = historyMoreHint({
    loaded: timelineLoaded,
    total: timeline?.total,
    loadingMore: timelineLoadingMore,
  });
  /**
   * 「加载更多」：`offset = 已加载行数`，把更早的记录追加到列表末尾（#939）。
   *
   * 用 ref 兜连点：`setTimelineLoadingMore` 是异步的，同一 tick 里两次点击都会读到旧值，
   * 于是同一个 offset 被请求两次。
   */
  const loadMoreTimeline = async () => {
    if (timelineLoadingMoreRef.current) return;
    timelineLoadingMoreRef.current = true;
    setTimelineLoadingMore(true);
    try {
      const next = await api<{ items: TimelineRow[]; total: number }>(
        `/api/versions?limit=${HISTORY_PAGE_SIZE}&offset=${historyNextOffset(timelineLoaded)}`,
      );
      setTimelineMore((prev) => [...prev, next.items]);
    } catch {
      // 失败保持现状：按钮还在，用户可再点；已显示的条目不清空
    } finally {
      timelineLoadingMoreRef.current = false;
      setTimelineLoadingMore(false);
    }
  };
  const timelineFailed = timelineQ.isError;
  const timelineErrorStatus = timelineQ.error instanceof ApiError ? timelineQ.error.status : null;

  const q = useQuery({
    queryKey: ["versions", trackId],
    queryFn: () => tracksApi.versions(trackId),
    enabled: live,
    retry: 1,
  });
  const info = useQuery({
    queryKey: ["track", trackId],
    queryFn: () => tracksApi.get(trackId),
    enabled: live,
    retry: 1,
  });

  const items = useMemo(() => q.data?.items ?? [], [q.data]);
  // #495：版本链请求失败时，勾选原先只给一条 warnbar，正文还挂着「这首曲目还没有版本记录」，
  // 顶部计数写「共 0 条记录」——都与「确实没有版本」分不开。
  const failed = q.isError;
  const errorStatus = q.error instanceof ApiError ? q.error.status : null;
  const [selId, setSelId] = useState<number | null>(null);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  // 默认选中最新一条（当前版本）；点列表里任意一条可切换
  const chosen = items.find((v) => v.id === selId) ?? items[0] ?? null;
  const current = items[0];
  const chosenIdx = chosen ? items.indexOf(chosen) : -1;
  // 「旧值」取它上一版（时间更早的一条）的标签
  const older = chosenIdx >= 0 ? items[chosenIdx + 1] : undefined;
  const isCurrent = chosen != null && chosen.id === current?.id;

  const changed = useMemo(() => {
    if (!live || !chosen || !older) return [];
    return FIELDS.filter(([k]) => val(chosen.tags[k]) !== val(older.tags[k]));
  }, [live, chosen, older]);

  const armRevert = (v: VersionDto) => {
    setSelId(v.id);
    setConfirmOpen(v.id !== current?.id);
  };

  const revert = async () => {
    if (!live || !chosen) return;
    try {
      const r = await tracksApi.revert(trackId, chosen.id);
      setMsg(
        r.outcome === "noop"
          ? t("无变化（文件已是该版本内容）", lang)
          : t("已回退到 {ts} 的状态；这次回退已记为新版本", { ts: fmtTs(chosen.created_at) }, lang),
      );
      setConfirmOpen(false);
      setSelId(null);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["track", trackId] });
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("回退失败", lang)}：HTTP ${e.status}` : `${t("回退失败", lang)}：${t("后端不可达", lang)}`);
    }
  };

  const groupName = info.data?.track.rel_path ?? `#${trackId}`;
  const trackTitle = info.data?.track.title ?? info.data?.tags?.title ?? null;

  return (
    <AppShell
      barRight={
        // #975：从单曲页点「历史」进来时带着 state.from=/track/N，返回要回到那首单曲；
        // 直接打开 /history 时退回曲库。别再写死 /library。
        <SmartBack />
      }
      statusLeft={
        <>
          <span>
            {live && current ? t("已选版本 {ts}", { ts: fmtShort((chosen ?? current).created_at) }, lang) : t("未选择曲目", lang)}
          </span>
          <span className="sep" />
          <span>{t("回退只写数据库，不改动音频文件", lang)}</span>
        </>
      }
      statusRight={
        <Link className="link" to="/library">
          {t("去曲库 →", lang)}
        </Link>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("历史版本", lang)}</h1>
      {/* 顶部：一行说明 + 范围 */}
      <div className="ops">
        <span className="label">{t("历史版本", lang)}</span>
        <span className="muted" style={{ fontSize: "var(--f-sm)" }}>
          {t("每次写入都会生成一条版本记录，可以回到任意一个历史状态", lang)}
        </span>
        <span className="spacer" />
        <span className="range">
          {live ? (
            <>
              {t("共", lang)} <b data-testid="history-count">{failed ? "—" : items.length.toLocaleString()}</b> {t("条记录 ·", lang)}{" "}
              <b className="truncate" style={{ maxWidth: 200 }}>
                {trackTitle ?? groupName}
              </b>
            </>
          ) : timeline ? (
            <>
              {t("共", lang)} <b data-testid="history-timeline-count">{timeline.total.toLocaleString()}</b>{" "}
              {t("条记录 ·", lang)} {t("全库", lang)}
            </>
          ) : (
            t("从曲库选一首曲目后，这里显示它的版本链", lang)
          )}
        </span>
      </div>

      {live && items.length > 0 ? (
        <div className="s6-body">
          {msg && <div className="warnbar" data-testid="history-msg">{msg}</div>}
          <div className="s6-cols hi-cols">
            {/* 左：版本列表（倒序，选中高亮） */}
            <aside className="vlist">
              <div className="rail-title">{t("版本记录 · 按时间倒序", lang)}</div>
              {items.map((v) => {
                const pill = originPill(v, lang);
                return (
                  <button
                    key={v.id}
                    type="button"
                    className={`vitem${chosen?.id === v.id ? " on" : ""}`}
                    data-testid={`history-version-${v.id}`}
                    onClick={() => {
                      setSelId(v.id);
                      setConfirmOpen(false);
                    }}
                  >
                    <div className="vtop">
                      <span className="vt num">{fmtShort(v.created_at)}</span>
                      <span className={`pill ${pill.tone}`}>{pill.text}</span>
                    </div>
                    <div className="vsub">
                      {v.id === current?.id
                        ? t("当前版本", lang)
                        : t("影响 {n} 个文件", { n: 1 }, lang)}
                    </div>
                    <div className="vacts">
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelId(v.id);
                          setConfirmOpen(false);
                        }}
                      >
                        {t("对比", lang)}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        data-testid={`history-revert-${v.id}`}
                        disabled={v.id === current?.id}
                        onClick={(e) => {
                          e.stopPropagation();
                          armRevert(v);
                        }}
                      >
                        {t("回退", lang)}
                      </button>
                    </div>
                  </button>
                );
              })}
            </aside>

            {/* 右：该版本的变更明细 + 回退二次确认 */}
            <section className="hi-detail">
              {chosen ? (
                <>
                  <div className="dhead">
                    <div style={{ minWidth: 0 }}>
                      <div className="dt">
                        <span className="num">{fmtShort(chosen.created_at)}</span> · {originPill(chosen, lang).text}
                        {chosen.id === current?.id ? ` · ${t("当前版本", lang)}` : ""}
                      </div>
                      <div className="dm">
                        {t("写入于 {ts} · 影响 {n} 个文件 · 之后的修改已记为新版本", { ts: fmtTs(chosen.created_at), n: 1 }, lang)}
                      </div>
                    </div>
                    <span className="spacer" />
                    <button
                      type="button"
                      className="btn"
                      data-testid="history-compare-current"
                      onClick={() => {
                        if (current) {
                          setSelId(current.id);
                          setConfirmOpen(false);
                        }
                      }}
                      disabled={isCurrent}
                    >
                      {t("对比当前状态", lang)}
                    </button>
                    <button
                      type="button"
                      className="btn btn-danger"
                      onClick={() => setConfirmOpen(true)}
                      disabled={isCurrent}
                    >
                      {t("回退到此版本", lang)}
                    </button>
                  </div>

                  {isCurrent ? (
                    <div className="dnote">
                      {t("这是当前状态。选中更早的版本可以看到它与上一版之间的差异，并可以回退。", lang)}
                    </div>
                  ) : changed.length === 0 ? (
                    <div className="dnote">{t("这个版本与它上一版之间没有字段差异。", lang)}</div>
                  ) : (
                    <>
                      <table className="hcmp" data-testid="history-diff">
                        <thead>
                          <tr>
                            <th style={{ width: 130 }}>{t("字段", lang)}</th>
                            <th style={{ width: "38%" }}>{t("旧值", lang)}</th>
                            <th>{t("新值", lang)}</th>
                          </tr>
                        </thead>
                        <tbody>
                          <tr className="grp">
                            <td colSpan={3} title={groupName}>
                              {groupName}
                            </td>
                          </tr>
                          {changed.map(([k, label]) => (
                            <tr key={k}>
                              <td className="fld">{t(label, lang)}</td>
                              <td className="old">{val(older?.tags[k])}</td>
                              <td className="new">{val(chosen.tags[k])}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                      <p className="dnote">
                        {t("本次共改动 {n} 个文件；字段未变化的行已省略。", { n: 1 }, lang)}
                      </p>
                    </>
                  )}

                  {/* 回退二次确认（危险；不用浏览器 confirm） */}
                  {confirmOpen && (
                    <div className="hi-confirm" data-testid="history-confirm-panel">
                      <svg className="icon" viewBox="0 0 24 24">
                        <path d="M12 4 2.5 20h19L12 4Z" />
                        <path d="M12 10v4m0 3v.5" />
                      </svg>
                      <div className="ctxt">
                        <div className="ct">
                          {t("回退会把 {n} 个文件恢复到 {ts} 的状态，之后的修改会记为新版本（不会丢失）。", { n: 1, ts: fmtTs(chosen.created_at) }, lang)}
                        </div>
                        <div className="cs">
                          {t("当前状态会先存成一条版本记录，随时可以再回退回来；回退不会删除任何文件。", lang)}
                        </div>
                      </div>
                      <span className="spacer" />
                      <div className="acts">
                        <button type="button" className="btn" data-testid="history-cancel" onClick={() => setConfirmOpen(false)}>
                          {t("取消", lang)}
                        </button>
                        <button type="button" className="btn btn-danger" data-testid="history-confirm" onClick={() => void revert()} disabled={!chosen}>
                          {t("确认回退", lang)}
                        </button>
                      </div>
                    </div>
                  )}
                </>
              ) : (
                <div className="dnote">{t("在左边选中一个版本查看它的变更明细。", lang)}</div>
              )}
            </section>
          </div>
        </div>
      ) : (
        <div className="s6-body">
          {msg && <div className="warnbar" data-testid="history-msg">{msg}</div>}
          {failed && (
            <ErrorState
              testId="history-error"
              title={
                errorStatus !== null
                  ? t("版本链加载失败（HTTP {status}）", lang).replace("{status}", String(errorStatus))
                  : t("版本链加载失败：后端不可达", lang)
              }
              desc={t("这不是「这首曲目还没有版本记录」——这次请求没拿到版本链。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。", lang)}
              retryLabel={t("重试", lang)}
              onRetry={() => void q.refetch()}
              action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
            />
          )}
          {!live && timelineFailed && (
            <ErrorState
              testId="history-timeline-error"
              title={
                timelineErrorStatus !== null
                  ? t("全库写入记录加载失败（HTTP {status}）", lang).replace("{status}", String(timelineErrorStatus))
                  : t("全库写入记录加载失败：后端不可达", lang)
              }
              desc={t("这不是「还没有版本记录」——这次请求没拿到全库写入记录。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。", lang)}
              retryLabel={t("重试", lang)}
              onRetry={() => void timelineQ.refetch()}
              action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
            />
          )}
          {!live && !timelineFailed && timelineRows.length > 0 && (
            <div className="s6-cols">
              {/* 全库最近写入（#875）：设计稿是「共 198 条记录」的全库时间线；
                  点一条进该曲目的版本链（沿用上面的单曲视图），不在这一屏做批量回退。 */}
              <aside className="vlist" data-testid="history-timeline">
                <div className="rail-title">{t("全库最近写入", lang)}</div>
                {timelineRows.map((r) => {
                  // 来源码在 `reason` 里；`actor` 只会是 user/policy/import（见 timelineOrigin）。
                  const pill = timelineOrigin(r.actor, r.reason, (k, vars) => t(k, vars, lang));
                  // #984：这次写入改了哪些字段（首版 / 无变化 / 改动 N 项）。
                  const change = timelineChangeSummary(r.changed, r.baseline, (k, vars) => t(k, vars, lang));
                  return (
                    <button
                      key={r.version_id}
                      type="button"
                      className="vitem"
                      data-testid={`history-timeline-row-${r.version_id}`}
                      onClick={() => nav(`/history?track=${r.track_id}`)}
                    >
                      <div className="vtop">
                        <span className="vt num">{fmtShort(r.created_at)}</span>
                        <span className={`pill ${pill.tone}`}>{pill.text}</span>
                      </div>
                      <div className="vsub truncate">
                        {r.title ?? `#${r.track_id}`}
                        {r.artist ? ` · ${r.artist}` : ""}
                      </div>
                      <div className="vsub truncate muted" data-testid={`history-timeline-change-${r.version_id}`}>
                        {change.text}
                      </div>
                      <div className="vacts">
                        <span className="link">{t("查看版本链 →", lang)}</span>
                      </div>
                    </button>
                  );
                })}
                {/* 计数是全库总数、列表只取最近 200 条（后端上限）：对不上时明说，不能让用户以为都在这儿。 */}
                {timeline && timeline.total > timelineRows.length && (
                  <div className="side-note" data-testid="history-timeline-truncated">
                    {t("共 {total} 条记录，这里只显示最近 {n} 条", { total: timeline.total, n: timelineRows.length }, lang)}
                  </div>
                )}
                {/* #939：上面那句说了「只显示最近 N 条」，以前没有下一步；现在给出口，
                    否则「共 N 条」只是个对不上的数字，更早的写入在界面上永远看不到。 */}
                {timelineMoreState.show && (
                  <div
                    className="side-note"
                    data-testid="history-timeline-more"
                    style={{ marginTop: 8 }}
                  >
                    <span className="num">
                      {t(
                        "已显示 {n} / 共 {m} 条",
                        {
                          n: timelineLoaded.toLocaleString("zh-CN"),
                          m: (timeline?.total ?? 0).toLocaleString("zh-CN"),
                        },
                        lang,
                      )}
                    </span>{" "}
                    <button
                      className="btn btn-ghost btn-sm"
                      data-testid="history-timeline-load-more"
                      disabled={timelineLoadingMore}
                      onClick={() => void loadMoreTimeline()}
                    >
                      {t("加载更多", lang)}（{timelineMoreState.remaining.toLocaleString("zh-CN")}）
                    </button>
                  </div>
                )}
              </aside>
            </div>
          )}
          {!failed && !timelineFailed && !(!live && timelineRows.length > 0) && (live || timeline !== undefined) && (
          <div className="s6-cols">
            <div className="shell-empty" data-testid="history-empty">
              <svg className="teachico" viewBox="0 0 120 120" width="96" height="96" fill="none">
                <circle cx="60" cy="60" r="46" fill="var(--color-surface-2)" stroke="var(--color-line)" strokeWidth="2" />
                <g
                  transform="translate(30 30) scale(2.5)"
                  fill="none"
                  stroke="var(--color-primary)"
                  strokeWidth="1.3"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <path d="M12 5V1L7 6l5 5V7c3.31 0 6 2.69 6 6s-2.69 6-6 6-6-2.69-6-6H4c0 4.42 3.58 8 8 8s8-3.58 8-8-3.58-8-8-8" />
                  <path d="M11 10v4l3.5 1.7" />
                </g>
              </svg>
              <div className="t">{live ? t("这首曲目还没有版本记录", lang) : t("从曲库打开一首曲目再查看历史版本", lang)}</div>
              <div className="d">
                {t("每次写入（匹配、批量、手动编辑、回退）都会在这里留下一条记录；回退不会丢数据。", lang)}
              </div>
              <div>
                <Link className="btn btn-primary" to="/library">
                  {t("去曲库选一首", lang)}
                </Link>
              </div>
            </div>
          </div>
          )}
        </div>
      )}
    </AppShell>
  );
}
