import type { JobRow } from "../../api/client";

/**
 * 常驻 scrape 作业被取消后，worker 会停在等待状态（避免继续处理新曲目）。
 * 它不在 task center 的「进行中/暂停」组里，必须给一个显式恢复入口，
 * 否则只能靠内部 API 才能让 4 个 shard 重新工作（H1）。
 */
export const isCancelledScrape = (j: Pick<JobRow, "status" | "kind">) =>
  j.status === "cancelled" && j.kind === "scrape";

/** 暂停的任意任务、以及被取消的 scrape 任务，应显示「恢复/继续」。 */
export const canResumeJob = (j: Pick<JobRow, "status" | "kind">) =>
  j.status === "paused" || isCancelledScrape(j);

/**
 * 任务中心列表里哪些作业要画进度条。
 *
 * 进行中 / 排队 / 暂停的作业本来就有进度；被取消的常驻 scrape 作业在取消后
 * 后端仍会把 processed/total 写进 job 行（scrape_job_write_progress 的 CASE
 * 保 cancelled），所以这一格也要像 paused 一样画出来（N3b）。
 *
 * 抽成导出函数是为了让守卫能直接对行为求真值表，而不是在源码里找 token。
 */
export const shouldShowJobProgress = (j: Pick<JobRow, "status" | "kind">) =>
  j.status === "running" ||
  j.status === "queued" ||
  j.status === "paused" ||
  isCancelledScrape(j);

/**
 * 一个任务只归一个组：按 **status** 判定，不看 `error` 字段。
 *
 * 旧实现把 `!!j.error` 也当失败，于是重启后恢复运行的 scrape 任务
 * （status=running 但留着上一轮启动清理写的 error）会同时进「进行中」和
 * 「失败」两组、被数两次：总任务 3 个却数出 4 个，还挂着过期错误文案。
 * 错误只在 status 真的是 `failed` 时才展示。
 */
export type JobBucket = "active" | "done" | "failed";

export function jobBucket(j: Pick<JobRow, "status">): JobBucket {
  switch (j.status) {
    case "running":
    case "queued":
    case "paused":
      return "active";
    case "done":
    case "cancelled":
      return "done";
    case "failed":
    default:
      return "failed";
  }
}

/** 任务中心顶栏计数：同样只按 status 归类，保证 running + done + failed 与列表一致。 */
export function jobCounts(jobs: Pick<JobRow, "status">[]): {
  running: number;
  done: number;
  failed: number;
} {
  let running = 0;
  let done = 0;
  let failed = 0;
  for (const j of jobs) {
    if (j.status === "failed") failed += 1;
    else if (j.status === "done") done += 1;
    else if (j.status === "running" || j.status === "queued") running += 1;
  }
  return { running, done, failed };
}

/**
 * 建库时启动的扫描作业（#482）。
 *
 * Onboarding 里 `POST /api/scan` 拿到的是 job_id，随后立刻跳到曲库页；
 * 曲库页原来只认「我在这一页点的扫描」，于是后台作业跑完了也没人去取它的进度和结果 ——
 * 界面停在「未建库 / 0 首」，用户只能 F5。
 *
 * 所以把一个「待接上的扫描作业」记在 sessionStorage：
 * - 用 sessionStorage 而不是 localStorage：换标签页/换窗口不该继承别人的作业；
 * - 取一次就删（见 `takePendingScanJob`）：曲库页重挂不能把同一个作业接两遍；
 * - 解析失败一律当没有：脏数据不能把页面卡在「扫描中」。
 */
export const PENDING_SCAN_KEY = "mt.scan.pending";

export interface PendingScanJob {
  jobId: number;
  libraryId: number;
}

const isPositiveInt = (v: unknown): v is number =>
  typeof v === "number" && Number.isInteger(v) && v > 0;

/** 纯解析：坏值（缺字段 / 非整数 / 非正数 / 不是 JSON）一律返回 null。 */
export function parsePendingScanJob(raw: string | null | undefined): PendingScanJob | null {
  if (!raw) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (typeof parsed !== "object" || parsed === null) return null;
  const { jobId, libraryId } = parsed as Record<string, unknown>;
  if (!isPositiveInt(jobId) || !isPositiveInt(libraryId)) return null;
  return { jobId, libraryId };
}

