import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "react-router-dom";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t, useLang } from "../../i18n";
import { useLibrary } from "../../state/library";
import { ApiError, gapsApi } from "../../api/client";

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
    queryFn: () => gapsApi.items(current.id, open as Kind, 200),
    enabled: !!open,
    retry: 1,
  });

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
    no_tags: t("没有标签", lang),
    orphan_track: t("文件已失（库里有、磁盘没有）", lang),
    orphan_file: t("未入库文件（磁盘有、库里没有）", lang),
  };
  const kinds = Object.keys(KIND_LABEL) as Kind[];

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

  const items = listQ.data?.items ?? [];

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
              : t("这个库共 {n} 首；下面是各类缺口。点一张卡片看清单。", { n: total }, lang)}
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
                </button>
              );
            })}
          </div>
          )}

          {open && (
            <div className="gaps-list-wrap" data-testid="gaps-list">
              <div className="gaps-list-h">
                <span>{KIND_LABEL[open]}</span>
                <span className="num">{items.length.toLocaleString("zh-CN")}</span>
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
