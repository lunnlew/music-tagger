import { useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { t, useLang } from "../../i18n";
import { ApiError, locksApi, type LockRow } from "../../api/client";

type Scope = "all" | "library" | "dir" | "album" | "track" | "field";

/**
 * 锁列表抽屉（T74）。
 *
 * 之前锁只能在曲目页一首一首地开关，没有总览：用户不知道「我一共有多少锁、
 * 都锁在哪儿」，也没有地方批量释放。字段锁上线后更需要这个——不然锁了几个
 * 字段之后回头找不到。
 */
export function LocksDrawer({ libraryId }: { libraryId?: number }) {
  const lang = useLang();
  const nav = useNavigate();
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [scope, setScope] = useState<Scope>("all");
  const [busy, setBusy] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  // 一直查：入口上的数字要在**没打开抽屉时**也正确，
  // 否则用户看到「锁 0」会以为一把锁都没有。
  const q = useQuery({
    queryKey: ["locks", libraryId ?? "all"],
    queryFn: () => locksApi.list(libraryId),
    refetchInterval: open ? 5000 : 20000,
    retry: 0,
  });

  const items = useMemo(() => q.data?.items ?? [], [q.data]);
  const shown = useMemo(
    () => (scope === "all" ? items : items.filter((l) => l.scope === scope)),
    [items, scope],
  );

  const counts = useMemo(() => {
    const c: Record<string, number> = { library: 0, dir: 0, album: 0, track: 0, field: 0 };
    for (const l of items) c[l.scope] = (c[l.scope] ?? 0) + 1;
    return c;
  }, [items]);

  const release = async (l: LockRow) => {
    setBusy(l.id);
    setMsg(null);
    try {
      await locksApi.release(l.id, l.owner);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["locks"] });
      void qc.invalidateQueries({ queryKey: ["trackOps"] });
      setMsg(t("已释放", lang));
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? e.status === 404
            ? t("释放失败：锁不存在或持有者不匹配", lang)
            : `${t("释放失败", lang)}：HTTP ${e.status}`
          : t("释放失败：后端不可达", lang),
      );
    } finally {
      setBusy(null);
    }
  };

  /** 行标题：库 / 曲目标题 / 「标题 · 字段名」。 */
  const rowLabel = (l: LockRow) => {
    if (l.scope === "library") return `${t("整个库", lang)} #${l.target_key ?? "?"}`;
    if (l.scope === "dir") return l.target_key ?? "?";
    if (l.scope === "album") return l.target_key ?? "?";
    const title = l.track_title || `${t("曲目", lang)} #${l.track_id ?? l.target_key ?? "?"}`;
    if (l.scope === "field") {
      const field = (l.target_key ?? "").split(":").slice(1).join(":");
      return `${title} · ${field}`;
    }
    return title;
  };

  const scopeLabel = (s: string) =>
    s === "library"
      ? t("库", lang)
      : s === "dir"
        ? t("目录", lang)
        : s === "album"
          ? t("专辑", lang)
          : s === "track"
            ? t("曲目", lang)
            : t("字段", lang);

  /** ADR-0002 的三个正交维度：谁持有 / 禁止什么 / 作用在哪。 */
  const kindLabel = (k: string) =>
    k === "business"
      ? t("业务锁", lang)
      : k === "engine"
        ? t("引擎锁", lang)
        : t("自保护锁", lang);
  const effectLabel = (e: string) =>
    e === "nooverwrite"
      ? t("禁覆盖", lang)
      : e === "nomove"
        ? t("禁移动", lang)
        : e === "nosidecar"
          ? t("禁侧车", lang)
          : t("只读", lang);

  const total = items.length;

  return (
    <div className={`job-drawer locks-drawer${open ? " open" : ""}`}>
      <button className="job-pill" data-testid="locks-toggle" onClick={() => setOpen((v) => !v)} aria-expanded={open}>
        <span className={`dot${total > 0 ? " on" : ""}`} />
        {t("锁", lang)} {q.isLoading ? "…" : total}
      </button>

      {open && (
        <div className="job-panel" style={{ width: 380 }} data-testid="locks-panel">
          <div className="job-panel-head">
            <b>{t("锁管理", lang)}</b>
            <span className="spacer" />
            <button
              className="btn btn-ghost"
              style={{ height: 22, fontSize: "var(--f-xs)" }}
              onClick={() => void q.refetch()}
            >
              {t("刷新", lang)}
            </button>
          </div>

          <div style={{ display: "flex", gap: 4, padding: "0 10px 8px", flexWrap: "wrap" }}>
            {(["all", "library", "dir", "album", "track", "field"] as Scope[]).map((s) => (
              <button
                key={s}
                className={`chip${scope === s ? " active" : ""}`}
                data-testid={`locks-filter-${s}`}
                onClick={() => setScope(s)}
                style={{ fontSize: "var(--f-xs)" }}
              >
                {s === "all" ? t("全部", lang) : scopeLabel(s)}
                {s !== "all" ? ` ${counts[s] ?? 0}` : ` ${total}`}
              </button>
            ))}
          </div>

          {msg && (
            <div className="side-note" data-testid="locks-msg" style={{ padding: "0 12px 6px" }}>
              {msg}
            </div>
          )}

          {q.isLoading && <div className="side-note" style={{ padding: "0 12px 8px" }}>{t("加载中…", lang)}</div>}

          {!q.isLoading && shown.length === 0 && (
            <div className="side-note" style={{ padding: "0 12px 12px" }}>
              {scope === "all"
                ? t("还没有任何锁", lang)
                : t("这个范围下没有锁", lang)}
            </div>
          )}

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "62px 62px 1fr 42px",
              gap: 6,
              padding: "0 6px 4px",
              fontSize: "var(--f-xs)",
              color: "var(--muted)",
            }}
          >
            <span>{t("谁持有", lang)}</span>
            <span>{t("禁止什么", lang)}</span>
            <span>{t("作用在哪", lang)}</span>
            <span />
          </div>
          <div style={{ maxHeight: 300, overflow: "auto", padding: "0 6px 8px" }}>
            {shown.map((l) => (
              <div
                key={l.id}
                data-testid={`lock-row-${l.id}`}
                style={{
                  display: "grid",
                  gridTemplateColumns: "62px 62px 1fr 42px",
                  alignItems: "center",
                  gap: 6,
                  padding: "6px 6px",
                  borderBottom: "1px dashed var(--line)",
                  fontSize: "var(--f-xs)",
                }}
              >
                <span className="badge" title={l.kind} style={{ color: "var(--muted)" }}>
                  {kindLabel(l.kind)}
                </span>
                <span className="badge" title={l.effect} style={{ color: "var(--muted)" }}>
                  {effectLabel(l.effect)}
                </span>
                <button
                  className="link"
                  onClick={() => {
                    if (l.track_id) {
                      setOpen(false);
                      nav(`/track/${l.track_id}`);
                    }
                  }}
                  disabled={!l.track_id}
                  style={{
                    minWidth: 0,
                    textAlign: "left",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                    cursor: l.track_id ? "pointer" : "default",
                    border: 0,
                    background: "none",
                    font: "inherit",
                    color: "inherit",
                    padding: 0,
                  }}
                  title={`${scopeLabel(l.scope)} · ${rowLabel(l)}`}
                >
                  {scopeLabel(l.scope)} · {rowLabel(l)}
                </button>
                <button
                  className="btn btn-subtle"
                  data-testid={`lock-release-${l.id}`}
                  style={{ height: 22, fontSize: "var(--f-xs)" }}
                  disabled={busy === l.id}
                  onClick={() => void release(l)}
                >
                  {t("释放", lang)}
                </button>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
