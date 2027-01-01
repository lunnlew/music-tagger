import { t } from "../../i18n";
import { useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { ApiError, batchApi, fileWriteApi, locksApi, nametagApi, scrapeApi, sidecarApi, tracksApi, waitJob, type BatchOp } from "../../api/client";
import { confirmDialog, formDialog } from "../../components/Dialog";
import { planScrapeBatches, createScrapeGate, runScrapePlan, summarizeScrapeRuns, summarizeAlbumShadow, SCRAPE_BATCH_MAX, SHADOW_NOTE_CURRENT_ERRORS_OFFLINE_ONLY, type ScrapeRun } from "./scrapeBatchPlan";
import { changeLines } from "./writePreview";

/**
 * 批量操作条：勾选多行后浮在曲库底部。
 * 动作全部走真实接口；危险操作二次确认；只读模式下给明确失败原因。
 */
export function BatchBar({
  selected,
  onClear,
}: {
  selected: number[];
  onClear: () => void;
}) {
  const qc = useQueryClient();
  const nav = useNavigate();
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  /** 批量刮削的执行进度（#489）：已处理 / 总数 + 已写入 / 失败，分块进行中实时更新 */
  const [scrapeProgress, setScrapeProgress] = useState<{
    processed: number;
    total: number;
    applied: number;
    failed: number;
  } | null>(null);
  /** 运行闸（#755）：暂停 / 继续 / 停止。停止不可逆，暂停可继续。 */
  const scrapeGateRef = useRef<ReturnType<typeof createScrapeGate> | null>(null);
  /** 闸状态的镜像（供按钮文案与禁用态用；真实判定在闸里） */
  const [scrapeGateState, setScrapeGateState] = useState<"running" | "paused" | "stopped">("running");
  // 影响预览：选中项里已经加过锁的，执行时会被跳过
  const locks = useQuery({ queryKey: ["locks"], queryFn: () => locksApi.list(), retry: 0 });
  const lockedTargets = new Set(
    (locks.data?.items ?? []).map((l) => (l.target_key ?? "").trim()).filter(Boolean),
  );
  const alreadyLocked = selected.filter((id) => lockedTargets.has(String(id))).length;
  const willLock = selected.length - alreadyLocked;

  if (selected.length === 0) return null;

  const lockAll = async () => {
    setBusy(true);
    setMsg(null);
    let ok = 0;
    let fail = 0;
    const todo = selected.filter((id) => !lockedTargets.has(String(id)));
    for (const id of todo) {
      try {
        await locksApi.create("business", "track", String(id));
        ok += 1;
      } catch {
        fail += 1;
      }
    }
    setBusy(false);
    setMsg(
      `已加锁 ${ok} 首` +
        (alreadyLocked ? `，跳过 ${alreadyLocked} 首（已有锁）` : "") +
        (fail ? `，${fail} 首失败（后端不可达）` : ""),
    );
    void qc.invalidateQueries({ queryKey: ["locks"] });
  };



  /**
   * 批量文本动作（T78）。
   *
   * 动作定义在服务端，前端只负责收集参数——否则「替换规则」两边各写一份，
   * 迟早对不上。执行走 apply_patch，所以每首一个版本、字段锁照样拦。
   */
  const batchAction = async () => {
    setBusy(true);
    setMsg(null);
    try {
      const meta = await batchApi.actions();
      if (selected.length > meta.max_tracks) {
        setMsg(`一次最多 ${meta.max_tracks} 首（选了 ${selected.length} 首），请分批`);
        return;
      }

      const step1 = await formDialog({
        title: `批量动作 · ${selected.length} 首`,
        body: "选一个操作。执行时逐首写入，每首生成一条版本记录，可回退。",
        fields: [
          {
            name: "op",
            label: "操作",
            type: "select",
            required: true,
            options: meta.ops.map((o) => ({ value: o.op, label: o.label })),
          },
          {
            name: "field",
            label: "目标字段",
            type: "select",
            options: [
              { value: "", label: "（所有文本字段）" },
              ...meta.fields.map((f) => ({ value: f.key, label: f.label })),
            ],
            help: "「替换」「设为」「清空」必须指定字段；「改大小写」「去空白」留空表示所有文本字段",
          },
        ],
        okText: "下一步",
      });
      if (!step1) return;

      const op = meta.ops.find((o) => o.op === step1.op);
      const field = step1.field || undefined;
      if (!op) return;
      if (op.needs_field && !field) {
        setMsg("这个操作必须指定字段");
        return;
      }

      // 第二步：参数（有的操作没有参数）
      const action: Record<string, unknown> = { op: op.op };
      if (field) action.field = field;
      if (op.params.length > 0) {
        const step2 = await formDialog({
          title: op.label,
          body: field ? `作用于：${field}` : "作用于所有非空文本字段",
          fields: op.params.map((p) => {
            if (p === "mode") {
              return {
                name: "mode",
                label: "模式",
                type: "select" as const,
                options: (op.modes || []).map((m) => ({ value: m, label: m })),
              };
            }
            if (p === "collapse_spaces") {
              return {
                name: "collapse_spaces",
                label: "同时把连续空格折成一个",
                type: "select" as const,
                options: [
                  { value: "false", label: "否" },
                  { value: "true", label: "是" },
                ],
              };
            }
            return {
              name: p,
              label: p === "from" ? "查找" : p === "to" ? "替换为" : "值",
              type: "text" as const,
              required: p === "from",
            };
          }),
          okText: "预览",
        });
        if (!step2) return;
        for (const [k, v] of Object.entries(step2)) {
          action[k] = k === "collapse_spaces" ? v === "true" : v;
        }
      }

      const actions = [action as unknown as BatchOp];
      const pv = await batchApi.preview(selected, actions);
      if (pv.will_change === 0) {
        setMsg("这些曲目上没有会产生变化的字段");
        return;
      }
      const sample = pv.samples
        .slice(0, 3)
        .map(
          (s) =>
            `${s.rel_path}\n    ` + changeLines(s.changes, t).join("\n    "),
        )
        .join("\n\n");
      const go = await confirmDialog({
        title: `对 ${pv.will_change} 首执行？共 ${pv.total_changes} 处改动`,
        body: `先看前几首的结果：\n\n${sample}`,
        okText: "执行",
      });
      if (!go) return;

      const r = await batchApi.run(selected, actions);
      setMsg(
        `已改 ${r.applied} 首` +
          (r.skipped ? `，跳过 ${r.skipped} 首` : "") +
          (r.locked_fields ? `（其中 ${r.locked_fields} 个字段被锁）` : "") +
          (r.failed ? `，${r.failed} 首失败` : ""),
      );
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `批量动作失败：HTTP ${e.status}` : "批量动作失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  /**
   * 写入文件（GLOSSARY / ADR-0001）：把库值刷进音频文件。
   * 预演（返回将写哪些字段）→ 确认 → 执行；只对待写盘的曲目有效。
   */
  const writeFiles = async () => {
    setBusy(true);
    setMsg(null);
    try {
      const pv = await fileWriteApi.preview(selected);
      if (pv.will_change === 0) {
        setMsg(t("这些曲目没有待写盘的改动"));
        return;
      }
      const sample = pv.items
        .filter((it) => (it.changes?.length ?? 0) > 0)
        .slice(0, 3)
        .map(
          (it) =>
            `#${it.track_id}\n    ` + changeLines(it.changes ?? [], t).join("\n    "),
        )
        .join("\n\n");
      const go = await confirmDialog({
        title: t("写入文件？共 {n} 首 {m} 处改动", { n: pv.will_change, m: pv.total_changes }),
        body: `先看前几首的结果：\n\n${sample}`,
        okText: t("执行"),
      });
      if (!go) return;
      const jobId = (await fileWriteApi.apply(selected)).job_id;
      const r = await fileWriteApi.wait(jobId);
      setMsg(
        t("已写入文件 {n} 首", { n: r.written }) +
          (r.failed ? `，${t("写入失败 {n} 首", { n: r.failed })}` : ""),
      );
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `写入失败：HTTP ${e.status}` : "写入失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  /** #1025：把选中曲目的 sidecar 导出到各自目录（写派生文件，不改音频）。 */
  const exportSidecar = async () => {
    setBusy(true);
    setMsg(null);
    try {
      const go = await confirmDialog({
        title: t("导出 sidecar？共 {n} 首", { n: selected.length }),
        body: t("会写 album.nfo / <stem>.mt.json / <stem>.lrc；不改音频文件。用户改过的 sidecar 会跳过。"),
        okText: t("导出 sidecar"),
      });
      if (!go) return;
      const queued = await sidecarApi.export(selected);
      const r = await waitJob<{
        written: string[];
        skipped: { path: string; reason: string }[];
        missing: { track_id: number; reason: string; path?: string }[];
      }>(queued.job_id);
      const skipped = r.skipped.length + r.missing.length;
      setMsg(
        t("已导出 sidecar {n} 个文件", { n: r.written.length }) +
          (skipped > 0 ? t("，跳过 {n} 项", { n: skipped }) : ""),
      );
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? t("导出 sidecar 失败：HTTP {s}", { s: e.status })
          : t("导出 sidecar 失败：后端不可达"),
      );
    } finally {
      setBusy(false);
    }
  };

  /** 按文件名补空字段：解析是猜的，所以只补**空**的，不动已有值。 */
  const nameToTag = async () => {
    setBusy(true);
    setMsg("正在解析文件名…");
    try {
      const pv = await nametagApi.preview(selected);
      const withFill = pv.items.filter((i) => i.fillable.length > 0);
      if (withFill.length === 0) {
        const conflicts = pv.items.filter((i) => i.conflicts.length > 0).length;
        setMsg(
          conflicts > 0
            ? `没有可补的空字段（${conflicts} 首的文件名与现有值不同，未改）`
            : "没有可从文件名推断出的字段",
        );
        return;
      }
      const totalFields = withFill.reduce((n, i) => n + i.fillable.length, 0);
      const sample = withFill
        .slice(0, 3)
        .map((i) => `#${i.track_id} ${i.fillable.map((f) => f.field).join("/")}`)
        .join("；");
      const go = await confirmDialog({
        title: `按文件名补 ${withFill.length} 首的空字段？`,
        body:
          `会把文件名推断出的值写入标签（共 ${totalFields} 个字段），` +
          "每首都会生成一条版本记录，可回退。只补**空**字段，不覆盖已有值。" +
          `\n\n例如：${sample}`,
        okText: "开始补齐",
      });
      if (!go) {
        setMsg(null);
        return;
      }
      const r = await nametagApi.apply(withFill.map((i) => i.track_id));
      setMsg(
        `已补 ${r.applied} 首` +
          (r.skipped ? `，跳过 ${r.skipped} 首` : "") +
          (r.failed ? `，${r.failed} 首失败` : ""),
      );
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `解析失败：HTTP ${e.status}` : "解析失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  /** 批量刮削：先取建议，再逐首走补丁接口（带版本记录，可回退） */
  const scrapeAll = async () => {
    // 锁定的曲目不参与批量刮削（SPEC-lock-console / T73）。
    //
    // 之前这里直接用 source:{kind:"User"} 逐首写入——而手动写入**绕过**写准入闸门，
    // 于是界面上说「已锁定会被跳过」，实际却照样把标签改了。
    // 现在在提交前就把锁定的剔掉，并在确认框里说清跳过几首。
    //
    // #489 验收 2：锁定项剔除**之后**再按服务端上限 10 首切块，顺序跑完。
    // 旧实现是 selected.slice(0, 10)：选了 16 首只处理前 10 首，错过的那 6 首
    // 既不提示也无法恢复。切块与汇总见 ./scrapeBatchPlan.ts。
    const plan = planScrapeBatches(selected, lockedTargets);
    if (plan.ids.length === 0) {
      setMsg(t("选中的 {n} 首都已被锁定，未执行", { n: plan.selectedCount }));
      return;
    }
    const go = await confirmDialog({
      title: t("批量刮削 {n} 首？", { n: plan.ids.length }),
      body:
        t(
          "会用 AcoustID + MusicBrainz 查询，只保留置信度 ≥85% 的建议；每首写入都会生成版本记录，可在单曲历史里回退。",
        ) +
        (plan.batches.length > 1
          ? t("共 {n} 首，按每批 {m} 首分 {k} 批顺序执行，可随时停止。", {
              n: plan.ids.length,
              m: SCRAPE_BATCH_MAX,
              k: plan.batches.length,
            })
          : "") +
        (plan.lockedCount
          ? `${t("将跳过 {n} 首已锁定项。", { n: plan.lockedCount })}`
          : ""),
      okText: t("开始查询"),
    });
    if (!go) return;
    setBusy(true);
    const gate = createScrapeGate();
    scrapeGateRef.current = gate;
    setScrapeGateState("running");
    setScrapeProgress({ processed: 0, total: plan.ids.length, applied: 0, failed: 0 });
    setMsg(null);
    // 已完成的块：闸外面累加，暂停/继续不改它；异常时 catch 拿它算「已经写了几首」。
    let done: ScrapeRun[] = [];
    try {
      // #755：暂停/继续由闸负责（每块开始前等一次），停止仍然只阻止后面那些块。
      // 已写入的 runs 在闸外面累加 ⇒ 暂停/继续不丢计数。
      const out = await runScrapePlan(plan, gate, {
        scrape: (ids) => scrapeApi.batch([...ids]),
        patch: async (it) => {
          // 迭代 11 / P1-2：批量刮削写入与复核页/全部接受走**同一道**写入门控。
          // source=User 只标记发起者（审计）；origin=scrape-batch 让后端挂上该曲提案的
          // score/分差/来源/冲突证据（以库里提案行为准，防绕过）。
          return tracksApi.patch({
            track_id: it.track_id,
            changes: (it.proposals as Array<{ field: string; from: string | null; to: string | null }>).map(
              (p) => ({ field: p.field, from: p.from, to: p.to }),
            ),
            source: { kind: "User" },
            request_id: `scrape-${it.track_id}-${Date.now()}`,
            // 置信度以库里提案 score 为准（后端权威），这里带上仅作兜底。
            confidence: it.score ?? null,
            // 写入来源（#498 验收 3）：历史页显示「从哪个动作来的」，不是一律「手动编辑」
            origin: "scrape-batch",
          });
        },
        onProgress: (runs, s) => {
          done = [...runs];
          // 每块结束回报一次：用户能看到「12/16」，而不是 32 秒里只有一句静态文案。
          setScrapeProgress({
            processed: s.processed,
            total: plan.ids.length,
            applied: s.applied,
            failed: s.failed,
          });
        },
      });
      const s = out.summary;
      // 只有真的少跑了一块才算中断；最后一块跑完时用户点了停止不算打断。
      const stopped = out.stopped;
      // #15 AC2：`shadow` 档服务端会在每首上贴本组影子报告；按组去重后给出
      // 「这一批会改变多少条」。`legacy` 档没有这个键 ⇒ 一个字都不多说。
      const shadow = summarizeAlbumShadow(out.runs);
      setMsg(
        (stopped ? t("已停止。") : "") +
          t("已刮削 {n} 首", { n: s.applied }) +
          (s.skipped ? t("，跳过 {n} 首（无建议或置信度不足）", { n: s.skipped }) : "") +
          (s.failed ? t("，{n} 首写入失败", { n: s.failed }) : "") +
          (stopped
            ? t("；共 {total} 首，已处理 {n} 首，未处理 {m} 首", {
                total: plan.ids.length,
                n: s.processed,
                m: Math.max(0, plan.ids.length - s.processed),
              })
            : "") +
          (plan.lockedCount ? t("；另有 {n} 首已锁定未动", { n: plan.lockedCount }) : "") +
          // #15 AC2：shadow 档服务端每块都回一份跨组汇总，这里只跨块相加；
          // legacy 档没有该键（shadow 为 null）⇒ 一个字都不多说。
          (shadow
            ? (shadow.unmatched
                ? t("；影子：会改变 {changed} 条（{unmatched} 条源里没配上）", {
                    changed: shadow.changed,
                    unmatched: shadow.unmatched,
                  })
                : t("；影子：会改变 {changed} 条", { changed: shadow.changed })) +
              // #790 验收 3：「现行错误数」运行期算不出来（没有正确答案基准），
              // 只有离线 `mt-eval shadow` 给得出。文案由 API 的说明码触发，
              // 旧服务端不带这个码时这句话不出现。
              (shadow.note === SHADOW_NOTE_CURRENT_ERRORS_OFFLINE_ONLY
                ? t("；其中「现在有多少条是错的」要离线 mt-eval shadow 才算得出")
                : "")
            : ""),
      );
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      // #639：中途失败时前面几块**已经写进库了**（每首一次 patch，append-only 的
      // tag_version 也多了一条）。这里只报一句「失败」会让用户以为什么都没发生、
      // 去重跑一遍，而重跑会把同样的字段再写一次。所以失败消息也按已有的 runs 汇总，
      // 把「已刮削 K 首 / 已处理 N / 未处理 M」写在失败原因前面。
      // 第一块就失败时 processed === 0：保持纯失败原因，不出现「已刮削 0 首」这种噪音。
      const s = summarizeScrapeRuns(done, plan.ids.length);
      const reason =
        e instanceof ApiError
          ? t("批量刮削失败：HTTP {n}", { n: e.status })
          : t("批量刮削失败：后端不可达");
      if (s.processed > 0) {
        setMsg(
          t("已刮削 {n} 首", { n: s.applied }) +
            (s.failed ? t("，{n} 首写入失败", { n: s.failed }) : "") +
            t("；共 {total} 首，已处理 {n} 首，未处理 {m} 首", {
              total: plan.ids.length,
              n: s.processed,
              m: Math.max(0, plan.ids.length - s.processed),
            }) +
            "；" +
            reason,
        );
        // 部分写入已经落库，列表必须刷新，否则界面还停在失败前的旧数据上。
        void qc.invalidateQueries({ queryKey: ["tracks"] });
      } else {
        setMsg(reason);
      }
    } finally {
      setBusy(false);
      setScrapeProgress(null);
      // 闸用完即弃：下一次批量刮削必须从「运行中」重新开始，不能继承上一次的暂停/停止。
      scrapeGateRef.current = null;
      setScrapeGateState("running");
    }
  };

  const trashAll = async () => {
    const go = await confirmDialog({
      title: `把选中的 ${selected.length} 首移入回收区？`,
      body:
        `共 ${selected.length} 首会移到回收区，保留 30 天，期间可以随时恢复。` +
        (alreadyLocked > 0 ? `\n其中 ${alreadyLocked} 首已加锁：锁不会阻止删除。` : ""),
      okText: "移入回收区",
      danger: true,
    });
    if (!go) return;
    setBusy(true);
    setMsg(null);
    let ok = 0;
    let fail = 0;
    for (const id of selected) {
      try {
        await tracksApi.remove(id);
        ok += 1;
      } catch (e) {
        fail += 1;
        if (e instanceof ApiError && e.status === 403) {
          setBusy(false);
          setMsg("只读模式不允许删除（服务端启动参数或音乐目录不可写）");
          return;
        }
      }
    }
    setBusy(false);
    setMsg(`已移入回收区 ${ok} 首${fail ? `，${fail} 首失败` : ""}`);
    void qc.invalidateQueries({ queryKey: ["tracks"] });
    void qc.invalidateQueries({ queryKey: ["trash"] });
    onClear();
  };

  return (
    <div className="batch-bar" data-testid="batch-bar" role="region" aria-label="批量操作">
      <span className="batch-count">
        
        {t("已选")} <b>{selected.length}</b>  {t("首")}
        {alreadyLocked > 0 && (
          <span className="batch-pre">（其中 {alreadyLocked} 首已加锁）</span>
        )}
      </span>
      {msg && (
        <span className="batch-msg" data-testid="batch-msg">
          {msg}
        </span>
      )}
      {scrapeProgress && (
        <span className="batch-msg" data-testid="batch-scrape-progress">
          {t("刮削中 {done}/{total}", {
            done: scrapeProgress.processed,
            total: scrapeProgress.total,
          })}
          {` · ${t("已刮削 {n} 首", { n: scrapeProgress.applied })}`}
          {scrapeProgress.failed
            ? ` · ${t("写入失败 {n} 首", { n: scrapeProgress.failed })}`
            : ""}
        </span>
      )}
      {scrapeProgress && (
        <button
          className="btn btn-subtle"
          data-testid="batch-scrape-pause"
          onClick={() => {
            const gate = scrapeGateRef.current;
            if (!gate) return;
            if (scrapeGateState === "paused") {
              gate.resume();
              setScrapeGateState("running");
              setMsg(t("已继续：从未处理的批次接着跑。"));
            } else {
              gate.pause();
              setScrapeGateState("paused");
              setMsg(t("已暂停：当前批跑完后不再开始下一批，点「继续」接着跑。"));
            }
          }}
          disabled={scrapeGateState === "stopped"}
        >
          {scrapeGateState === "paused" ? t("继续") : t("暂停")}
        </button>
      )}
      {scrapeProgress && (
        <button
          className="btn btn-subtle"
          data-testid="batch-scrape-stop"
          disabled={scrapeGateState === "stopped"}
          onClick={() => {
            // #755：停止不可逆，且要能把「暂停中」叫醒——否则暂停中的循环永远等下去。
            scrapeGateRef.current?.stop();
            setScrapeGateState("stopped");
            setMsg(t("已请求停止：已经发出的一批会跑完，后面的不再开始。"));
          }}
        >
          {t("停止")}
        </button>
      )}
      {scrapeProgress && scrapeGateState !== "running" && (
        <span className="batch-msg" data-testid="batch-scrape-gate">
          {scrapeGateState === "paused" ? t("已暂停，进度保持不动") : t("已请求停止")}
        </span>
      )}
      {/* #489 验收 3：状态变化要能被读屏播报（界面本身就是状态条，见 role=status） */}
      <span className="visually-hidden" role="status" aria-live="polite" data-testid="batch-live">
        {scrapeProgress
          ? t("刮削中 {done}/{total}", {
              done: scrapeProgress.processed,
              total: scrapeProgress.total,
            })
          : (msg ?? "")}
      </span>
      <span className="spacer" />
      <span className="batch-sep" />
      <button
        className="btn btn-ghost"
        disabled={busy}
        onClick={() => {
          if (selected.length === 1) {
            nav(`/match?track=${selected[0]}`, { state: { from: "/library" } });
            return;
          }
          nav(`/match?track=${selected[0]}`, { state: { from: "/library" } });
          setMsg("匹配按单首处理，已打开第一首；其余可逐首确认");
        }}
        title="匹配按单首处理"
      >
        
        {t("匹配")}
      </button>
      <button
        className="btn btn-ghost"
        data-testid="batch-scrape"
        disabled={busy}
        onClick={() => void scrapeAll()}
        title={t("AcoustID + MusicBrainz 批量刮削（每批最多 10 首，自动分批）")}
      >
        {t("批量刮削")}
      </button>
      <button
        className="btn btn-ghost"
        data-testid="batch-write-files"
        disabled={busy}
        onClick={() => void writeFiles()}
        title={t("把数据库里的标签真值刷进音频文件")}
      >
        {t("写入文件")}
      </button>
      <button
        className="btn btn-ghost"
        data-testid="batch-export-sidecar"
        disabled={busy}
        onClick={() => void exportSidecar()}
        title={t("把选中曲目的 album.nfo / .mt.json / .lrc 写到音乐目录；不改音频文件")}
      >
        {t("导出 sidecar")}
      </button>
      <button
        className="btn btn-ghost"
        disabled={busy}
        onClick={() => void batchAction()}
        title="对选中的曲目做批量文本动作（替换/大小写/去空白/设为/清空/按文件名）"
      >
        批量动作
      </button>
      <button
        className="btn btn-ghost"
        disabled={busy}
        onClick={() => void nameToTag()}
        title="用文件名推断缺失字段（只补空字段，不覆盖已有值）"
      >
        按文件名补全
      </button>
      <button
        className="btn btn-ghost"
        data-testid="batch-lock-all"
        disabled={busy || willLock === 0}
        onClick={() => void lockAll()}
        title={willLock === 0 ? "选中的曲目都已加锁" : `将给 ${willLock} 首加锁`}
      >
        {busy ? t("处理中…") : willLock === 0 ? "已全部加锁" : `批量加锁 ${willLock}`}
      </button>
      <button className="btn btn-ghost" data-testid="batch-trash" disabled={busy} onClick={() => void trashAll()}>
        
        {t("移入回收区")}
      </button>
      <button className="btn btn-subtle" data-testid="batch-clear" disabled={busy} onClick={onClear}>
        
        {t("清除选择")}
      </button>
    </div>
  );
}
