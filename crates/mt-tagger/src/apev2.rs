//! 极简 APEv2 标签读取：只服务于 lofty 不认识的容器（TTA）和「只读尾部」的场景。
//!
//! APEv2 的标签（含 footer）固定在文件最后：footer 32 字节里有 tag size 与条目数，
//! 向前推就能定位整个标签块。ffmpeg 给 TTA/WavPack 默认写的正是 APEv2——
//! TTA 官方规范也允许，所以 TTA 不能只看开头的 ID3v2。

use std::io::{Read, Seek, SeekFrom};

use mt_core::TagSet;

const FOOTER: usize = 32;
const MAGIC: &[u8; 8] = b"APETAGEX";
/// 标签块上限：正常几 KB，带大封面也就几 MB；超过这个数说明长度字段坏了。
const MAX_TAG: usize = 16 << 20;
/// 第一次只读这么多；footer 里的 tag size 更大时再按需补读。
const INITIAL_TAIL: u64 = 256 << 10;

/// 这份尾部数据里有没有 APEv2 footer（必须在最后 32 字节）。
pub fn footer_at_end(tail: &[u8]) -> bool {
    tail.len() >= FOOTER && &tail[tail.len() - FOOTER..tail.len() - FOOTER + 8] == MAGIC
}

/// footer 里声明的标签块总长度（含 footer）。
pub fn tag_size_at_end(tail: &[u8]) -> Option<usize> {
    if !footer_at_end(tail) {
        return None;
    }
    let f = &tail[tail.len() - FOOTER..];
    let size = u32::from_le_bytes([f[12], f[13], f[14], f[15]]) as usize;
    (FOOTER..=MAX_TAG).contains(&size).then_some(size)
}

/// 从任意可 seek 的流读尾部 APEv2：先读 256 KB 看 footer，
/// 标签比这更大（大封面）时按 footer 声明的大小补读，最多 16 MB。
///
/// 返回 `None` = 文件末尾没有 APEv2；`Some(空 TagSet)` = 有标签块但没有可用文本字段。
pub fn read_from_tail<R: Read + Seek>(r: &mut R, size: u64) -> std::io::Result<Option<TagSet>> {
    if size < FOOTER as u64 {
        return Ok(None);
    }
    let mut buf = read_last(r, size, size.min(INITIAL_TAIL))?;
    let Some(tag_size) = tag_size_at_end(&buf) else {
        return Ok(None);
    };
    if tag_size > buf.len() {
        let want = (tag_size as u64).min(MAX_TAG as u64).min(size);
        buf = read_last(r, size, want)?;
    }
    Ok(parse(&buf))
}

fn read_last<R: Read + Seek>(r: &mut R, size: u64, want: u64) -> std::io::Result<Vec<u8>> {
    r.seek(SeekFrom::Start(size - want))?;
    let mut buf = Vec::with_capacity(want as usize);
    r.take(want).read_to_end(&mut buf)?;
    Ok(buf)
}

/// 从「以文件结尾结尾」的缓冲区解析 APEv2。没有标签返回 `None`。
pub fn parse(tail: &[u8]) -> Option<TagSet> {
    if !footer_at_end(tail) {
        return None;
    }
    let f = &tail[tail.len() - FOOTER..];
    let tag_size = u32::from_le_bytes([f[12], f[13], f[14], f[15]]) as usize;
    let items = u32::from_le_bytes([f[16], f[17], f[18], f[19]]) as usize;
    if tag_size < FOOTER || tag_size > tail.len() || tag_size > MAX_TAG {
        return None;
    }
    let start = tail.len() - tag_size;
    let end = tail.len() - FOOTER;
    if start > end {
        return None;
    }
    let mut tags = TagSet::default();
    let mut pos = start;
    let mut seen = 0usize;
    while pos + 8 <= end && seen < items.max(1) && seen < 4096 {
        seen += 1;
        let vsize =
            u32::from_le_bytes([tail[pos], tail[pos + 1], tail[pos + 2], tail[pos + 3]]) as usize;
        let flags =
            u32::from_le_bytes([tail[pos + 4], tail[pos + 5], tail[pos + 6], tail[pos + 7]]);
        // bit 1 = 二进制（封面等），跳过值
        let binary = flags & 0b10 != 0;
        let mut p = pos + 8;
        let Some(nul) = tail[p..end].iter().position(|b| *b == 0) else {
            break;
        };
        let key = String::from_utf8_lossy(&tail[p..p + nul]).to_ascii_lowercase();
        p += nul + 1;
        if p + vsize > end {
            break;
        }
        let value = &tail[p..p + vsize];
        if !binary {
            let text = String::from_utf8_lossy(value)
                .trim_matches('\0')
                .trim()
                .to_string();
            if !text.is_empty() {
                apply(&mut tags, &key, &text);
            }
        }
        pos = p + vsize;
    }
    Some(tags)
}

