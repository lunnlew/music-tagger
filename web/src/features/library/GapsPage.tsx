import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "react-router-dom";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t, useLang } from "../../i18n";
import { useLibrary } from "../../state/library";
import { ApiError, gapsApi } from "../../api/client";
import { GAPS_PAGE_SIZE, appendGapPage, gapsMoreHint, gapsNextOffset } from "../../lib/gapsList";

type GapItem = { track_id: number; rel_path: string; title: string | null; kind: string };

type Kind =
  | "no_cover"
  | "no_album"
  | "no_album_artist"
  | "no_artist"
  | "no_year"
  | "no_genre"
  | "no_track_no"
  | "no_disc_no"
  | "no_duration"
  | "no_lyricist"
  | "no_composer"
  | "no_language"
  | "no_label"
  | "no_bpm"
  | "no_isrc"
  | "no_barcode"
  | "no_title"
  | "no_tags"
  | "orphan_track"
  | "orphan_file";

/**
 * 曲库缺口（SPEC-lib-integrity / T80）。
 *
 * 回答一个很实际的问题：**我的库现在缺什么**。
 * 之前只有「多少首 / 多少专辑」这类计数，没有缺口视角，用户只能自己翻。
 */
export function GapsPage() {
  const lang = useLang();
  const nav = useNavigate();
  const qc = useQueryClient();
  const { current } = useLibrary();
  const [open, setOpen] = useState<Kind | null>(null);
  const [busy, setBusy] = useState<number | null>(null);

  const q = useQuery({
    queryKey: ["gaps", current.id],
    queryFn: () => gapsApi.counts(current.id),
    retry: 1,
  });
  const listQ = useQuery({
    queryKey: ["gaps", current.id, open],
    queryFn: () => gapsApi.items(current.id, open as Kind, GAPS_PAGE_SIZE),
    enabled: !!open,
    retry: 1,
  });
  // #913：清单以前只取第一页 200 条就没了（头部显示的还是已加载条数）。真实库上万条的缺口
  // 后面的曲目在界面上永远看不到，也没有任何提示。现在按 offset 追加下一页。
  const [morePages, setMorePages] = useState<GapItem[][]>([]);
  const [loadingMore, setLoadingMore] = useState(false);
  const loadingMoreRef = useRef(false);
  // 第一页变了（切分类 / 刷新 / 标记文件已失后重取）⇒ 追加页作废，否则 offset 会错位。
  useEffect(() => {
    setMorePages([]);
  }, [listQ.dataUpdatedAt]);

  const counts = q.data?.counts ?? {};
  const total = q.data?.total ?? 0;
  // #495：统计取不到时，这张卡片网格原先全是「0 首」，读起来就是「这个库没有缺口」。
  const failed = q.isError;
  const errorStatus = q.error instanceof ApiError ? q.error.status : null;
  const listFailed = listQ.isError;
  const listErrorStatus = listQ.error instanceof ApiError ? listQ.error.status : null;

  const KIND_LABEL: Record<Kind, string> = {
    no_cover: t("缺封面", lang),
    no_album: t("缺专辑", lang),
    no_album_artist: t("缺专辑艺术家", lang),
    no_artist: t("缺艺术家", lang),
    no_year: t("缺年份", lang),
    no_genre: t("缺流派", lang),
    no_track_no: t("缺曲序", lang),
    no_disc_no: t("缺碟号", lang),
    no_duration: t("缺时长", lang),
    no_lyricist: t("缺作词", lang),
    no_composer: t("缺编曲", lang),
    no_language: t("缺语言", lang),
    no_label: t("缺厂牌", lang),
    no_bpm: t("缺 BPM", lang),
    no_isrc: t("缺 ISRC", lang),
    no_barcode: t("缺条码", lang),
    no_title: t("缺标题", lang),
    no_tags: t("没有标签", lang),
    orphan_track: t("文件已失（库里有、磁盘没有）", lang),
    orphan_file: t("未入库文件（磁盘有、库里没有）", lang),
  };
  const kinds = Object.keys(KIND_LABEL) as Kind[];
  // #1029：缺口页以前把 20 类都列成「系统知道但没补」，用户以为点一下都会自动补。
  // 只有这些类别有自动来源；其余明确标「仅手动」。
  const AUTO_FILLABLE = new Set<Kind>([
    "no_cover",
    "no_album",
    "no_artist",
    "no_title",
    "no_year",
    "no_genre",
    "no_track_no",
    "no_disc_no",
    "no_label",
  ]);

  const markMissing = async (trackId: number) => {
    setBusy(trackId);
    try {
      await gapsApi.markMissing(trackId);
      await listQ.refetch();
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } finally {
      setBusy(null);
    }
  };

  /**
   * 「加载更多」：按 `offset = 已加载行数` 取下一页并追加（#913）。
   *
   * 用 ref 兜连点：`setLoadingMore` 是异步的，同一 tick 里两次点击都会读到旧的
   * `loadingMore=false`，于是同一个 offset 会被请求两次。
   */
  const loadMore = async () => {
    if (!open || loadingMoreRef.current) return;
    loadingMoreRef.current = true;
    setLoadingMore(true);
    try {
      const next = await gapsApi.items(current.id, open, GAPS_PAGE_SIZE, gapsNextOffset(loaded));
      setMorePages((prev) => [...prev, next.items]);
    } catch {
      // 失败保持现状：按钮还在，用户可再点；已显示的条目不清空
    } finally {
      loadingMoreRef.current = false;
      setLoadingMore(false);
    }
  };

  const items = useMemo(
    () => appendGapPage<GapItem>(listQ.data?.items ?? [], morePages.flat()),
    [listQ.data, morePages],
  );
  /** 已取回的条数（含追加页）——offset 游标按它算，不按去重后的 `items.length`。 */
  const loaded = (listQ.data?.items.length ?? 0) + morePages.reduce((n, p) => n + p.length, 0);
  /** 这一类缺口的真实总数（卡片上那个数字），不是已加载条数。 */
  const openTotal = open ? counts[open] : undefined;
  const more = gapsMoreHint({ loaded, total: openTotal, loadingMore });

  return (
    <AppShell
      mainClassName="plain"
      barRight={
        <button className="btn btn-ghost" data-testid="gaps-refresh" onClick={() => void q.refetch()}>
          {t("刷新", lang)}
        </button>
      }
      statusLeft={<span>{t("缺口", lang)}</span>}
    >

      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("缺口", lang)}</h1>
      <div className="gaps-body">
        <main className={`panel panel-solid gaps-main${open ? "" : " gaps-main-center"}`}>
          <div className="gaps-intro">
            {failed
              ? t("缺口统计没取到——下面的数字不是「没有缺口」。", lang)
              : t(
                  "这个库共 {n} 首；下面是各类缺口。点一张卡片看清单。标「可自动补」的类别有自动来源，「仅手动」的没有。",
                  { n: total },
                  lang,
                )}
          </div>

          {failed && (
            <ErrorState
              testId="gaps-error"
              title={
                errorStatus !== null
                  ? t("缺口统计加载失败（HTTP {status}）").replace("{status}", String(errorStatus))
                  : t("缺口统计加载失败：后端不可达")
              }
              desc={t("这不是「没有缺口」——这次请求没拿到数据。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
              retryLabel={t("重试")}
              onRetry={() => void q.refetch()}
              action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
            />
          )}

          {!failed && (
          <div className="gaps-grid">
            {kinds.map((k) => {
              const n = counts[k] ?? 0;
              const isOpen = open === k;
              return (
                <button
                  key={k}
                  data-testid={`gap-card-${k}`}
                  className={`gap-card${isOpen ? " on" : ""}${n === 0 ? " zero" : ""}`}
                  onClick={() => setOpen(isOpen ? null : k)}
                  aria-pressed={isOpen}
                >
                  <span className="gc-top">
                    <span className="gc-label">{KIND_LABEL[k]}</span>
                    <svg className="gc-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
                      <path d="m9 6 6 6-6 6" />
                    </svg>
                  </span>
                  <span className="gc-n num" data-testid={`gap-count-${k}`}>{n.toLocaleString("zh-CN")}</span>
                  <span className="gc-unit">{t("首", lang)}</span>
                  <span className={`gc-mode${AUTO_FILLABLE.has(k) ? " auto" : ""}`}>
                    {AUTO_FILLABLE.has(k) ? t("可自动补", lang) : t("仅手动", lang)}
                  </span>
                </button>
              );
            })}
          </div>
          )}

          {open && (
            <div className="gaps-list-wrap" data-testid="gaps-list">
              <div className="gaps-list-h">
                <span>{KIND_LABEL[open]}</span>
                {/* #913：同时给出「已显示」与「共」——只显示已加载条数时，用户以为这一类就这么多。 */}
                <span className="num" data-testid="gaps-list-progress">
                  {openTotal === undefined
                    ? items.length.toLocaleString("zh-CN")
                    : t(
                        "已显示 {n} / 共 {m} 条",
                        { n: loaded.toLocaleString("zh-CN"), m: openTotal.toLocaleString("zh-CN") },
                        lang,
                      )}
                </span>
              </div>
              {listQ.isLoading && <div className="side-note">{t("加载中…", lang)}</div>}
              {!listQ.isLoading && listFailed && (
                <div className="side-note" data-testid="gaps-list-error">
                  {listErrorStatus !== null
                    ? t("清单加载失败（HTTP {status}）", lang).replace("{status}", String(listErrorStatus))
                    : t("清单加载失败：后端不可达", lang)}
                  {" "}
                  <button className="btn btn-ghost btn-sm" data-testid="gaps-list-retry" onClick={() => void listQ.refetch()}>
                    {t("重试", lang)}
                  </button>
                </div>
              )}
              {!listQ.isLoading && !listFailed && items.length === 0 && (
                <div className="side-note" data-testid="gaps-empty">{t("这一类没有缺口", lang)}</div>
              )}
              <div className="gaps-list">
                {items.map((it) => (
                  <div className="gap-item" data-testid="gap-item" key={it.track_id || it.rel_path}>
                    <span className="gi-path" title={it.rel_path}>
                      <span className="gi-p">{it.rel_path}</span>
                      {it.title && <span className="gi-t">{it.title}</span>}
                    </span>
                    {it.track_id > 0 && (
                      <>
                        <button className="btn btn-subtle btn-sm" data-testid={`gap-open-${it.track_id}`} onClick={() => nav(`/track/${it.track_id}`)}>
                          {t("打开", lang)}
                        </button>
                        {open === "orphan_track" && (
                          <button
                            className="btn btn-ghost btn-sm"
                            data-testid={`gap-mark-missing-${it.track_id}`}
                            disabled={busy === it.track_id}
                            onClick={() => void markMissing(it.track_id)}
                          >
                            {t("标记文件已失", lang)}
                          </button>
                        )}
                      </>
                    )}
                  </div>
                ))}
              </div>

              {more.show && (
                <div className="side-note" style={{ marginTop: 8 }}>
                  <button
                    className="btn btn-ghost btn-sm"
                    data-testid="gaps-load-more"
                    disabled={loadingMore}
                    onClick={() => void loadMore()}
                  >
                    {t("加载更多", lang)}（{more.remaining.toLocaleString("zh-CN")}）
                  </button>
                </div>
              )}

              {open === "orphan_file" && items.length > 0 && (
                <div className="side-note" style={{ marginTop: 8 }}>
                  {t(
                    "这些文件在磁盘上但不在库里。重新扫描本库就会把它们收进来（不会自动执行）。",
                    lang,
                  )}{" "}
                  <Link className="link" to="/settings-library">
                    {t("去库设置扫描", lang)}
                  </Link>
                </div>
              )}
            </div>
          )}

          <div className="side-note gaps-note">
            {t(
              "「文件已失」只是标记，不会删除记录：文件可能在移动硬盘上，或挂载临时断了。",
              lang,
            )}
          </div>
        </main>
      </div>
    </AppShell>
  );
}
