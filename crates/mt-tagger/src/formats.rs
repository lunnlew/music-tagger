//! 音频格式能力表：**全仓唯一**的「什么扩展名 = 什么容器 / 什么标签 / 能不能读写」真源。
//!
//! 为什么要一张表：扩展名清单原本散在 6 个地方（扫描白名单、`scanim::is_audio`、
//! 写入端的 TagType、无损判定、指纹截断、CLI 抽样），结果互相不一致——
//! `.mp4` 在 CLI 注释里说「ScanRules 有」，实际白名单里没有；`.aac` 写标签被
//! 当成 MP4 ilst（ADTS 用的是 ID3v2）；`.dsf` 躺在扫描白名单里，但 lofty 0.22
//! **根本不支持 DSF**，于是每个 dsf 都白读一遍整个文件再报「读不出」。
//!
//! 现在所有判断都从这里派生，新增格式只改这一处。

use std::path::Path;

/// 标签家族（决定写回时用哪种标签容器）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagFamily {
    VorbisComments,
    Id3v2,
    Mp4Ilst,
    Ape,
    /// ASF Content Description（自写解析器，只读）
    Asf,
    /// 没有可解析的标签
    None,
}

impl TagFamily {
    pub fn as_str(self) -> &'static str {
        match self {
            TagFamily::VorbisComments => "VorbisComments",
            TagFamily::Id3v2 => "Id3v2",
            TagFamily::Mp4Ilst => "Mp4Ilst",
            TagFamily::Ape => "Ape",
            TagFamily::Asf => "Asf",
            TagFamily::None => "none",
        }
    }
}

/// 谁来解析标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// lofty 0.22 内置解析器
    Lofty,
    /// `crate::asf`（lofty 没有 ASF 处理器）
    Asf,
    /// `crate::dsd`（lofty 不支持 DSF/DFF）
    Dsd,
    /// `crate::tta`（lofty 不支持 TTA）
    Tta,
    /// 只入库、不解析标签（按文件名推断）
    None,
}

/// 一种音频格式的能力描述。
#[derive(Debug, Clone, Copy)]
pub struct AudioFormat {
    /// 小写扩展名（不含点）
    pub ext: &'static str,
    /// 容器名（报告/界面展示用）
    pub container: &'static str,
    pub tag: TagFamily,
    pub reader: Reader,
    /// 标签能不能安全写回（没有写入器的格式一律 false，写入闸门据此拒绝）
    pub writable: bool,
    /// 是否无损（重复项判定用；按扩展名能确定的范围，不猜编码）
    pub lossless: bool,
    /// 标签/索引是否常驻文件尾部 —— 决定「头读失败后值不值得读尾」
    pub tail_oriented: bool,
}

/// 能力表。顺序即扫描白名单顺序，必须按 `ext` 升序且无重复（有测试守着）。
pub const AUDIO_FORMATS: &[AudioFormat] = &[
    AudioFormat {
        ext: "aac",
        container: "AAC",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "aif",
        container: "AIFF",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "aifc",
        container: "AIFF-C",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "aiff",
        container: "AIFF",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "ape",
        container: "APE",
        tag: TagFamily::Ape,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "asf",
        container: "ASF",
        tag: TagFamily::Asf,
        reader: Reader::Asf,
        writable: false,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "dff",
        container: "DSDIFF",
        tag: TagFamily::Id3v2,
        reader: Reader::Dsd,
        writable: false,
        lossless: true,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "dsf",
        container: "DSF",
        tag: TagFamily::Id3v2,
        reader: Reader::Dsd,
        writable: false,
        lossless: true,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "flac",
        container: "FLAC",
        tag: TagFamily::VorbisComments,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "m4a",
        container: "MP4",
        tag: TagFamily::Mp4Ilst,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "m4b",
        container: "MP4",
        tag: TagFamily::Mp4Ilst,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "mp2",
        container: "MPEG",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "mp3",
        container: "MPEG",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "mp4",
        container: "MP4",
        tag: TagFamily::Mp4Ilst,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "mpc",
        container: "MPC",
        tag: TagFamily::Ape,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "oga",
        container: "OGG",
        tag: TagFamily::VorbisComments,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "ogg",
        container: "OGG",
        tag: TagFamily::VorbisComments,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "opus",
        container: "OGG(Opus)",
        tag: TagFamily::VorbisComments,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "spx",
        container: "OGG(Speex)",
        tag: TagFamily::VorbisComments,
        reader: Reader::Lofty,
        writable: true,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "tak",
        container: "TAK",
        tag: TagFamily::None,
        reader: Reader::None,
        writable: false,
        lossless: true,
        tail_oriented: true,
    },
    AudioFormat {
        ext: "tta",
        container: "TTA",
        tag: TagFamily::Id3v2,
        reader: Reader::Tta,
        writable: false,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "wav",
        container: "WAV",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "wave",
        container: "WAV",
        tag: TagFamily::Id3v2,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "wma",
        container: "ASF",
        tag: TagFamily::Asf,
        reader: Reader::Asf,
        writable: false,
        lossless: false,
        tail_oriented: false,
    },
    AudioFormat {
        ext: "wv",
        container: "WavPack",
        tag: TagFamily::Ape,
        reader: Reader::Lofty,
        writable: true,
        lossless: true,
        tail_oriented: true,
    },
];

