//! 极简 ID3v2 读取器：只服务于 lofty 不认识的容器（DSF / DFF / TTA）。
//!
//! 为什么自己写：lofty 0.22 的 `id3::v2` 解析入口是 `pub(crate)`，拿不到；
//! 而这些容器里嵌的 ID3v2 往往是**唯一**的标签来源。这里只做「读文本帧」，
//! 不做写入、不保留未知帧——这些格式在能力表里都是只读的。
//!
//! 覆盖：v2.2 / v2.3 / v2.4，四种文本编码（Latin-1 / UTF-16(BOM) / UTF-16BE / UTF-8），
//! 整标签 unsynchronisation（v2.3 及以前）。APIC 等二进制帧直接跳过。

use mt_core::TagSet;

/// ID3v2 标签头（10 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    pub revision: u8,
    pub flags: u8,
    /// 标签体长度（不含 10 字节头，不含 v2.4 footer）
    pub body_len: u32,
}

impl Header {
    /// 整个标签占用的字节数（头 + 体 + v2.4 footer）。
    pub fn total_len(&self) -> u64 {
        let footer = if self.version == 4 && self.flags & 0x10 != 0 {
            10
        } else {
            0
        };
        u64::from(self.body_len) + 10 + footer
    }

    pub fn has_unsync(&self) -> bool {
        // v2.4 的整标签 unsync 位已废弃（改为逐帧），但老文件仍可能置位
        self.flags & 0x80 != 0 && self.version < 4
    }

    pub fn has_extended_header(&self) -> bool {
        self.flags & 0x40 != 0
    }
}

/// 读出标签头。`buf` 必须从 `ID3` 魔数开始。
pub fn header(buf: &[u8]) -> Option<Header> {
    if buf.len() < 10 || &buf[..3] != b"ID3" {
        return None;
    }
    let version = buf[3];
    // 0xFF 是「非法版本」的约定写法；只接受 2/3/4
    if !matches!(version, 2..=4) {
        return None;
    }
    let size = &buf[6..10];
    if size.iter().any(|b| b & 0x80 != 0) {
        return None; // synchsafe：每字节最高位必须为 0
    }
    let body_len = (u32::from(size[0]) << 21)
        | (u32::from(size[1]) << 14)
        | (u32::from(size[2]) << 7)
        | u32::from(size[3]);
    Some(Header {
        version,
        revision: buf[4],
        flags: buf[5],
        body_len,
    })
}

fn synchsafe(b: &[u8]) -> Option<u32> {
    if b.len() < 4 || b.iter().any(|x| x & 0x80 != 0) {
        return None;
    }
    Some(
        (u32::from(b[0]) << 21)
            | (u32::from(b[1]) << 14)
            | (u32::from(b[2]) << 7)
            | u32::from(b[3]),
    )
}

