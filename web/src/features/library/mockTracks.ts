/** T02 spike：确定性假数据，50,000 行，供虚拟表格性能验证。 */

export type TrackStatus = "matched" | "pending" | "none" | "failed";

export interface MockTrack {
  id: number;
  /** 设计稿里「仅勾选、未选中底色」的行 */
  checked?: boolean;
  title: string;
  artist: string;
  album: string;
  track: number;
  /** 文件名（未匹配时标题列显示它） */
  file?: string;
  durationSec: number;
  status: TrackStatus;
  source: string;
  /** 数据目录里是否已有封面（列表显示缩略图用） */
  hasCover?: boolean;
  /** 封面 mtime：作为图片 URL 的缓存版本号 */
  coverVer?: number;
  /** 待写盘（ADR-0001）：库里的标签值比文件新，尚未写进音频文件 */
  pendingWrite?: boolean;
}

const TITLES = [
  "长夜将明", "沉默的人", "晚风", "三年五班", "西窗月", "你听得见",
  "不一样的节拍", "他的眼睛", "爱情海岸", "山野", "双刃",
] as const;

const ARTISTS = ["顾云舟", "苏晚晴", "极光乐队", "陈北屿", "Signalfield"] as const;
const ALBUMS = ["旧时光", "晨雾", "远方的诗", "In Starlight"] as const;
const SOURCES = ["MusicBrainz", "网易云", "Discogs", ""] as const;

// 简单确定性伪随机（无 Math.random，保证每次一致）
function prng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

const fmt = (sec: number) =>
  `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, "0")}`;

export function mockTracks(n = 50_000): MockTrack[] {
  const rnd = prng(42);
  return Array.from({ length: n }, (_, i) => {
    const track = (i % 11) + 1;
    const statusIdx = Math.floor(rnd() * 40);
    const status: TrackStatus =
      statusIdx < 26 ? "matched" : statusIdx < 32 ? "pending" : statusIdx < 38 ? "none" : "failed";
    const source = status === "none" ? "" : SOURCES[Math.floor(rnd() * 3)];
    return {
      id: i,
      title: `${TITLES[track - 1]}`,
      artist: ARTISTS[i % ARTISTS.length],
      album: ALBUMS[(i >> 3) % ALBUMS.length],
      track,
      durationSec: 180 + Math.floor(rnd() * 190),
      status,
      source,
    };
  });
}

export const fmtDuration = fmt;

export const STATUS_META: Record<TrackStatus, { cls: string; label: string }> = {
  matched: { cls: "ok", label: "已匹配" },
  pending: { cls: "wait", label: "待确认" },
  none: { cls: "none", label: "未匹配" },
  failed: { cls: "fail", label: "写入失败" },
};
/** 与 design/library.html 完全一致的 11 首（用于视觉比对与首屏演示）。 */
export const DESIGN_ALBUM: MockTrack[] = [
  ["长夜将明", 1, 342, "matched", "MusicBrainz"],
  ["沉默的人", 2, 208, "matched", "MusicBrainz"],
  ["晚风", 3, 269, "pending", "网易云"],
  ["三年五班", 4, 280, "matched", "MusicBrainz"],
  ["西窗月", 5, 315, "pending", "网易云"],
  ["你听得见", 6, 243, "none", ""],
  ["不一样的节拍", 7, 232, "none", ""],
  ["他的眼睛", 8, 264, "matched", "MusicBrainz"],
  ["爱情海岸", 9, 262, "matched", "MusicBrainz"],
  ["山野", 10, 253, "matched", "MusicBrainz"],
  ["双刃", 11, 292, "failed", "MusicBrainz"],
].map(([title, track, dur, status, source], i) => ({
  id: i,
  checked: i === 1 || i === 2,
  title: title as string,
  artist: "顾云舟",
  album: title === "你听得见" || title === "不一样的节拍" ? "" : "旧时光",
  track: track as number,
  durationSec: dur as number,
  status: status as TrackStatus,
  source: source as string,
}));
