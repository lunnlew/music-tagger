import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t, useLang } from "../../i18n";
import { ApiError, encodingApi, tracksApi, type EncRow } from "../../api/client";
import {
  candidateText,
  buildFixJobs,
  fixOutcome,
  mergeReceipt,
  parseCandidates,
  receiptByRow,
  retryJobs,
  rowKey,
  runFixAll,
  type FixJob,
  type FixResult,
} from "../../lib/encodingFix";

const RULES: [string, string][] = [
  ["多编码打分", "GB18030 / BIG5 / Shift-JIS / cp1252 分别解码，取最高分"],
  ["歧义不写", "前两名分差 < 0.15 时保留原值，标为待确认"],
  ["西文保护", "已是合法 UTF-8 或含重音字母的标签不动"],
  ["整批可退", "记为一条 fix_encoding 版本，可一键退回"],
];

const baseName = (p: string) => p.split("/").pop() ?? p;

/**
 * #906：`/api/encoding/scan` 现在每行带「判定依据的编码 / 分数 / 分差」。
 * 旧后端不带这三个字段，界面按缺省显示「—」，不编造。
 */
type EncRowWithEvidence = EncRow & {
  encoding?: string | null;
  score?: number | null;
  margin?: number | null;
};

/** 分数写整数：`text_score` 的口径是 0–100 左右，小数位对用户没有意义。 */
const scoreText = (n: number | null | undefined) =>
  typeof n === "number" && Number.isFinite(n) ? String(Math.round(n)) : "—";