/** 记下「建库后那条扫描作业」，曲库页挂载时接上（失败也无所谓：顶多回到要刷新）。 */
export function rememberPendingScanJob(job: PendingScanJob): void {
  try {
    sessionStorage.setItem(PENDING_SCAN_KEY, JSON.stringify({ jobId: job.jobId, libraryId: job.libraryId }));
  } catch {
    // 隐私模式 / 配额满：不记就是了
  }
}

/** 取出并清掉。同一个作业只能被接一次，避免重复轮询和重复提示。 */
export function takePendingScanJob(): PendingScanJob | null {
  let raw: string | null = null;
  try {
    raw = sessionStorage.getItem(PENDING_SCAN_KEY);
  } catch {
    return null;
  }
  const job = parsePendingScanJob(raw);
  try {
    sessionStorage.removeItem(PENDING_SCAN_KEY);
  } catch {
    // 清不掉也不影响本次结果
  }
  return job;
}

// ---------------------------------------------------------------------------
// 任务中心的指标口径（#481 现象 2 / 验收 2）
// ---------------------------------------------------------------------------
// 现场（`artifacts/ux/shots/ui-23-jobs-scan-selected.png`）：选中的是一个「扫描曲库」
// 任务，头上却写着「找到匹配 2 / 没找到 0 / 还在队列里 0 / 预计还要 —」——那是曲库
// 全局的刮削数；右栏又写「已找到的 0 首」。同一屏三个数字来自三个源，用户不知道
// 该信哪个，也就判断不了「还有没有活要干」。
//
// 规则：指标跟着**选中的那个任务**的类型走（扫描 / 刮削 / 整理 / 导入各一套词），
// 数字只取该任务的 payload report；取不到数就是「无结果」，不用破折号假装有值。

export type JobStat = {
  key: string;
  /** i18n key（中文原文） */
  label: string;
  value: number | null;
};

export type JobTab = {
  /** 有计数时的标题模板（含 {n}） */
  label: string;
  /** 取不到数时的标题：只描述「是哪一类」，不假装有 0 个 */
  empty: string;
  n: number | null;
};

export type JobFamily = "scan" | "scrape" | "organize" | "import" | "write" | "purge";

/**
 * 任务 kind → 指标口径。
 *
 * 归族必须跟**后端 payload 的字段**一致：`write-file` 的报告是
 * `{written, noop, skipped, failed}`，`trash-purge` 的是 `{purged, errors[]}`，
 * 两者都跟刮削/整理不是同一套字段。以前把它们塞进 scrape/organize，
 * 于是「写入失败」在界面上写成「没找到」、「刚清完 3 首」四格全是「无结果」，
 * 右栏明细却又有数——同屏两套口径（#512 第 3 条 / #481 验收 2）。
 *
 * 未登记的一律按刮削处理（其余 kind 共用同一份 report 字段）。
 */
export function jobFamily(kind: string): JobFamily {
  if (kind === "scan") return "scan";
  if (kind === "write-file") return "write";
  if (kind === "trash-purge") return "purge";
  if (kind.startsWith("organize")) return "organize";
  if (kind.startsWith("import")) return "import";
  return "scrape";
}

/** 取一个计数：数字直接用，数组按长度（`trash-purge` 的 `errors` 是列表）。 */
const metric = (rep: Record<string, unknown> | null, key: string): number | null => {
  const v = rep?.[key];
  if (typeof v === "number" && Number.isFinite(v)) return v;
  if (Array.isArray(v)) return v.length;
  return null;
};

