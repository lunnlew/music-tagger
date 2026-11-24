//! 标签读取：lofty → TagSet（读侧映射）。
//!
//! 未映射的 item 全部进 `extras`（格式特有字段，I5 的读侧一半）。

use std::path::Path;

use lofty::file::{AudioFile, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagType};

use mt_core::TagSet;

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("打开/解析失败: {0}")]
    Lofty(#[from] lofty::error::LoftyError),
    #[error("io 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("文件没有可识别的标签")]
    NoTag,
}

#[derive(Debug, Clone)]
pub struct ReadResult {
    pub tags: TagSet,
    pub duration_sec: u32,
    /// 容器格式描述，如 "FLAC"（用于 UI 与报告）
    pub format: String,
    /// 主标签类型（用于写回时选择策略）
    pub tag_type: Option<TagType>,
}

pub fn read_file(path: impl AsRef<Path>) -> Result<ReadResult, ReadError> {
    let tagged: TaggedFile = Probe::open(path.as_ref())?.read()?;
    into_result(tagged)
}

/// 从内存解析标签。
///
/// 网络盘（SMB）上 `Probe::open(path)` 会做几十次小随机读，每次一个网络往返，
/// 单文件实测 11 秒；改成一次性读进内存再从 `Cursor` 解析，单文件降到 0.2 秒。
pub fn read_bytes(bytes: Vec<u8>) -> Result<ReadResult, ReadError> {
    let tagged: TaggedFile = Probe::new(std::io::Cursor::new(bytes))
        .guess_file_type()?
        .read()?;
    into_result(tagged)
}

/// 打开（已打开的）文件并解析标签，同时给出**文件大小与修改时间**。
///
/// 这两个值取自**同一个已打开的句柄**：SMB 上 open 的响应里就带着大小和时间，
/// 不必再 stat 一次——`GetFileAttributesEx` 在 SMB 上是又一次网络往返（实测约 255ms/文件）。
pub fn read_open(file: std::fs::File) -> Result<(ReadResult, u64, i64), ReadError> {
    let meta = file.metadata()?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let tagged: TaggedFile = Probe::new(file).guess_file_type()?.read()?;
    Ok((into_result(tagged)?, size, mtime))
}

fn into_result(tagged: TaggedFile) -> Result<ReadResult, ReadError> {
    let duration = tagged.properties().duration();
    let tag = tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .ok_or(ReadError::NoTag)?;
    Ok(ReadResult {
        tags: map_tag(tag),
        duration_sec: duration.as_secs() as u32,
        format: format_file_type(tagged.file_type()),
        tag_type: Some(tag.tag_type()),
    })
}

fn format_file_type(ft: lofty::file::FileType) -> String {
    format!("{ft:?}")
}

/// 把 lofty 的 `Tag` 映射成领域 `TagSet`；未识别的键进 extras。
pub fn map_tag(tag: &Tag) -> TagSet {
    let mut set = TagSet::default();
    for item in tag.items() {
        let Some(text) = item_text(item.value()) else {
            continue;
        };
        match item.key() {
            ItemKey::TrackTitle => set.title = Some(text),
            ItemKey::TrackArtist => set.artist = Some(text),
            ItemKey::AlbumArtist => set.album_artist = Some(text),
            ItemKey::AlbumTitle => set.album = Some(text),
            ItemKey::TrackNumber => set.track_no = parse_leading_u32(&text),
            ItemKey::DiscNumber => set.disc_no = parse_leading_u32(&text),
            // ID3v2 下 lofty 把年份写到 TDRC（读回为 RecordingDate），两处都要收；TDRC 可能是 "2003-04-01" 只取年前 4 位
            ItemKey::Year | ItemKey::RecordingDate => {
                let t = text.trim();
                set.year = t
                    .parse::<i32>()
                    .ok()
                    .or_else(|| t.get(..4).and_then(|y| y.parse().ok()));
            }
            ItemKey::Genre => set.genre = Some(text),
            ItemKey::Composer => set.composer = Some(text),
            ItemKey::Lyricist => set.lyricist = Some(text),
            ItemKey::Comment => set.comment = Some(text),
            ItemKey::Lyrics => set.lyrics = Some(text),
            other => {
                // 扩展字段：lofty 用 Unknown("LABEL") 这类键表示非标准标签。
                // 统一归一成规范名放进 extras（同时填到 TagSet 的强类型字段），
                // 这样界面能直接显示"厂牌 / 发行编号 / ISRC"，而不是一串调试字符串。
                let name = canonical_key(other);
                match name.as_str() {
                    "label" | "publisher" => set.label = Some(text.clone()),
                    "catalog_no" => set.catalog_no = Some(text.clone()),
                    "barcode" => set.barcode = Some(text.clone()),
                    "isrc" => set.isrc = Some(text.clone()),
                    "language" => set.language = Some(text.clone()),
                    "script" => set.script = Some(text.clone()),
                    "media" => set.media = Some(text.clone()),
                    "initial_key" => set.initial_key = Some(text.clone()),
                    "release_date" => set.release_date = Some(text.clone()),
                    "release_country" => set.release_country = Some(text.clone()),
                    "bpm" => set.bpm = text.trim().parse::<i32>().ok(),
                    "disc_total" => set.disc_total = text.trim().parse::<i32>().ok(),
                    "track_total" => set.track_total = text.trim().parse::<i32>().ok(),
                    _ => {}
                }
                set.extras.insert(name, text);
            }
        }
    }
    set
}

