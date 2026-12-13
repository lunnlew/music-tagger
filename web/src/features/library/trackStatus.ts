import type { TrackStatus } from "./mockTracks";

/**
 * 曲库行状态（#1028）。
 *
 * 以前用「有标题且有艺术家」猜 `matched`，于是 `pending` / `failed` 永远
 * 不可达。现在优先用后端真实 `scrape_status`；没有提案行时才退回标签推断。
 */
export function rowStatus(t: {
  scrape_status?: string | null;
  title?: string | null;
  artist?: string | null;
}): TrackStatus {
  switch (t.scrape_status) {
    case "pending":
    case "applying":
      return "pending";
    case "failed":
      return "failed";
    case "accepted":
    case "applied":
    case "noop":
      return "matched";
    default:
      break;
  }
  return t.title && t.artist ? "matched" : "none";
}
