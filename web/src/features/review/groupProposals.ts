import type { ScrapeProposalItem } from "../../api/client";

export type ProposalGroup = {
  key: string;
  album: string;
  items: ScrapeProposalItem[];
};

/**
 * #11 复核队列专辑聚合：按后端给的 album_key 分桶。
 * Object.groupBy 保留键的首次出现顺序，调用方已按风险排好序，所以分组不破坏风险序。
 * album_key 为 null（无专辑）的条目各自成组，不硬凑一组；读桶必须用 ?? []。
 */
export function groupProposals(
  items: readonly ScrapeProposalItem[],
  unknownAlbum: string,
): ProposalGroup[] {
  const grouped = Object.groupBy(items, (p) => p.album_key ?? `track:${p.track_id}`);
  return Object.entries(grouped).map(([key, list]) => ({
    key,
    album: list?.[0]?.current.album || unknownAlbum,
    items: list ?? [],
  }));
}
