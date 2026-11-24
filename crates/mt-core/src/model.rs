//! 领域模型：TagSet / TagPatch / ConfirmedPatch。
//! 不变量：写接口只接受 `ConfirmedPatch`（I3、I10）。

use std::collections::BTreeMap;

/// 标签字段。`Extra` 承载格式特有的未知帧（I5 要求原样保留）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    Title,
    Artist,
    AlbumArtist,
    Album,
    TrackNo,
    DiscNo,
    Year,
    Genre,
    Composer,
    Lyricist,
    Comment,
    Lyrics,
    /// 原生键名，如 `TXXX:MOOD`
    Extra(String),
}

impl TagSet {
    /// 写入一个扩展字段：既进 `extras`（保证不丢），也填强类型字段（便于展示与建列）。
    /// 读文件与打补丁都必须走这里，否则两边的 TagSet 不相等，
    /// 写入后的"回读校验"会失败（实测就是这样暴出来的）。
    pub fn set_extra(&mut self, key: &str, value: Option<String>) {
        match value {
            Some(v) => {
                match key {
                    "genres" => {
                        self.genres = v
                            .split([';', '；', '、', '/'])
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        if self.genre.is_none() {
                            self.genre = self.genres.first().cloned();
                        }
                        // 注意：这里**不**写 extras——文件里它落到 GENRE 帧，
                        // 读回时也进 genres，若两边都存就会让回读校验不相等。
                        return;
                    }
                    "label" | "publisher" => self.label = Some(v.clone()),
                    "catalog_no" => self.catalog_no = Some(v.clone()),
                    "barcode" => self.barcode = Some(v.clone()),
                    "isrc" => self.isrc = Some(v.clone()),
                    "language" => self.language = Some(v.clone()),
                    "script" => self.script = Some(v.clone()),
                    "media" => self.media = Some(v.clone()),
                    "initial_key" => self.initial_key = Some(v.clone()),
                    "release_date" => self.release_date = Some(v.clone()),
                    "release_country" => self.release_country = Some(v.clone()),
                    "bpm" => self.bpm = v.trim().parse::<i32>().ok(),
                    "disc_total" => self.disc_total = v.trim().parse::<i32>().ok(),
                    "track_total" => self.track_total = v.trim().parse::<i32>().ok(),
                    _ => {}
                }
                self.extras.insert(key.to_string(), v);
            }
            None => {
                match key {
                    "genres" => {
                        self.genres.clear();
                        return;
                    }
                    "label" | "publisher" => self.label = None,
                    "catalog_no" => self.catalog_no = None,
                    "barcode" => self.barcode = None,
                    "isrc" => self.isrc = None,
                    "language" => self.language = None,
                    "script" => self.script = None,
                    "media" => self.media = None,
                    "bpm" => self.bpm = None,
                    "initial_key" => self.initial_key = None,
                    "release_date" => self.release_date = None,
                    "release_country" => self.release_country = None,
                    "disc_total" => self.disc_total = None,
                    "track_total" => self.track_total = None,
                    _ => {}
                }
                self.extras.remove(key);
            }
        }
    }
}

impl Field {
    /// 从字段名还原（`title` / `album_artist` / `extra:MOOD`）。
    ///
    /// 与 `key()` 互为逆运算。放在 mt-core 是为了让批量动作、文件名解析、
    /// 服务端补丁三处共用同一份映射——各写一份迟早对不上。
    pub fn from_key(name: &str) -> Option<Field> {
        if let Some(rest) = name.strip_prefix("extra:") {
            return (!rest.is_empty()).then(|| Field::Extra(rest.to_string()));
        }
        Some(match name {
            "title" => Field::Title,
            "artist" => Field::Artist,
            "album_artist" => Field::AlbumArtist,
            "album" => Field::Album,
            "track_no" | "track" => Field::TrackNo,
            "disc_no" | "disc" => Field::DiscNo,
            "year" => Field::Year,
            "genre" => Field::Genre,
            "composer" => Field::Composer,
            "lyricist" => Field::Lyricist,
            "comment" => Field::Comment,
            "lyrics" => Field::Lyrics,
            _ => return None,
        })
    }

