/**
 * 音频容器格式（#498 验收 6）。
 *
 * 单曲页有两处显示「格式」：编辑栏的文件分组、右栏抽屉的「文件」区。原来两处各自
 * 写死（一处空串、一处破折号），同一首歌一屏两个答案。这里只留一个推导入口：
 * 从 `rel_path` 的扩展名取容器格式，两处都调它。
 *
 * **本文件必须保持零依赖**：`scripts/audio-format.test.mjs` 用 Node 原生 TS 支持
 * 直接 import 本文件（同 `titleForPath.ts` 的约定）。
 */

/** 扩展名 → 界面显示名。未登记的一律大写原样（wv → WV），不认识就不猜。 */
const DISPLAY: Record<string, string> = {
  mp3: "MP3",
  mp2: "MP2",
  flac: "FLAC",
  m4a: "M4A",
  m4b: "M4B",
  mp4: "MP4",
  alac: "ALAC",
  aac: "AAC",
  ogg: "OGG",
  oga: "OGG",
  opus: "OPUS",
  spx: "Speex",
  wav: "WAV",
  wave: "WAV",
  wv: "WavPack",
  ape: "APE",
  aiff: "AIFF",
  aif: "AIFF",
  wma: "WMA",
  dsf: "DSF",
  dff: "DFF",
  tta: "TTA",
  tak: "TAK",
};

/**
 * 相对路径 / 文件名 → 容器格式（大写显示名）。
 * 没有扩展名、路径为空、只有点（`.mp3` 之类的隐藏文件）都返回空串，由调用方决定占位。
 */
export function formatFromPath(relPath: string | null | undefined): string {
  if (!relPath) return "";
  const name = relPath.split(/[\\/]/).pop() ?? "";
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return "";
  const ext = name.slice(dot + 1).toLowerCase();
  return DISPLAY[ext] ?? ext.toUpperCase();
}
