//! 标签写入（T19）：映射、无变化不写、整文件重写 + 原子替换。
//!
//! 安全契约（§6.3）：
//! - 写接口只收 `ConfirmedPatch`（I3/I10）。
//! - `diff` 为空 → 直接 Noop，绝不触盘。
//! - 先写同目录临时文件，再原子替换；失败不留半成品。
//! - 未涉及的标签项原样保留（I5）。

use std::fs;
use std::io::{self, Seek};
use std::path::{Path, PathBuf};

use atomicwrites::{AllowOverwrite, AtomicFile};
use lofty::config::WriteOptions as LoftyWriteOptions;
use lofty::file::{AudioFile, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagItem, TagType};

use mt_core::{ConfirmedPatch, Field, FieldChange, TagPatch, TagSet, apply, diff};

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("读取失败: {0}")]
    Read(#[from] lofty::error::LoftyError),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("原子替换失败: {0}")]
    Replace(String),
    #[error("回读校验失败: 期望 {expected:?}，实际 {actual:?}")]
    Verify { expected: String, actual: String },
    #[error("补丁应用失败: {0}")]
    Apply(#[from] mt_core::ApplyError),
    /// 这个格式没有写入器（DSD/TTA/WMA 等）：能力表 writable=false
    #[error("格式 {0} 只读，没有写入器")]
    UnsupportedFormat(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    /// 无变化，未写盘
    Noop,
    /// 已写入，`fields` 为实际变更字段数
    Written { fields: usize },
}

#[derive(Debug, Clone, Copy)]
pub struct WriteOptions {
    /// 写后回读校验（默认开）
    pub verify: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self { verify: true }
    }
}

/// 打开音频文件（扩展名不认识时按内容兜底）。
///
/// `Probe::open` **只认扩展名**；lofty 的扩展名表里没有 `.oga` 这类别名，
/// 直接打开会报 `UnknownFormat`，而扫描路径（按内容判定）却读得出来——
/// 结果就是「扫描能看见、写入回读校验说读不出」。
fn open_tagged(path: &Path) -> Result<TaggedFile, WriteError> {
    if lofty::file::FileType::from_path(path).is_some() {
        return Ok(Probe::open(path)?.read()?);
    }
    let mut f = std::fs::File::open(path)?;
    Ok(Probe::new(&mut f).guess_file_type()?.read()?)
}

/// 没有写入器的格式（DSD/TTA/WMA 等）在**触盘之前**拒绝。
///
/// 这几种格式的标签由我们自己的只读解析器读，交给 lofty 写既写不进去，
/// 也可能按扩展名猜错容器把文件弄坏。
fn ensure_writable(path: &Path) -> Result<(), WriteError> {
    if let Some(f) = crate::formats::for_path(path)
        && !f.writable
    {
        return Err(WriteError::UnsupportedFormat(f.container.to_string()));
    }
    Ok(())
}

/// 读回音频内嵌的 CoverFront 图片数量（用于写入后校验）。
pub fn embedded_cover_count(path: &Path) -> Result<usize, WriteError> {
    use lofty::file::TaggedFileExt;
    use lofty::picture::PictureType;

    let tagged: TaggedFile = open_tagged(path)?;
    Ok(tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .map(|t| {
            t.pictures()
                .iter()
                .filter(|p| p.pic_type() == PictureType::CoverFront)
                .count()
        })
        .unwrap_or(0))
}

/// 把封面写进音频文件的内嵌图片（CoverFront），原子替换；不改变其他标签。
pub fn set_cover(path: &Path, data: Vec<u8>, mime: &str) -> Result<(), WriteError> {
    use lofty::picture::{MimeType, Picture, PictureType};

    ensure_writable(path)?;
    let mut tagged: TaggedFile = open_tagged(path)?;
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(Tag::new(default_tag_type(path)));
    }
    let tag: &mut Tag = tagged.primary_tag_mut().expect("primary tag ensured");
    tag.remove_picture_type(PictureType::CoverFront);
    let mt = match mime {
        "image/png" => MimeType::Png,
        other => MimeType::Unknown(other.to_string()),
    };
    tag.push_picture(Picture::new_unchecked(
        PictureType::CoverFront,
        Some(mt),
        None,
        data,
    ));

    let tmp = temp_path_for(path);
    fs::copy(path, &tmp)?;
    let mut out = fs::OpenOptions::new().read(true).write(true).open(&tmp)?;
    if let Err(e) = tagged.save_to(&mut out, LoftyWriteOptions::default()) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = out.sync_all() {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    let af = AtomicFile::new(path, AllowOverwrite);
    let res = af.write(|f: &mut fs::File| -> io::Result<()> {
        out.rewind()?;
        std::io::copy(&mut out, f)?;
        Ok(())
    });
    drop(out);
    let _ = fs::remove_file(&tmp);
    res.map_err(|e| WriteError::Replace(e.to_string()))?;
    Ok(())
}

/// 带快照的封面写入：先把原文件快照进 `snapshot_dir`（超限则跳过），
/// 写入后回读校验封面确实存在。只读模式由调用方拦截。
pub fn set_cover_protected(
    path: &Path,
    data: Vec<u8>,
    mime: &str,
    snapshot_dir: Option<&Path>,
) -> Result<(), WriteError> {
    ensure_writable(path)?;
    if let Some(dir) = snapshot_dir {
        // 快照失败不阻断写入，但会在日志里留下痕迹
        let _ = crate::journal::snapshot(dir, path);
    }
    let before = embedded_cover_count(path).unwrap_or(0);
    set_cover(path, data, mime)?;
    let after = embedded_cover_count(path)?;
    if after == 0 {
        return Err(WriteError::Verify {
            expected: format!("CoverFront >= 1（原 {before}）"),
            actual: "0".to_string(),
        });
    }
    Ok(())
}

/// 清掉文件里的 CoverFront 内嵌封面；返回清掉的张数。
pub fn remove_cover(path: &Path, snapshot_dir: Option<&Path>) -> Result<usize, WriteError> {
    use lofty::picture::PictureType;

    ensure_writable(path)?;
    let mut tagged: TaggedFile = open_tagged(path)?;
    let Some(tag) = tagged.primary_tag_mut() else {
        return Ok(0);
    };
    let before = tag
        .pictures()
        .iter()
        .filter(|p| p.pic_type() == PictureType::CoverFront)
        .count();
    if before == 0 {
        return Ok(0);
    }
    if let Some(dir) = snapshot_dir {
        let _ = crate::journal::snapshot(dir, path);
    }
    tag.remove_picture_type(PictureType::CoverFront);

    let tmp = temp_path_for(path);
    fs::copy(path, &tmp)?;
    let mut out = fs::OpenOptions::new().read(true).write(true).open(&tmp)?;
    if let Err(e) = tagged.save_to(&mut out, LoftyWriteOptions::default()) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = out.sync_all() {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    let af = AtomicFile::new(path, AllowOverwrite);
    let res = af.write(|f: &mut fs::File| -> io::Result<()> {
        out.rewind()?;
        std::io::copy(&mut out, f)?;
        Ok(())
    });
    drop(out);
    let _ = fs::remove_file(&tmp);
    res.map_err(|e| WriteError::Replace(e.to_string()))?;
    Ok(before)
}
/// 把 `Field` 映射到 lofty 的 `ItemKey`；未知扩展字段映射为 `Unknown`。
pub fn item_key(field: &Field) -> ItemKey {
    match field {
        Field::Title => ItemKey::TrackTitle,
        Field::Artist => ItemKey::TrackArtist,
        Field::AlbumArtist => ItemKey::AlbumArtist,
        Field::Album => ItemKey::AlbumTitle,
        Field::TrackNo => ItemKey::TrackNumber,
        Field::DiscNo => ItemKey::DiscNumber,
        Field::Year => ItemKey::Year,
        Field::Genre => ItemKey::Genre,
        Field::Composer => ItemKey::Composer,
        Field::Lyricist => ItemKey::Lyricist,
        Field::Comment => ItemKey::Comment,
        Field::Lyrics => ItemKey::Lyrics,
        // 扩展字段写到文件时用标准标签名（TXXX:LABEL / LABEL= / ----:LABEL），
        // 读回时由 read::canonical_key 归一，保证往返一致。
        // 这些字段在 ID3v2 有标准帧（TSRC/TBPM/TKEY/TLAN/TMED），
        // 写成 TXXX 会被 lofty 判为非法帧直接失败（实测 ISRC 就是这样暴的）。
        Field::Extra(k) => match k.as_str() {
            "isrc" => ItemKey::Isrc,
            // TBPM 在 lofty 保存时会被丢掉（与 Year 同类问题），退回 TXXX:BPM
            "bpm" => ItemKey::Unknown("BPM".to_string()),
            "initial_key" => ItemKey::InitialKey,
            "language" => ItemKey::Language,
            "media" => ItemKey::Unknown("MEDIA".to_string()),
            _ => ItemKey::Unknown(outer_key(k)),
        },
    }
}

/// 字段 + 标签类型 → 实际要写的 `ItemKey`。
///
/// 有些标签类型写 `ItemKey::Year` 会被 lofty 在保存时**静默丢弃**，
/// 必须改写 `RecordingDate`（ID3v2 的 TDRC / MP4 的 ©day）。读侧
/// `read.rs` 对 `Year | RecordingDate` 都收，所以读回仍然一致。
///
/// 这条是「读回一致矩阵」用**真实文件**跑出来的：ape / flac / mp3 / wav 都通过，
/// mp4 与 m4a 是「除 year 之外全对」。原来只特判了 Id3v2，漏了 Mp4Ilst，
/// 而 m4a 是最常见的格式之一。
pub fn key_for(field: &Field, tag_type: TagType) -> ItemKey {
    match (field, tag_type) {
        (Field::Year, TagType::Id3v2 | TagType::Mp4Ilst) => ItemKey::RecordingDate,
        _ => item_key(field),
    }
}

/// 在现有 `Tag` 上应用补丁；返回实际变更的项数。
/// 未涉及的项（含未知帧）保持不变。
pub fn apply_patch_to_tag(tag: &mut Tag, patch: &TagPatch) -> usize {
    let mut changed = 0usize;
    for ch in &patch.changes {
        let key = key_for(&ch.field, tag.tag_type());
        match &ch.to {
            Some(v) => {
                let item = TagItem::new(key.clone(), ItemValue::Text(v.clone()));
                // insert 会替换同 key 项；无映射时退回 push_unchecked 保留数据
                if !tag.insert(item.clone()) {
                    tag.push_unchecked(item);
                }
                changed += 1;
            }
            None => {
                let before = tag.items().count();
                tag.retain(|i| i.key() != &key);
                if tag.items().count() != before {
                    changed += 1;
                }
            }
        }
    }
    changed
}

/// 我们的字段名 → 写进文件的标准标签名。
fn outer_key(field: &str) -> String {
    match field {
        "label" | "publisher" => "LABEL",
        "catalog_no" => "CATALOGNUMBER",
        "barcode" => "BARCODE",
        "isrc" => "ISRC",
        "language" => "LANGUAGE",
        "script" => "SCRIPT",
        "media" => "MEDIA",
        "bpm" => "BPM",
        "initial_key" => "INITIALKEY",
        "release_date" => "RELEASEDATE",
        "release_country" => "RELEASECOUNTRY",
        "disc_total" => "TOTALDISCS",
        "track_total" => "TOTALTRACKS",
        other => other,
    }
    .to_string()
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".mtpart");
    PathBuf::from(s)
}

/// 写上下文：journal 与快照目录（可为空，保持向后兼容）。
#[derive(Debug, Clone, Default)]
pub struct WriteContext {
    pub journal: Option<crate::journal::Journal>,
    pub snapshot_dir: Option<PathBuf>,
}

/// 测试用崩溃注入点：`MT_CRASH_AT=after-copy|after-save|after-replace` 时直接 abort，
/// 模拟断电（不跑析构、不刷 journal）。
fn maybe_crash(point: &str) {
    if std::env::var("MT_CRASH_AT").ok().as_deref() == Some(point) {
        // 用 exit 而不是 abort：abort 会触发 Windows 错误报告，拖慢几百倍；
        // 两者都不执行析构/刷盘，对崩溃语义等价。
        std::process::exit(3);
    }
}

/// 写入一个已确认的补丁（不带 journal/快照）。
pub fn write_tags(
    path: &Path,
    confirmed: &ConfirmedPatch,
    opts: WriteOptions,
) -> Result<WriteOutcome, WriteError> {
    write_tags_inner(path, confirmed, opts, &WriteContext::default())
}

/// 写入一个已确认的补丁，带写前 journal 与快照（崩溃可恢复）。
pub fn write_tags_inner(
    path: &Path,
    confirmed: &ConfirmedPatch,
    opts: WriteOptions,
    ctx: &WriteContext,
) -> Result<WriteOutcome, WriteError> {
    ensure_writable(path)?;
    let tagged: TaggedFile = open_tagged(path)?;

    let before: TagSet = match tagged.primary_tag().or_else(|| tagged.first_tag()) {
        Some(t) => crate::read::map_tag(t),
        None => TagSet::default(),
    };
    let after = apply(&before, confirmed.patch())?;
    let patch: TagPatch = diff(&before, &after);
    if patch.is_empty() {
        return Ok(WriteOutcome::Noop);
    }

    // 在原文件基础上改：没有主标签时按容器类型补一个
    let mut tagged = tagged;
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(Tag::new(default_tag_type(path)));
    }
    let tag: &mut Tag = tagged.primary_tag_mut().expect("primary tag ensured");
    let fields = apply_patch_to_tag(tag, confirmed.patch());

    // 崩溃恢复三件套：快照 + journal prepared → 原子替换 → swapped/done
    let snap = ctx
        .snapshot_dir
        .as_deref()
        .and_then(|sd| crate::journal::snapshot(sd, path).ok().flatten());
    let j = ctx.journal.as_ref();
    let tmp = temp_path_for(path);
    // 上一次写入被强杀时会留下 <file>.mtpart：先清掉，避免拿着残留临时文件继续写。
    let _ = std::fs::remove_file(&tmp);
    let jid = j.and_then(|jj| jj.prepared(path, &tmp, snap.as_deref()).ok());

    // 所有错误路径：标记 aborted + 清理 tmp
    let abort = |err: WriteError| -> WriteError {
        if let (Some(jj), Some(id)) = (j, &jid) {
            let _ = jj.mark(id, path, &tmp, snap.as_deref(), "aborted");
        }
        let _ = fs::remove_file(&tmp);
        err
    };

    // 关键：lofty 的 save_to 是**原地重写标签**，目标文件必须已经有音频内容。
    // 因此先把原文件复制成同目录临时文件，再在临时文件上改标签。
    if let Err(e) = fs::copy(path, &tmp) {
        return Err(abort(e.into()));
    }
    maybe_crash("after-copy");
    let mut out = match fs::OpenOptions::new().read(true).write(true).open(&tmp) {
        Ok(f) => f,
        Err(e) => return Err(abort(e.into())),
    };
    if let Err(e) = tagged.save_to(&mut out, LoftyWriteOptions::default()) {
        return Err(abort(e.into()));
    }
    if let Err(e) = out.sync_all() {
        return Err(abort(e.into()));
    }
    maybe_crash("after-save");

    // 原子替换：把临时的完整文件整体换上去
    let af = AtomicFile::new(path, AllowOverwrite);
    if let Err(e) = af.write(|f: &mut fs::File| -> io::Result<()> {
        out.rewind()?;
        std::io::copy(&mut out, f)?;
        Ok(())
    }) {
        return Err(abort(WriteError::Replace(e.to_string())));
    }
    drop(out);
    let _ = fs::remove_file(&tmp);
    maybe_crash("after-replace");

    if let (Some(jj), Some(id)) = (j, &jid) {
        let _ = jj.mark(id, path, &tmp, snap.as_deref(), "swapped");
        let _ = jj.mark(id, path, &tmp, snap.as_deref(), "done");
    }

    if opts.verify {
        let back: TaggedFile = open_tagged(path)?;
        let actual = match back.primary_tag().or_else(|| back.first_tag()) {
            Some(t) => crate::read::map_tag(t),
            None => TagSet::default(),
        };
        if actual != after {
            return Err(WriteError::Verify {
                expected: owned_debug(&after),
                actual: owned_debug(&actual),
            });
        }
    }

    Ok(WriteOutcome::Written { fields })
}

