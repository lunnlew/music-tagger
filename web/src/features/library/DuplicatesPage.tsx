import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { EmptyState, ErrorState, Segmented } from "../../components/ui";
import { confirmDialog } from "../../components/Dialog";
import { t, useLang } from "../../i18n";
import { ApiError, duplicatesApi, fingerprintApi, tracksApi, type DuplicateGroup, type ExactGroup } from "../../api/client";
import { useReadOnly } from "./useReadOnly";
import {
  DUP_KIND_ORDER,
  baseName,
  buildBuckets,
  filterGroups,
  fingerprintLine,
  formatBytes,
  groupLabel,
  groupMembers,
  keepMember,
  pairComparison,
  reclaimableBytes,
  ignoredEntryVisible,
  canRestoreIgnored,
  parseIgnoredKey,
  type DupGroupLike,
  type DupKind,
  type DupMember,
} from "./duplicates";

/**
 * 重复文件（#491 / T39）。
 *
 * 三个口径分开说，因为它们的证据强度不同（混成一个「重复」会让用户误删翻唱）：
 *   - **确定重复**：内容指纹或文件自带 AcoustID 完全相同——同一份字节的副本；
 *   - **同一录音**：Chromaprint 距离够近——flac 与 320k mp3 也算；
 *   - **疑似重复**：只按标题+艺术家归组，翻唱/重录会混进来。
 *
 * 每个组给「建议保留」（无损优先 → 更大优先）与逐条 A/B 对照，
 * 再给两个动作：**标记为不重复**（只写偏好，不动文件）与**去回收区**。
 * 删除一律走 `/api/tracks/{id}/delete` → `.mt-trash`，30 天内可恢复；这里不做直接删除。
 */
