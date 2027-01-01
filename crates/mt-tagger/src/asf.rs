//! ASF / WMA 标签读取。
//!
//! 为什么自己写：`lofty` 0.22 的格式枚举里**没有 ASF**（Aac/Aiff/Ape/Flac/Mpeg/
//! Mp4/Mpc/Opus/Vorbis/Speex/Wav/WavPack），WMA 一律报
//! 「No format could be determined」。而真实曲库里 WMA 并不少见（本机曲库有
//! 434 个，含整张《陆云舟 29 张 wma》），读不出来就等于这些专辑永远没有标签。
//!
//! 只读不写：这里只解析 ASF 头里的几个对象，绝不修改文件。
//!
//! 参考：ASF 规范（Advanced Systems Format）—— Header Object 下挂若干子对象，
//! 每个对象是「16 字节 GUID + 8 字节长度（LE）」后跟内容。

use mt_core::TagSet;

/// ASF Header Object 的 GUID（供调用方判断「这是不是 ASF」）
pub const ASF_HEADER_GUID: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const GUID_HEADER: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
/// Content Description Object（标题/作者/版权/描述/评级）
const GUID_CONTENT_DESC: [u8; 16] = [
    0x33, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
/// Extended Content Description Object（WM/AlbumTitle、WM/Year 之类）
const GUID_EXT_CONTENT_DESC: [u8; 16] = [
    0x40, 0xA4, 0xD0, 0xD2, 0x07, 0xE3, 0xD2, 0x11, 0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50,
];
/// File Properties Object（时长）
const GUID_FILE_PROPERTIES: [u8; 16] = [
    0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65,
];

/// 解析结果。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AsfTags {
    pub tags: TagSet,
    pub duration_sec: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum AsfError {
    #[error("不是 ASF/WMA 文件")]
    NotAsf,
    #[error("ASF 头不完整（只有 {0} 字节）")]
    Truncated(usize),
    #[error("ASF 头内部损坏: {0}")]
    Malformed(&'static str),
}

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(at)?,
        *b.get(at + 1)?,
        *b.get(at + 2)?,
        *b.get(at + 3)?,
    ]))
}

fn u64le(b: &[u8], at: usize) -> Option<u64> {
    let mut v = [0u8; 8];
    v.copy_from_slice(b.get(at..at + 8)?);
    Some(u64::from_le_bytes(v))
}

