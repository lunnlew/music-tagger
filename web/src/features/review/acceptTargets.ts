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

/**
 * 行内单条「接受」按钮是否可用。本函数自己按 flags.readOnly 门闩：只读时写接口
 * （tracksApi.patch）会被后端 403 拒绝，行内按钮必须与抽屉 / 批量入口一样禁用。
 * 可写时只看忙碌 / 本会话已处理 / 有无实质字段改动，**不看置信度**——传入
 * score===null 的文本兜底建议同样返回可用，与抽屉按钮、批量入口口径一致。
 */
export function canAcceptInline(
  p: ScrapeProposalItem,
  flags: {
    readOnly: boolean;
    busy: boolean;
    resolved: boolean;
    hasRealChanges: (p: ScrapeProposalItem) => boolean;
  },
): boolean {
  return !flags.readOnly && !flags.busy && !flags.resolved && flags.hasRealChanges(p);
}

/**
 *「只接受高置信度（≥90%）」的入口：先走统一可接受集合（排除已处理 /
 * 无实质改动项），再按置信度筛，避免对已 handled 的项重复调用 acceptOne。
 * pct 由调用方注入，便于纯函数测试。
 */
export function selectHighConfidence(
  items: readonly ScrapeProposalItem[],
  handled: ReadonlySet<number>,
  hasRealChanges: (p: ScrapeProposalItem) => boolean,
  pct: (s: number | null | undefined) => number | null,
): ScrapeProposalItem[] {
  return selectAcceptable(items, handled, hasRealChanges).filter((p) => {
    const score = pct(p.score);
    return score !== null && score >= 90;
  });
}