export function DuplicatesPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const readOnly = useReadOnly();
  const [kind, setKind] = useState<DupKind>("exact");
  const [term, setTerm] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  const q = useQuery({ queryKey: ["duplicates"], queryFn: () => duplicatesApi.get(), retry: 1 });
  const failed = q.isError;
  const errorStatus = q.error instanceof ApiError ? q.error.status : null;

  const buckets = useMemo(
    () =>
      buildBuckets({
        exact: (q.data?.exact ?? []) as DupGroupLike[],
        acoustic: (q.data?.acoustic ?? []) as DupGroupLike[],
        groups: (q.data?.groups ?? []) as DupGroupLike[],
      }),
    [q.data],
  );

  const bucket = buckets.find((b) => b.kind === kind) ?? buckets[0];
  const groups = useMemo(() => filterGroups(bucket?.groups ?? [], term), [bucket, term]);
  // 选中项失效（刷新后组没了）时回落到第一组，抽屉不会空着。
  const current = groups.find((g) => g.key === selected) ?? groups[0];
  // #746：成员明细可能缺失（桌面端 web/dist 与 mt-server.exe 版本错位时服务端不发 members），
  // 差异块按「不够两条 / 同一文件 / 正常两版」分流，不要拿空数组去取 [0]/[1]。
  const pair = current ? pairComparison(current) : null;
  // #734：指纹那一行的文案由 `fingerprintLine` 出（三语可单测），组件只挂外壳。
  // 返回空串时整块不渲染 —— 「疑似重复」档没有指纹，不该出现空行。
  const fpLine = current ? fingerprintLine(kind, current, lang, t) : "";

  const KIND_LABEL: Record<DupKind, string> = {
    exact: t("确定重复", lang),
    acoustic: t("同一录音", lang),
    meta: t("疑似重复", lang),
  };
  const KIND_NOTE: Record<DupKind, string> = {
    exact: t("内容指纹或文件自带 AcoustID 完全相同——同一份字节的副本。", lang),
    acoustic: t("音频指纹距离够近——flac 与 320k mp3 也会判为同一录音。", lang),
    meta: t("只按标题+艺术家归组：翻唱、重录、现场版都可能混进来，请自己确认。", lang),
  };

  const totalGroups = buckets.reduce((n, b) => n + b.groups.length, 0);
  const totalReclaim = buckets.reduce((n, b) => n + b.reclaimable, 0);

  async function ignore(key: string) {
    setBusy(true);
    setMsg(null);
    try {
      await duplicatesApi.ignore([key]);
      setSelected(null);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["library-counts"] });
      setMsg(t("已标记为不重复：这一组不会再出现在列表里。", lang));
    } catch (e) {
      setMsg(e instanceof ApiError ? t("标记失败（HTTP {status}）", lang).replace("{status}", String(e.status)) : t("标记失败：后端不可达", lang));
    } finally {
      setBusy(false);
    }
  }

  /**
   * 撤销「不重复」（#571 第 6 条 / #573 第 3、4 项）。
   *
   * 传组键 = 只恢复那一组；不传 = 全部恢复（先把「会清空全部 N 组」说清楚再动手，
   * 因为省略参数就是清空整张忽略清单）。只清展示偏好，不碰文件与曲目。
   * 恢复后重新拉列表，用户能立刻看到那些组回来了。
   */
  async function restoreIgnored(keys?: string[]) {
    if (!keys) {
      const total = q.data?.ignored_total ?? 0;
      const ok = await confirmDialog({
        title: t("恢复全部已忽略的组", lang),
        body: t(
          "会把全部 {n} 组一次性恢复，它们会重新出现在重复列表里。只动展示偏好，不碰文件与曲目。",
          { n: String(total) },
          lang,
        ),
        okText: t("恢复全部", lang),
      });
      if (!ok) return;
    }
    setBusy(true);
    setMsg(null);
    try {
      const r = await duplicatesApi.restore(keys ?? []);
      setSelected(null);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["library-counts"] });
      setMsg(
        keys
          ? // 按后端真正删掉的条数说话：老偏好键可能指向已删掉的曲目，
            // `removed=1` 但那一组不会回到列表——不能说「它重新出现了」。
            r.removed > 0
            ? t("已恢复这一组。", lang)
            : t("这一组已经不在忽略清单里了（可能已恢复过）。", lang)
          : t("已恢复 {n} 组，重复列表已重新出现。", { n: String(r.removed) }, lang),
      );
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? t("恢复失败（HTTP {status}）", lang).replace("{status}", String(e.status))
          : t("恢复失败：后端不可达", lang),
      );
    } finally {
      setBusy(false);
    }
  }

  async function moveToTrash(g: DupGroupLike) {
    const keep = keepMember(g);
    const doomed = groupMembers(g).filter((m) => m.track_id !== keep?.track_id);
    if (doomed.length === 0) return;
    setBusy(true);
    setMsg(null);
    try {
      for (const m of doomed) await tracksApi.remove(m.track_id);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["library-counts"] });
      setMsg(
        t("已把 {n} 个副本移到回收区（30 天内可恢复）。", { n: String(doomed.length) }, lang),
      );
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? t("移动失败（HTTP {status}）", lang).replace("{status}", String(e.status))
          : t("移动失败：后端不可达", lang),
      );
    } finally {
      setBusy(false);
    }
  }

  async function rescan() {
    setBusy(true);
    setMsg(null);
    try {
      const r = await fingerprintApi.rescan();
      await q.refetch();
      setMsg(
        t("已排入 {n} 首重新计算指纹（算完后分组会自动更新）。", { n: String(r.queued) }, lang),
      );
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? t("重扫失败（HTTP {status}）", lang).replace("{status}", String(e.status))
          : t("重扫失败：后端不可达", lang),
      );
    } finally {
      setBusy(false);
    }
  }

  return (
    <AppShell
      mainClassName="plain"
      barRight={
        <div className="dup-bar-right">
          <button
            className="btn btn-ghost"
            data-testid="duplicates-refresh"
            onClick={() => void q.refetch()}
          >
            {t("重新分组", lang)}
          </button>
          {/* 验收 2 的「按指纹重扫」：没有指纹就没有「确定重复 / 同一录音」两档，
              这个按钮是这两档能不能用起来的前提，所以和「重新分组」并列放在操作行。 */}
          <button
            className="btn"
            data-testid="duplicates-rescan"
            disabled={busy}
            onClick={() => void rescan()}
          >
            {t("按指纹重扫", lang)}
          </button>
        </div>
      }
      statusLeft={<span>{t("重复文件", lang)}</span>}
      statusRight={
        <span className="num" data-testid="duplicates-summary">
          {failed
            ? "—"
            : t("共 {g} 组 · 可回收 {size}", { g: String(totalGroups), size: formatBytes(totalReclaim) }, lang)}
        </span>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("重复文件", lang)}</h1>

      {failed && (
        <ErrorState
          testId="duplicates-error"
          title={
            errorStatus !== null
              ? t("重复分组加载失败（HTTP {status}）", lang).replace("{status}", String(errorStatus))
              : t("重复分组加载失败：后端不可达", lang)
          }
          desc={t("这不是「没有重复」——这次请求没拿到数据。点「重试」再试一次；持续失败请查看日志。", lang)}
          retryLabel={t("重试", lang)}
          onRetry={() => void q.refetch()}
          action={
            <Link className="link" to="/logs">
              {t("查看日志 →", lang)}
            </Link>
          }
        />
      )}

      {!failed && q.isLoading && <div className="side-note">{t("加载中…", lang)}</div>}

      {!failed && !q.isLoading && (
        <div className="dup-console" data-testid="duplicates-console">
          <div className="dup-toolbar">
            <Segmented
              value={kind}
              onChange={(v) => {
                setKind(v);
                setSelected(null);
                setTerm("");
              }}
              options={DUP_KIND_ORDER.map((k) => ({
                value: k,
                label: `${KIND_LABEL[k]} ${buckets.find((b) => b.kind === k)?.groups.length ?? 0}`,
              }))}
            />
            <input
              className="inp dup-search"
              data-testid="duplicates-search"
              value={term}
              onChange={(e) => setTerm(e.target.value)}
              placeholder={t("搜索标题、艺术家或路径", lang)}
              aria-label={t("搜索重复组", lang)}
            />
          </div>
          <div className="side-note dup-kind-note" data-testid="duplicates-kind-note">
            {KIND_NOTE[kind]}
          </div>
          {(kind === "exact" || kind === "acoustic") && (
            <div className="side-note" data-testid="duplicates-fp-hint">
              {t("这一档靠指纹判定：指纹还没算完时这里会偏少，点右上「按指纹重扫」补齐。", lang)}
            </div>
          )}

          {/* #571 第 6 条：标记「不重复」的组被后端过滤掉了，界面必须主动说一句
              「N 组已忽略」，并给一条回头路——否则用户只能以为数据丢了。 */}
          {ignoredEntryVisible(q.data?.ignored_total) && (
            <div className="side-note dup-ignored" data-testid="duplicates-ignored" role="status">
              <span data-testid="duplicates-ignored-total">
                {t("已忽略 {n} 组", { n: String(q.data?.ignored_total ?? 0) }, lang)}
              </span>
              {" · "}
              <span>{t("标过「不重复」的组不再出现在列表里；恢复后它们会重新出现。", lang)}</span>
              {/* #573 第 3 项：后端把被忽略的组键一起给了，所以能逐组恢复。
                  只给条数时用户标错一组，只能清空全部再重标其余组。 */}
              {(q.data?.ignored_keys ?? []).length > 0 && (
                <ul className="dup-ignored-list" data-testid="duplicates-ignored-list">
                  {(q.data?.ignored_keys ?? []).map((key) => {
                    const parts = parseIgnoredKey(key);
                    const label = parts
                      ? t("{kind} · {n} 首", {
                          kind: KIND_LABEL[parts.kind as DupKind] ?? t("重复", lang),
                          n: String(parts.count),
                        }, lang)
                      : key;
                    return (
                      <li key={key} data-testid="duplicates-ignored-row" title={key}>
                        <span data-testid="duplicates-ignored-row-label">{label}</span>
                        <button
                          className="btn btn-ghost"
                          data-testid="duplicates-ignored-restore-one"
                          disabled={!canRestoreIgnored(q.data?.ignored_total, { readOnly, busy })}
                          onClick={() => void restoreIgnored([key])}
                        >
                          {t("恢复这一组", lang)}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
              <button
                className="btn btn-ghost"
                data-testid="duplicates-ignored-restore"
                disabled={!canRestoreIgnored(q.data?.ignored_total, { readOnly, busy })}
                onClick={() => void restoreIgnored()}
              >
                {t("恢复全部", lang)}
              </button>
            </div>
          )}

          {msg && (
            <div className="side-note" data-testid="duplicates-msg" role="status">
              {msg}
            </div>
          )}

          {groups.length === 0 ? (
            <div data-testid="duplicates-empty">
              <EmptyState
                title={
                  term.trim()
                    ? t("没有匹配的重复组", lang)
                    : totalGroups === 0
                      ? t("没有发现重复文件", lang)
                      : t("这一档没有重复", lang)
                }
                desc={
                  term.trim()
                    ? t("换个关键词试试，或清空搜索框。", lang)
                    : t("三档口径都没有命中：曲库里的文件各自唯一。", lang)
                }
              />
            </div>
          ) : (
            <div className="dup-body">
              <aside className="panel dup-groups" aria-label={t("重复组", lang)}>
                <div className="side-title">
                  {t("重复组", lang)} <span className="num">{groups.length}</span>
                </div>
                <div className="dup-group-list">
                  {groups.map((g) => {
                    const on = current?.key === g.key;
                    return (
                      <button
                        key={g.key}
                        type="button"
                        data-testid="dup-group-item"
                        className={`dup-group-item${on ? " on" : ""}`}
                        aria-pressed={on}
                        onClick={() => setSelected(g.key)}
                      >
                        <span className="dgi-title">{groupLabel(g)}</span>
                        <span className="dgi-meta">
                          <span className="num">{t("{n} 个版本", { n: String(g.count) }, lang)}</span>
                          <span className="num">{formatBytes(reclaimableBytes(g))}</span>
                        </span>
                      </button>
                    );
                  })}
                </div>
              </aside>

              {current && (
                <main className="panel panel-solid dup-detail" data-testid="dup-detail">
                  <div className="report-head">
                    <h2>{groupLabel(current)}</h2>
                    <div className="meta" data-testid="dup-detail-meta">
                      {t("{n} 个版本 · 合计 {size} · 可回收 {reclaim}", {
                        n: String(current.count),
                        size: formatBytes(current.total_bytes),
                        reclaim: formatBytes(reclaimableBytes(current)),
                      }, lang)}
                    </div>
                    {/* #665 选项 1：把指纹数值摆出来（父单 #571 第 5 条「组内对照（指纹）」），
                        结论式文案不变。完整值放 title，截断规则见 duplicates.ts:shortFingerprint。 */}
                    {fpLine && (
                      <div
                        className="side-note dup-fp"
                        data-testid="dup-detail-fp"
                        title={current.fpFull}
                      >
                        {fpLine}
                      </div>
                    )}
                  </div>

                  <div className="dup-group" data-testid="dup-member-list">
                    {groupMembers(current).map((m) => (
                      <MemberCard key={m.track_id} m={m} keep={keepMember(current)?.track_id === m.track_id} lang={lang} />
                    ))}
                  </div>

                  {pair && pair.kind !== "insufficient" && (
                    <div className="dup-diff" data-testid="dup-diff">
                      <div className="dup-diff-h">{t("两版差异", lang)}</div>
                      {pair.kind === "same-path" ? (
                        <div className="side-note" data-testid="dup-diff-same-path">
                          {t("两条记录指向同一个文件（{file}），不是两个副本，无需比对。", {
                            file: baseName(pair.path),
                          }, lang)}
                        </div>
                      ) : pair.rows.length === 0 ? (
                        <div className="side-note" data-testid="dup-diff-none">
                          {t("除文件本身外没有差异（标签与格式都一样）。", lang)}
                        </div>
                      ) : (
                        pair.rows.map((r) => (
                          <div className="dup-diff-row" data-testid="dup-diff-row" key={r.label}>
                            <span className="k">{r.label}</span>
                            <span className="now">{r.a}</span>
                            <span className="arrow">→</span>
                            <span className="to">{r.b}</span>
                          </div>
                        ))
                      )}
                    </div>
                  )}

                  <div className="dup-actions">
                    <button
                      className="btn"
                      data-testid="dup-ignore"
                      disabled={busy}
                      // #313 / ADR-0003：只读只拦改音频文件的写入。标记「不重复」
                      // 只写一个展示偏好键，不动文件也不动标签，所以不提前禁用。
                      // 对比下一行的「移到回收区」——那会移动文件，仍按只读禁用。
                      onClick={() => void ignore(current.key)}
                    >
                      {t("标记为不重复", lang)}
                    </button>
                    <button
                      className="btn btn-primary"
                      data-testid="dup-trash"
                      disabled={busy || readOnly || groupMembers(current).length < 2}
                      title={readOnly ? t("当前为只读模式", lang) : undefined}
                      onClick={() => void moveToTrash(current)}
                    >
                      {t("其余 {n} 个移到回收区", { n: String(Math.max(groupMembers(current).length - 1, 0)) }, lang)}
                    </button>
                    <span className="side-note">{t("删除先到回收区，30 天内可整批恢复。", lang)}</span>
                  </div>
                </main>
              )}
            </div>
          )}
        </div>
      )}
    </AppShell>
  );
}

function MemberCard({ m, keep, lang }: { m: DupMember; keep: boolean; lang: ReturnType<typeof useLang> }) {
  return (
    <div className={`dup-card${keep ? " on" : ""}`} data-testid="dup-member">
      <div className="h">
        <span>
          {keep ? t("建议保留", lang) : t("副本", lang)}
          {m.lossless ? ` · ${t("无损", lang)}` : ""}
        </span>
        <span className="num" title={m.rel_path}>
          {baseName(m.rel_path)}
        </span>
      </div>
      <div className="t">{m.title || "—"}</div>
      <div className="spec">
        <span>{t("格式", lang)}</span>
        <b>{m.format ? m.format.toUpperCase() : "—"}</b>
      </div>
      <div className="spec">
        <span>{t("大小", lang)}</span>
        <b className="num">{formatBytes(m.file_size)}</b>
      </div>
      <div className="spec">
        <span>{t("路径", lang)}</span>
        <b className="dup-path" title={m.rel_path}>
          {m.rel_path}
        </b>
      </div>
    </div>
  );
}

export type { DuplicateGroup, ExactGroup };
