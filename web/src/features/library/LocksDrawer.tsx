import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { t, useLang } from "../../i18n";
import { ApiError, locksApi, type LockRow } from "../../api/client";
import {
  LOCK_SCOPE_ORDER,
  countByScope,
  effectLabel,
  filterByScope,
  formatAcquiredAt,
  formatExpiresAt,
  inheritanceNote,
  kindLabel,
  scopeLabel,
  targetLabel,
  targetTrackId,
  type ScopeFilter,
} from "./lockConsole";

/**
 * 锁管理台（#492 / T74）。
 *
 * 为什么是抽屉而不是独立页面：锁是曲库这张表的一种「禁忌标注」，
 * 用户在曲库里看到「已锁定 N」时要点得开、当场解锁，跳走再回来会丢掉筛选与选中项。
 * 设计稿 `design/locks.html` 是整屏列表；这里保留它的四件事（列表 / 范围筛选 /
 * 继承规则 / 解锁），按抽屉形态重排。
 *
 * 数据口径：`/api/locks` 只返回业务锁（后端已过滤 engine/selfprotect），
 * 「谁持有」这一列因此只会出现「业务锁」——仍然照 ADR-0002 的三维模型渲染，
 * 不把维度名写死，免得以后放开可见范围时界面跟着改。
 */
