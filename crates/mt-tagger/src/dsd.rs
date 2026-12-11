//! DSF / DFF（DSD 母带格式）只读解析：时长 + 内嵌 ID3v2。
//!
//! lofty 0.22 **没有** DSD 支持（`FileType` 里连 `Dsf` 都没有）。此前 `dsf`
//! 躺在扫描白名单里，每个文件都被整读一遍再报「No format could be determined」——
//! DSD 单曲动辄 100–300 MB，这是纯浪费。这里只读文件头的定长字段和尾部的
//! ID3 块，成本与文件大小无关。
//!
//! 两种容器：
//! - **DSF**：定长头（92 字节）+ `data` 块 + 尾部 ID3v2（指针在头里）；
//! - **DFF/DSDIFF**：`FRM8` 大端块结构，`PROP/SND` 里有采样率/声道，
//!   `DSD ` 块是裸数据，`ID3 ` 块（若有）在尾部。
//!
//! 两者都**不写回**（能力表里 writable=false），所以这里只求读得对、读得省。

use std::io::{Read, Seek, SeekFrom};

use mt_core::TagSet;

/// 自写解析器的统一产物。
#[derive(Debug, Clone)]
pub struct NativeRead {
    pub tags: TagSet,
    pub duration_sec: u32,
    pub format: &'static str,
}

