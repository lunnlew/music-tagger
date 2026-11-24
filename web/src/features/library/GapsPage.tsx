import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "react-router-dom";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { Statusbar } from "../../components/Statusbar";
import { t, useLang } from "../../i18n";
import { useLibrary } from "../../state/library";
import { gapsApi } from "../../api/client";

type Kind =
  | "no_cover"
  | "no_album"
  | "no_album_artist"
  | "no_year"
  | "no_genre"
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

  const KIND_LABEL: Record<Kind, string> = {
    no_cover: t("缺封面", lang),
    no_album: t("缺专辑", lang),
    no_album_artist: t("缺专辑艺术家", lang),
    no_year: t("缺年份", lang),
    no_genre: t("缺流派", lang),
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
    <>
      <Appbar>
        <SmartBack />
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          {t("曲库缺口", lang)}
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={() => void q.refetch()}>
          {t("刷新", lang)}
        </button>
      </Appbar>

      <div className="shell shell-review" style={{ display: "block" }}>
        <main className="panel panel-solid" style={{ padding: 16 }}>
          <div className="side-note" style={{ marginBottom: 12 }}>
            {t("这个库共 {n} 首；下面是各类缺口。点击查看清单。", { n: total }, lang)}
          </div>

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fill, minmax(220px, 1fr))",
              gap: 8,
            }}
          >
            {kinds.map((k) => {
              const n = counts[k] ?? 0;
              const isOpen = open === k;
              return (
                <button
                  key={k}
                  onClick={() => setOpen(isOpen ? null : k)}
                  style={{
                    textAlign: "left",
                    padding: "10px 12px",
                    borderRadius: "var(--r-md)",
                    border: `1px solid ${isOpen ? "var(--primary)" : "var(--line)"}`,
                    background: isOpen ? "var(--tint-primary)" : "var(--field)",
                    cursor: "pointer",
                    font: "inherit",
                    color: "inherit",
                  }}
                  aria-pressed={isOpen}
                >
                  <div style={{ fontSize: 12, color: "var(--muted)" }}>{KIND_LABEL[k]}</div>
                  <div style={{ fontSize: 20, fontWeight: 600 }}>{n}</div>
                </button>
              );
            })}
          </div>

          {open && (
            <div style={{ marginTop: 16 }}>
              <div className="section-title" style={{ marginBottom: 8 }}>
                {KIND_LABEL[open]} · {items.length}
              </div>
              {listQ.isLoading && <div className="side-note">{t("加载中…", lang)}</div>}
              {!listQ.isLoading && items.length === 0 && (
                <div className="side-note">{t("这一类没有缺口", lang)}</div>
              )}
              <div style={{ maxHeight: 420, overflow: "auto" }}>
                {items.map((it) => (
                  <div
                    key={it.track_id || it.rel_path}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      padding: "6px 0",
                      borderBottom: "1px dashed var(--line)",
                    }}
                  >
                    <span style={{ flex: 1, minWidth: 0, fontSize: 12 }}>
                      <span
                        style={{
                          display: "block",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                        title={it.rel_path}
                      >
                        {it.rel_path}
                      </span>
                      {it.title && (
                        <span style={{ color: "var(--muted)" }}>{it.title}</span>
                      )}
                    </span>
                    {it.track_id > 0 && (
                      <>
                        <button
                          className="btn btn-subtle"
                          style={{ height: 22, fontSize: 12, flex: "none" }}
                          onClick={() => nav(`/track/${it.track_id}`)}
                        >
                          {t("打开", lang)}
                        </button>
                        {open === "orphan_track" && (
                          <button
                            className="btn btn-ghost"
                            style={{ height: 22, fontSize: 12, flex: "none" }}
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

          <div className="side-note" style={{ marginTop: 16 }}>
            {t(
              "「文件已失」只是标记，不会删除记录：文件可能在移动硬盘上，或挂载临时断了。",
              lang,
            )}
          </div>
        </main>
      </div>

      <Statusbar left={<>{t("缺口", lang)}</>} />
    </>
  );
}