/// 解析标签。`buf` 从 `ID3` 开始，长度可以大于标签本身（多余部分忽略）。
pub fn parse(buf: &[u8]) -> Option<TagSet> {
    let h = header(buf)?;
    let body_end = (10 + h.body_len as usize).min(buf.len());
    if body_end <= 10 {
        return Some(TagSet::default());
    }
    let raw = &buf[10..body_end];
    let body: std::borrow::Cow<'_, [u8]> = if h.has_unsync() {
        std::borrow::Cow::Owned(deunsync(raw))
    } else {
        std::borrow::Cow::Borrowed(raw)
    };
    let body = body.as_ref();

    let mut pos = 0usize;
    // 扩展头：v2.3 的长度字段不含自身 4 字节；v2.4 是 synchsafe 且含自身
    if h.has_extended_header() && body.len() >= 4 {
        let skip = if h.version == 3 {
            4 + u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize
        } else {
            synchsafe(&body[..4]).unwrap_or(0) as usize
        };
        pos = skip.min(body.len());
    }

    let mut tags = TagSet::default();
    let mut seen = 0usize;
    while pos < body.len() && seen < 4096 {
        seen += 1;
        let (id, size, header_len, flags) = if h.version == 2 {
            if pos + 6 > body.len() || body[pos] == 0 {
                break;
            }
            let id = &body[pos..pos + 3];
            let size = (usize::from(body[pos + 3]) << 16)
                | (usize::from(body[pos + 4]) << 8)
                | usize::from(body[pos + 5]);
            (id, size, 6usize, 0u16)
        } else {
            if pos + 10 > body.len() || body[pos] == 0 {
                break;
            }
            let id = &body[pos..pos + 4];
            let size = if h.version == 4 {
                synchsafe(&body[pos + 4..pos + 8])? as usize
            } else {
                u32::from_be_bytes([body[pos + 4], body[pos + 5], body[pos + 6], body[pos + 7]])
                    as usize
            };
            let flags = u16::from_be_bytes([body[pos + 8], body[pos + 9]]);
            (id, size, 10usize, flags)
        };
        let data_start = pos + header_len;
        // 帧长度越界：容器被截断，收手（已读到的字段保留）
        if size == 0 || data_start + size > body.len() {
            break;
        }
        let data = &body[data_start..data_start + size];
        // 帧级标志按版本解释（v2.3 与 v2.4 的位含义不同，这里以前按 v2.3 一套硬编码）：
        // v2.3：0x80 压缩 / 0x40 加密 / 0x20 分组；v2.4：0x40 分组 / 0x08 压缩 /
        // 0x04 加密 / 0x01 数据长度指示 / 0x02 逐帧 unsync。
        // 压缩与加密无法在不引入解码器的前提下读取，直接跳过；
        // 分组、unsync、长度指示可以就地处理。
        let mut data = std::borrow::Cow::Borrowed(data);
        if h.version == 3 {
            if flags & 0x00E0 != 0 {
                pos = data_start + size;
                continue;
            }
        } else if h.version == 4 {
            if flags & 0x004C != 0 {
                pos = data_start + size;
                continue;
            }
            if flags & 0x0002 != 0 {
                data = std::borrow::Cow::Owned(deunsync(&data));
            }
            if flags & 0x0001 != 0 && data.len() >= 4 {
                data = std::borrow::Cow::Owned(data[4..].to_vec());
            }
        }
        apply_frame(&mut tags, id, &data);
        pos = data_start + size;
    }

    Some(tags)
}