fn apply(tags: &mut TagSet, key: &str, text: &str) {
    match key {
        "title" => tags.title = Some(text.into()),
        "artist" => tags.artist = Some(text.into()),
        "album" => tags.album = Some(text.into()),
        "album artist" | "albumartist" => tags.album_artist = Some(text.into()),
        "track" | "tracknumber" => tags.track_no = lead_u32(text),
        "disc" | "discnumber" => tags.disc_no = lead_u32(text),
        "year" | "date" => {
            tags.year = text
                .parse()
                .ok()
                .or_else(|| text.get(..4).and_then(|y| y.parse().ok()))
        }
        "genre" => {
            for g in text
                .split(['/', '\0'])
                .map(str::trim)
                .filter(|x| !x.is_empty())
            {
                if tags.genre.is_none() {
                    tags.genre = Some(g.to_string());
                }
                if !tags.genres.iter().any(|x| x == g) {
                    tags.genres.push(g.to_string());
                }
            }
        }
        "composer" => tags.composer = Some(text.into()),
        "lyricist" => tags.lyricist = Some(text.into()),
        "comment" => tags.comment = Some(text.into()),
        "lyrics" => tags.lyrics = Some(text.into()),
        "label" | "publisher" => tags.label = Some(text.into()),
        "catalog" | "catalognumber" => tags.catalog_no = Some(text.into()),
        "barcode" => tags.barcode = Some(text.into()),
        "isrc" => tags.isrc = Some(text.into()),
        "language" => tags.language = Some(text.into()),
        _ => {}
    }
}

fn lead_u32(s: &str) -> Option<u32> {
    s.split('/').next()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apev2(items: &[(&str, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (k, v) in items {
            body.extend_from_slice(&(v.len() as u32).to_le_bytes());
            body.extend_from_slice(&0u32.to_le_bytes());
            body.extend_from_slice(k.as_bytes());
            body.push(0);
            body.extend_from_slice(v);
        }
        let tag_size = body.len() + FOOTER;
        let mut f = Vec::new();
        f.extend_from_slice(MAGIC);
        f.extend_from_slice(&2000u32.to_le_bytes());
        f.extend_from_slice(&(tag_size as u32).to_le_bytes());
        f.extend_from_slice(&(items.len() as u32).to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&[0u8; 8]);
        let mut out = Vec::new();
        out.extend_from_slice(&[0xAA; 100]); // 前置音频数据
        out.extend_from_slice(&body);
        out.extend_from_slice(&f);
        out
    }

    #[test]
    fn parses_items_from_tail() {
        let buf = apev2(&[
            ("Title", "晨歌".as_bytes()),
            ("Artist", b"Kai"),
            ("Album", "十二月的海风".as_bytes()),
            ("Track", b"03/12"),
            ("Year", b"2005"),
            ("Genre", b"Pop\0Rock"),
        ]);
        let tags = parse(&buf).unwrap();
        assert_eq!(tags.title.as_deref(), Some("晨歌"));
        assert_eq!(tags.artist.as_deref(), Some("Kai"));
        assert_eq!(tags.album.as_deref(), Some("十二月的海风"));
        assert_eq!(tags.track_no, Some(3));
        assert_eq!(tags.year, Some(2005));
        assert_eq!(tags.genres, vec!["Pop", "Rock"]);
    }

    #[test]
    fn skips_binary_items() {
        let mut buf = Vec::new();
        let mut body = Vec::new();
        // 二进制封面
        body.extend_from_slice(&4u32.to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes()); // binary flag
        body.extend_from_slice(b"Cover\0");
        body.extend_from_slice(&[1, 2, 3, 4]);
        body.extend_from_slice(&5u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(b"Title\0Hello");
        let tag_size = body.len() + FOOTER;
        buf.extend_from_slice(&body);
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&2000u32.to_le_bytes());
        buf.extend_from_slice(&(tag_size as u32).to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 8]);

        let tags = parse(&buf).unwrap();
        assert_eq!(tags.title.as_deref(), Some("Hello"));
        assert!(tags.extras.is_empty());
    }

    #[test]
    fn no_tag_returns_none() {
        assert!(parse(b"nothing here").is_none());
        assert!(parse(&[0u8; 64]).is_none());
    }

    #[test]
    fn bad_size_does_not_panic() {
        let mut buf = vec![0u8; 64];
        buf[32..40].copy_from_slice(MAGIC);
        buf[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse(&buf).is_none());
    }
}
