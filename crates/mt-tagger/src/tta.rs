//! TTA（True Audio，`.tta`）只读解析：时长 + 文件头 ID3v2。
//!
//! lofty 0.22 不支持 TTA。TTA 的头部只有 22 字节，时长是精确值
//! （`data_length / sample_rate`），ID3v2 通常整块放在文件最前面。
//! 读它只需要「前几十字节 + 一个 ID3 块」，与文件大小无关。

use std::io::{Read, Seek, SeekFrom};

use mt_core::TagSet;

use crate::dsd::{DsdError, NativeRead, read_id3_at};

/// TTA1 头长度。
const TTA_HEADER: usize = 22;

/// 是不是 TTA：魔数在开头，或在开头的 ID3v2 标签之后。
pub fn is_tta(head: &[u8]) -> bool {
    if head.len() >= 4 && &head[..4] == b"TTA1" {
        return true;
    }
    if head.len() >= 4
        && &head[..3] == b"ID3"
        && let Some(h) = crate::id3v2::header(head)
    {
        let off = h.total_len() as usize;
        return head.len() >= off + 4 && &head[off..off + 4] == b"TTA1";
    }
    false
}

pub fn read<R: Read + Seek>(head: &[u8], r: &mut R, size: u64) -> Result<NativeRead, DsdError> {
    if size < TTA_HEADER as u64 && !head.starts_with(b"ID3") {
        return Err(DsdError::Malformed("TTA 头不足 22 字节"));
    }

    // 1) 开头的 ID3v2（可选）
    let mut tags = TagSet::default();
    let mut magic_at = 0u64;
    if head.starts_with(b"ID3") {
        tags = read_id3_at(r, 0, size)?;
        let Some(h) = crate::id3v2::header(head) else {
            return Err(DsdError::Malformed("TTA 前置 ID3 头损坏"));
        };
        magic_at = h.total_len();
    }
    // 2) 22 字节 TTA 头
    let mut hdr = [0u8; TTA_HEADER];
    let have = if magic_at == 0 && head.len() >= TTA_HEADER {
        hdr.copy_from_slice(&head[..TTA_HEADER]);
        TTA_HEADER
    } else {
        if size < magic_at + TTA_HEADER as u64 {
            return Err(DsdError::Malformed("TTA 头被截断"));
        }
        r.seek(SeekFrom::Start(magic_at))?;
        let mut read = 0;
        while read < TTA_HEADER {
            match r.read(&mut hdr[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        read
    };
    if have < TTA_HEADER || &hdr[..4] != b"TTA1" {
        return Err(DsdError::Malformed("找不到 TTA1 魔数"));
    }

    let rate = u32::from_le_bytes([hdr[10], hdr[11], hdr[12], hdr[13]]);
    let samples = u32::from_le_bytes([hdr[14], hdr[15], hdr[16], hdr[17]]);
    let duration_sec = samples.checked_div(rate).unwrap_or(0);

    // 3) 尾部 APEv2：TTA 官方规范允许，ffmpeg 默认就是这么写的（不是 ID3v2）
    if tags == TagSet::default()
        && let Some(t) = crate::apev2::read_from_tail(r, size)?
        && t != TagSet::default()
    {
        tags = t;
    }

    Ok(NativeRead {
        tags,
        duration_sec,
        format: "TTA",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn id3(prefix: &str) -> Vec<u8> {
        let mut body = vec![3u8];
        body.extend_from_slice(prefix.as_bytes());
        let mut f = Vec::new();
        f.extend_from_slice(b"TIT2");
        f.extend_from_slice(&(body.len() as u32).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(&body);
        let n = f.len();
        let mut out = Vec::new();
        out.extend_from_slice(b"ID3");
        out.extend_from_slice(&[3, 0, 0]);
        out.extend_from_slice(&[
            ((n >> 21) & 0x7F) as u8,
            ((n >> 14) & 0x7F) as u8,
            ((n >> 7) & 0x7F) as u8,
            (n & 0x7F) as u8,
        ]);
        out.extend_from_slice(&f);
        out
    }

    fn tta_header(rate: u32, samples: u32) -> Vec<u8> {
        let mut h = Vec::new();
        h.extend_from_slice(b"TTA1");
        h.extend_from_slice(&1u16.to_le_bytes()); // format
        h.extend_from_slice(&2u16.to_le_bytes()); // channels
        h.extend_from_slice(&16u16.to_le_bytes()); // bits
        h.extend_from_slice(&rate.to_le_bytes());
        h.extend_from_slice(&samples.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes()); // crc
        assert_eq!(h.len(), 22);
        h
    }

    #[test]
    fn bare_tta_duration() {
        let mut f = tta_header(44_100, 44_100 * 9);
        f.extend_from_slice(&[0u8; 64]);
        let size = f.len() as u64;
        let r = read(&f[..22], &mut Cursor::new(&f), size).unwrap();
        assert_eq!(r.format, "TTA");
        assert_eq!(r.duration_sec, 9);
        assert!(r.tags.title.is_none());
    }

    #[test]
    fn tta_with_leading_id3() {
        let tag = id3("带标签的 TTA");
        let mut f = tag.clone();
        f.extend_from_slice(&tta_header(48_000, 48_000 * 3));
        f.extend_from_slice(&[0u8; 32]);
        let size = f.len() as u64;
        assert!(is_tta(&f[..tag.len() + 4]));
        let r = read(&f[..tag.len() + 4], &mut Cursor::new(&f), size).unwrap();
        assert_eq!(r.duration_sec, 3);
        assert_eq!(r.tags.title.as_deref(), Some("带标签的 TTA"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(!is_tta(b"ID3"));
        assert!(matches!(
            read(b"TTA1", &mut Cursor::new(b"TTA1".to_vec()), 4),
            Err(DsdError::Malformed(_))
        ));
    }
}