export function LocksDrawer({
  libraryId,
  /** 外部要让抽屉打开时（例如左栏点「已锁定」）传 true；之后仍可手动收起 */
  openSignal,
}: {
  libraryId?: number;
  openSignal?: boolean;
}) {
  const lang = useLang();
  const nav = useNavigate();
  const qc = useQueryClient();
  const [open, setOpenState] = useState(false);
  const [scope, setScope] = useState<ScopeFilter>("all");
  const [busy, setBusy] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  // openSignal 上升沿展开一次：用户随后收起抽屉时不能被它再弹回来，
  // 但下一次再点「已锁定」（false → true 的第二次上升沿）要能重新展开。
  const [seenSignal, setSeenSignal] = useState(false);
  useEffect(() => {
    if (!openSignal) {
      setSeenSignal(false);
      return;
    }
    if (seenSignal) return;
    setSeenSignal(true);
    setOpenState(true);
  }, [openSignal, seenSignal]);

  // 一直查：入口上的数字要在**没打开抽屉时**也正确，
  // 否则用户看到「锁 0」会以为一把锁都没有。
  const q = useQuery({
    queryKey: ["locks", libraryId ?? "all"],
    queryFn: () => locksApi.list(libraryId),
    refetchInterval: open ? 5000 : 20000,
    retry: 0,
  });

  const items = useMemo(() => q.data?.items ?? [], [q.data]);
  const shown = useMemo(() => filterByScope(items, scope), [items, scope]);
  const counts = useMemo(() => countByScope(items), [items]);

  const release = async (l: LockRow) => {
    setBusy(l.id);
    setMsg(null);
    try {
      await locksApi.release(l.id, l.owner);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["locks"] });
      void qc.invalidateQueries({ queryKey: ["trackOps"] });
      void qc.invalidateQueries({ queryKey: ["counts"] });
      setMsg(t("已释放", lang));
    } catch (e) {
      // 409/404 都是「这次不能解」的真实原因，不要笼统报成网络错误：
      // 父级锁在场时后端拒绝子级解锁（继承只收紧），用户需要看到这句话。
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

  const scopeText = (s: string) => scopeLabel(s, (k) => t(k, lang));

  return (
    <div className={`job-drawer locks-drawer${open ? " open" : ""}`}>
      <button
        className="job-pill"
        data-testid="locks-toggle"
        onClick={() => setOpenState((v) => !v)}
        aria-expanded={open}
        aria-label={t("锁管理", lang)}
      >
        <span className={`dot${items.length > 0 ? " on" : ""}`} />
        {t("锁", lang)} {q.isLoading ? "…" : items.length}
      </button>

      {open && (
        <div className="job-panel" style={{ width: 420 }} data-testid="locks-panel">
          <div className="job-panel-head">
            <b>{t("锁管理", lang)}</b>
            <span className="spacer" />
            <button
              className="btn btn-ghost"
              data-testid="locks-refresh"
              style={{ height: 22, fontSize: "var(--f-xs)" }}
              onClick={() => void q.refetch()}
            >
              {t("刷新", lang)}
            </button>
          </div>

          {/* 继承规则：用户只有知道「父级锁子级解不开」才不会以为是按钮坏了 */}
          <div className="side-note" data-testid="locks-inheritance" style={{ padding: "0 12px 8px" }}>
            {inheritanceNote((k) => t(k, lang))}
          </div>

          <div style={{ display: "flex", gap: 4, padding: "0 10px 8px", flexWrap: "wrap" }}>
            {(["all", ...LOCK_SCOPE_ORDER] as ScopeFilter[]).map((s) => (
              <button
                key={s}
                className={`chip${scope === s ? " active" : ""}`}
                data-testid={`locks-filter-${s}`}
                onClick={() => setScope(s)}
                style={{ fontSize: "var(--f-xs)" }}
              >
                {s === "all" ? t("全部", lang) : scopeText(s)}
                {s === "all" ? ` ${items.length}` : ` ${counts[s] ?? 0}`}
              </button>
            ))}
          </div>

          {msg && (
            <div className="side-note" data-testid="locks-msg" style={{ padding: "0 12px 6px" }}>
              {msg}
            </div>
          )}

          {q.isLoading && <div className="side-note" style={{ padding: "0 12px 8px" }}>{t("加载中…", lang)}</div>}

          {/* #495 口径：请求失败不能说成「没有锁」——用户会以为保护还在 */}
          {q.isError && !q.isLoading && (
            <div className="side-note" data-testid="locks-error" style={{ padding: "0 12px 12px" }}>
              {t("锁列表加载失败：这不是「没有锁」，点「刷新」再试一次。", lang)}
            </div>
          )}

          {!q.isLoading && !q.isError && shown.length === 0 && (
            <div className="side-note" data-testid="locks-empty" style={{ padding: "0 12px 12px" }}>
              {scope === "all" ? t("还没有任何锁", lang) : t("这个范围下没有锁", lang)}
            </div>
          )}

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "62px 62px 1fr 96px 42px",
              gap: 6,
              padding: "0 6px 4px",
              fontSize: "var(--f-xs)",
              color: "var(--color-text-muted)",
            }}
          >
            <span>{t("谁持有", lang)}</span>
            <span>{t("禁止什么", lang)}</span>
            <span>{t("作用在哪", lang)}</span>
            <span>{t("加锁时间", lang)}</span>
            <span />
          </div>
          <div style={{ maxHeight: 300, overflow: "auto", padding: "0 6px 8px" }}>
            {shown.map((l) => {
              const trackId = targetTrackId(l);
              return (
                <div
                  key={l.id}
                  data-testid={`lock-row-${l.id}`}
                  style={{
                    display: "grid",
                    gridTemplateColumns: "62px 62px 1fr 96px 42px",
                    alignItems: "center",
                    gap: 6,
                    padding: "6px 6px",
                    borderBottom: "1px dashed var(--color-line)",
                    fontSize: "var(--f-xs)",
                  }}
                >
                  <span className="badge" title={l.kind} style={{ color: "var(--color-text-muted)" }}>
                    {kindLabel(l.kind, (k) => t(k, lang))}
                  </span>
                  <span className="badge" title={l.effect} style={{ color: "var(--color-text-muted)" }}>
                    {effectLabel(l.effect, (k) => t(k, lang))}
                  </span>
                  <button
                    className="link"
                    data-testid={`lock-target-${l.id}`}
                    onClick={() => {
                      if (trackId) {
                        setOpenState(false);
                        nav(`/track/${trackId}`);
                      }
                    }}
                    disabled={!trackId}
                    style={{
                      minWidth: 0,
                      textAlign: "left",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                      cursor: trackId ? "pointer" : "default",
                      border: 0,
                      background: "none",
                      font: "inherit",
                      color: "inherit",
                      padding: 0,
                    }}
                    title={`${scopeText(l.scope)} · ${targetLabel(l, (k) => t(k, lang))}`}
                  >
                    {scopeText(l.scope)} · {targetLabel(l, (k) => t(k, lang))}
                  </button>
                  <span
                    className="num"
                    data-testid={`lock-acquired-${l.id}`}
                    style={{ color: "var(--color-text-muted)" }}
                    title={`${t("到期", lang)}：${formatExpiresAt(l.expires_at, (k) => t(k, lang))}`}
                  >
                    {formatAcquiredAt(l.acquired_at)}
                  </span>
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
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