/// 把 lofty 的标签键归一成我们的字段名。
/// 标准键走 Debug 名，非标准键取 Unknown 里的原始串；都转小写。
fn canonical_key(key: &ItemKey) -> String {
    let raw = match key {
        ItemKey::Unknown(s) => s.clone(),
        other => format!("{other:?}"),
    };
    let up = raw.to_ascii_uppercase().replace(['_', ' ', '-'], "");
    match up.as_str() {
        "LABEL" | "PUBLISHER" | "ORGANIZATION" => "label".into(),
        "CATALOGNUMBER" | "CATALOGNO" => "catalog_no".into(),
        "BARCODE" | "UPN" => "barcode".into(),
        "ISRC" => "isrc".into(),
        "LANGUAGE" => "language".into(),
        "SCRIPT" => "script".into(),
        "MEDIA" | "MEDIATYPE" => "media".into(),
        "BPM" | "TEMPO" => "bpm".into(),
        "INITIALKEY" | "KEY" => "initial_key".into(),
        "RELEASEDATE" | "DATE" => "release_date".into(),
        "RELEASECOUNTRY" => "release_country".into(),
        "TOTALDISCS" | "DISCTOTAL" => "disc_total".into(),
        "TOTALTRACKS" | "TRACKTOTAL" => "track_total".into(),
        _ => raw.to_ascii_lowercase(),
    }
}

fn item_text(v: &ItemValue) -> Option<String> {
    match v {
        ItemValue::Text(s) => Some(s.clone()),
        ItemValue::Locator(s) => Some(s.clone()),
        ItemValue::Binary(_) => None,
    }
}

/// "03/12" 或 "3" → 3；非数字返回 None（不猜）。
fn parse_leading_u32(s: &str) -> Option<u32> {
    let head = s.split('/').next()?.trim();
    head.parse::<u32>().ok()
}