fn owned_debug(t: &TagSet) -> String {
    format!("{t:?}")
}

/// 无标签文件首次写入时的标签类型。
///
/// 必须按格式选：APE/WavPack/MPC 用 APEv2，ADTS AAC 用 ID3v2（不是 MP4 ilst），
/// MP4 系才用 ilst。以前按四五个扩展名手写，`.aac` 被当成 ilst、`.ape` 落进
/// 默认分支被塞 ID3v2，写进去读不回来。现在统一问能力表。
fn default_tag_type(path: &Path) -> TagType {
    match crate::formats::for_path(path).map(|f| f.tag) {
        Some(crate::formats::TagFamily::VorbisComments) => TagType::VorbisComments,
        Some(crate::formats::TagFamily::Mp4Ilst) => TagType::Mp4Ilst,
        Some(crate::formats::TagFamily::Ape) => TagType::Ape,
        // Id3v2 以及 Asf/None（不可写，正常走不到这里）
        _ => TagType::Id3v2,
    }
}

/// 让 unused-import 检查闭嘴：`LoftyWriteOptions` 在后续 T21 用于保留 padding 策略。
#[allow(dead_code)]
fn _write_options() -> LoftyWriteOptions {
    LoftyWriteOptions::default()
}

/// 无变化判定（供上层复用，不读盘）。
pub fn is_noop(before: &TagSet, patch: &TagPatch) -> Result<bool, mt_core::ApplyError> {
    Ok(diff(before, &apply(before, patch)?).is_empty())
}

