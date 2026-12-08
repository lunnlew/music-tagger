import type { ScrapeProposalItem } from "../../api/client";

/**
 * 专辑聚合组头要的两个数（#864 / 父单 #1 故事 27、spec §9）。
 *
 * spec §9 要求专辑聚合「一次展示『这张专辑 N 首、M 条建议、最高风险』」：
 * N 首是组内条数（页面自己数），**M 条建议**与**最高风险**由本函数给出，
 * 让用户不必逐行扫完就能决定「要不要一次接受整张」。
 */
export type GroupHeadline = {
  /** 组内建议字段条数：把每条的 `proposals` 数相加（一条建议 = 一个字段的新值）。 */
  fields: number;
  /**
   * 组内最高风险（0–1 小数，展示口径同 `riskText`）；**全组都没有可用 `risk` 时为 null**。
   *
   * 只认有限数：旧 payload 可能干脆没有 `risk` 键，也可能带 `null`。
   * 「没有风险数值」不等于 0 —— 那会让组头凭空长出「最高风险 0」（最不危险），
   * 正好与用户需要的提示相反，所以整组都没有可用值时返回 null、界面不渲染。
   */
  topRisk: number | null;
};

/**
 * 算出组头的「M 条建议」与「最高风险」。
 *
 * 组内顺序无关：风险取最大值，条数求和。空组返回 `{ fields: 0, topRisk: null }`
 * —— 调用方只在组内 ≥2 首时才渲染组头，空组不是正常输入。
 */
export function groupHeadline(items: readonly ScrapeProposalItem[]): GroupHeadline {
  let fields = 0;
  let topRisk: number | null = null;
  for (const p of items) {
    // 旧 payload 可能缺 `proposals`（类型上必填，线上不保证）⇒ 当 0 条，不抛。
    if (Array.isArray(p.proposals)) fields += p.proposals.length;
    const r = p.risk;
    if (typeof r === "number" && Number.isFinite(r) && (topRisk === null || r > topRisk)) {
      topRisk = r;
    }
  }
  return { fields, topRisk };
}