fn apply_frame(tags: &mut TagSet, id: &[u8], data: &[u8]) {
    let key = match id {
        b"TIT2" | b"TT2" => Key::Title,
        b"TPE1" | b"TP1" => Key::Artist,
        b"TPE2" | b"TP2" => Key::AlbumArtist,
        b"TALB" | b"TAL" => Key::Album,
        b"TRCK" | b"TRK" => Key::TrackNo,
        b"TPOS" | b"TPA" => Key::DiscNo,
        b"TYER" | b"TYE" | b"TDRC" => Key::Year,
        b"TCON" | b"TCO" => Key::Genre,
        b"TCOM" | b"TCM" => Key::Composer,
        b"TEXT" | b"TXT" => Key::Lyricist,
        b"COMM" | b"COM" => Key::Comment,
        b"USLT" | b"ULT" => Key::Lyrics,
        _ => return,
    };
    let Some(text) = (match key {
        Key::Comment | Key::Lyrics => decode_described(data),
        _ => decode_text(data),
    }) else {
        return;
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    match key {
        Key::Title => tags.title = Some(text),
        Key::Artist => tags.artist = Some(text),
        Key::AlbumArtist => tags.album_artist = Some(text),
        Key::Album => tags.album = Some(text),
        Key::Composer => tags.composer = Some(text),
        Key::Lyricist => tags.lyricist = Some(text),
        Key::Comment => tags.comment = Some(text),
        Key::Lyrics => tags.lyrics = Some(text),
        Key::TrackNo => tags.track_no = leading_u32(&text, '/'),
        Key::DiscNo => tags.disc_no = leading_u32(&text, '/'),
        Key::Year => {
            tags.year = text
                .parse::<i32>()
                .ok()
                .or_else(|| text.get(..4).and_then(|y| y.parse().ok()));
        }
        Key::Genre => {
            for g in split_values(&text) {
                let g = strip_genre_index(&g);
                if g.is_empty() {
                    continue;
                }
                if tags.genre.is_none() {
                    tags.genre = Some(g.clone());
                }
                if !tags.genres.contains(&g) {
                    tags.genres.push(g);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Key {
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
}

fn leading_u32(s: &str, sep: char) -> Option<u32> {
    s.split(sep).next()?.trim().parse().ok()
}

fn split_values(s: &str) -> Vec<String> {
    s.split(['\0', '/'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect()
}

/// ID3v1 风格的数字流派（"17" / "(17)Rock"）。数字单独出现时不当流派用。
fn strip_genre_index(s: &str) -> String {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix('(')
        && let Some((idx, tail)) = rest.split_once(')')
        && idx.chars().all(|c| c.is_ascii_digit())
    {
        return tail.trim().to_string();
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    t.to_string()
}

fn deunsync(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        out.push(raw[i]);
        if raw[i] == 0xFF && raw.get(i + 1) == Some(&0x00) {
            i += 1; // 跳过填充的 00
        }
        i += 1;
    }
    out
}

/// 文本帧：第一个字节是编码，其后是文本（可带终止符）。
fn decode_text(data: &[u8]) -> Option<String> {
    let (&enc, rest) = data.split_first()?;
    let rest = trim_end_nuls(rest, enc);
    if rest.is_empty() {
        return None;
    }
    match enc {
        // Latin-1 是规范，但中文工具常直接塞 GBK/UTF-8：按 UTF-8 → GBK → Latin-1 试
        0 => Some(decode_legacy(rest)),
        1 | 2 => {
            let (s, had_bom_be) = if rest.len() >= 2 && rest[0] == 0xFF && rest[1] == 0xFE {
                (
                    encoding_rs::UTF_16LE.decode(&rest[2..]).0.into_owned(),
                    false,
                )
            } else if rest.len() >= 2 && rest[0] == 0xFE && rest[1] == 0xFF {
                (
                    encoding_rs::UTF_16BE.decode(&rest[2..]).0.into_owned(),
                    true,
                )
            } else if enc == 2 {
                (encoding_rs::UTF_16BE.decode(rest).0.into_owned(), true)
            } else {
                (encoding_rs::UTF_16LE.decode(rest).0.into_owned(), false)
            };
            let _ = had_bom_be;
            // UTF-16 的多值用 0x0000 分隔：这里只要第一个值
            Some(s.split('\0').next().unwrap_or("").to_string())
        }
        3 => Some(String::from_utf8_lossy(rest).into_owned()),
        _ => None,
    }
}

/// COMM / USLT：enc + lang(3) + 描述（终止）+ 正文。
fn decode_described(data: &[u8]) -> Option<String> {
    if data.len() < 4 {
        return None;
    }
    let enc = data[0];
    let rest = &data[4..];
    let rest = skip_terminated(rest, enc);
    let rest = trim_end_nuls(rest, enc);
    if rest.is_empty() {
        return None;
    }
    match enc {
        0 => Some(decode_legacy(rest)),
        1 | 2 => {
            let (body, _) = if rest.len() >= 2 && rest[0] == 0xFF && rest[1] == 0xFE {
                encoding_rs::UTF_16LE.decode_without_bom_handling(&rest[2..])
            } else if rest.len() >= 2 && rest[0] == 0xFE && rest[1] == 0xFF {
                encoding_rs::UTF_16BE.decode_without_bom_handling(&rest[2..])
            } else if enc == 2 {
                encoding_rs::UTF_16BE.decode_without_bom_handling(rest)
            } else {
                encoding_rs::UTF_16LE.decode_without_bom_handling(rest)
            };
            Some(body.into_owned())
        }
        3 => Some(String::from_utf8_lossy(rest).into_owned()),
        _ => None,
    }
}

fn trim_end_nuls(mut b: &[u8], enc: u8) -> &[u8] {
    if enc == 1 || enc == 2 {
        while b.len() >= 2 && b[b.len() - 1] == 0 && b[b.len() - 2] == 0 {
            b = &b[..b.len() - 2];
        }
    } else {
        while b.last() == Some(&0) {
            b = &b[..b.len() - 1];
        }
    }
    b
}

fn skip_terminated(b: &[u8], enc: u8) -> &[u8] {
    if enc == 1 || enc == 2 {
        let mut i = 0;
        while i + 1 < b.len() {
            if b[i] == 0 && b[i + 1] == 0 {
                return &b[i + 2..];
            }
            i += 2;
        }
    } else if let Some(i) = b.iter().position(|x| *x == 0) {
        return &b[i + 1..];
    }
    &[]
}

fn decode_legacy(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    let (gbk, _, gbk_err) = encoding_rs::GBK.decode(raw);
    if !gbk_err {
        return gbk.into_owned();
    }
    encoding_rs::WINDOWS_1252.decode(raw).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synchsafe_len(n: usize) -> [u8; 4] {
        [
            ((n >> 21) & 0x7F) as u8,
            ((n >> 14) & 0x7F) as u8,
            ((n >> 7) & 0x7F) as u8,
            (n & 0x7F) as u8,
        ]
    }

    fn frame(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(id);
        f.extend_from_slice(&(body.len() as u32).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(body);
        f
    }

    fn tag(version: u8, flags: u8, frames: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = frames.iter().flatten().copied().collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"ID3");
        out.push(version);
        out.push(0);
        out.push(flags);
        out.extend_from_slice(&synchsafe_len(body.len()));
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn reads_utf16_title_artist_album() {
        let mut t = Vec::new();
        t.push(1); // UTF-16 + BOM
        t.extend_from_slice(&[0xFF, 0xFE]);
        for ch in "晨歌".encode_utf16() {
            t.extend_from_slice(&ch.to_le_bytes());
        }
        let buf = tag(
            3,
            0,
            &[
                frame(b"TIT2", &t),
                frame(b"TPE1", b"\x00Aurora\x00".as_ref()),
            ],
        );
        let tags = parse(&buf).unwrap();
        assert_eq!(tags.title.as_deref(), Some("晨歌"));
        assert_eq!(tags.artist.as_deref(), Some("Aurora"));
    }

    #[test]
    fn reads_utf8_v24_and_numbers() {
        let body = |s: &str| {
            let mut v = vec![3u8];
            v.extend_from_slice(s.as_bytes());
            v
        };
        let buf = tag(
            4,
            0,
            &[
                frame(b"TIT2", &body("Hello")),
                frame(b"TRCK", &body("03/12")),
                frame(b"TPOS", &body("1/2")),
                frame(b"TDRC", &body("2003-04-01")),
                frame(b"TCON", &body("Rock\0Pop")),
            ],
        );
        let tags = parse(&buf).unwrap();
        assert_eq!(tags.title.as_deref(), Some("Hello"));
        assert_eq!(tags.track_no, Some(3));
        assert_eq!(tags.disc_no, Some(1));
        assert_eq!(tags.year, Some(2003));
        assert_eq!(tags.genre.as_deref(), Some("Rock"));
        assert_eq!(tags.genres, vec!["Rock", "Pop"]);
    }

    #[test]
    fn skips_binary_frames_and_handles_extended_header() {
        // v2.3 扩展头：4 字节长度（不含自身）= 6，后接 6 字节填充
        let mut body = Vec::new();
        body.extend_from_slice(&6u32.to_be_bytes());
        body.extend_from_slice(&[0u8; 6]);
        body.extend_from_slice(&frame(b"APIC", &[0u8, 1, 2, 3, 4]));
        body.extend_from_slice(&frame(b"TIT2", b"\x03Hi".as_ref()));

        let mut buf = Vec::new();
        buf.extend_from_slice(b"ID3");
        buf.extend_from_slice(&[3, 0, 0x40]);
        buf.extend_from_slice(&synchsafe_len(body.len()));
        buf.extend_from_slice(&body);

        let tags = parse(&buf).unwrap();
        assert_eq!(tags.title.as_deref(), Some("Hi"));
        assert!(tags.extras.is_empty());
    }

    #[test]
    fn truncated_tag_returns_what_it_read() {
        let buf = tag(3, 0, &[frame(b"TIT2", b"\x00Ok".as_ref())]);
        let cut = &buf[..buf.len() - 2];
        // 头部声明的长度超出实际：仍应读出已完整的帧或至少不 panic
        let tags = parse(cut).unwrap();
        assert!(tags.title.as_deref() == Some("Ok") || tags.title.is_none());
    }

    #[test]
    fn header_rejects_garbage() {
        assert!(header(b"ID3").is_none());
        assert!(header(b"ID3\x05\x00\x00\x00\x00\x00\x00").is_none());
        assert!(header(b"ID3\x03\x00\x00\xff\xff\xff\xff").is_none());
    }

    #[test]
    fn comment_layout_is_respected() {
        let mut d = vec![0u8]; // latin-1
        d.extend_from_slice(b"eng");
        d.extend_from_slice(b"desc\x00real comment");
        let buf = tag(3, 0, &[frame(b"COMM", &d)]);
        let tags = parse(&buf).unwrap();
        assert_eq!(tags.comment.as_deref(), Some("real comment"));
    }
}
