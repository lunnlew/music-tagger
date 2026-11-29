import type { ScrapeProposalItem } from "../../api/client";

/**
 * 手动「接受建议」的可接受项：由调用方判定是否有实质字段变更，且本次会话尚未处理。
 * 置信度为空的文本兜底建议同样可手动接受——`acceptOne` 不按置信度拦截，
 * 批量接受与「接受整张专辑」必须口径一致，不能让整组按钮静默少处理。
 */
export function selectAcceptable(
  items: readonly ScrapeProposalItem[],
  handled: ReadonlySet<number>,
  hasRealChanges: (p: ScrapeProposalItem) => boolean,
): ScrapeProposalItem[] {
  return items.filter((p) => hasRealChanges(p) && !handled.has(p.track_id));
}