/** 顶部四个指标：每个任务类型一套词，字段名与后端 report 一一对应。 */
export function jobStats(kind: string, report: Record<string, unknown> | null): JobStat[] {
  const s = (key: string, label: string): JobStat => ({ key, label, value: metric(report, key) });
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
    case "write":
      // 后端 routes/writefile.rs 的 payload：written / noop / skipped / failed
      return [
        s("written", "写入文件"),
        s("noop", "无需改动"),
        s("skipped", "跳过"),
        s("failed", "失败"),
      ];
    case "purge":
      // 后端 routes/organize.rs 的 trash-purge payload：purged / errors[]
      return [s("purged", "已清理"), s("errors", "失败")];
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
  if (key === "failed" || key === "read_failed" || key === "conflicts" || key === "errors") return "fail";
  if (key === "skipped" || key === "unchanged" || key === "tags_deferred" || key === "noop") return "wait";
  if (key === "audio" || key === "added" || key === "applied" || key === "moved" || key === "written" || key === "purged") return "ok";
  return "";
}

/**
 * 右栏两个 tab 的标题与计数。
 *
 * 扫描任务没有「找到/没找到」，硬套那套词就是第二种口径；所以非刮削任务第一格
 * 写「结果统计」，第二格写它自己真正会失败的那一项。
 */
export function jobTabs(
  kind: string,
  report: Record<string, unknown> | null,
): { found: JobTab; miss: JobTab } {
  switch (jobFamily(kind)) {
    case "scan":
      return {
        found: { label: "结果统计", empty: "结果统计", n: null },
        miss: { label: "读不出的 {n} 首", empty: "读不出的曲目", n: metric(report, "read_failed") },
      };
    case "organize":
    case "import":
      return {
        found: { label: "结果统计", empty: "结果统计", n: null },
        miss: { label: "失败的 {n} 首", empty: "失败的曲目", n: metric(report, "failed") },
      };
    case "write":
      // 写文件任务的「失败」就是写入失败，不能说成「没找到」——它根本没在找东西。
      return {
        found: { label: "已写入的 {n} 首", empty: "已写入的曲目", n: metric(report, "written") },
        miss: { label: "写入失败的 {n} 首", empty: "写入失败的曲目", n: metric(report, "failed") },
      };
    case "purge":
      return {
        found: { label: "已清理的 {n} 项", empty: "已清理的条目", n: metric(report, "purged") },
        miss: { label: "清理失败的 {n} 项", empty: "清理失败的条目", n: metric(report, "errors") },
      };
    default:
      return {
        found: {
          label: "已找到的 {n} 首",
          empty: "已找到的曲目",
          n: metric(report, "applied") ?? metric(report, "updated") ?? metric(report, "added"),
        },
        miss: { label: "没找到的 {n} 首", empty: "没找到的曲目", n: metric(report, "failed") },
      };
  }
}

/** 没有这个数时的写法：说「无结果」，不写破折号。 */
export const NO_RESULT = "无结果";

/**
 * 指标数值文案。0 是「有结果且为零」，与「无结果」是两回事。
 *
 * 只管**数字**：取不到数时返回 i18n key `NO_RESULT`，由页面用 `t()` 翻成当前语言
 * （英文界面直出「无结果」是另一种看不懂）。想在纯函数里拿到成品文案就自己套 `t()`。
 */
export function jobStatText(v: number | null): string {
  return v == null ? NO_RESULT : v.toLocaleString("zh-CN");
}

/**
 * tab 标题：先按 key 取译文，再把计数填进去。
 *
 * - 模板里没有 {n}（「结果统计」）→ 原样返回；
 * - 有 {n} 但取不到数 → 用 `empty`（「读不出的曲目」），**不写 0**：
 *   顶部同一事实写「无结果」，右栏写「0 首」就是又一种同屏矛盾（#481 现象 2）。
 */
export function fillTab(template: string, n: number | null, empty: string): string {
  if (!template.includes("{n}")) return template;
  if (n == null) return empty;
  return template.split("{n}").join(n.toLocaleString("zh-CN"));
}

/**
 * 这条任务有没有「结果」可看（#498 验收 1）。
 *
 * 判据是它自己那套指标里至少有一个数：扫描看 audio/added/unchanged，
 * 刮削看 applied/failed，整理看 moved/failed，写文件看 written/failed，
 * 回收区清理看 purged/errors……都不需要另立一张表。
 * 0 也算有结果（「跑了，结果为零」），没有 payload 或 payload 不是 JSON 才算无结果。
 */
