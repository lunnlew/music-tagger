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
                set.extras.insert(format!("{other:?}"), text);
            }
        }
    }
    set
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
}
