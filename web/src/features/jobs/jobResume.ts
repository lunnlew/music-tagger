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