const fn collect_exts() -> [&'static str; AUDIO_FORMATS.len()] {
    let mut out = [""; AUDIO_FORMATS.len()];
    let mut i = 0;
    while i < AUDIO_FORMATS.len() {
        out[i] = AUDIO_FORMATS[i].ext;
        i += 1;
    }
    out
}

/// 扫描白名单（由能力表在编译期展开，不手抄第二份）。
pub const AUDIO_EXTS: [&str; AUDIO_FORMATS.len()] = collect_exts();

/// 扩展名 → 能力描述。大小写不敏感，允许传入带点的串。
pub fn for_ext(ext: &str) -> Option<&'static AudioFormat> {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if e.is_empty() {
        return None;
    }
    AUDIO_FORMATS.iter().find(|f| f.ext == e)
}

/// 路径 → 能力描述（只按扩展名，不看内容）。
pub fn for_path(path: &Path) -> Option<&'static AudioFormat> {
    path.extension().and_then(|e| e.to_str()).and_then(for_ext)
}

/// 扩展名是不是我们认的音频格式（含只入库不解析的）。
pub fn is_audio_ext(ext: &str) -> bool {
    for_ext(ext).is_some()
}

/// 这个格式的标签能不能解析。`false` 意味着「别为它整读文件」。
pub fn ext_is_readable(ext: &str) -> bool {
    for_ext(ext).is_some_and(|f| f.reader != Reader::None)
}

/// 这个格式能不能写回标签。
pub fn ext_is_writable(ext: &str) -> bool {
    for_ext(ext).is_some_and(|f| f.writable)
}

/// 是否无损（只按扩展名能确定的部分）。
pub fn is_lossless(ext: &str) -> bool {
    for_ext(ext).is_some_and(|f| f.lossless)
}

/// 标签/索引是否常在尾部。
pub fn is_tail_oriented(ext: &str) -> bool {
    for_ext(ext).is_some_and(|f| f.tail_oriented)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_unique() {
        let mut prev = "";
        for f in AUDIO_FORMATS {
            assert!(!f.ext.is_empty());
            assert_eq!(
                f.ext,
                f.ext.to_ascii_lowercase(),
                "扩展名必须小写: {}",
                f.ext
            );
            assert!(
                f.ext > prev,
                "表必须按扩展名升序且不重复: {} 之后是 {}",
                prev,
                f.ext
            );
            prev = f.ext;
        }
    }

    #[test]
    fn exts_mirror_table_exactly() {
        assert_eq!(AUDIO_EXTS.len(), AUDIO_FORMATS.len());
        for (i, f) in AUDIO_FORMATS.iter().enumerate() {
            assert_eq!(AUDIO_EXTS[i], f.ext);
        }
    }

    #[test]
    fn readable_implies_has_tag_family() {
        for f in AUDIO_FORMATS {
            if f.reader != Reader::None {
                assert_ne!(f.tag, TagFamily::None, "{} 可读却没有标签家族", f.ext);
            }
            if f.writable {
                assert_ne!(f.reader, Reader::None, "{} 可写却读不了", f.ext);
                assert_ne!(f.tag, TagFamily::Asf, "{} 没有 ASF 写入器", f.ext);
            }
        }
    }

    #[test]
    fn lookup_is_case_and_dot_insensitive() {
        assert_eq!(for_ext(".FLAC").unwrap().ext, "flac");
        assert_eq!(for_ext("Mp3").unwrap().tag, TagFamily::Id3v2);
        assert!(for_ext("nope").is_none());
        assert!(for_ext("").is_none());
    }

    #[test]
    fn known_gaps_are_represented() {
        // 这些是曾经漏掉/写错的：mp4 不在白名单、aac 被当 MP4 ilst、dsf 交给 lofty
        assert!(is_audio_ext("mp4"));
        assert_eq!(for_ext("aac").unwrap().tag, TagFamily::Id3v2);
        assert_eq!(for_ext("dsf").unwrap().reader, Reader::Dsd);
        assert_eq!(for_ext("ape").unwrap().tag, TagFamily::Ape);
        assert!(is_lossless("dff") && is_lossless("tta"));
        assert!(!ext_is_writable("wma"));
        assert!(!ext_is_readable("tak"));
    }

    #[test]
    fn path_lookup() {
        assert_eq!(for_path(Path::new("a/b/01.曲目.FLAC")).unwrap().ext, "flac");
        assert!(for_path(Path::new("cover.jpg")).is_none());
        assert!(for_path(Path::new("noext")).is_none());
    }
}
