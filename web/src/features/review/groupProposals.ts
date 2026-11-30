import type { ScrapeProposalItem } from "../../api/client";

export type ProposalGroup = {
  key: string;
  album: string;
  items: ScrapeProposalItem[];
};

/**
 * 复刻 Object.entries 的属性枚举顺序：规范整数索引键先按数值升序，
 * 其余字符串键保持首次插入顺序（Array.from(map) 默认只有后者）。
 */
const isIntegerLikeKey = (key: string): boolean =>
  /^(0|[1-9]\d*)$/.test(key) && Number(key) <= Number.MAX_SAFE_INTEGER;

/**
 * #11 复核队列专辑聚合：按后端给的 album_key 分桶（分组优先）。
 * 分桶保留键首次出现顺序（调用方已按风险排好序，组内条目保持风险降序）；
 * 整数样式键按数值升序（复刻 Object.entries 枚举顺序）。
 *
 * 这是「分组优先」的取舍（#154 裁决，选项 1）：同专辑的条目聚到一组、共享
 * 「接受整张专辑」按钮，因此跨组不保证严格全局风险序 —— 同一专辑在别的组
 * 之后再次出现时会被并回它所在的组，可能排到风险更高的别组条目前面。
 *
 * album_key 为 null（无专辑）的条目各自成组，不硬凑一组；读桶必须用 ?? []。
 */
export function groupProposals(
  items: readonly ScrapeProposalItem[],
  unknownAlbum: string,
): ProposalGroup[] {
  const keyOf = (p: ScrapeProposalItem) => p.album_key ?? `track:${p.track_id}`;
  let entries: [string, ScrapeProposalItem[] | undefined][];
  if (typeof Object.groupBy === "function") {
    // 现代运行时沿用原生 Object.groupBy（null 原型对象，保留键首次出现顺序）。
    entries = Object.entries(Object.groupBy(items, keyOf));
  } else {
    // 旧 WebView（WKWebView / WebKitGTK）缺少 ES2024 的 Object.groupBy：
    // 用 Map 回退，键首次插入顺序与非整数键的原生顺序一致。
    const map = new Map<string, ScrapeProposalItem[]>();
    for (const p of items) {
      const key = keyOf(p);
      const list = map.get(key);
      if (list) list.push(p);
      else map.set(key, [p]);
    }
    // Object.entries 会把整数样式键提到前面按数值升序排列，其余键保持插入顺序。
    const integer: [string, ScrapeProposalItem[]][] = [];
    const rest: [string, ScrapeProposalItem[]][] = [];
    for (const entry of map) {
      (isIntegerLikeKey(entry[0]) ? integer : rest).push(entry);
    }
    integer.sort(([a], [b]) => Number(a) - Number(b));
    entries = [...integer, ...rest];
  }
  return entries.map(([key, list]) => ({
    key,
    album: list?.[0]?.current.album || unknownAlbum,
    items: list ?? [],
  }));
}
