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
