/**
 * 全库时间线「这次写入改了哪些字段」的一行摘要（#984）。
 *
 * 后端在 `GET /api/versions` 每行给出 `changed`（相对**同一曲目上一版**变化的字段 key）
 * 与 `baseline`（该曲目没有更早的版本）。这里把它翻译成一行用户可见文案。
 *
 * 为什么单独抽一个模块：直接内联进 `HistoryPage` 的话，摘要逻辑没法在 node 里断言
 * （要用 identity t 直接调函数，而不是渲染整页去发现）。
 */

export type TimelineChangeKind = "baseline" | "none" | "changed";

export interface TimelineChangeSummary {
  /** 已经过 t() 的用户可见文案 */
  text: string;
  kind: TimelineChangeKind;
}

/** 字段 key → i18n key（中文原文）。未知 key 原样显示（与 `PrecisionBreakdown` 同口径）。 */
const FIELD_LABEL: Record<string, string> = {
  title: "标题",
  artist: "艺术家",
  album: "专辑",
  album_artist: "专辑艺术家",
  year: "年份",
  track_no: "轨号",
  genre: "流派",
  composer: "作曲",
  label: "厂牌",
  catalog_no: "发行编号",
  barcode: "条码",
  isrc: "ISRC",
  language: "语言",
  media: "介质",
  bpm: "BPM",
};

type Translate = (key: string, vars?: Record<string, string | number>) => string;

export function timelineChangeSummary(
  changed: readonly string[] | undefined,
  baseline: boolean | undefined,
  t: Translate,
): TimelineChangeSummary {
  if (baseline) return { text: t("首次写入"), kind: "baseline" };
  const keys = changed ?? [];
  if (keys.length === 0) return { text: t("无字段变化"), kind: "none" };
  const labels = keys.map((k) => t(FIELD_LABEL[k] ?? k));
  return {
    text: `${t("改动 {n} 个字段", { n: keys.length })} · ${labels.join("、")}`,
    kind: "changed",
  };
}