/// 调试辅助：把补丁格式化成人类可读（UI 用）。
pub fn describe(patch: &TagPatch) -> String {
    patch
        .changes
        .iter()
        .map(|c: &FieldChange| format!("{}: {:?} -> {:?}", c.field.key(), c.from, c.to))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::ConfirmSource;
    use std::io::Write as _;

    fn tag() -> Tag {
        let mut t = Tag::new(TagType::Id3v2);
        t.push_unchecked(TagItem::new(
            ItemKey::TrackTitle,
            ItemValue::Text("旧标题".into()),
        ));
        t.push_unchecked(TagItem::new(
            ItemKey::Unknown("MOOD".into()),
            ItemValue::Text("warm".into()),
        ));
        t
    }

    fn patch(changes: Vec<(&str, Option<&str>)>) -> TagPatch {
        TagPatch {
            changes: changes
                .into_iter()
                .map(|(field, to)| FieldChange {
                    field: match field {
                        "title" => Field::Title,
                        "artist" => Field::Artist,
                        "comment" => Field::Comment,
                        "mood" => Field::Extra("MOOD".into()),
                        _ => Field::Title,
                    },
                    from: None,
                    to: to.map(str::to_string),
                })
                .collect(),
        }
    }

    #[test]
    fn applies_set_and_remove_keeping_unknown() {
        let mut t = tag();
        let p = patch(vec![("title", Some("新标题")), ("comment", None)]);
        let n = apply_patch_to_tag(&mut t, &p);
        assert_eq!(n, 1, "只有 title 实际变化（comment 本就不存在）");
        assert_eq!(t.get_string(&ItemKey::TrackTitle), Some("新标题"));
        assert_eq!(
            t.get_string(&ItemKey::Unknown("MOOD".into())),
            Some("warm"),
            "未知帧必须保留"
        );
    }

    #[test]
    fn remove_existing_field_counts_and_clears() {
        let mut t = tag();
        let p = patch(vec![("comment", None)]);
        t.push_unchecked(TagItem::new(
            ItemKey::Comment,
            ItemValue::Text("要删".into()),
        ));
        let n = apply_patch_to_tag(&mut t, &p);
        assert_eq!(n, 1);
        assert_eq!(t.get_string(&ItemKey::Comment), None);
    }

    #[test]
    fn extra_maps_to_unknown_key() {
        assert_eq!(
            item_key(&Field::Extra("MOOD".into())),
            ItemKey::Unknown("MOOD".into())
        );
        assert_eq!(item_key(&Field::Title), ItemKey::TrackTitle);
    }

    #[test]
    fn is_noop_detects_identical() {
        let before = TagSet::default();
        let p = TagPatch { changes: vec![] };
        assert!(is_noop(&before, &p).unwrap());
    }

    #[test]
    fn describe_is_readable() {
        let d = describe(&patch(vec![("title", Some("x"))]));
        assert!(d.contains("title"));
    }

    #[test]
    fn writes_cover_picture_into_tag() {
        use lofty::file::{TaggedFile, TaggedFileExt};
        use lofty::probe::Probe;

        let dir = fixture_dir("cover");
        let path = dir.join("tone.wav");
        silence_wav(&path).unwrap();
        let png: Vec<u8> = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78,
            0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9,
            0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        set_cover(&path, png, "image/png").unwrap();
        assert_eq!(
            embedded_cover_count(&path).unwrap(),
            1,
            "读回应有 1 张 CoverFront"
        );
        let back: TaggedFile = Probe::open(&path).unwrap().read().unwrap();
        let tag = back
            .primary_tag()
            .or_else(|| back.first_tag())
            .expect("tag");
        assert!(
            tag.pictures()
                .iter()
                .any(|p| p.pic_type() == lofty::picture::PictureType::CoverFront),
            "应写入 CoverFront 图片"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn confirmed_patch_only_entry() {
        // 编译期：write_tags 只接受 ConfirmedPatch；此处验证构造途径
        let cp = ConfirmedPatch::new(patch(vec![("title", Some("x"))]), ConfirmSource::User);
        assert_eq!(cp.patch().changes.len(), 1);
    }

    /// 生成合法的最小 WAV（8kHz 单声道 16bit，50ms 静音）。
    pub(super) fn silence_wav(path: &Path) -> io::Result<()> {
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
        b.extend_from_slice(&2u16.to_le_bytes()); // block align
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = fs::File::create(path)?;
        f.write_all(&b)?;
        f.sync_all()
    }

    pub(super) fn fixture_dir(name: &str) -> PathBuf {
        let d = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-tagger-{name}"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn cp(field: Field, to: Option<&str>) -> ConfirmedPatch {
        ConfirmedPatch::new(
            TagPatch {
                changes: vec![FieldChange {
                    field,
                    from: None,
                    to: to.map(str::to_string),
                }],
            },
            ConfirmSource::User,
        )
    }

    /// 每个「能力表说可写」的格式都必须真的写进去、读得回来。
    ///
    /// 之前只按 lofty 的能力声明可写，没有任何往返证据：`.aac` 被当成
    /// MP4 ilst、`.ape` 被塞 ID3v2 就是这么漏过去的。这里用 fixtures 里
    /// 真实编码的文件逐个往返（写完读回、逐字段比对），并把 `.oga/.m4b`
    /// 这类**别名**也覆盖到——它们不在 lofty 的扩展名表里，曾经连打开都会失败。
    #[test]
    fn every_writable_format_roundtrips() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio");
        let dir = fixture_dir("format-roundtrip");

        let sentinel = |field: Field, to: &str| FieldChange {
            field,
            from: None,
            to: Some(to.to_string()),
        };
        let p = ConfirmedPatch::new(
            TagPatch {
                changes: vec![
                    sentinel(Field::Title, "往返标题"),
                    sentinel(Field::Artist, "往返艺术家"),
                    sentinel(Field::Album, "往返专辑"),
                    sentinel(Field::TrackNo, "7"),
                    sentinel(Field::Year, "2024"),
                ],
            },
            ConfirmSource::User,
        );

        // (源文件, 目标扩展名)：常规样本用自身扩展名，别名用同一份内容换个名字
        let mut cases: Vec<(std::path::PathBuf, String)> = Vec::new();
        for e in std::fs::read_dir(&src).unwrap().flatten() {
            let path = e.path();
            if let Some(fmt) = crate::formats::for_path(&path)
                && fmt.writable
            {
                cases.push((path, fmt.ext.to_string()));
            }
        }
        for (from, alias) in [
            ("ogg01.ogg", "oga"),
            ("gamma01.m4a", "m4b"),
            ("aiff01.aiff", "aif"),
            ("aiff01.aiff", "aifc"),
        ] {
            let path = src.join(from);
            if path.exists() {
                cases.push((path, alias.to_string()));
            }
        }
        // 夹具里没有 wav：现场生成一个 1 秒静音，覆盖 wav 与 .wave 别名
        let wav = dir.join("gen.wav");
        if silence_wav(&wav).is_ok() {
            cases.push((wav, "wav".to_string()));
        }
        let wave = dir.join("gen_wave.wav");
        if silence_wav(&wave).is_ok() {
            cases.push((wave, "wave".to_string()));
        }
        cases.sort();

        let mut checked = 0;
        for (path, ext) in cases {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let dst = dir.join(format!("{stem}.{ext}"));
            if dst != path {
                std::fs::copy(&path, &dst).unwrap_or_else(|e| panic!("{stem}.{ext} 复制失败: {e}"));
            }

            write_tags(&dst, &p, WriteOptions::default())
                .unwrap_or_else(|e| panic!("{stem}.{ext} 写入失败: {e}"));
            let back = crate::read::read_file(&dst).unwrap();
            assert_eq!(
                back.tags.title.as_deref(),
                Some("往返标题"),
                "{stem}.{ext} 标题"
            );
            assert_eq!(
                back.tags.artist.as_deref(),
                Some("往返艺术家"),
                "{stem}.{ext} 艺术家"
            );
            assert_eq!(
                back.tags.album.as_deref(),
                Some("往返专辑"),
                "{stem}.{ext} 专辑"
            );
            assert_eq!(back.tags.track_no, Some(7), "{stem}.{ext} 音轨");
            assert_eq!(back.tags.year, Some(2024), "{stem}.{ext} 年份");
            checked += 1;
        }
        assert!(checked >= 10, "可写格式的覆盖太少（{checked}）");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 没有写入器的格式必须在触盘之前被拒绝（而不是写坏文件）。
    #[test]
    fn readonly_formats_are_refused_before_touching_disk() {
        let dir = fixture_dir("readonly-refuse");
        let p = ConfirmedPatch::new(
            TagPatch {
                changes: vec![FieldChange {
                    field: Field::Title,
                    from: None,
                    to: Some("x".into()),
                }],
            },
            ConfirmSource::User,
        );
        for ext in ["dsf", "dff", "tta", "wma"] {
            let f = dir.join(format!("a.{ext}"));
            fs::write(&f, b"not really audio").unwrap();
            let err = write_tags(&f, &p, WriteOptions::default()).unwrap_err();
            assert!(
                matches!(err, WriteError::UnsupportedFormat(_)),
                "{ext} 应被拒绝，实际: {err}"
            );
            let err = set_cover(&f, vec![1, 2, 3], "image/png").unwrap_err();
            assert!(
                matches!(err, WriteError::UnsupportedFormat(_)),
                "{ext} 封面写入应被拒绝，实际: {err}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_to_end_write_read_noop_clear() {
        let dir = fixture_dir("e2e");
        let path = dir.join("tone.wav");
        silence_wav(&path).unwrap();

        // 首次写入两个字段
        let p = ConfirmedPatch::new(
            TagPatch {
                changes: vec![
                    FieldChange {
                        field: Field::Title,
                        from: None,
                        to: Some("晴天".into()),
                    },
                    FieldChange {
                        field: Field::Artist,
                        from: None,
                        to: Some("周杰伦".into()),
                    },
                ],
            },
            ConfirmSource::User,
        );
        let out = write_tags(&path, &p, WriteOptions::default()).unwrap();
        assert!(
            matches!(out, WriteOutcome::Written { fields: 2 }),
            "{out:?}"
        );

        let r = crate::read::read_file(&path).unwrap();
        assert_eq!(r.tags.title.as_deref(), Some("晴天"));
        assert_eq!(r.tags.artist.as_deref(), Some("周杰伦"));

        // 再写同样内容 → Noop（不触盘）
        let out2 = write_tags(&path, &p, WriteOptions::default()).unwrap();
        assert_eq!(out2, WriteOutcome::Noop);

        // 清除标题
        let out3 = write_tags(&path, &cp(Field::Title, None), WriteOptions::default()).unwrap();
        assert!(matches!(out3, WriteOutcome::Written { .. }));
        let r3 = crate::read::read_file(&path).unwrap();
        assert_eq!(r3.tags.title, None);
        assert_eq!(
            r3.tags.artist.as_deref(),
            Some("周杰伦"),
            "其它字段不受影响"
        );

        // 无临时文件残留
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".mtpart"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件必须清理");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn journal_ctx_records_prepared_swapped_done_and_snapshot() {
        use crate::journal::Journal;

        let dir = fixture_dir("journal");
        let path = dir.join("t.wav");
        silence_wav(&path).unwrap();
        let original = fs::read(&path).unwrap();

        let jd = dir.join("journal");
        let sd = dir.join("snaps");
        let j = Journal::new(&jd).unwrap();
        let ctx = WriteContext {
            journal: Some(j.clone()),
            snapshot_dir: Some(sd.clone()),
        };

        let p = ConfirmedPatch::new(
            TagPatch {
                changes: vec![FieldChange {
                    field: Field::Title,
                    from: None,
                    to: Some("晴天".into()),
                }],
            },
            ConfirmSource::User,
        );
        let out = write_tags_inner(&path, &p, WriteOptions::default(), &ctx).unwrap();
        assert!(matches!(out, WriteOutcome::Written { .. }));

        let entries = j.entries().unwrap();
        let states: Vec<&str> = entries.iter().map(|e| e.state.as_str()).collect();
        assert_eq!(states, vec!["prepared", "swapped", "done"]);

        // 快照保存的是写前内容
        let snaps: Vec<_> = fs::read_dir(&sd).unwrap().flatten().collect();
        assert_eq!(snaps.len(), 1);
        assert_eq!(
            fs::read(snaps[0].path()).unwrap(),
            original,
            "快照必须是写前字节"
        );

        // 恢复扫描无异常
        let r = j.recover().unwrap();
        assert!(r.suspicious.is_empty() && r.removed_tmps.is_empty());

        let _ = fs::remove_dir_all(dir);
    }

    /// 子进程入口：在 `MT_CRASH_AT` 指定点 abort 模拟断电。
    #[test]
    #[ignore = "只由 crash_injection 测试通过子进程调用"]
    fn crash_child() {
        let file = std::env::var("MT_CRASH_FILE").expect("MT_CRASH_FILE");
        let jdir = std::env::var("MT_CRASH_JOURNAL").expect("MT_CRASH_JOURNAL");
        let sdir = std::env::var("MT_CRASH_SNAP").expect("MT_CRASH_SNAP");
        let j = crate::journal::Journal::new(&jdir).unwrap();
        let ctx = WriteContext {
            journal: Some(j),
            snapshot_dir: Some(PathBuf::from(sdir)),
        };
        let p = ConfirmedPatch::new(
            TagPatch {
                changes: vec![FieldChange {
                    field: Field::Title,
                    from: None,
                    to: Some("崩溃测试".into()),
                }],
            },
            ConfirmSource::User,
        );
        // 未命中注入点时会正常返回；父进程断言子进程必须失败
        let _ = write_tags_inner(Path::new(&file), &p, WriteOptions::default(), &ctx);
    }

    #[test]
    fn crash_injection_100_runs_never_corrupts() {
        let points = ["after-copy", "after-save", "after-replace"];
        let mut runs = 0usize;
        for point in points {
            for i in 0..34 {
                let dir = fixture_dir(&format!("crash-{point}-{i}"));
                let path = dir.join("t.wav");
                silence_wav(&path).unwrap();
                let before = fs::read(&path).unwrap();
                let jdir = dir.join("journal");
                let sdir = dir.join("snap");

                let exe = std::env::current_exe().unwrap();
                let status = std::process::Command::new(exe)
                    .args([
                        "--exact",
                        "write::tests::crash_child",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env("MT_CRASH_AT", point)
                    .env("MT_CRASH_FILE", &path)
                    .env("MT_CRASH_JOURNAL", &jdir)
                    .env("MT_CRASH_SNAP", &sdir)
                    .status()
                    .unwrap();
                assert!(!status.success(), "[{point}] 子进程应在注入点崩溃");
                runs += 1;

                // 文件必须仍可解析（要么原始无标签、要么新版本）
                match crate::read::read_file(&path) {
                    Ok(r) => {
                        let title = r.tags.title.clone();
                        assert!(
                            title.is_none() || title.as_deref() == Some("崩溃测试"),
                            "[{point}] 意外内容: {title:?}"
                        );
                    }
                    // 原始 WAV 没有标签是合法状态，不算损坏
                    Err(crate::read::ReadError::NoTag) => {}
                    Err(e) => panic!("[{point}] 文件损坏: {e:?}"),
                }

                // 恢复扫描：清理半成品、无遗留可疑
                if let Ok(j) = crate::journal::Journal::new(&jdir) {
                    let rep = j.recover().unwrap();
                    assert!(
                        rep.suspicious.is_empty(),
                        "[{point}] 可疑条目: {:?}",
                        rep.suspicious
                    );
                }
                let leftovers: Vec<_> = fs::read_dir(&dir)
                    .unwrap()
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".mtpart"))
                    .collect();
                assert!(leftovers.is_empty(), "[{point}] 残留 tmp");

                // 替换前崩溃：原文件字节必须完全不变
                if point != "after-replace" {
                    assert_eq!(fs::read(&path).unwrap(), before, "[{point}] 原文件被改动");
                }
                let _ = fs::remove_dir_all(dir);
            }
        }
        assert!(runs >= 100, "至少 100 次注入，实际 {runs}");
    }
}

#[cfg(test)]
mod key_for_tests {
    use super::*;

    /// 年份在 ID3v2 与 Mp4Ilst 下必须写 RecordingDate。
    ///
    /// 回归用：真实 NAS 文件跑往返时，mp4/m4a 每首都是「除 year 全对」——
    /// lofty 把 ItemKey::Year 静默丢了，回读校验抓到的差异只有 year。
    #[test]
    fn year_uses_recording_date_where_year_is_dropped() {
        for tt in [TagType::Id3v2, TagType::Mp4Ilst] {
            assert_eq!(
                key_for(&Field::Year, tt),
                ItemKey::RecordingDate,
                "{tt:?} 下年份必须写 RecordingDate"
            );
        }
        // 其它标签类型写 Year 是好的（ape/flac/wav 实测通过），不要顺手改
        for tt in [TagType::Ape, TagType::VorbisComments, TagType::Id3v1] {
            assert_eq!(key_for(&Field::Year, tt), ItemKey::Year, "{tt:?}");
        }
    }

    #[test]
    fn other_fields_are_unaffected() {
        assert_eq!(
            key_for(&Field::Title, TagType::Mp4Ilst),
            ItemKey::TrackTitle
        );
        assert_eq!(
            key_for(&Field::TrackNo, TagType::Mp4Ilst),
            ItemKey::TrackNumber
        );
        assert_eq!(key_for(&Field::Album, TagType::Id3v2), ItemKey::AlbumTitle);
    }
}