export function jobHasReport(job: Pick<JobRow, "payload" | "kind">): boolean {
  if (!job.payload) return false;
  let rep: Record<string, unknown> | null = null;
  try {
    const v = JSON.parse(job.payload);
    rep = (v?.report ?? v?.reports?.[0]?.report ?? v) as Record<string, unknown>;
  } catch {
    return false;
  }
  return jobStats(job.kind, rep).some((s) => s.value != null);
}

/**
 * 结果区那句摘要：必须说清这类任务**会不会动音频文件**。
 *
 * 原来所有非扫描/非刮削任务都套「结果只写进数据库，不会改动你的音频文件」——
 * 对整理（移动/改名）、写文件（刷盘）、清理回收站（真删）、勾了「写入音频」的补封面
 * 都是假话（#512 第 3 条）。这里按 kind 收敛成一张表，页面只负责取文案，
 * 加新一族时也只有这一处要改。
 *
 * 返回 i18n key（中文原文）；带 `{n}` 的模板由调用方填数。
 */
export function jobLeadKey(kind: string): string {
  if (kind === "scan") return "这一批扫描音乐文件夹入库。只读取文件，不会改动你的音频文件。";
  if (kind.startsWith("scrape") || kind === "fingerprint") {
    return "这一批给 {n} 首曲目找标签。结果只写进数据库，不会改动你的音频文件。";
  }
  if (jobFamily(kind) === "write") return "这一批把你确认过的标签刷进音频文件。写盘前留快照，可以回退。";
  if (jobFamily(kind) === "purge") return "这一批清理回收区里已过保存期的条目，会真删除文件。";
  if (jobFamily(kind) === "organize") return "这一批按模板移动/改名音频文件；移动前留快照，可以撤销。";
  if (kind === "cover-fill") return "这一批给曲目补封面；勾了「写入音频」时会改动音频文件。";
  return "结果只写进数据库，不会改动你的音频文件。";
}

/**
 * 右栏空态那句补充说明，与 `jobLeadKey` **同一张表**：不谎称「不会改动音频文件」。
 *
 * 两者必须同口径——同一屏上下两句话互相矛盾，比两处都说错更糟
 * （验证 r3 的阻塞项就是这么来的：摘要说会改音频，紧邻的空态说明说不改）。
 * 返回 i18n key（中文原文）。
 */
export function jobEmptyNoteKey(kind: string): string {
  if (jobFamily(kind) === "write") return "写文件任务会改动音频文件；写盘前留快照，可以回退。";
  if (jobFamily(kind) === "purge") return "清理任务会真删除回收区里的文件，删掉后不能从回收区恢复。";
  if (jobFamily(kind) === "organize") return "整理任务会移动/改名音频文件；移动前留快照，可以撤销。";
  if (kind === "cover-fill") return "补封面任务在勾了「写入音频」时会改动音频文件。";
  return "结果只写进数据库，不会改动你的音频文件。";
}

/**
 * 默认选中哪个任务（#498 验收 1）：运行中/排队 → 最近一条**有结论的** → 最新一条。
 *
 * 原来直接取 `jobs[0]`（最新一条）。新任务（尤其刚建库的扫描）可能还没有任何
 * 报告，首屏指标全是「无结果」，用户读到的是「什么都没发生」。
 *
 * 「有结论」= 有报告（`jobHasReport`，0 也算）**或** 有 error。后者不能漏：
 * 最新一条刚失败、还没写 payload 时，把它跳过去等于把失败藏到列表里。
 *
 * 列表本身按新→旧排（后端返回顺序），所以 `find` 拿到的就是「最近一条」。
 */
export function pickFocusJob(jobs: JobRow[]): JobRow | null {
  const active = jobs.find((j) => j.status === "running" || j.status === "queued");
  if (active) return active;
  return jobs.find((j) => jobHasReport(j) || !!j.error) ?? jobs[0] ?? null;
}
