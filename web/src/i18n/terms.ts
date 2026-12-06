/**
 * 界面状态词的**唯一来源**（#494 验收 2）。
 *
 * 为什么需要它：
 *
 * 同一个「等人工确认的建议」在不同屏上曾被叫成三个词——左栏「待确认」、
 * 底栏与筛选徽标「待复核」、任务中心「待补标签」，而 `GLOSSARY.md` 的正名是
 * **建议**（状态 pending，`scrape_proposal.status='pending'`），对应动作是**复核**。
 * 用户在同一屏看到「待复核 2」与「待确认」两个词，会以为是两件事。
 *
 * 口径（按 `GLOSSARY.md`）：
 *
 * - 队列条目 = **建议**；处于 pending 的建议 = **待复核建议**。界面里的计数标签
 *   一律用「待复核」（动词短语，与「复核」这个动作词对齐）。
 * - 「待确认」只保留给**编码修复的歧义态**（`EncodingPage` 的 `ambiguous`：
 *   前两名分差 < 0.15 时保留原值、标为待确认）。那不是建议，是两个候选打平，
 *   与本表的「待复核」不是同一件事，不能合并。
 * - 「待补标签」是**后台补标签队列**（`counts.tag_pending`：还没读到真实标签、
 *   或标签是从文件名推断的）。它也不是建议，不能并进「待复核」。
 * - 「缺标签」是**当前没有 title/artist** 的曲目（`counts.missing`），
 *   与「待补标签」是两组不同的曲目，数字也不同。
 *
 * 所以本文件登记的只是**用词**：哪个中文词在界面里代表哪个概念。
 * 数量口径仍由 `libraryCountsView`（client.ts）与后端 counts 决定，不在这里。
 *
 * 改动约定：界面文案位置只用这里导出的常量，不要重写字面量。
 * `scripts/ui-terms.test.mjs` 会扫 `web/src` 的文案位置并对照这里登记的口径。
 */

/** 一条待人工确认的建议（`scrape_proposal.status='pending'`）。 */
export const TERM_SUGGESTION_REVIEW = "待复核";

/** 编码修复的歧义态：两个候选打平，保留原值。**不是**建议。 */
export const TERM_ENCODING_AMBIGUOUS = "待确认";

/** 后台补标签队列（`counts.tag_pending`）。**不是**建议。 */
export const TERM_TAG_PENDING = "待补标签";

/** 当前没有 title/artist 的曲目（`counts.missing`）。 */
export const TERM_MISSING_TAGS = "缺标签";

/**
 * `counts.missing` 在**窄卡片**里的短写（StageRail 库卡三格）。
 *
 * 与 `TERM_MISSING_TAGS` 是同一个数，不是同义混用：库卡每格只放得下两个字，
 * 长写在布局里会挤掉「曲目 / 已识别」。**有意保留的短写，不要「统一」掉。**
 */
export const TERM_MISSING_TAGS_SHORT = "待补";

/** 后台补标签队列（`counts.tag_pending`）在任务中心的标签。 */
export const TERM_TAG_PENDING_JOB = "待补标签";

/** 复核队列的名词（左栏「复核」、复核页标题）。 */
export const TERM_REVIEW_QUEUE = "复核";
