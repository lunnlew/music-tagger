import { useMemo, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { ErrorState } from "../../components/ui";
import { t } from "../../i18n";
import { ApiError, organizeApi, type OrganizeReport } from "../../api/client";
import { organizeReasonLabel } from "./reasonLabel";
import { useLibrary } from "../../state/library";

/**
 * 整理归档（S4b，照 design/redesign/organize.html）。
 *
 * 数据逻辑不变：organizeApi.plan(template) 预演 / apply(template) 执行 /
 * reverse() 反向移动回原路径。只重排布局：
 *   - 冲突策略从「三选一 radio 前置」降为一个默认「跳过」的下拉（R5）
 *   - 预览表每行先看得见会发生什么（foobar2000 File Operations 模式）
 *   - 主按钮改用 danger 色（改文件是危险操作）
 */

/** 后端 DEFAULT_TEMPLATE（crates/mt-server/src/organize.rs），保持数据逻辑一致。
 * 年份与碟号是条件段：缺年份的专辑进「旧时光」而不是「- 旧时光」，缺碟号的曲目
 * 出「01 晚风」而不是「-01 晚风」（#498 验收 5）。 */
const DEFAULT_TEMPLATE = "{album_artist}/[{year} - ]{album}/[{disc:02}-]{track:02} {title}";
const VARS = ["{album_artist}", "{album}", "{year}", "{disc}", "{track}", "{title}", "{genre}"];

const fmt = (n: number) => n.toLocaleString("zh-CN");

const statusPill = (s: string) =>
  s === "ok"
    ? { cls: "pill-ok", label: t("可移动") }
    : s === "keep-both"
      ? { cls: "pill-ok", label: t("保留两份") }
      : s === "skip-in-place"
        ? { cls: "pill-none", label: t("已就位") }
        : s === "skip-exists" || s === "skip-conflict"
          ? { cls: "pill-pending", label: t("冲突") }
          : { cls: "pill-none", label: t("跳过") };

/** 执行结果的逐行徽标：成功 / 失败 / 跳过 */
const resultPill = (s: string) =>
  s === "moved"
    ? { cls: "pill-ok", label: t("成功") }
    : s === "failed"
      ? { cls: "pill-warn", label: t("失败") }
      : { cls: "pill-pending", label: t("跳过") };

export function OrganizePage() {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const { current } = useLibrary();
  const [template, setTemplate] = useState(DEFAULT_TEMPLATE);
  // 冲突策略：默认「跳过」（R5）；「保留两份」由后端唯一化目标文件名（#1030）。
  const [strategy, setStrategy] = useState("skip");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  // 上一次执行（apply/reverse）的逐行结果：哪首移动了、哪首失败了、为什么
  const [report, setReport] = useState<OrganizeReport | null>(null);

  const planQ = useQuery({
    queryKey: ["organize-plan", template, strategy],
    queryFn: () => organizeApi.plan(template, strategy),
    enabled: current.id > 0,
    retry: 1,
  });
  const live = planQ.data !== undefined;
  // #495：预览请求失败时，统计条原先全是 0、冲突提示还写「没有发现同名文件冲突」——
  // 两句话都在说「没有要整理的」，而真相是请求没成功。
  const failed = planQ.isError;
  // 预演请求在路上（大库要几十秒）：等待期间不能把统计写成 0，也不能说「没有冲突」，
  // 那些 0 会被读成「没有可整理的」，而真相是还没算完。
  const pending = !live && !failed && planQ.fetchStatus !== "idle";
  const errorStatus = planQ.error instanceof ApiError ? planQ.error.status : null;
  const fmtOrDash = (n: number) => (failed || pending ? "—" : fmt(n));
  const plan = planQ.data?.rows ?? [];
  // #487 验收 1 后半：没有待撤销的整理时，「恢复上次」保持禁用（后端按反向清单判定）。
  // 旧后端不返回该字段时按「可撤销」处理，避免升级前端后把已有反向清单锁死。
  const reversible = planQ.data?.reversible ?? true;
  // 「将移动」= 直接可移动 + keep-both 待唯一化（两者执行时都会移动）。
  const movableCount = useMemo(
    () => plan.filter((r) => r.status === "ok" || r.status === "keep-both").length,
    [plan],
  );
  // 冲突 = 目标已在磁盘上 + 同批多首指向同一路径；keep-both 也属于被策略化解的冲突。
  const skippedConflictCount = useMemo(
    () => plan.filter((r) => r.status === "skip-exists" || r.status === "skip-conflict").length,
    [plan],
  );
  const conflictCount = useMemo(
    () =>
      plan.filter(
        (r) =>
          r.status === "skip-exists" || r.status === "skip-conflict" || r.status === "keep-both",
      ).length,
    [plan],
  );
  const skipCount = plan.length - movableCount - skippedConflictCount;
  const root = current.roots[0] ?? "";
  const sample = plan.find((r) => r.status === "ok" || r.status === "keep-both")?.new_rel ?? null;

  const run = async (kind: "apply" | "reverse") => {
    setBusy(true);
    try {
      const r =
        kind === "apply" ? await organizeApi.apply(template, strategy) : await organizeApi.reverse();
      setReport((r.rows ?? []).length > 0 ? r : null);
      setMsg(
        kind === "apply"
          ? `${t("已移动 {n} 首", { n: r.moved })}` +
              (r.failed > 0 ? ` · ${t("失败 {n} 首", { n: r.failed })}` : "") +
              (r.skipped > 0 ? ` · ${t("跳过 {n} 首", { n: r.skipped })}` : "")
          : `${t("已恢复 {n} 首", { n: r.moved })}` +
              (r.failed > 0 ? ` · ${t("失败 {n} 首", { n: r.failed })}` : ""),
      );
      await qc.invalidateQueries({ queryKey: ["organize-plan"] });
      void qc.invalidateQueries({ queryKey: ["tracks"] });
      void qc.invalidateQueries({ queryKey: ["counts"] });
    } catch (e) {
      setReport(null);
      setMsg(
        e instanceof ApiError
          ? `${t("操作失败")}：HTTP ${e.status}`
          : `${t("操作失败")}：${t("后端不可达或只读模式")}`,
      );
    } finally {
      setBusy(false);
    }
  };

  const appendVar = (v: string) => setTemplate((s) => s + v);

  return (
    <AppShell
      statusLeft={
        <>
          <span data-testid="org-msg">
            {msg ??
              (live
                ? `${t("预览已生成")} · ${t("{n} 首受影响", { n: plan.length })}`
                : pending
                  ? t("正在预演…")
                  : t("预演模式 · 尚未移动文件"))}
          </span>
          {root && <span className="truncate">{t("根目录 {p}", { p: root })}</span>}
        </>
      }
      statusRight={<Link to="/jobs">{t("任务中心 →")}</Link>}
      mobileBarLabel={t("整理操作")}
      mobileBar={
        <>
          <button
            className="btn btn-danger"
            data-testid="mbar-org-apply"
            disabled={busy || !live || movableCount === 0}
            onClick={() => void run("apply")}
          >
            {t("移动 {n} 首", { n: movableCount })}
          </button>
          <button
            className="btn"
            data-testid="mbar-org-reverse"
            disabled={busy || !live || !reversible}
            onClick={() => void run("reverse")}
          >
            {t("恢复上次")}
          </button>
        </>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("整理归档")}</h1>
      {/* 模板编辑器：变量 chips + 模板串 + 生成结果预览 */}
      <div className="og-tmpl">
        <div>
          <div className="og-tl">{t("变量")}</div>
          <div className="chips">
            {VARS.map((v) => (
              <button className="chip" key={v} data-testid={`org-var-${v.replace(/[{}]/g, "")}`} onClick={() => appendVar(v)} title={t("点变量插到模板串末尾")}>
                {v}
              </button>
            ))}
          </div>
          <p className="og-thint">{t("点变量插到模板串末尾。分隔符 / · 非法字符自动替换为 _")}</p>
        </div>

        <div>
          <div className="og-tl">{t("路径模板")}</div>
          <input
            className="og-tbox"
            data-testid="org-template"
            value={template}
            onChange={(e) => setTemplate(e.target.value)}
            aria-label={t("路径模板")}
            spellCheck={false}
          />
          <div className="og-trow">
            <span className="muted">
              {t("每个变量替换成曲目的标签值；留空的字段会跳过那一首")}
            </span>
          </div>
        </div>

        <div>
          <div className="og-tl">{t("生成结果")}</div>
          <div className="og-opath">
            {root ? `${root}${template ? (root.endsWith("/") || root.endsWith("\\") ? "" : "\\") : ""}${template}` : template}
          </div>
          <div className="og-osample">
            {t("示例：")} <span className="mono">{sample ?? t("（预览生成后显示第一条）")}</span>
          </div>
        </div>
      </div>

      {/* 冲突提示（黄）：N 首目标位置已有同名文件 */}
      <div className="warnbar">
        <svg className="icon" viewBox="0 0 24 24">
          <path d="M12 4 2.5 20h19L12 4Z" />
          <path d="M12 10v4m0 3v.5" />
        </svg>
        <span>
          {failed
            ? t("预览没取到：下面的 0 不代表没有冲突，也不代表没有可整理的条目。")
            : pending
              ? t("正在计算预演结果，完成后显示是否有同名文件冲突。")
              : conflictCount > 0
              ? strategy === "keep-both"
                ? t("有 {n} 首的目标路径已被占用（同名文件已存在，或同批多首指向同一路径），按当前策略「保留两份」处理：不会覆盖已有文件，冲突项会用唯一文件名另存。", {
                    n: conflictCount,
                  })
                : t("有 {n} 首的目标路径已被占用（同名文件已存在，或同批多首指向同一路径），按当前策略「跳过」处理，不会覆盖已有文件。", {
                    n: conflictCount,
                  })
              : strategy === "keep-both"
                ? t("没有发现同名文件冲突，不会覆盖已有文件。")
                : t("没有发现同名文件冲突，按当前策略「跳过」处理，不会覆盖已有文件。")}
        </span>
      </div>

      {/* 统计条 + 冲突策略 */}
      <div className="ops">
        <span className="mstat mov">
          <b className="num" data-testid="org-move-count">{fmtOrDash(movableCount)}</b> {t("首将移动")}
        </span>
        <span className="mstat cft">
          <b className="num" data-testid="org-conflict-count">{fmtOrDash(conflictCount)}</b> {t("首冲突")}
        </span>
        <span className="mstat skp">
          <b className="num">{fmtOrDash(skipCount)}</b> {t("首跳过")}
        </span>
        <span className="shell-spacer" />
        <span className="range">
          {t("共")} <b data-testid="org-total">{fmtOrDash(plan.length)}</b> {t("首受影响")}
        </span>
        <span className="label">{t("目标已存在时")}</span>
        <select
          className="fsel"
          data-testid="org-strategy"
          title={t("冲突策略")}
          value={strategy}
          onChange={(e) => setStrategy(e.target.value)}
          aria-label={t("冲突策略")}
        >
          <option value="skip">{t("跳过")}</option>
          <option value="keep-both">{t("保留两份")}</option>
        </select>
      </div>

      {/* 预览表：每行先看得见会发生什么（foobar2000 模式） */}
      <div className="og-prevwrap">
        {failed && (
          <ErrorState
            testId="organize-error"
            title={
              errorStatus !== null
                ? t("整理预览加载失败（HTTP {status}）").replace("{status}", String(errorStatus))
                : t("整理预览加载失败：后端不可达")
            }
            desc={t("这不是「没有可整理的条目」——这次请求没拿到预览。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
            retryLabel={t("重试")}
            onRetry={() => void planQ.refetch()}
            action={<Link className="link" to="/logs">{t("查看日志 →")}</Link>}
          />
        )}
        {!failed && live && plan.length === 0 && (
          <div className="shell-empty">
            <div className="t">{t("没有可整理的条目")}</div>
            <div className="d">{t("所有曲目都已符合当前模板，或库里还没有曲目。")}</div>
          </div>
        )}
        {!failed && pending && (
          <div className="shell-empty" data-testid="organize-pending">
            <div className="t">{t("正在预演…")}</div>
            <div className="d">
              {t("正在计算每首曲目的目标路径与冲突，完成后这里会显示预览。")}
            </div>
          </div>
        )}
        {!failed && live && plan.length > 0 && (
          <table className="prev og-prev">
            <thead>
              <tr>
                <th style={{ width: "42%" }}>{t("当前路径")}</th>
                <th style={{ width: "47%" }}>{t("将变成")}</th>
                <th style={{ width: 96 }}>{t("状态")}</th>
              </tr>
            </thead>
            <tbody>
              {plan.map((r) => {
                const pill = statusPill(r.status);
                return (
                  <tr key={`${r.track_id}-${r.old_rel}`} data-testid={`org-preview-row-${r.track_id}`}>
                    <td className="old mono">{r.old_rel}</td>
                    <td className={`now mono${r.status === "skip-missing-field" ? " muted" : ""}`}>
                      {r.status === "skip-missing-field" ? (
                        `— ${t("缺字段，无法生成目录")}`
                      ) : (
                        <>
                          {r.new_rel}
                          {r.status === "skip-conflict" && (
                            <span className="muted">
                              {" · "}
                              {t("与第 {id} 首目标相同", { id: r.conflict_with ?? 0 })}
                            </span>
                          )}
                        </>
                      )}
                    </td>
                    <td>
                      <span className={`pill ${pill.cls}`} data-testid={`org-preview-status-${r.track_id}`}>{pill.label}</span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
        {report && (report.rows ?? []).length > 0 && (
          <div className="og-result" data-testid="org-result">
            <div className="og-tl">{t("本次执行结果")}</div>
            <ul className="og-rlist">
              {(report.rows ?? []).map((r) => {
                const pill = resultPill(r.status);
                return (
                  <li
                    className="og-rrow"
                    key={`${r.track_id}-${r.old_rel}`}
                    data-testid={`org-result-row-${r.track_id}`}
                  >
                    <span className={`pill ${pill.cls}`}>{pill.label}</span>
                    <span className="mono">{r.old_rel}</span>
                    <span className="muted">{organizeReasonLabel(r, t)}</span>
                  </li>
                );
              })}
            </ul>
          </div>
        )}
      </div>

      {/* 底部动作条：危险色主按钮 + 可撤销说明 */}
      <div className="actbar">
        <div>
          <div className="abrow">
            <button
              className="btn btn-danger btn-lg"
              data-testid="org-apply"
              disabled={busy || !live || movableCount === 0}
              title={t("移动会改动文件的所在目录；移动后 7 天内可一键还原")}
              onClick={() => void run("apply")}
            >
              {t("移动 {n} 首", { n: movableCount })}
            </button>
            <button className="btn btn-lg" onClick={() => navigate("/library")}>
              {t("取消")}
            </button>
            <button
              className="btn btn-ghost btn-lg"
              data-testid="org-reverse"
              disabled={busy || !live || !reversible}
              onClick={() => void run("reverse")}
            >
              {t("恢复上次")}
            </button>
          </div>
          <div className="abnote">{t("移动后 7 天内可一键还原")}</div>
        </div>
        <span className="shell-spacer" />
        <div className="ab-side">
          <div>{t("先创建快照，再逐个移动；中途失败不会留下半截文件")}</div>
          <div>{t("不改动音频内容，只调整文件名与所在目录")}</div>
        </div>
      </div>
    </AppShell>
  );
}