/// 便捷：只要时长（扫描阶段用于召回）。
pub fn read_duration(path: impl AsRef<Path>) -> Result<u32, ReadError> {
    Ok(read_file(path)?.duration_sec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::tag::TagItem;

    fn tag_with(items: Vec<TagItem>) -> Tag {
        let mut t = Tag::new(TagType::Id3v2);
        for it in items {
            t.push_unchecked(it); // push() 会按 TagType 重映射，无映射时静默丢弃
        }
        t
    }

    /// 两条读路径必须给出**同样的结果**：
    /// - `read_open`：把已打开的句柄交给 lofty，lofty 在句柄上做几十次小随机 seek
    /// - `read_bytes`：一次性顺序读入内存再从 Cursor 解析
    ///
    /// 网络盘（SMB）上前者每个 seek 都是一次网络往返（实测单文件 11 秒），
    /// 后者一次顺序传输（实测 0.2 秒）。所以扫描应当走后者——
    /// 这个测试就是它的安全网：两侧标签/时长/格式必须完全一致。
    #[test]
    fn read_bytes_matches_read_open_on_fixtures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio");
        let mut checked = 0;
        for name in ["alpha01.flac", "beta01.mp3", "gamma01.m4a"] {
            let path = dir.join(name);
            if !path.exists() {
                continue;
            }
            let via_bytes = read_bytes(std::fs::read(&path).unwrap()).unwrap();
            let file = std::fs::File::open(&path).unwrap();
            let (via_open, size, _mtime) = read_open(file).unwrap();
            assert_eq!(via_open.tags, via_bytes.tags, "{name} 标签不一致");
            assert_eq!(
                via_open.duration_sec, via_bytes.duration_sec,
                "{name} 时长不一致"
            );
            assert_eq!(via_open.format, via_bytes.format, "{name} 格式不一致");
            assert!(size > 0, "{name} 大小应从同一句柄拿到");
            checked += 1;
        }
        assert!(checked >= 2, "至少验证两个 fixture（实际 {checked}）");
    }

    #[test]
    fn maps_common_fields() {
        let tag = tag_with(vec![
            TagItem::new(ItemKey::TrackTitle, ItemValue::Text("晴天".into())),
            TagItem::new(ItemKey::TrackArtist, ItemValue::Text("周杰伦".into())),
            TagItem::new(ItemKey::AlbumTitle, ItemValue::Text("叶惠美".into())),
            TagItem::new(ItemKey::TrackNumber, ItemValue::Text("03/12".into())),
            TagItem::new(ItemKey::DiscNumber, ItemValue::Text("1/1".into())),
            TagItem::new(ItemKey::Year, ItemValue::Text("2003".into())),
        ]);
        let s = map_tag(&tag);
        assert_eq!(s.title.as_deref(), Some("晴天"));
        assert_eq!(s.artist.as_deref(), Some("周杰伦"));
        assert_eq!(s.album.as_deref(), Some("叶惠美"));
        assert_eq!(s.track_no, Some(3));
        assert_eq!(s.disc_no, Some(1));
        assert_eq!(s.year, Some(2003));
    }

    #[test]
    fn unknown_items_go_to_extras() {
        let tag = tag_with(vec![
            TagItem::new(ItemKey::TrackTitle, ItemValue::Text("x".into())),
            TagItem::new(
                ItemKey::Unknown("MOOD".into()),
                ItemValue::Text("warm".into()),
            ),
        ]);
        let s = map_tag(&tag);
        assert_eq!(s.extras.len(), 1);
        assert!(s.extras.values().any(|v| v == "warm"));
    }

    #[test]
    fn non_numeric_track_is_none() {
        assert_eq!(parse_leading_u32("A1"), None);
        assert_eq!(parse_leading_u32("07"), Some(7));
        assert_eq!(parse_leading_u32(" 12/2 "), Some(12));
    }

    #[test]
    fn extended_fields_are_normalised() {
        use lofty::tag::{Tag, TagItem};
        let mut tag = Tag::new(lofty::tag::TagType::Id3v2);
        for (k, v) in [
            ("LABEL", "摩登天空"),
            ("CATALOGNUMBER", "MDB-001"),
            ("ISRC", "CN-A01-08-00001"),
            ("BARCODE", "9787884000000"),
            ("LANGUAGE", "zh"),
            ("MEDIA", "CD"),
            ("BPM", "128"),
            ("INITIALKEY", "Am"),
            ("TOTALDISCS", "2"),
            ("TOTALTRACKS", "12"),
            ("RELEASEDATE", "2008-10-15"),
        ] {
            tag.push_unchecked(TagItem::new(
                ItemKey::Unknown(k.to_string()),
                ItemValue::Text(v.to_string()),
            ));
        }
        let set = map_tag(&tag);
        assert_eq!(set.label.as_deref(), Some("摩登天空"));
        assert_eq!(set.catalog_no.as_deref(), Some("MDB-001"));
        assert_eq!(set.isrc.as_deref(), Some("CN-A01-08-00001"));
        assert_eq!(set.barcode.as_deref(), Some("9787884000000"));
        assert_eq!(set.language.as_deref(), Some("zh"));
        assert_eq!(set.media.as_deref(), Some("CD"));
        assert_eq!(set.bpm, Some(128));
        assert_eq!(set.initial_key.as_deref(), Some("Am"));
        assert_eq!(set.disc_total, Some(2));
        assert_eq!(set.track_total, Some(12));
        assert_eq!(set.release_date.as_deref(), Some("2008-10-15"));
        // extras 里也保留规范名，便于未建列时先落库
        assert_eq!(
            set.extras.get("label").map(String::as_str),
            Some("摩登天空")
        );
    }
}