/** 编码修复（对照 design/encoding.html）：体检走 /api/encoding/scan，修复走 /api/patches。 */
export function EncodingPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["encoding-scan"], queryFn: () => encodingApi.scan(), retry: 1 });
  const [msg, setMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const live = q.data !== undefined;
  // #495：体检请求失败时，页面原先照样渲染「0 个字段疑似编码错误 / 没有发现编码问题」，
  // 403/500 被读成「这个库没毛病」。失败与「确实 0 条」必须分开。
  const failed = q.isError;
  const errorStatus = q.error instanceof ApiError ? q.error.status : null;
  // #912：歧义行让用户自己选一个候选编码。选择状态按「曲目:字段」记，
  // 同一首曲目的 title / album 各占一行，不能互相串。
  const [picks, setPicks] = useState<Record<string, string>>({});
  // #931：上一轮「执行修复」的逐行回执（按 `track_id:field`）。页头只有汇总数字，
  // 用户看不出哪几条写进去了；失败的那几条混在几百行里等于看不见。
  const [receipt, setReceipt] = useState<Record<string, "ok" | "fail">>({});
  // #935：上一轮真正提交出去的那份计划。重试只能打在**同一个计划**上 ——
  // 重新体检后的清单已经不是同一批（修好的行从 repair 消失、歧义行的选择也可能变过），
  // 用它重算会把「重试」变成「再写一批别的条目」。
  const [lastRun, setLastRun] = useState<FixJob[]>([]);
  const rows = useMemo(
    () =>
      (q.data?.rows ?? []).map((r) => {
        const row = r as EncRowWithEvidence;
        // 归一化在 `api/client.ts` 的 `encodingApi.scan` 里做了；这里再跑一次是幂等兜底：
        // 页面要同时喂给渲染（下拉选项）和写计划（`buildFixJobs`），两者必须看到同一份结构。
        return { ...row, candidates: parseCandidates(row.candidates) };
      }),
    [q.data],
  );
  // 失败时数值一律写「—」：未知不等于 0。
  const stat = (n: number) => (failed ? "—" : n.toLocaleString("zh-CN"));
  const repairRows = useMemo(() => rows.filter((r) => r.status === "repair"), [rows]);
  const ambiguous = rows.filter((r) => r.status === "ambiguous").length;
  // 本轮真正会写的条目：可自动修的 + 用户在歧义行里显式选了候选的。
  const jobs = useMemo(() => buildFixJobs(rows, picks), [rows, picks]);
  const pickedAmbiguous = rows.filter(
    (r) => r.status === "ambiguous" && candidateText(r, picks[rowKey(r)]),
  ).length;
  const [filter, setFilter] = useState<"all" | "repair" | "ambiguous">("all");
  const shown = filter === "all" ? rows : filter === "repair" ? repairRows : rows.filter((r) => r.status === "ambiguous");

  // 三种状态各说各的话：「体检过」「体检失败」「还没体检」。
  // 早先失败会被读成第三种，页面上写着「0 个字段」——那就是谎报（#495）。
  function scanStatusText(): string {
    if (live) return t("已体检 {n} 首 · 命中 {m}", { n: q.data?.scanned ?? 0, m: rows.length });
    if (failed) return t("体检失败");
    return t("尚未扫描");
  }
  /** 占比条：失败画 0，未体检保留演示用的 86%，真实数据按比例。 */
  function okBarWidth(): string {
    if (failed) return "0%";
    if (!live) return "86%";
    return `${Math.round((repairRows.length / Math.max(rows.length, 1)) * 100)}%`;
  }
  function sideNoteText(): string {
    if (!live) return t("歧义样本不会被自动修改。", lang);
    return t("已体检 {n} 首；歧义样本不会被自动修改。", lang).replace("{n}", String(q.data?.scanned ?? 0));
  }

  // #935：上一轮失败、还没写成功的那几条。重试只打这些，不重发已经成功过的条目。
  const retryable = useMemo(() => retryJobs(lastRun, receipt), [lastRun, receipt]);

  /**
   * 提交一份修复计划。
   *
   * `keepReceipt`：这一轮**只重试失败的条目**时为 true —— 旧回执里成功过的行这次没有结果，
   * 整体覆盖会把它们的徽标抹掉（用户会以为那些也没写进去）。
   */
  const runFixPlan = async (plan: readonly FixJob[], keepReceipt: boolean) => {
    if (!live) {
      setMsg("演示数据：接上后端后会真正修复");
      return;
    }
    // #916：之前这里是 `jobs.slice(0, 100)` —— 清单写着 N 条、只提交前 100 条，
    // 剩下的静默丢掉还报「修复完成」。清单上有多少条就提交多少条，
    // 计数与总数交给 `fixOutcome` 原样写出，界面上不再出现两个互相矛盾的数字。
    const todo = plan;
    // 新的一轮开始就丢掉上一轮回执：清单可能已经变了，旧回执挂在行上会骗人。
    // （重试轮例外：它只补失败的那几条，旧回执要留着。）
    if (!keepReceipt) setReceipt({});
    if (todo.length === 0) {
      setMsg(fixOutcome({ total: 0, ok: 0, fail: 0 }).text);
      return;
    }
    setBusy(true);
    // 幂等键：同一次运行内稳定（同一请求重发会重放结果），跨运行必须不同。
    // 原来用的是 `to.length` —— 两种候选解出等长文本时会撞成同一个键，
    // 服务端（`patches.rs` 的 `replay_cached`）直接把上一次的「written」还给界面，
    // 于是第二次「修复成功」但一个字节都没写。加了候选选择之后这条路更容易走到。
    const runToken = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    // 逐条提交 + 计数在 `runFixAll` 里（可单独断言「提交条数 = 计划条数」）。
    // #931：顺带把每条的结果收下来，跑完一次性写进 `receipt`（逐条 setState 会白渲染几百次）。
    const results: FixResult[] = [];
    const run = await runFixAll(todo, (r) =>
      tracksApi.patch({
        track_id: r.track_id,
        changes: [{ field: r.field, from: r.from, to: r.to }],
        source: { kind: "User" },
        request_id: `enc-${runToken}-${r.track_id}-${r.field}`,
        // 手动写入：不走分级自动化，置信度不适用
        confidence: null,
        // 写入来源（#498 验收 3）：历史页显示「从哪个动作来的」，不是一律「手动编辑」
        origin: "encoding",
      }),
      (result) => results.push(result),
    );
    setBusy(false);
    // 重试轮并进旧回执（成功过的行这次没提交，不能被抹掉）；全新一轮直接覆盖。
    setReceipt((prev) => (keepReceipt ? mergeReceipt(prev, results) : receiptByRow(results)));
    // 记住这一轮真正提交出去的计划：下一次「仅重试失败项」要打在同一个计划上（#935）。
    setLastRun(todo.slice());
    setMsg(fixOutcome(run).text);
    await q.refetch();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
  };

  const runFix = () => void runFixPlan(jobs, false);

  return (
    <AppShell
      mainClassName="plain"
      barRight={
        <>
          <button
            className="btn btn-ghost"
            data-testid="encoding-rescan"
            onClick={() => {
              // 重新体检后清单会重排，旧回执一律作废（#931）；
              // 上一轮的计划也随之作废，否则「仅重试失败项」会打在一份过期的清单上（#935）。
              setReceipt({});
              setLastRun([]);
              void q.refetch();
            }}
            disabled={busy}
          >
            {t("重新体检", lang)}
          </button>
          {/* #935：上一轮有失败条目时，只补这几条 —— 不把已经写成功的再提交一遍。 */}
          {retryable.length > 0 && (
            <button
              className="btn btn-ghost"
              data-testid="encoding-retry-failed"
              onClick={() => void runFixPlan(retryable, true)}
              disabled={busy || !live}
            >
              {t("仅重试失败项", lang)} <span className="num">{retryable.length.toLocaleString("zh-CN")}</span>
            </button>
          )}
          <button
            className="btn btn-danger"
            data-testid="encoding-fix"
            onClick={() => void runFix()}
            disabled={busy || !live || jobs.length === 0}
            title={!failed && jobs.length === 0 ? t("没有可自动修复的条目", lang) : undefined}
          >
            {busy ? t("修复中…", lang) : t("执行修复", lang)} <span className="num">{jobs.length.toLocaleString("zh-CN")}</span>
          </button>
        </>
      }
      statusLeft={
        <>
          <span>{t("预演模式 · 不会写盘")}</span>
          <span className="sep" />
          <span className="hide-sm">
            {scanStatusText()}
          </span>
        </>
      }
      statusRight={<Link className="link" to="/jobs">{t("任务中心 →")}</Link>}
    >

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{t("检测结果", lang)}</div>
            {rows.length === 0 && !q.isLoading && !failed && (
              <div className="side-note" style={{ margin: "0 8px 6px" }}>{t("没有检测到编码问题；改了标签后可点右上「重新体检」。", lang)}</div>
            )}
            {failed && (
              <div className="side-note" style={{ margin: "0 8px 6px" }}>{t("体检没跑成，下面的数字不可信。", lang)}</div>
            )}
            <div style={{ padding: "0 8px" }}>
              <div className="al-card">
                <div className="al-head">
                  <span className="al-num">
                    <span className="num" data-testid="encoding-total">{stat(rows.length)}</span>
                    <span>/{failed ? "—" : (q.data?.scanned ?? 0).toLocaleString("zh-CN")}</span>
                  </span>
                  <span className="badge wait">{t("疑似乱码")}</span>
                </div>
                <div className="det-bar">
                  <i className="ok" style={{ width: okBarWidth() }} />
                  <i className="warn" style={{ width: failed ? "0%" : "14%" }} />
                </div>
                <div className="al-legend">
                  <span>
                    <i className="dot ok" />
                    
                    {t("可自动修")} <span className="num" data-testid="encoding-repairable">{stat(repairRows.length)}</span>
                  </span>
                  <span>
                    <i className="dot warn" />
                    
                    {t("待确认")} <span className="num">{stat(ambiguous)}</span>
                  </span>
                </div>
              </div>
              <div className="side-note" style={{ padding: "10px 0 0", margin: 0 }}>
                {sideNoteText()}
              </div>
            </div>

            <div className="side-divider" />
            <div className="side-title">{t("筛选")}</div>
            <Link className={`nav-item${filter === "all" ? " active" : ""}`} to="/encoding" onClick={(e) => { e.preventDefault(); setFilter("all"); }}>
              {t("全部", lang)}<span className="count num">{stat(rows.length)}</span>
            </Link>
            <Link className={`nav-item${filter === "repair" ? " active" : ""}`} to="/encoding" onClick={(e) => { e.preventDefault(); setFilter("repair"); }}>
              {t("高置信", lang)}<span className="count num">{stat(repairRows.length)}</span>
            </Link>
            <Link className={`nav-item warn${filter === "ambiguous" ? " active" : ""}`} to="/encoding" onClick={(e) => { e.preventDefault(); setFilter("ambiguous"); }}>
              {t("待确认", lang)}<span className="count num">{stat(ambiguous)}</span>
            </Link>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            {failed ? (
              <h1>{t("编码体检失败")}</h1>
            ) : (
              <h1><span className="num">{rows.length.toLocaleString("zh-CN")}</span>  {t("个字段疑似编码错误")}</h1>
            )}
            <div className="meta">
              {msg ??
                t("按 GB18030 / BIG5 / Shift-JIS / cp1252 分别解码后打分；有歧义的不会自动改。", lang)}
            </div>
            {/* #541 第 6 项：禁用原因要看得见。
                原来那句中文只挂在按钮的 title 上：disabled 按钮在 Chrome 里弹不出
                tooltip（用户根本看不到），英文/繁体界面还会露出简体中文字面。
                改成一条看得见的说明，并走 t() 三语。
                必须带 !failed：先体检成功（0 可修复）、再点「重新体检」失败时，
                react-query 仍留着上一次的 data（live 与 failed 同时为真），
                于是页面会一边写「体检失败」一边写「没有可自动修复的条目」——自相矛盾。 */}
            {live && !failed && jobs.length === 0 && (
              <div className="meta" data-testid="encoding-zero-hint">
                {t("没有可自动修复的条目", lang)}
              </div>
            )}
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {failed ? (
              <ErrorState
                testId="encoding-error"
                title={
                  errorStatus !== null
                    ? t("体检加载失败（HTTP {status}）").replace("{status}", String(errorStatus))
                    : t("体检加载失败：后端不可达")
                }
                desc={t("这不是「没有编码问题」——这次请求没拿到体检结果。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
                retryLabel={t("重试")}
                onRetry={() => void q.refetch()}
                action={
                  <>
                    <Link className="link" to="/logs">{t("查看日志 →")}</Link>
                    <Link className="link" to="/login">{t("去登录")}</Link>
                  </>
                }
              />
            ) : (
              <>
                <div className="enc-row head">
                  <span></span><span>{t("文件")}</span><span>{t("当前值")}</span><span>{t("修复后")}</span><span>{t("编码")}</span>
                  <span style={{ textAlign: "right" }}>{t("置信度")}</span>
                </div>
                {shown.length === 0 && (
                  <div className="enc-row" data-testid="encoding-empty">
                    <span></span>
                    <span className="f">{t("没有发现编码问题")}</span>
                    <span className="bad">—</span>
                    <span className="good">—</span>
                    <span className="enc">—</span>
                    <span className="conf">—</span>
                  </div>
                )}
                {shown.map((r) => {
                  const key = rowKey(r);
                  const isRepair = r.status === "repair";
                  const isAmbiguous = r.status === "ambiguous";
                  const pick = picks[key] ?? "";
                  const fixed = isRepair ? (r.proposed ?? "—") : (candidateText(r, pick) ?? "—");
                  return (
                    <div className="enc-row" key={key}>
                      <span>
                        <span className={`checkbox${isRepair || (isAmbiguous && fixed !== "—") ? " on" : ""}`} />
                      </span>
                      <span className="f">{baseName(r.path)}</span>
                      <span className="bad">{r.current}</span>
                      <span className="good">{fixed}</span>
                      <span className="enc">
                        {/* #912：歧义行的「编码」列原来恒为「—」。候选接口一直都有，
                            只是界面丢掉了，于是用户看不出在纠结哪两种编码、也没法拍板。 */}
                        {isAmbiguous ? (
                          <select
                            className="fsel"
                            data-testid={`encoding-pick-${key}`}
                            aria-label={t("编码", lang)}
                            style={{ maxWidth: 120 }}
                            value={pick}
                            disabled={busy}
                            onChange={(e) => {
                              const v = e.target.value;
                              setPicks((prev) => {
                                const next = { ...prev };
                                if (v) next[key] = v;
                                else delete next[key];
                                return next;
                              });
                            }}
                          >
                            <option value="">—</option>
                            {r.candidates.map((c) => (
                              <option key={c.encoding} value={c.encoding}>{c.encoding}</option>
                            ))}
                          </select>
                        ) : isRepair ? (r.encoding ?? "—") : "—"}
                      </span>
                      <span className="conf">
                        {/* #931：这一条到底写进去了没有。页头只有汇总数字，
                            失败的几条混在几百行里等于看不见；按行给回执才挑得出来。 */}
                        {receipt[key] && (
                          <span
                            className={`badge ${receipt[key] === "ok" ? "ok" : "fail"}`}
                            data-testid={`encoding-receipt-${key}`}
                            style={{ marginRight: 6 }}
                          >
                            {receipt[key] === "ok" ? t("成功", lang) : t("写入失败", lang)}
                          </span>
                        )}
                        {isRepair ? scoreText(r.score) : t("待确认", lang)}
                      </span>
                    </div>
                  );
                })}
              </>
            )}
          </div>

          <div className="table-foot">
            <span>
              {t("将修改 {n} 条", lang).replace("{n}", stat(jobs.length))}
            </span>
            <span>{t("跳过 {n} 条（歧义）", lang).replace("{n}", stat(ambiguous - pickedAmbiguous))}</span>
            <span className="spacer" />
            <span>{t("执行前自动为每个文件写快照，可整批回退", lang)}</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 6px" }}>{t("安全规则", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            {RULES.map(([bk, sk]) => (
              <div className="ru-item" key={bk}>
                <span className="ru-ico">
                  <svg width={10} height={10} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={3.2} strokeLinecap="round" strokeLinejoin="round">
                    <path d="M5 12.5 10 17.5 19 7" />
                  </svg>
                </span>
                <div className="ru-body">
                  <b>{t(bk, lang)}</b>
                  <span>{t(sk, lang)}</span>
                </div>
              </div>
            ))}
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>{t("执行后", lang)}</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>{t("每首 1 条", lang)}</span><b>{t("每首 1 条", lang)}</b></div>
            <div className="kv"><span>{t("可回退")}</span><b style={{ color: "var(--success)" }}>{t("是")}</b></div>
            <div className="kv"><span>{t("预计耗时")}</span><b>{live ? t("随文件数增长") : "约 40 秒"}</b></div>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            
            {t("原始编码会写进历史，出问题可一键退回修复前。")}
          </div>
        </aside>
      </div>
    </AppShell>
  );
}
