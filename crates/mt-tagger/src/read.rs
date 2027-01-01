//! 标签读取：lofty → TagSet（读侧映射）。
//!
//! 未映射的 item 全部进 `extras`（格式特有字段，I5 的读侧一半）。

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use lofty::file::{AudioFile, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, Tag, TagType};

use mt_core::TagSet;

use crate::formats;

/// 只读头尾时读多少：标签要么在文件头（FLAC/ID3v2/ASF），要么在文件尾
/// （ID3v1 128 字节、APE/ID3v2.4 footer）。1 MB + 256 KB 足够覆盖，
/// 且把「读整个文件」的成本从 O(大小) 降到常数。
const HEAD_BYTES: u64 = 1 << 20;
const TAIL_BYTES: u64 = 256 << 10;

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("打开/解析失败: {0}")]
    Lofty(#[from] lofty::error::LoftyError),
    #[error("io 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("文件没有可识别的标签")]
    NoTag,
    /// 自写的 ASF/WMA 解析器失败（lofty 不支持 ASF，见 `crate::asf`）
    #[error("ASF/WMA 解析失败: {0}")]
    Asf(#[from] crate::asf::AsfError),
    /// 自写的 DSF/DFF/TTA 解析器失败
    #[error("DSD/TTA 解析失败: {0}")]
    Dsd(#[from] crate::dsd::DsdError),
    /// MP4 的 `moov`（标签与时长都在里面）在文件尾部、且超出尾读窗口：
    /// 头尾读拿不到标签，但整读可以。
    #[error("标签在文件尾部，需要整读")]
    TagsMayBeAtEnd,
}

impl ReadError {
    /// 头尾读失败之后，整读一遍还有没有意义？
    ///
    /// 自写解析器（ASF/DSD/TTA）读的是定长头，整读不会带来新信息；`NoTag`
    /// 是「解析成功、确实没标签」，整读同样变不出来。只有 lofty 的失败可能
    /// 是「标签在文件中间」——那才值得付出 O(大小) 的代价。
    pub fn worth_full_read(&self) -> bool {
        match self {
            ReadError::Lofty(_) | ReadError::Io(_) | ReadError::TagsMayBeAtEnd => true,
            ReadError::NoTag | ReadError::Asf(_) | ReadError::Dsd(_) => false,
        }
    }
}

/// 是否值得为这个文件回退整读：格式本身必须可读，且失败类型可能靠整读解决。
///
/// 扫描的兜底整读（最多 64 MB）是标签阶段的唯一 O(大小) 开销，
/// 以前对 `.dsf`/`.tak` 这类**根本没有解析器**的格式也会触发——
/// 几十 MB 白读一遍，还是同一个结果。
pub fn should_retry_full_read(ext: &str, err: &ReadError) -> bool {
    formats::ext_is_readable(ext) && err.worth_full_read()
}

/// 是不是 ASF/WMA 容器。
///
/// lofty 0.22 没有 ASF 处理器，且它的 `guess_file_type` 会把 ASF 猜成 Mpeg，
/// 于是报出「Mpeg: File contains an invalid frame」——听起来像文件坏了。
/// 我们自己有 `crate::asf` 解析器，所以先认出来，别交给 lofty 猜。
fn is_asf(head: &[u8]) -> bool {
    head.len() >= 16 && head[..16] == crate::asf::ASF_HEADER_GUID
}

/// lofty 不认识的容器先自己解析。返回 `None` = 不是这几种，交给 lofty。
fn read_native<R: Read + Seek>(
    head: &[u8],
    r: &mut R,
    size: u64,
) -> Option<Result<ReadResult, ReadError>> {
    if is_asf(head) {
        return Some(match crate::asf::parse(head) {
            Ok(a) => Ok(ReadResult {
                tags: a.tags,
                duration_sec: a.duration_sec,
                format: "ASF".to_string(),
                tag_type: None,
            }),
            Err(e) => Err(ReadError::Asf(e)),
        });
    }
    if crate::dsd::is_dsf(head) || crate::dsd::is_dff(head) {
        return Some(
            crate::dsd::read(head, r, size)
                .map(native_result)
                .map_err(ReadError::Dsd),
        );
    }
    if crate::tta::is_tta(head) {
        return Some(
            crate::tta::read(head, r, size)
                .map(native_result)
                .map_err(ReadError::Dsd),
        );
    }
    None
}

fn native_result(n: crate::dsd::NativeRead) -> ReadResult {
    ReadResult {
        tags: n.tags,
        duration_sec: n.duration_sec,
        format: n.format.to_string(),
        // 这几种格式没有写入器（能力表 writable=false），写回策略用不到
        tag_type: None,
    }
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
    // ASF/WMA、DSF/DFF、TTA：lofty 不认识（或会猜错），先自己认出来。
    //
    // 其余格式仍然走 Probe::open（随机访问整个文件）——**不要**改成
    // read_head_tail：那条路只读头 1MB + 尾 256KB，大 MP4 的 moov 在尾部、
    // 中间又超过 8MB 时会读不出标签。而 read_file 是写入后回读校验用的
    // （patches.rs 的 readback），校验误判会把成功的写入报成失败。
    {
        let mut f = std::fs::File::open(path.as_ref())?;
        let size = f.metadata()?.len();
        // 128 KB 足够覆盖 ASF 头、DSF/DFF 定长头，以及 TTA 末尾的 `TTA1`
        // （TTA 前面可能带一个 ID3v2 块，几十 KB 很常见）
        let sniff = (128u64 << 10).min(size);
        let mut head = Vec::with_capacity(sniff as usize);
        (&mut f).take(sniff).read_to_end(&mut head)?;
        if let Some(r) = read_native(&head, &mut f, size) {
            return r;
        }
        // `.oga` 这类别名不在 lofty 的扩展名表里：`Probe::open` 会直接报
        // UnknownFormat，而扫描路径按内容判定能读。扩展名不认识时改按内容判定，
        // 避免「扫描读得到、写入回读说读不出」。
        if lofty::file::FileType::from_path(path.as_ref()).is_none() {
            f.seek(SeekFrom::Start(0))?;
            let tagged: TaggedFile = Probe::new(&mut f).guess_file_type()?.read()?;
            return into_result(tagged);
        }
    }
    let tagged: TaggedFile = Probe::open(path.as_ref())?.read()?;
    into_result(tagged)
}

/// 从内存解析标签。
///
/// 网络盘（SMB）上 `Probe::open(path)` 会做几十次小随机读，每次一个网络往返，
/// 单文件实测 11 秒；改成一次性读进内存再从 `Cursor` 解析，单文件降到 0.2 秒。
pub fn read_bytes(bytes: Vec<u8>) -> Result<ReadResult, ReadError> {
    let size = bytes.len() as u64;
    {
        let mut cur = Cursor::new(&bytes[..]);
        if let Some(r) = read_native(&bytes, &mut cur, size) {
            return r;
        }
    }
    let tagged: TaggedFile = Probe::new(Cursor::new(bytes)).guess_file_type()?.read()?;
    into_result(tagged)
}

/// 打开（已打开的）文件并解析标签，同时给出**文件大小与修改时间**。
///
/// 这两个值取自**同一个已打开的句柄**：SMB 上 open 的响应里就带着大小和时间，
/// 不必再 stat 一次——`GetFileAttributesEx` 在 SMB 上是又一次网络往返（实测约 255ms/文件）。
pub fn read_open(mut file: std::fs::File) -> Result<(ReadResult, u64, i64), ReadError> {
    let meta = file.metadata()?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    // ASF/WMA、DSF/DFF、TTA：lofty 不认识它们，先自己认出来再决定交给谁
    {
        let mut head = Vec::with_capacity(HEAD_BYTES.min(size) as usize);
        (&mut file)
            .take(HEAD_BYTES.min(size))
            .read_to_end(&mut head)?;
        file.seek(SeekFrom::Start(0))?;
        if let Some(r) = read_native(&head, &mut file, size) {
            return Ok((r?, size, mtime));
        }
    }
    let tagged: TaggedFile = Probe::new(file).guess_file_type()?.read()?;
    Ok((into_result(tagged)?, size, mtime))
}

/// 只读「头 + 尾」拿标签：网络盘上决定成败的一步。
///
/// 为什么：SMB 上 `Probe::open` 是几十次小随机读（实测 11 秒/文件），
/// 整文件读进内存则是 O(大小)（7 MB 的假 mp3 要 3 秒）。而标签其实只在
/// 文件头（FLAC 元数据块 / ID3v2 / ASF Header）或文件尾（ID3v1 128 字节），
/// 所以读 1 MB 头 + 256 KB 尾就够——单文件成本变成常数。
pub fn read_head_tail(path: impl AsRef<Path>) -> Result<ReadResult, ReadError> {
    let file = std::fs::File::open(path.as_ref())?;
    read_head_tail_open(file)
}

/// 同上，复用调用方已打开的句柄（遍历阶段本来就要 open，不再多一次往返）。
pub fn read_head_tail_open(file: std::fs::File) -> Result<ReadResult, ReadError> {
    read_head_tail_counted_open(file)
        .map(|(r, _)| r)
        .map_err(|(e, _)| e)
}

/// 与 [`read_head_tail_open`] 相同，同时返回**实际读入的字节数**。
///
/// 只用于性能评估：扫描路径的每文件成本 = 网络传输量，字节数是比墙钟时间
/// 更可比的指标（本机 SSD 上 10 MB 顺序读只要 10 ms，SMB 上要 300 ms）。
/// 失败时也把已读字节数带回去——「读了多少才失败」同样是成本。
pub fn read_head_tail_counted_open(
    file: std::fs::File,
) -> Result<(ReadResult, u64), (ReadError, u64)> {
    let size = match file.metadata() {
        Ok(m) => m.len(),
        Err(e) => return Err((ReadError::Io(e), 0)),
    };
    let mut counter = Counting::new(file);
    let r = read_head_tail_core(&mut counter, size);
    let bytes = counter.bytes;
    r.map(|r| (r, bytes)).map_err(|e| (e, bytes))
}

/// 统计读入字节的包装器（只服务于上面的成本评估）。
struct Counting<R> {
    inner: R,
    bytes: u64,
}

impl<R> Counting<R> {
    fn new(inner: R) -> Self {
        Self { inner, bytes: 0 }
    }
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
}

impl<R: Seek> Seek for Counting<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn read_head_tail_core<R: Read + Seek>(
    file: &mut Counting<R>,
    size: u64,
) -> Result<ReadResult, ReadError> {
    let mut head: Vec<u8> = Vec::with_capacity(HEAD_BYTES.min(size) as usize);
    (&mut *file).take(HEAD_BYTES).read_to_end(&mut head)?;

    // 0) lofty 不认识的容器（ASF/WMA、DSF/DFF、TTA）：自己解析。
    //    必须在 lofty 之前——否则 lofty 会把 WMA 猜成 Mpeg 报「invalid frame」，
    //    把 DSD 当未知格式，扫描再据此整读一遍整个文件（DSD 单曲 100 MB+）。
    if let Some(r) = read_native(&head, file, size) {
        return r;
    }

    // 1) 先只用「头」：FLAC 元数据块、ID3v2、ASF Header 都在开头，绝大多数文件
    //    到这一步就结束——省掉一次 seek + 一次尾读（网络盘上就是两次往返）。
    //
    //    **例外**：APE/WavPack/MPC 的 APEv2 与 MP4 的 moov 可能只在文件尾部。
    //    「头解析成功但没有标签」不能当成「没有标签」——否则整批 wv/ape 的标签
    //    会被静默丢掉（实测 ffmpeg 写的 WavPack 就是这样）。
    let mut mp4_needs_tail = head.len() >= 12 && &head[4..8] == b"ftyp"; // moov 可能在尾部
    if let Ok(probe) = Probe::new(std::io::Cursor::new(&head[..])).guess_file_type()
        && let Ok(tagged) = probe.read()
        && let Ok(r) = into_result(tagged)
    {
        if r.tags != TagSet::default() || !tags_live_at_tail(&r.format) {
            return Ok(r);
        }
        if r.format == "Mp4" {
            mp4_needs_tail = true; // 继续走尾部/整读兜底
        } else {
            // APE/WavPack/MPC：只补读尾部 APEv2，不碰中间的音频数据
            let mut r = r;
            if let Some(t) = crate::apev2::read_from_tail(&mut *file, size)?
                && t != TagSet::default()
            {
                r.tags = t;
            }
            return Ok(r);
        }
    }

    // —— 头里没读到标签，这时才值得读尾巴（ID3v1 在最后 128 字节）——
    let mut tail: Vec<u8> = Vec::new();
    if size > head.len() as u64 {
        let tail_start = size.saturating_sub(TAIL_BYTES).max(head.len() as u64);
        file.seek(SeekFrom::Start(tail_start))?;
        (&mut *file)
            .take(size - tail_start)
            .read_to_end(&mut tail)?;
    }

    // 2) ID3v1：文件尾 128 字节
    let tail_for_v1: &[u8] = if tail.len() >= 128 { &tail } else { &head };
    if let Some(tags) = parse_id3v1(tail_for_v1) {
        return Ok(ReadResult {
            tags,
            duration_sec: 0,
            format: "MP3(ID3v1)".to_string(),
            tag_type: Some(TagType::Id3v1),
        });
    }

    // 3) 兜底：小文件整块再试一次，保证「以前能读的现在还能读」
    if size <= 8 * 1024 * 1024 {
        // 只补读中间没读过的部分，避免把 head/tail 再传一遍（SMB 上是实打实的流量）
        let head_len = head.len() as u64;
        let mut whole = head;
        if size > head_len {
            let tail_start = size.saturating_sub(TAIL_BYTES).max(head_len);
            file.seek(SeekFrom::Start(head_len))?;
            (&mut *file)
                .take(tail_start - head_len)
                .read_to_end(&mut whole)?;
            whole.extend_from_slice(&tail);
        }
        return read_bytes(whole);
    }

    if mp4_needs_tail {
        // moov 在尾部、又超出尾读窗口：整读能读出来，交给上层（扫描）决定值不值
        return Err(ReadError::TagsMayBeAtEnd);
    }
    Err(ReadError::NoTag)
}

/// lofty 报出的容器名里，标签可能只存在于文件尾部的那几种。
fn tags_live_at_tail(format: &str) -> bool {
    matches!(format, "Ape" | "WavPack" | "Mpc" | "Mp4")
}

/// ID3v1（最后 128 字节）。编码通常是 Latin-1，中文条目常见 GBK。
fn parse_id3v1(buf: &[u8]) -> Option<TagSet> {
    if buf.len() < 128 {
        return None;
    }
    let t = &buf[buf.len() - 128..];
    if &t[..3] != b"TAG" {
        return None;
    }
    let field = |range: std::ops::Range<usize>| -> Option<String> {
        let raw = &t[range];
        let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        let raw = &raw[..end];
        if raw.is_empty() {
            return None;
        }
        // 先按 UTF-8（现代中文工具会这么写），再按 GBK，最后 Latin-1
        if let Ok(s) = std::str::from_utf8(raw) {
            let s = s.trim();
            return (!s.is_empty()).then(|| s.to_string());
        }
        let (s, _, had_errors) = encoding_rs::GBK.decode(raw);
        let s = s.trim().to_string();
        (!had_errors && !s.is_empty()).then_some(s)
    };
    let mut tags = TagSet {
        title: field(3..33),
        artist: field(33..63),
        album: field(63..93),
        ..Default::default()
    };
    // 年份 4 字节 ASCII
    let year_raw = &t[93..97];
    if let Ok(y) = std::str::from_utf8(year_raw)
        .unwrap_or("")
        .trim()
        .parse::<i32>()
    {
        tags.year = Some(y);
    }
    // ID3v1.1：comment 的第 29 字节为 0、第 30 字节是音轨号
    if t[125] == 0 && t[126] != 0 {
        tags.track_no = Some(u32::from(t[126]));
    }
    if tags == TagSet::default() {
        None
    } else {
        Some(tags)
    }
}

fn into_result(tagged: TaggedFile) -> Result<ReadResult, ReadError> {
    let duration = tagged.properties().duration();
    // 没有标签 ≠ 读不出：容器已经解析成功，时长就是真数据。
    // 原来这里 `.ok_or(ReadError::NoTag)?` 会把 duration 一起丢掉，
    // 上层（补标签）再据此把这些曲目标成「不可读」并永久不再重读。
    // 实测：NAS 上整张《陆云舟 29 张 wma》434 首网易云下载的 wma 标签全空，
    // 但时长齐全；mp3/flac 里同样有一批「只有音频流、没有标签」的文件。
    let tags = tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .map(map_tag)
        .unwrap_or_default();
    Ok(ReadResult {
        tags,
        duration_sec: duration.as_secs() as u32,
        format: format_file_type(tagged.file_type()),
        tag_type: tagged
            .primary_tag()
            .or_else(|| tagged.first_tag())
            .map(|t| t.tag_type()),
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
            ItemKey::Genre => {
                // 多风格：写的时候按 ID3 惯例用 "/" 合并成一个值，这里拆回来。
                // 第一个仍是主 genre（旧行为不变）。
                for g in text.split('/').map(str::trim).filter(|s| !s.is_empty()) {
                    if set.genre.is_none() {
                        set.genre = Some(g.to_string());
                    }
                    if !set.genres.iter().any(|x| x == g) {
                        set.genres.push(g.to_string());
                    }
                }
            }
            ItemKey::Composer => set.composer = Some(text),
            ItemKey::Lyricist => set.lyricist = Some(text),
            ItemKey::Comment => set.comment = Some(text),
            ItemKey::Lyrics => set.lyrics = Some(text),
            other => {
                // 扩展字段统一走 TagSet::set_extra：强类型字段与 extras 一起写，
                // 保证"打补丁后的期望值"与"从文件读回的值"完全一致。
                set.set_extra(&canonical_key(other), Some(text));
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

    /// 只读头尾必须和整读给出同样的结果（标签/时长/格式全一致）。
    ///
    /// 扫描现在默认走头尾（常数成本），整读只剩兜底。两者结果一旦分叉，
    /// 就意味着「同一首歌在扫描里和在补标签里显示得不一样」。
    #[test]
    fn head_tail_matches_full_read_on_fixtures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let full = match std::fs::read(&p).map(read_bytes) {
                Ok(Ok(r)) => r,
                _ => continue,
            };
            let ht = match read_head_tail(&p) {
                Ok(r) => r,
                Err(e) => panic!("{:?} 头尾读失败但整读成功: {e}", p.file_name()),
            };
            assert_eq!(ht.tags, full.tags, "{:?} 标签不一致", p.file_name());
            assert_eq!(ht.format, full.format, "{:?} 格式不一致", p.file_name());
            assert_eq!(
                ht.duration_sec,
                full.duration_sec,
                "{:?} 时长不一致",
                p.file_name()
            );
            checked += 1;
        }
        assert!(checked > 0, "fixtures/audio 下应有样本文件");
    }

    /// 只读头尾必须能拿到「只在文件尾」的 ID3v1 标签。
    /// 真实场景：一堆老 mp3 只写 ID3v1（文件最后 128 字节），整文件读要几十 MB
    /// 的网络传输，只读头尾就够。
    #[test]
    fn head_tail_reads_id3v1_from_tail() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/head-tail-id3v1");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("old.mp3");

        // 300 KB 的「音频体」+ 末尾 128 字节 ID3v1
        let mut bytes = vec![0u8; 300 * 1024];
        let mut tag = [0u8; 128];
        tag[..3].copy_from_slice(b"TAG");
        tag[3..3 + 9].copy_from_slice(b"Old Title");
        tag[33..33 + 10].copy_from_slice(b"Old Artist");
        tag[63..63 + 9].copy_from_slice(b"Old Album");
        tag[93..97].copy_from_slice(b"1998");
        bytes.extend_from_slice(&tag);
        std::fs::write(&p, &bytes).unwrap();

        let r = read_head_tail(&p).expect("应能从尾部读到 ID3v1");
        assert_eq!(r.tags.title.as_deref(), Some("Old Title"));
        assert_eq!(r.tags.artist.as_deref(), Some("Old Artist"));
        assert_eq!(r.tags.album.as_deref(), Some("Old Album"));
        assert_eq!(r.tags.year, Some(1998));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 只读头尾必须能读 WMA（lofty 不支持 ASF，走自己写的解析器）。
    #[test]
    fn head_tail_reads_wma_via_asf_parser() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/head-tail-wma");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("song.wma");

        let bytes = crate::asf::tests_support::asf_with(
            "Lemonade",
            "陆云舟",
            &[("WM/AlbumTitle", "Lemonade"), ("WM/Year", "2020")],
        );
        let mut padded = bytes.clone();
        padded.resize(bytes.len() + 2 * 1024 * 1024, 0); // 后面还有 2 MB 音频
        std::fs::write(&p, &padded).unwrap();

        let r = read_head_tail(&p).expect("应能解析 WMA 头");
        assert_eq!(r.tags.title.as_deref(), Some("Lemonade"));
        assert_eq!(r.tags.artist.as_deref(), Some("陆云舟"));
        assert_eq!(r.tags.album.as_deref(), Some("Lemonade"));
        assert_eq!(r.tags.year, Some(2020));
        assert_eq!(r.format, "ASF");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 大文件不能被整个读进内存：造一个 200 MB 的稀疏文件，
    /// 只在前 1 MB 放 ASF 头，读标签必须仍然成功（说明只读了头尾）。
    #[test]
    fn head_tail_does_not_read_whole_large_file() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/head-tail-large");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.wma");

        let head = crate::asf::tests_support::asf_with("Big", "Someone", &[]);
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&p).unwrap();
            f.write_all(&head).unwrap();
            f.set_len(200 * 1024 * 1024).unwrap(); // 200 MB，不真写数据
        }

        let t0 = std::time::Instant::now();
        let r = read_head_tail(&p).expect("大文件也应只读头尾就拿到标签");
        let dt = t0.elapsed();
        assert_eq!(r.tags.title.as_deref(), Some("Big"));
        assert!(
            dt < std::time::Duration::from_secs(5),
            "读 200MB 文件的标签不该花 {dt:?}（说明读了整个文件）"
        );

        let _ = std::fs::remove_dir_all(&dir);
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

    /// 每个夹具都必须真的读得出来（不是「读不出就跳过」被静默放过），
    /// 且头尾读与整读结果一致。
    #[test]
    fn every_fixture_reads_and_head_tail_agrees() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            assert!(
                formats::is_audio_ext(ext),
                "{:?} 的扩展名不在格式能力表里",
                p.file_name()
            );
            let full = read_bytes(std::fs::read(&p).unwrap())
                .unwrap_or_else(|e| panic!("{:?} 整读失败: {e}", p.file_name()));
            let ht = read_head_tail(&p)
                .unwrap_or_else(|e| panic!("{:?} 头尾读失败: {e}", p.file_name()));
            assert_eq!(ht.tags, full.tags, "{:?} 标签不一致", p.file_name());
            assert_eq!(
                ht.duration_sec,
                full.duration_sec,
                "{:?} 时长不一致",
                p.file_name()
            );
            checked += 1;
        }
        assert!(checked >= 8, "夹具太少（{checked}），新增格式应当有样本");
    }

    /// 尾部 APEv2：WavPack/TTA 的标签只在文件最后 32 字节起的位置。
    /// 「头读成功但没有标签」若当成「没有标签」，整批 wv/tta 的标签会被静默丢掉。
    #[test]
    fn tail_ape_tags_are_read_without_full_read() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio");
        for name in ["wavpack01.wv", "tta01.tta"] {
            let p = dir.join(name);
            if !p.exists() {
                continue;
            }
            let r = read_head_tail(&p).unwrap();
            assert_eq!(
                r.tags.title.as_deref(),
                Some("测试曲目"),
                "{name} 的尾部标签丢了"
            );
        }
    }

    /// 整读兜底必须只对「整读有可能解决」的情况打开。
    #[test]
    fn full_read_policy_is_explicit() {
        use crate::ReadError;
        let io = || ReadError::Io(std::io::Error::other("x"));
        // 有解析器、且标签可能在文件中间/尾部 → 值得付出 O(大小)
        assert!(should_retry_full_read("m4a", &ReadError::TagsMayBeAtEnd));
        assert!(should_retry_full_read("flac", &io()));
        // 没有解析器（tak）→ 整读也是同一个结果
        assert!(!should_retry_full_read("tak", &io()));
        // 解析成功、确实没标签 → 整读变不出标签
        assert!(!should_retry_full_read("flac", &ReadError::NoTag));
        // 自写解析器的失败不看大小
        assert!(!should_retry_full_read("dsf", &ReadError::NoTag));
    }

    #[test]
    fn maps_common_fields() {
        let tag = tag_with(vec![
            TagItem::new(ItemKey::TrackTitle, ItemValue::Text("晚风".into())),
            TagItem::new(ItemKey::TrackArtist, ItemValue::Text("陆云舟".into())),
            TagItem::new(ItemKey::AlbumTitle, ItemValue::Text("晨雾岭".into())),
            TagItem::new(ItemKey::TrackNumber, ItemValue::Text("03/12".into())),
            TagItem::new(ItemKey::DiscNumber, ItemValue::Text("1/1".into())),
            TagItem::new(ItemKey::Year, ItemValue::Text("2003".into())),
        ]);
        let s = map_tag(&tag);
        assert_eq!(s.title.as_deref(), Some("晚风"));
        assert_eq!(s.artist.as_deref(), Some("陆云舟"));
        assert_eq!(s.album.as_deref(), Some("晨雾岭"));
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
            ("LABEL", "云杉唱片"),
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
        assert_eq!(set.label.as_deref(), Some("云杉唱片"));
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
            Some("云杉唱片")
        );
    }

    #[test]
    fn collects_all_genres_and_keeps_first_as_primary() {
        use lofty::tag::{Tag, TagItem};
        let mut tag = Tag::new(lofty::tag::TagType::Id3v2);
        for g in ["流行", "摇滚", "摇滚"] {
            tag.push_unchecked(TagItem::new(ItemKey::Genre, ItemValue::Text(g.to_string())));
        }
        let set = map_tag(&tag);
        // 第一个仍是主 genre（旧行为不变）
        assert_eq!(set.genre.as_deref(), Some("流行"));
        // 全部（去重）收进 genres
        assert_eq!(set.genres, vec!["流行".to_string(), "摇滚".to_string()]);
    }
}