/// UTF-16LE → String（去掉结尾的 NUL，忽略非法码位）。
fn utf16(s: &[u8]) -> String {
    let units: Vec<u16> = s
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn trim_opt(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 解析 ASF 文件**开头**的字节（Header Object 一定在文件最前面，通常远小于 1 MB）。
pub fn parse(head: &[u8]) -> Result<AsfTags, AsfError> {
    if head.len() < 16 {
        return Err(AsfError::Truncated(head.len()));
    }
    if head[..16] != GUID_HEADER {
        return Err(AsfError::NotAsf);
    }
    let header_size = u64le(head, 16).ok_or(AsfError::Truncated(head.len()))? as usize;
    if head.len() < 30 {
        return Err(AsfError::Truncated(head.len()));
    }
    // Header Object 之后是：对象数(u32) + 保留(u8) + 保留(u8) = 6 字节
    let end = header_size.min(head.len());
    let mut at = 30usize;
    let mut out = AsfTags::default();

    while at + 24 <= end {
        let guid = &head[at..at + 16];
        let size = u64le(head, at + 16).ok_or(AsfError::Malformed("对象长度缺失"))? as usize;
        if size < 24 || at + size > end {
            break;
        }
        let body = &head[at + 24..at + size];
        if guid == GUID_CONTENT_DESC {
            parse_content_desc(body, &mut out);
        } else if guid == GUID_EXT_CONTENT_DESC {
            parse_ext_content_desc(body, &mut out);
        } else if guid == GUID_FILE_PROPERTIES {
            parse_file_properties(body, &mut out);
        }
        at += size;
    }

    Ok(out)
}

fn parse_content_desc(body: &[u8], out: &mut AsfTags) {
    let mut lens = [0usize; 5];
    for (i, slot) in lens.iter_mut().enumerate() {
        *slot = u16le(body, i * 2).unwrap_or(0) as usize;
    }
    let mut at = 10usize;
    let mut take = |len: usize| -> String {
        if at + len > body.len() {
            return String::new();
        }
        let s = utf16(&body[at..at + len]);
        at += len;
        s
    };
    let title = take(lens[0]);
    let author = take(lens[1]);
    let _copyright = take(lens[2]);
    let _desc = take(lens[3]);
    let _rating = take(lens[4]);

    if out.tags.title.is_none() {
        out.tags.title = trim_opt(title);
    }
    if out.tags.artist.is_none() {
        out.tags.artist = trim_opt(author);
    }
}

fn parse_ext_content_desc(body: &[u8], out: &mut AsfTags) {
    let count = u16le(body, 0).unwrap_or(0) as usize;
    let mut at = 2usize;
    for _ in 0..count {
        let name_len = match u16le(body, at) {
            Some(n) => n as usize,
            None => return,
        };
        at += 2;
        if at + name_len > body.len() {
            return;
        }
        let name = utf16(&body[at..at + name_len]);
        at += name_len;
        let vtype = match u16le(body, at) {
            Some(t) => t,
            None => return,
        };
        at += 2;
        let vlen = match u16le(body, at) {
            Some(n) => n as usize,
            None => return,
        };
        at += 2;
        if at + vlen > body.len() {
            return;
        }
        let raw = &body[at..at + vlen];
        at += vlen;

        let value_num: Option<u64> = match vtype {
            3 => u32le(raw, 0).map(u64::from),
            4 => u64le(raw, 0),
            5 => u16le(raw, 0).map(u64::from),
            _ => None,
        };
        let value_str = if vtype == 0 {
            trim_opt(utf16(raw))
        } else {
            None
        };

        apply_attr(&name, value_str, value_num, out);
    }
}

fn apply_attr(name: &str, s: Option<String>, n: Option<u64>, out: &mut AsfTags) {
    let key = name.to_ascii_uppercase();
    match key.as_str() {
        "WM/ALBUMTITLE" | "WM/ALBUM" => out.tags.album = out.tags.album.take().or(s),
        "WM/ALBUMARTIST" => out.tags.album_artist = out.tags.album_artist.take().or(s),
        "WM/GENRE" | "WM/GENREID" => out.tags.genre = out.tags.genre.take().or(s),
        "WM/COMPOSER" => out.tags.composer = out.tags.composer.take().or(s),
        "WM/YEAR" => {
            let v = n.or_else(|| s.and_then(|s| s.parse::<u64>().ok()));
            if let Some(y) = v {
                out.tags.year = out.tags.year.or(Some(y as i32));
            } else if let Some(s) = name_text(name) {
                let _ = s;
            }
        }
        "WM/TRACKNUMBER" => {
            let v = n.or_else(|| s.and_then(|s| s.split('/').next()?.parse::<u64>().ok()));
            if let Some(t) = v {
                out.tags.track_no = out.tags.track_no.or(Some(t as u32));
            }
        }
        "WM/PARTOFSET" | "WM/DISCNUMBER" => {
            let v = n.or_else(|| s.and_then(|s| s.split('/').next()?.parse::<u64>().ok()));
            if let Some(d) = v {
                out.tags.disc_no = out.tags.disc_no.or(Some(d as u32));
            }
        }
        _ => {}
    }
}

fn name_text(name: &str) -> Option<String> {
    Some(name.to_string())
}

fn parse_file_properties(body: &[u8], out: &mut AsfTags) {
    // File ID(16) + File Size(8) + Creation(8) + Data Packets(8) + Play Duration(8)
    // + Send Duration(8) + Preroll(8)
    let play = match u64le(body, 40) {
        Some(v) => v,
        None => return,
    };
    let preroll = u64le(body, 56).unwrap_or(0);
    let secs = play as f64 / 10_000_000.0 - preroll as f64 / 1000.0;
    if secs > 0.0 {
        out.duration_sec = secs.round() as u32;
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    fn utf16z(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        v.extend_from_slice(&[0, 0]);
        v
    }

    fn obj(guid: [u8; 16], body: &[u8]) -> Vec<u8> {
        let mut v = guid.to_vec();
        v.extend_from_slice(&((24 + body.len()) as u64).to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    /// 造一个最小可解析的 ASF/WMA 头（Content Description + Extended Content Description）。
    pub fn asf_with(title: &str, artist: &str, pairs: &[(&str, &str)]) -> Vec<u8> {
        // Content Description
        let t = utf16z(title);
        let a = utf16z(artist);
        let mut cd = Vec::new();
        for len in [t.len(), a.len(), 0, 0, 0] {
            cd.extend_from_slice(&(len as u16).to_le_bytes());
        }
        cd.extend_from_slice(&t);
        cd.extend_from_slice(&a);
        let cd = obj(GUID_CONTENT_DESC, &cd);

        // Extended Content Description
        let mut ed = (pairs.len() as u16).to_le_bytes().to_vec();
        for (k, v) in pairs {
            let kb = utf16z(k);
            let vb = utf16z(v);
            ed.extend_from_slice(&(kb.len() as u16).to_le_bytes());
            ed.extend_from_slice(&kb);
            ed.extend_from_slice(&0u16.to_le_bytes());
            ed.extend_from_slice(&(vb.len() as u16).to_le_bytes());
            ed.extend_from_slice(&vb);
        }
        let ed = obj(GUID_EXT_CONTENT_DESC, &ed);

        let mut body = Vec::new();
        body.extend_from_slice(&2u32.to_le_bytes());
        body.push(1);
        body.push(2);
        body.extend_from_slice(&cd);
        body.extend_from_slice(&ed);
        obj(GUID_HEADER, &body)
    }

    /// 造一个**没有任何标签**、只有 File Properties（时长）的 ASF 头。
    ///
    /// 真实对应：网易云下载的 wma —— Content Description 全空（长度全是 0），
    /// 但 File Properties 里有完整时长/码率。以前这种文件被判成「读不出」，
    /// 连已经解析出来的时长一起丢掉（实测真实库 434 个 wma 全中）。
    pub fn asf_untagged_with_duration(secs: u32) -> Vec<u8> {
        let mut body = vec![0u8; 40];
        body.extend_from_slice(&((secs as u64) * 10_000_000).to_le_bytes()); // play duration
        body.extend_from_slice(&0u64.to_le_bytes()); // send duration
        body.extend_from_slice(&0u64.to_le_bytes()); // preroll
        let fp = obj(GUID_FILE_PROPERTIES, &body);

        let mut hb = Vec::new();
        hb.extend_from_slice(&1u32.to_le_bytes());
        hb.push(1);
        hb.push(2);
        hb.extend_from_slice(&fp);
        obj(GUID_HEADER, &hb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16z(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        v.extend_from_slice(&[0, 0]);
        v
    }

    fn obj(guid: [u8; 16], body: &[u8]) -> Vec<u8> {
        let mut v = guid.to_vec();
        v.extend_from_slice(&((24 + body.len()) as u64).to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    fn content_desc(title: &str, author: &str) -> Vec<u8> {
        let t = utf16z(title);
        let a = utf16z(author);
        let mut body = Vec::new();
        for len in [t.len(), a.len(), 0, 0, 0] {
            body.extend_from_slice(&(len as u16).to_le_bytes());
        }
        body.extend_from_slice(&t);
        body.extend_from_slice(&a);
        obj(GUID_CONTENT_DESC, &body)
    }

    fn ext_desc(pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut body = (pairs.len() as u16).to_le_bytes().to_vec();
        for (k, v) in pairs {
            let kb = utf16z(k);
            let vb = utf16z(v);
            body.extend_from_slice(&(kb.len() as u16).to_le_bytes());
            body.extend_from_slice(&kb);
            body.extend_from_slice(&0u16.to_le_bytes()); // type 0 = UTF-16
            body.extend_from_slice(&(vb.len() as u16).to_le_bytes());
            body.extend_from_slice(&vb);
        }
        obj(GUID_EXT_CONTENT_DESC, &body)
    }

    fn header(children: &[Vec<u8>]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(children.len() as u32).to_le_bytes());
        body.push(1);
        body.push(2);
        for c in children {
            body.extend_from_slice(c);
        }
        obj(GUID_HEADER, &body)
    }

    #[test]
    fn parses_title_and_artist_from_content_description() {
        let bytes = header(&[content_desc("Lemonade", "陆云舟")]);
        let out = parse(&bytes).unwrap();
        assert_eq!(out.tags.title.as_deref(), Some("Lemonade"));
        assert_eq!(out.tags.artist.as_deref(), Some("陆云舟"));
    }

    #[test]
    fn parses_album_year_track_from_extended() {
        let bytes = header(&[
            content_desc("Lemonade", "陆云舟"),
            ext_desc(&[
                ("WM/AlbumTitle", "Lemonade"),
                ("WM/Year", "2020"),
                ("WM/TrackNumber", "3"),
                ("WM/AlbumArtist", "陆云舟"),
                ("WM/Genre", "Pop"),
            ]),
        ]);
        let out = parse(&bytes).unwrap();
        assert_eq!(out.tags.album.as_deref(), Some("Lemonade"));
        assert_eq!(out.tags.year, Some(2020));
        assert_eq!(out.tags.track_no, Some(3));
        assert_eq!(out.tags.album_artist.as_deref(), Some("陆云舟"));
        assert_eq!(out.tags.genre.as_deref(), Some("Pop"));
    }

    #[test]
    fn parses_duration_from_file_properties() {
        let mut body = vec![0u8; 40];
        body.extend_from_slice(&(244_000_000u64).to_le_bytes()); // 24.4s
        body.extend_from_slice(&0u64.to_le_bytes()); // send duration
        body.extend_from_slice(&0u64.to_le_bytes()); // preroll
        let bytes = header(&[obj(GUID_FILE_PROPERTIES, &body)]);
        let out = parse(&bytes).unwrap();
        assert_eq!(out.duration_sec, 24);
    }

    #[test]
    fn rejects_non_asf() {
        // 16 字节以上、但不是 ASF 头 → 明确报「不是 ASF」，别让上层以为是损坏文件
        let mut mp3 = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        mp3.extend_from_slice(&[0u8; 10]);
        assert!(matches!(parse(&mp3), Err(AsfError::NotAsf)));
    }

    #[test]
    fn truncated_input_does_not_panic() {
        assert!(matches!(parse(&[]), Err(AsfError::Truncated(0))));
        assert!(matches!(parse(&GUID_HEADER), Err(AsfError::Truncated(16))));
        let mut half = GUID_HEADER.to_vec();
        half.extend_from_slice(&9999u64.to_le_bytes());
        assert!(
            matches!(parse(&half), Err(AsfError::Truncated(_))),
            "头被截断时只报错、不能 panic"
        );
    }
}
