import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t, useLang } from "../../i18n";
import { ApiError, trashApi } from "../../api/client";
import { confirmDialog } from "../../components/Dialog";

const fmtDT = (ts: number) => {
  const d = new Date(ts * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

const fmtBytes = (n: number) => {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
};

const daysLeft = (expires: number) => Math.max(Math.ceil((expires - Date.now() / 1000) / 86400), 0);

/** 按删除时间分桶：全部 / 今天 / 7 天内 / 30 天内（设计稿 trash.html）。 */
const buckets = [
  { key: "all", label: "全部" },
  { key: "today", label: "今天" },
  { key: "7d", label: "7 天内" },
  { key: "30d", label: "30 天内" },
] as const;
type BucketKey = (typeof buckets)[number]["key"];

function inBucket(key: BucketKey, deletedAt: number | undefined): boolean {
  if (key === "all") return true;
  if (!deletedAt) return key === "today";
  const age = Date.now() / 1000 - deletedAt;
  if (key === "today") return age < 86400;
  if (key === "7d") return age < 7 * 86400;
  return age < 30 * 86400;
}

/** 回收区（保留 /trash 路由与逻辑）：左栏统计 + 恢复表；空状态给教学。 */
export function TrashPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const [msg, setMsg] = useState<string | null>(null);
  const [flt, setFlt] = useState<BucketKey>("all");
  const q = useQuery({ queryKey: ["trash"], queryFn: trashApi.list, retry: 1 });
  const items = q.data?.items ?? [];
  // #495：列表请求失败时页面原先写「回收区是空的 / 共 0 个文件 · 占用 0 B」，
  // 用户会以为真的是空的。失败要给可重试的错误态。
  const failed = q.isError;
  const trashErrorStatus = q.error instanceof ApiError ? q.error.status : null;

  const counts = useMemo(() => {
    const m = new Map<BucketKey, number>();
    for (const b of buckets) m.set(b.key, 0);
    for (const it of items) {
      for (const b of buckets) {
        if (inBucket(b.key, it.deleted_at)) m.set(b.key, (m.get(b.key) ?? 0) + 1);
      }
    }
    return m;
  }, [items]);

  const shown = items.filter((it) => inBucket(flt, it.deleted_at));
  const allBytes = items.reduce((s, it) => s + it.file_size, 0);
  // #487 验收 1 后半：没有过期条目时「清空已过期项」必须禁用（后端按 expires_at 判定过期）。
  const expiredCount = useMemo(
    () => items.filter((it) => it.expires_at !== undefined && it.expires_at <= Date.now() / 1000).length,
    [items],
  );
  // 保留期统一 30 天；后端没有逐条配置时这是产品规则（SPEC R6）
  const RETAIN_DAYS = 30;

  const restore = async (id: number) => {
    const it = items.find((x) => x.id === id);
    if (!it) return;
    try {
      await trashApi.restore(id);
      setMsg(t("已恢复：{path}", { path: it.orig_path }, lang));
      void qc.invalidateQueries({ queryKey: ["trash"] });
    } catch {
      setMsg(t("恢复失败（后端不可达或文件已过期）", lang));
    }
  };

  const restoreAll = async () => {
    let ok = 0;
    for (const it of shown) {
      try {
        await trashApi.restore(it.id);
        ok += 1;
      } catch {
        /* 单条失败继续 */
      }
    }
    setMsg(
      ok < shown.length
        ? t("已恢复 {ok} 个，其余失败（只读或文件已过期）", { ok }, lang)
        : t("已恢复 {n} 个", { n: ok }, lang),
    );
    void qc.invalidateQueries({ queryKey: ["trash"] });
  };

  const purge = async () => {
    const go = await confirmDialog({
      title: t("清空已过期项？", lang),
      body: t("会真删掉超过 {n} 天、无法再恢复的文件；30 天内的条目不受影响。", { n: RETAIN_DAYS }, lang),
      okText: t("开始清理", lang),
      danger: true,
    });
    if (!go) return;
    try {
      const r = await trashApi.purge();
      setMsg(t("已清理过期条目 {n} 个", { n: r.purged }, lang));
      void qc.invalidateQueries({ queryKey: ["trash"] });
    } catch {
      setMsg(t("清理失败（后端不可达）", lang));
    }
  };

  return (
    <AppShell
      statusLeft={
        <>
          <span>
            {t("回收区 {n} 个文件", { n: failed ? "—" : items.length.toLocaleString() }, lang)}
          </span>
          <span className="sep" />
          <span>{t("删除的文件 {n} 天后自动清理", { n: RETAIN_DAYS }, lang)}</span>
        </>
      }
      statusRight={
        <Link className="link" to="/library">
          {t("去曲库 →", lang)}
        </Link>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("回收区", lang)}</h1>
      {/* 操作行：范围永远可见 + 右上角危险操作 */}
      <div className="ops">
        <span className="label">{t("回收区", lang)}</span>
        <span className="range" data-testid="trash-summary">
          {t("共", lang)} <b>{failed ? "—" : items.length.toLocaleString()}</b> {t("个文件 · 占用", lang)}{" "}
          <b>{failed ? "—" : fmtBytes(allBytes)}</b>
        </span>
        <span className="spacer" />
        <Link className="btn" to="/library">
          {t("返回曲库", lang)}
        </Link>
        <button className="btn" data-testid="trash-restore-all" onClick={() => void restoreAll()} disabled={shown.length === 0}>
          {t("整批恢复", lang)}
        </button>
        <button
          className="btn btn-danger"
          data-testid="trash-purge"
          title={t("删除超过 {n} 天、无法再恢复的文件", { n: RETAIN_DAYS }, lang)}
          onClick={() => void purge()}
          disabled={failed || expiredCount === 0}
        >
          {t("清空已过期项", lang)}
        </button>
      </div>

      <div className="s6-body">
        {msg && <div className="warnbar" data-testid="trash-msg">{msg}</div>}

        <div className="s6-cols tr-cols">
          {/* 左栏：统计 + 按删除时间筛选 + 恢复方式 */}
          <aside className="tr-left">
            <div className="rail-title">{t("统计", lang)}</div>
            <div className="scard">
              <div className="srow">
                <span className="sk">{t("文件数", lang)}</span>
                <span className="sv num" data-testid="trash-count">{failed ? "—" : items.length.toLocaleString()}</span>
              </div>
              <div className="srow">
                <span className="sk">{t("占用空间", lang)}</span>
                <span className="sv num">{failed ? "—" : fmtBytes(allBytes)}</span>
              </div>
              <div className="srow">
                <span className="sk">{t("保留天数", lang)}</span>
                <span className="sv num">
                  {RETAIN_DAYS} {t("天", lang)}
                </span>
              </div>
            </div>

            <div className="rail-title">{t("按删除时间筛选", lang)}</div>
            <div className="fchips">
              {buckets.map((b) => (
                <button key={b.key} type="button" className={`fc${flt === b.key ? " on" : ""}`} data-testid={`trash-bucket-${b.key}`} onClick={() => setFlt(b.key)}>
                  {t(b.label, lang)}
                  {/* #495 / #532 第 7 条：主接口失败时这四个计数原先写「全部 0 / 今天 0」，
                      与同屏的「—」并存，读起来像「回收区按时间分批都是空的」。未知不等于 0。
                      （断言用按钮自带的 trash-bucket-<key>，不新增锚点。） */}
                  <span className="c num">{failed ? "—" : (counts.get(b.key) ?? 0).toLocaleString()}</span>
                </button>
              ))}
            </div>

            <div className="rail-title">{t("恢复方式", lang)}</div>
            <div className="scard">
              <div className="srow">
                <span className="sk">{t("默认恢复到", lang)}</span>
                <span className="sv sm">{t("原路径", lang)}</span>
              </div>
              <div className="srow">
                <span className="sk">{t("原路径已占用", lang)}</span>
                <span className="sv sm">{t("重命名为 _1", lang)}</span>
              </div>
            </div>
          </aside>

          {/* 主表：恢复；空状态给教学（不放大段静态说明） */}
          <div className="tr-main">
            {/* #495：请求失败不能渲染成「回收区是空的」——那是「没有文件」的结论 */}
            {failed && (
              <ErrorState
                testId="trash-error"
                title={
                  trashErrorStatus !== null
                    ? t("回收区加载失败（HTTP {status}）").replace("{status}", String(trashErrorStatus))
                    : t("回收区加载失败：后端不可达")
                }
                desc={t("这不是「回收区是空的」——这次请求没拿到数据。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
                retryLabel={t("重试")}
                onRetry={() => void q.refetch()}
                action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
              />
            )}
            {!failed && items.length === 0 && (
              <div className="teach">
                <div className="shell-empty" data-testid="trash-empty">
                  <svg className="teachico" viewBox="0 0 120 120" width="120" height="120" fill="none">
                    <circle cx="60" cy="60" r="46" fill="var(--color-surface-2)" stroke="var(--color-line)" strokeWidth="2" />
                    <g stroke="var(--color-line-strong)" strokeWidth="3.2" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M46 46h28l-2.6 37a8 8 0 0 1-8 7.4h-6.8a8 8 0 0 1-8-7.4L46 46Z" />
                      <path d="M41 46h38" />
                      <path d="M54 46v-5a5 5 0 0 1 5-5h2a5 5 0 0 1 5 5v5" />
                      <path d="M54 60v18M66 60v18" />
                    </g>
                    <g className="acc">
                      <circle cx="86" cy="84" r="18" fill="var(--color-surface)" stroke="var(--color-primary)" strokeWidth="2.5" />
                      <path d="M95 84a9 9 0 1 1-3.6-7.2" fill="none" stroke="var(--color-primary)" strokeWidth="2.4" strokeLinecap="round" />
                      <path d="M91.6 71.2 93.4 77.6 87 76.2Z" fill="var(--color-primary)" />
                    </g>
                  </svg>
                  <div className="t">{t("回收区是空的", lang)}</div>
                  <div className="d">
                    {t("删除的文件会在这里保留 {n} 天，期间可以一键恢复原路径。", { n: RETAIN_DAYS }, lang)}
                  </div>
                  <div className="ttip">
                    <svg className="icon" viewBox="0 0 24 24">
                      <circle cx="12" cy="12" r="9" />
                      <path d="M12 11v5m0-8.5v.5" />
                    </svg>
                    {t("删除文件时不会真的删掉，只是移到回收区。", lang)}
                  </div>
                  <div>
                    <Link className="btn btn-primary" to="/library">
                      {t("去曲库挑几首试试", lang)}
                    </Link>
                  </div>
                </div>
              </div>
            )}
            {!failed && items.length > 0 && (
              <table className="prev prevfix">
                <thead>
                  <tr>
                    <th style={{ width: "40%" }}>{t("原路径", lang)}</th>
                    <th style={{ width: 150 }}>{t("删除时间", lang)}</th>
                    <th style={{ width: 150 }}>{t("过期时间", lang)}</th>
                    <th style={{ width: 92 }}>{t("大小", lang)}</th>
                    <th style={{ width: 92 }}>{t("操作", lang)}</th>
                  </tr>
                </thead>
                <tbody>
                  {shown.map((it) => (
                    <tr key={it.id} data-testid={`trash-row-${it.id}`}>
                      <td className="mono" title={it.orig_path}>
                        {it.orig_path}
                      </td>
                      <td className="num">{it.deleted_at ? fmtDT(it.deleted_at) : "—"}</td>
                      <td className="num">
                        {it.expires_at
                          ? `${t("还剩 {n} 天", { n: daysLeft(it.expires_at) }, lang)}`
                          : t("保留 {n} 天", { n: RETAIN_DAYS }, lang)}
                      </td>
                      <td className="num">{it.file_size > 0 ? fmtBytes(it.file_size) : "—"}</td>
                      <td>
                        <button className="btn btn-sm" data-testid={`trash-restore-${it.id}`} onClick={() => void restore(it.id)}>
                          {t("恢复", lang)}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </div>
      </div>
    </AppShell>
  );
}
