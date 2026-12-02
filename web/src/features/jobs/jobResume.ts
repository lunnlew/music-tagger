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
