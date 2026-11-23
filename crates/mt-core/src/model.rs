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

impl Field {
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
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
