/**
 * 任务中心顶部四个指标的**口径**（#481 现象 2 / 验收 2）。
 *
 * 现场（`artifacts/ux/shots/ui-23-jobs-scan-selected.png`）：选中的是一个「扫描曲库」
 * 任务，头上却写着「找到匹配 2 / 没找到 0 / 还在队列里 0 / 预计还要 —」——那是曲库
 * 全局的刮削数；右栏又写「已找到的 0 首」。同一屏三个数字来自三个源，用户不知道
 * 该信哪个，也就判断不了「还有没有活要干」。
 *
 * 规则：
 * - 指标跟着**选中的那个任务**的类型走（扫描 / 刮削 / 整理 / 导入各一套词）；
 * - 数字只取该任务的 payload report，不再拿全局 counts 冒充单任务结果；
 * - 取不到数就是「无结果」，不用破折号假装有值。
 *
 * 本模块是纯函数，页面只负责渲染：这样「同一屏同一事实只有一个来源」能被测试钉住。
 */

export type JobStat = {
  key: string;
  /** i18n key（中文原文） */
  label: string;
  value: number | null;
};

export type JobTab = { label: string; n: number | null };

export type JobFamily = "scan" | "scrape" | "organize" | "import";

/** 任务 kind → 指标口径。未登记的一律按刮削处理（它们共用同一份 report 字段）。 */
export function jobFamily(kind: string): JobFamily {
  if (kind === "scan") return "scan";
  if (kind.startsWith("organize") || kind === "trash-purge") return "organize";
  if (kind.startsWith("import")) return "import";
  return "scrape";
}

const num = (rep: Record<string, unknown> | null, key: string): number | null => {
  const v = rep?.[key];
  return typeof v === "number" && Number.isFinite(v) ? v : null;
};

/** 顶部四个指标：每个任务类型一套词，字段名与后端 report 一一对应。 */
export function jobStats(kind: string, report: Record<string, unknown> | null): JobStat[] {
  const s = (key: string, label: string): JobStat => ({ key, label, value: num(report, key) });
  switch (jobFamily(kind)) {
    case "scan":
      // 音频 = 新增 + 更新 + 未变（scanim 的划分，见 scan_report_partitions_…）
      return [
        s("audio", "音频"),
        s("added", "新增"),
        s("unchanged", "未变"),
        s("read_failed", "读不出"),
      ];
    case "organize":
      return [s("moved", "移动"), s("skipped", "跳过"), s("failed", "失败"), s("conflicts", "冲突")];
    case "import":
      return [s("updated", "导入"), s("skipped", "跳过"), s("failed", "失败"), s("total", "这一批")];
    default:
      return [
        s("applied", "找到匹配"),
        s("failed", "没找到"),
        s("embedded", "写入音频"),
        s("tags_deferred", "待补标签"),
      ];
  }
}

/** 指标配色：只按语义给色，不按位置——否则「新增」会跟着第二格变红。 */
export function statTone(key: string): "ok" | "fail" | "wait" | "" {
  if (key === "failed" || key === "read_failed" || key === "conflicts") return "fail";
  if (key === "skipped" || key === "unchanged" || key === "tags_deferred") return "wait";
  if (key === "audio" || key === "added" || key === "applied" || key === "moved") return "ok";
  return "";
}

/**
 * 右栏两个 tab 的标题与计数。
 *
 * 扫描任务没有「找到/没找到」，硬套那套词就是第二种口径；所以非刮削任务第一格
 * 写「结果统计」，第二格写它自己真正会失败的那一项。
 */
export function jobTabs(kind: string, report: Record<string, unknown> | null): {
  found: JobTab;
  miss: JobTab;
} {
  switch (jobFamily(kind)) {
    case "scan":
      return {
        found: { label: "结果统计", n: null },
        miss: { label: "读不出的 {n} 首", n: num(report, "read_failed") },
      };
    case "organize":
    case "import":
      return {
        found: { label: "结果统计", n: null },
        miss: { label: "失败的 {n} 首", n: num(report, "failed") },
      };
    default:
      return {
        found: {
          label: "已找到的 {n} 首",
          n: num(report, "applied") ?? num(report, "updated") ?? num(report, "added"),
        },
        miss: { label: "没找到的 {n} 首", n: num(report, "failed") },
      };
  }
}

/** 没有这个数时的写法：说「无结果」，不写破折号。 */
export const NO_RESULT = "无结果";

/** 指标数值文案。0 是「有结果且为零」，与「无结果」是两回事。 */
export function jobStatText(v: number | null): string {
  return v == null ? NO_RESULT : v.toLocaleString("zh-CN");
}

/** tab 标题：先按 key 取译文，再把计数填进去（「结果统计」这类没有 {n} 就原样返回）。 */
export function fillTab(template: string, n: number | null): string {
  return template.split("{n}").join((n ?? 0).toLocaleString("zh-CN"));
}