#[cfg(test)]
mod asf_routing_tests {
    use super::*;

    /// ASF/WMA 必须走我们自己的解析器，不能被 lofty 猜成 Mpeg。
    ///
    /// 之前 `read_bytes` / `read_file` 直接交给 lofty，结果同一份 WMA
    /// 在扫描路径（走 read_head_tail_open）能读出标签，在 CLI 和回读校验里
    /// 却报「Mpeg: File contains an invalid frame」——听起来像文件坏了。
    /// 实测 NAS 上 434 个 .wma 全走这条错路。
    #[test]
    fn asf_routes_through_own_parser() {
        let bytes = crate::asf::tests_support::asf_with(
            "划破长夜",
            "Echowave",
            &[("WM/AlbumTitle", "午夜电台"), ("WM/Year", "1988")],
        );

        // 内存入口
        let r = read_bytes(bytes.clone()).expect("read_bytes 应能解析 ASF");
        assert_eq!(r.format, "ASF");
        assert_eq!(r.tags.title.as_deref(), Some("划破长夜"));
        assert_eq!(r.tags.artist.as_deref(), Some("Echowave"));
        assert_eq!(r.tags.album.as_deref(), Some("午夜电台"));
        assert_eq!(r.tags.year, Some(1988));

        // 文件入口（write 路径的回读校验用的就是这个）
        let dir = std::env::temp_dir().join(format!("mt-asf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.wma");
        std::fs::write(&path, &bytes).unwrap();
        let r2 = read_file(&path).expect("read_file 应能解析 ASF");
        assert_eq!(r2.format, "ASF");
        assert_eq!(r2.tags.title.as_deref(), Some("划破长夜"));

        // 句柄入口
        let f = std::fs::File::open(&path).unwrap();
        let (r3, size, _) = read_open(f).expect("read_open 应能解析 ASF");
        assert_eq!(r3.tags.artist.as_deref(), Some("Echowave"));
        assert_eq!(size as usize, bytes.len());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空 ASF（Content Description 全空，只有文件属性）**不是**读不出：
    /// 实测 NAS 上那批网易云 wma 就是这种 —— 标签为空但时长齐全。
    /// 原来这里返回 NoTag，上层据此把曲目标成「不可读」并丢掉时长。
    #[test]
    fn asf_without_metadata_still_reports_duration() {
        let bytes = crate::asf::tests_support::asf_untagged_with_duration(236);
        let r = read_bytes(bytes).expect("空标签的 ASF 也应可读");
        assert_eq!(r.format, "ASF");
        assert_eq!(r.tags, mt_core::TagSet::default(), "标签应为空");
        assert_eq!(r.duration_sec, 236, "时长必须带回来");
    }
}