    pub fn key(&self) -> String {
        match self {
            Field::Title => "title".into(),
            Field::Artist => "artist".into(),
            Field::AlbumArtist => "album_artist".into(),
            Field::Album => "album".into(),
            Field::TrackNo => "track_no".into(),
            Field::DiscNo => "disc_no".into(),
            Field::Year => "year".into(),
            Field::Genre => "genre".into(),
            Field::Composer => "composer".into(),
            Field::Lyricist => "lyricist".into(),
            Field::Comment => "comment".into(),
            Field::Lyrics => "lyrics".into(),
            Field::Extra(k) => format!("extra:{k}"),
        }
    }
}

/// 一首曲目的完整标签状态（与 DB 的 `tag` 行对应）。
///
/// `serde(default)`：字段增删后，**旧快照仍要能读**。
/// 没有它，缺 `genres`/`external_ids` 的历史版本反序列化直接失败——
/// 回退功能会报「版本不存在」，历史版本链实际上不可用。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TagSet {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub lyricist: Option<String>,
    pub comment: Option<String>,
    pub lyrics: Option<String>,
    // ── 扩展字段（M19 起）──
    /// 厂牌 / 出版商
    pub label: Option<String>,
    /// 发行编号（catalog number）
    pub catalog_no: Option<String>,
    /// 条形码
    pub barcode: Option<String>,
    /// 录音码 ISRC
    pub isrc: Option<String>,
    /// 语言
    pub language: Option<String>,
    /// 文字体系（简/繁/日…）
    pub script: Option<String>,
    /// 介质类型（CD / Digital / Vinyl）
    pub media: Option<String>,
    /// BPM
    pub bpm: Option<i32>,
    /// 调号
    pub initial_key: Option<String>,
    /// 总碟数
    pub disc_total: Option<i32>,
    /// 总曲目数
    pub track_total: Option<i32>,
    /// 完整发行日期（YYYY-MM-DD）
    pub release_date: Option<String>,
    /// 发行国家/地区
    pub release_country: Option<String>,
    /// 多风格（genre 只留第一个，其余进这里）
    pub genres: Vec<String>,
    /// 各数据源的曲目 id：mb / discogs / itunes / qq / deezer …
    pub external_ids: BTreeMap<String, String>,
    pub extras: BTreeMap<String, String>,
}

/// 单字段变更。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldChange {
    pub field: Field,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// 待确认的补丁。可以由匹配/规则生成，但**不能**直接进入写接口。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagPatch {
    pub changes: Vec<FieldChange>,
}

impl TagPatch {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// 决策来源：谁批准了这次写入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmSource {
    User,
    /// 自动化策略（L0–L3），带策略 id 便于追溯
    Policy {
        level: u8,
    },
    /// 外部导入（.mtlib / CSV），带来源名
    Import,
}

/// 已确认的补丁：写路径的唯一凭证（I3）。
#[derive(Debug, Clone)]
pub struct ConfirmedPatch {
    patch: TagPatch,
    source: ConfirmSource,
}

impl ConfirmedPatch {
    /// 由决策层调用；因为需要显式给出 `ConfirmSource`，
    /// 「顺手写一下」在类型上就要多一步。
    pub fn new(patch: TagPatch, source: ConfirmSource) -> Self {
        Self { patch, source }
    }

    pub fn patch(&self) -> &TagPatch {
        &self.patch
    }

    pub fn source(&self) -> ConfirmSource {
        self.source
    }
}

/// 写接口的签名占位：只接受 `ConfirmedPatch`。
pub fn apply_confirmed(_: ConfirmedPatch) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_patch_is_empty() {
        assert!(TagPatch::default().is_empty());
    }

    #[test]
    fn confirmed_patch_keeps_source() {
        let p = ConfirmedPatch::new(TagPatch::default(), ConfirmSource::User);
        assert_eq!(p.source(), ConfirmSource::User);
        assert!(p.patch().is_empty());
    }
}
