//! 搜索键（T13b）：拼音 + 简体归一化。
//!
//! 原则（用户决策）：**原始信息必须保留**。本模块只生成「索引用的派生键」，
//! 绝不改写 `TagSet` 里的原值；写入侧把原值和派生键分别落库。

use std::sync::OnceLock;

use ferrous_opencc::{OpenCC, config::BuiltinConfig};
use pinyin::ToPinyin;

/// 繁 -> 简 转换器：OpenCC 词典加载较慢，进程内只初始化一次。
fn t2s() -> &'static OpenCC {
    static CC: OnceLock<OpenCC> = OnceLock::new();
    CC.get_or_init(|| OpenCC::from_config(BuiltinConfig::T2s).expect("t2s converter"))
}

/// 一行曲目的搜索键（全部为派生值，可为空）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchKeys {
    pub title_norm: Option<String>,
    pub artist_norm: Option<String>,
    pub album_norm: Option<String>,
    /// 首字母 + 全拼拼接（如 `wfwanfeng`）：首字母在前，前缀索引更常用
    pub title_py: Option<String>,
    pub artist_py: Option<String>,
    pub album_py: Option<String>,
}

/// 归一化：全角→半角、繁→简、小写、去标点空白，只保留字母/数字/CJK。
///
/// 这是**唯一**的归一化实现：打分（`score`）、文本源比对、搜索键都用它。
/// 之前有四份（`score::normalize` 不做简繁、`search::normalized` 不做全角、
/// `textsearch::normalize`、`matcher::norm`），同一首歌在不同链路上会得到
/// 不同结论——「風暴夜」在文本源链路是 1.0，在七维打分链路是 0.0。
pub fn normalized(s: &str) -> String {
    let simp = to_simplified(s);
    let mut out = String::with_capacity(simp.len());
    for c in simp.chars() {
        let c = fold_fullwidth(c);
        if is_normalized_char(c) {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// 归一化会**保留**的字符：字母数字或 CJK。
///
/// 词边界切分（`disambiguate::word_edges`）必须用**同一套**判定。
/// `is_cjk` 的区间里有 40 个未分配码位（U+FA6E、U+FA6F、U+FADA–U+FAFF），
/// 它们 `is_alphanumeric()` 为 false 但 `is_cjk()` 为 true：归一化会保留它们，
/// 切词却会当成分隔符，于是「逐词归一化长度之和」不再等于「整段归一化长度」，
/// 逐词坐标与真实坐标错位（评审 R278-L2 / H1）。
pub(crate) fn is_normalized_char(c: char) -> bool {
    c.is_alphanumeric() || is_cjk(c)
}

/// 繁 → 简。纯拉丁文本直接跳过 OpenCC：打分路径上这类输入很常见，
/// 而 OpenCC 的词典查找比字符归一化贵得多。
fn to_simplified(s: &str) -> String {
    if !s.chars().any(is_cjk) {
        return s.to_string();
    }
    t2s().convert(s)
}

/// 全角 → 半角（ASCII 区 + 全角空格）。
fn fold_fullwidth(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '\u{3000}' => ' ',
        _ => c,
    }
}

/// 拼音键：`首字母 + 全拼`（非中文原样保留），小写。
pub fn pinyin_key(s: &str) -> String {
    let simp = t2s().convert(s);
    let mut initials = String::new();
    let mut full = String::new();
    for c in simp.chars() {
        match c.to_pinyin() {
            Some(p) => {
                initials.push_str(p.first_letter());
                full.push_str(p.plain());
            }
            None => {
                if c.is_alphanumeric() {
                    let lower = c.to_lowercase().to_string();
                    initials.push_str(&lower);
                    full.push_str(&lower);
                }
            }
        }
    }
    format!("{initials}{full}")
}

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}'
    )
}

fn key(v: &Option<String>, f: impl Fn(&str) -> String) -> Option<String> {
    v.as_deref().map(f).filter(|s| !s.is_empty())
}

pub fn search_keys(t: &crate::model::TagSet) -> SearchKeys {
    SearchKeys {
        title_norm: key(&t.title, normalized),
        artist_norm: key(&t.artist, normalized),
        album_norm: key(&t.album, normalized),
        title_py: key(&t.title, pinyin_key),
        artist_py: key(&t.artist, pinyin_key),
        album_py: key(&t.album, pinyin_key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TagSet;

    #[test]
    fn pinyin_initials_then_full() {
        // 首字母在前：q t q i n g t i a n
        assert_eq!(pinyin_key("晚风"), "wfwanfeng");
        assert_eq!(pinyin_key("陆云舟"), "lyzluyunzhou");
    }

    #[test]
    fn traditional_is_normalized_to_simplified() {
        assert_eq!(normalized("晨霧嶺"), "晨雾岭");
        assert_eq!(pinyin_key("晨霧嶺"), "cwlchenwuling");
    }

    #[test]
    fn punctuation_and_case_are_dropped() {
        assert_eq!(normalized("Hello, World!"), "helloworld");
        assert_eq!(normalized("A/B:C*?"), "abc");
    }

    #[test]
    fn search_keys_keep_raw_values_untouched() {
        let t = TagSet {
            title: Some("晚风 (Live)".into()),
            artist: Some("陸雲舟".into()),
            album: Some("晨霧嶺".into()),
            ..Default::default()
        };
        let k = search_keys(&t);
        assert_eq!(k.title_norm.as_deref(), Some("晚风live"));
        assert_eq!(k.artist_norm.as_deref(), Some("陆云舟"));
        assert_eq!(k.album_py.as_deref(), Some("cwlchenwuling"));
        // 原文不动
        assert_eq!(t.artist.as_deref(), Some("陸雲舟"));
        assert_eq!(t.album.as_deref(), Some("晨霧嶺"));
    }

    #[test]
    fn empty_fields_yield_none() {
        let k = search_keys(&TagSet::default());
        assert!(k.title_norm.is_none() && k.title_py.is_none());
    }
}
