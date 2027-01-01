/**
 * 字段 key → 中文标签的**唯一**来源（#661 R1）。
 *
 * 之前这张表在 5 个文件里各抄一份（`DetailPanel` / `QueueBar` / `MatchPage` /
 * `ReviewPage` / `TrackPage`），而**写盘确认弹窗根本没有它** —— 用户点「写入文件」
 * 看到的是 `title: 晚风 → 晚风`、`album: …` 这样的原始字段 key。
 *
 * 现在统一在这里定义，调用点一律 `t(FIELD_LABEL[x.field] ?? x.field)`：
 * 拿不到标签时退回 key 本身，绝不吞掉字段信息。
 *
 * 新增字段时只改这一处，并同步 `web/src/i18n/dict.en.ts` /
 * `dict.zh-hant.ts` 的对应词条（`npm run check:i18n` 会拦没译的）。
 * 措辞取仓内多数派（曲序 / 碟号），与曲库表头保持一致。
 */
export const FIELD_LABEL: Record<string, string> = {
  title: "标题",
  artist: "艺术家",
  album: "专辑",
  album_artist: "专辑艺术家",
  year: "年份",
  track_no: "曲序",
  disc_no: "碟号",
  genre: "流派",
  composer: "作曲",
  lyrics: "歌词",
  comment: "简介",
};