#[derive(Debug, thiserror::Error)]
pub enum DsdError {
    #[error("io 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("文件头不完整或已损坏: {0}")]
    Malformed(&'static str),
}

/// ID3 块最大读取量：防止损坏的长度字段让我们去读几百 MB。
const MAX_ID3_BYTES: u64 = 16 << 20;
/// PROP 块最大读取量（正常只有几十字节）。
const MAX_PROP_BYTES: u64 = 64 << 10;

pub fn is_dsf(head: &[u8]) -> bool {
    head.len() >= 4 && &head[..4] == b"DSD "
}

pub fn is_dff(head: &[u8]) -> bool {
    head.len() >= 4 && &head[..4] == b"FRM8"
}

/// 按魔数解析。`head` 是文件开头（至少 92 字节，短了也能处理）。
pub fn read<R: Read + Seek>(head: &[u8], r: &mut R, size: u64) -> Result<NativeRead, DsdError> {
    if is_dsf(head) {
        read_dsf(head, r, size)
    } else if is_dff(head) {
        read_dff(r, size)
    } else {
        Err(DsdError::Malformed("不是 DSF/DFF"))
    }
}

fn u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn u64_be(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn u32_be(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn read_dsf<R: Read + Seek>(head: &[u8], r: &mut R, size: u64) -> Result<NativeRead, DsdError> {
    if head.len() < 92 {
        return Err(DsdError::Malformed("DSF 头不足 92 字节"));
    }
    if &head[28..32] != b"fmt " || &head[80..84] != b"data" {
        return Err(DsdError::Malformed("DSF 缺少 fmt/data 块"));
    }
    let rate = u32_le(&head[56..60]);
    // DSF 的 sample count 是**每声道**样本数（1 bit/样本），不再除声道数
    let sample_count = u64_le(&head[64..72]);
    let duration_sec = if rate > 0 {
        (sample_count / u64::from(rate)).min(u64::from(u32::MAX)) as u32
    } else {
        0
    };

    let meta_off = u64_le(&head[20..28]);
    let tags = if meta_off >= 92 && meta_off < size {
        read_id3_at(r, meta_off, size)?
    } else {
        TagSet::default()
    };

    Ok(NativeRead {
        tags,
        duration_sec,
        format: "DSF",
    })
}

/// 从任意偏移读一个 ID3v2 标签（DSF 的 metadata 指针、DFF 的 ID3 块、TTA 的文件头都用它）。
pub(crate) fn read_id3_at<R: Read + Seek>(
    r: &mut R,
    offset: u64,
    size: u64,
) -> Result<TagSet, DsdError> {
    if offset >= size {
        return Ok(TagSet::default());
    }
    r.seek(SeekFrom::Start(offset))?;
    let mut hdr = [0u8; 10];
    let n = read_up_to(r, &mut hdr)?;
    if n < 10 {
        return Ok(TagSet::default());
    }
    let Some(h) = crate::id3v2::header(&hdr) else {
        return Ok(TagSet::default());
    };
    let total = h.total_len().min(MAX_ID3_BYTES).min(size - offset);
    if total <= 10 {
        return Ok(TagSet::default());
    }
    let mut buf = vec![0u8; total as usize];
    buf[..10].copy_from_slice(&hdr);
    let got = 10 + read_up_to(r, &mut buf[10..])?;
    buf.truncate(got);
    Ok(crate::id3v2::parse(&buf).unwrap_or_default())
}

fn read_up_to<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<usize, DsdError> {
    let mut read = 0;
    while read < buf.len() {
        match r.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(read)
}

fn read_dff<R: Read + Seek>(r: &mut R, size: u64) -> Result<NativeRead, DsdError> {
    if size < 16 {
        return Err(DsdError::Malformed("DFF 头不足 16 字节"));
    }
    let mut rate = 0u32;
    let mut channels = 0u32;
    let mut dsd_bytes = 0u64;
    let mut tags = TagSet::default();

    // 跳过 FRM8 的 ID+size+form type
    let mut pos = 16u64;
    let mut guard = 0;
    while pos + 12 <= size && guard < 1024 {
        guard += 1;
        r.seek(SeekFrom::Start(pos))?;
        let mut ch = [0u8; 12];
        if read_up_to(r, &mut ch)? < 12 {
            break;
        }
        let id = &ch[..4];
        let ck = u64_be(&ch[4..12]);
        let body = pos + 12;
        if body + ck > size {
            break; // 长度越界：文件被截断，读到哪算哪
        }
        match id {
            b"PROP" => {
                let take = ck.min(MAX_PROP_BYTES);
                let mut buf = vec![0u8; take as usize];
                let got = read_up_to(r, &mut buf)?;
                buf.truncate(got);
                let (fs, chn) = parse_prop(&buf);
                rate = fs.unwrap_or(rate);
                channels = chn.unwrap_or(channels);
            }
            b"DSD " => dsd_bytes = ck,
            b"ID3 " => {
                let take = ck.min(MAX_ID3_BYTES);
                let mut buf = vec![0u8; take as usize];
                let got = read_up_to(r, &mut buf)?;
                buf.truncate(got);
                if let Some(t) = crate::id3v2::parse(&buf) {
                    tags = t;
                }
            }
            _ => {}
        }
        // DSDIFF 块长度为奇数时补一个填充字节
        pos = body + ck + (ck & 1);
    }

    if channels == 0 {
        channels = 2;
    }
    let duration_sec = if rate > 0 {
        ((dsd_bytes * 8) / (u64::from(channels) * u64::from(rate))).min(u64::from(u32::MAX)) as u32
    } else {
        0
    };

    Ok(NativeRead {
        tags,
        duration_sec,
        format: "DSDIFF",
    })
}

/// PROP 块里的 `SND ` 子块：`FS  `（采样率）、`CHNL`（声道）。
fn parse_prop(buf: &[u8]) -> (Option<u32>, Option<u32>) {
    let mut rate = None;
    let mut channels = None;
    if buf.len() < 4 || &buf[..4] != b"SND " {
        return (rate, channels);
    }
    let mut pos = 4usize;
    while pos + 12 <= buf.len() {
        let id = &buf[pos..pos + 4];
        let ck = match buf[pos + 4..pos + 12].try_into() {
            Ok(b) => u64_be(b) as usize,
            Err(_) => break,
        };
        let body = pos + 12;
        if body + ck > buf.len() {
            break;
        }
        match id {
            b"FS  " if ck >= 4 => rate = Some(u32_be(&buf[body..body + 4])),
            b"CHNL" if ck >= 2 => {
                channels = Some(u32::from(u16::from_be_bytes([buf[body], buf[body + 1]])))
            }
            _ => {}
        }
        pos = body + ck + (ck & 1);
    }
    (rate, channels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn id3_title(s: &str) -> Vec<u8> {
        let mut body = vec![3u8];
        body.extend_from_slice(s.as_bytes());
        let mut f = Vec::new();
        f.extend_from_slice(b"TIT2");
        f.extend_from_slice(&(body.len() as u32).to_be_bytes());
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(&body);

        let mut out = Vec::new();
        out.extend_from_slice(b"ID3");
        out.extend_from_slice(&[3, 0, 0]);
        let n = f.len();
        out.extend_from_slice(&[
            ((n >> 21) & 0x7F) as u8,
            ((n >> 14) & 0x7F) as u8,
            ((n >> 7) & 0x7F) as u8,
            (n & 0x7F) as u8,
        ]);
        out.extend_from_slice(&f);
        out
    }

    fn dsf_file(seconds: u64, title: Option<&str>) -> Vec<u8> {
        let rate = 2_822_400u32;
        let channels = 2u32;
        let tag = title.map(id3_title);
        let data_bytes = 4096u64;
        let meta_off = 92u64 + data_bytes; // data 块之后
        let total = meta_off + tag.as_ref().map(|t| t.len() as u64).unwrap_or(0);

        let mut b = Vec::new();
        b.extend_from_slice(b"DSD "); // 0
        b.extend_from_slice(&28u64.to_le_bytes()); // 4
        b.extend_from_slice(&total.to_le_bytes()); // 12
        b.extend_from_slice(&(if tag.is_some() { meta_off } else { 0u64 }).to_le_bytes()); // 20
        b.extend_from_slice(b"fmt "); // 28
        b.extend_from_slice(&52u64.to_le_bytes()); // 32
        b.extend_from_slice(&1u32.to_le_bytes()); // 40 版本
        b.extend_from_slice(&0u32.to_le_bytes()); // 44 格式 id
        b.extend_from_slice(&2u32.to_le_bytes()); // 48 声道类型
        b.extend_from_slice(&channels.to_le_bytes()); // 52
        b.extend_from_slice(&rate.to_le_bytes()); // 56
        b.extend_from_slice(&1u32.to_le_bytes()); // 60 每样本位数
        b.extend_from_slice(&(u64::from(rate) * seconds).to_le_bytes()); // 64 每声道样本数
        b.extend_from_slice(&4096u32.to_le_bytes()); // 72 块大小
        b.extend_from_slice(&0u32.to_le_bytes()); // 76 保留
        b.extend_from_slice(b"data"); // 80
        b.extend_from_slice(&(12 + data_bytes).to_le_bytes()); // 84
        assert_eq!(b.len(), 92);
        b.extend_from_slice(&vec![0x55; data_bytes as usize]);
        if let Some(t) = tag {
            b.extend_from_slice(&t);
        }
        b
    }

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut c = Vec::new();
        c.extend_from_slice(id);
        c.extend_from_slice(&(body.len() as u64).to_be_bytes());
        c.extend_from_slice(body);
        if body.len() % 2 == 1 {
            c.push(0);
        }
        c
    }

    fn dff_file(seconds: u64, title: Option<&str>) -> Vec<u8> {
        let rate = 2_822_400u32;
        let channels = 2u16;
        let mut snd = Vec::new();
        snd.extend_from_slice(b"SND ");
        snd.extend_from_slice(&chunk(b"FS  ", &rate.to_be_bytes()));
        let mut chnl = Vec::new();
        chnl.extend_from_slice(&channels.to_be_bytes());
        chnl.extend_from_slice(b"SLFTSRGT");
        snd.extend_from_slice(&chunk(b"CHNL", &chnl));

        let dsd_bytes = u64::from(rate) * seconds * u64::from(channels) / 8;
        let mut form = Vec::new();
        form.extend_from_slice(b"DSD ");
        form.extend_from_slice(&chunk(b"PROP", &snd));
        form.extend_from_slice(&chunk(b"DSD ", &vec![0x69; dsd_bytes as usize]));
        if let Some(t) = title {
            form.extend_from_slice(&chunk(b"ID3 ", &id3_title(t)));
        }

        let mut out = Vec::new();
        out.extend_from_slice(b"FRM8");
        out.extend_from_slice(&(form.len() as u64).to_be_bytes());
        out.extend_from_slice(&form);
        out
    }

    #[test]
    fn dsf_duration_and_tags() {
        let bytes = dsf_file(7, Some("DSD 测试"));
        let size = bytes.len() as u64;
        let r = read(&bytes[..92], &mut Cursor::new(&bytes), size).unwrap();
        assert_eq!(r.format, "DSF");
        assert_eq!(r.duration_sec, 7);
        assert_eq!(r.tags.title.as_deref(), Some("DSD 测试"));
    }

    #[test]
    fn dsf_without_metadata_still_has_duration() {
        let bytes = dsf_file(3, None);
        let size = bytes.len() as u64;
        let r = read(&bytes[..92], &mut Cursor::new(&bytes), size).unwrap();
        assert_eq!(r.duration_sec, 3);
        assert!(r.tags.title.is_none());
    }

    #[test]
    fn dff_duration_and_tags() {
        let bytes = dff_file(5, Some("DFF 测试"));
        let size = bytes.len() as u64;
        let r = read(&bytes[..16], &mut Cursor::new(&bytes), size).unwrap();
        assert_eq!(r.format, "DSDIFF");
        assert_eq!(r.duration_sec, 5);
        assert_eq!(r.tags.title.as_deref(), Some("DFF 测试"));
    }

    #[test]
    fn garbage_is_rejected_not_guessed() {
        assert!(matches!(
            read(b"DSD ", &mut Cursor::new(b"DSD short".to_vec()), 9),
            Err(DsdError::Malformed(_))
        ));
        assert!(matches!(
            read(b"NOPE", &mut Cursor::new(vec![0u8; 64]), 64),
            Err(DsdError::Malformed(_))
        ));
    }
}
