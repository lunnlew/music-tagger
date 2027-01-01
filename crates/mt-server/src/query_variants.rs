//! 自动召回与手动匹配共用的查询假设。
//!
//! 整串「歌名 - 歌手 - 专辑」经常查不到：文件名读法可能是「歌手-歌名」、
//! 「歌名 歌手」，也可能只有歌名。这里把假设生成本身做成纯函数，
//! 两边共用同一序列；搜索方按序试，命中即停，不额外放大限流。

use mt_sources::musicbrainz::ReleaseQuery;

/// 最多试几条假设：宁可少试，也不要把第三方源打爆。
pub const MAX_VARIANTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryVariant {
    /// 给文本源（QQ / 网易云）的整串查询。
    pub text: String,
    /// 给 MusicBrainz release 搜索的结构化查询。
    pub release: ReleaseQuery,
}

fn trim_nonempty(s: Option<&str>) -> Option<String> {
    let s = s?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// 去掉「(Remastered)」「[Live]」这类后缀，检索命中率明显更高。
fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' | '[' | '（' | '【' => depth += 1,
            ')' | ']' | '）' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.trim().to_string();
    if out.is_empty() {
        s.trim().to_string()
    } else {
        out
    }
}

/// 片假名折叠到平假名，两者共用一张罗马字表。
fn fold_kana(c: char) -> char {
    match c {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

/// 单个假名 → 罗马字（Hepburn 近似）。
fn single_romaji(c: char) -> Option<&'static str> {
    Some(match c {
        'あ' => "a",
        'い' => "i",
        'う' => "u",
        'え' => "e",
        'お' => "o",
        'か' => "ka",
        'き' => "ki",
        'く' => "ku",
        'け' => "ke",
        'こ' => "ko",
        'が' => "ga",
        'ぎ' => "gi",
        'ぐ' => "gu",
        'げ' => "ge",
        'ご' => "go",
        'さ' => "sa",
        'し' => "shi",
        'す' => "su",
        'せ' => "se",
        'そ' => "so",
        'ざ' => "za",
        'じ' => "ji",
        'ず' => "zu",
        'ぜ' => "ze",
        'ぞ' => "zo",
        'た' => "ta",
        'ち' => "chi",
        'つ' => "tsu",
        'て' => "te",
        'と' => "to",
        'だ' => "da",
        'ぢ' => "ji",
        'づ' => "zu",
        'で' => "de",
        'ど' => "do",
        'な' => "na",
        'に' => "ni",
        'ぬ' => "nu",
        'ね' => "ne",
        'の' => "no",
        'は' => "ha",
        'ひ' => "hi",
        'ふ' => "fu",
        'へ' => "he",
        'ほ' => "ho",
        'ば' => "ba",
        'び' => "bi",
        'ぶ' => "bu",
        'べ' => "be",
        'ぼ' => "bo",
        'ぱ' => "pa",
        'ぴ' => "pi",
        'ぷ' => "pu",
        'ぺ' => "pe",
        'ぽ' => "po",
        'ま' => "ma",
        'み' => "mi",
        'む' => "mu",
        'め' => "me",
        'も' => "mo",
        'や' => "ya",
        'ゆ' => "yu",
        'よ' => "yo",
        'ら' => "ra",
        'り' => "ri",
        'る' => "ru",
        'れ' => "re",
        'ろ' => "ro",
        'わ' => "wa",
        'ゐ' => "i",
        'ゑ' => "e",
        'を' => "o",
        'ん' => "n",
        'ゔ' => "vu",
        'ぁ' => "a",
        'ぃ' => "i",
        'ぅ' => "u",
        'ぇ' => "e",
        'ぉ' => "o",
        'ゃ' => "ya",
        'ゅ' => "yu",
        'ょ' => "yo",
        'ゎ' => "wa",
        _ => return None,
    })
}

/// 拗音：基字 + 小写 ゃ/ゅ/ょ（以及 ふぁ 行）的复合罗马字。
fn combo_romaji(base: char, small: char) -> Option<&'static str> {
    Some(match (base, small) {
        ('き', 'ゃ') => "kya",
        ('き', 'ゅ') => "kyu",
        ('き', 'ょ') => "kyo",
        ('し', 'ゃ') => "sha",
        ('し', 'ゅ') => "shu",
        ('し', 'ょ') => "sho",
        ('ち', 'ゃ') => "cha",
        ('ち', 'ゅ') => "chu",
        ('ち', 'ょ') => "cho",
        ('に', 'ゃ') => "nya",
        ('に', 'ゅ') => "nyu",
        ('に', 'ょ') => "nyo",
        ('ひ', 'ゃ') => "hya",
        ('ひ', 'ゅ') => "hyu",
        ('ひ', 'ょ') => "hyo",
        ('み', 'ゃ') => "mya",
        ('み', 'ゅ') => "myu",
        ('み', 'ょ') => "myo",
        ('り', 'ゃ') => "rya",
        ('り', 'ゅ') => "ryu",
        ('り', 'ょ') => "ryo",
        ('ぎ', 'ゃ') => "gya",
        ('ぎ', 'ゅ') => "gyu",
        ('ぎ', 'ょ') => "gyo",
        ('じ', 'ゃ') => "ja",
        ('じ', 'ゅ') => "ju",
        ('じ', 'ょ') => "jo",
        ('ぢ', 'ゃ') => "ja",
        ('ぢ', 'ゅ') => "ju",
        ('ぢ', 'ょ') => "jo",
        ('び', 'ゃ') => "bya",
        ('び', 'ゅ') => "byu",
        ('び', 'ょ') => "byo",
        ('ぴ', 'ゃ') => "pya",
        ('ぴ', 'ゅ') => "pyu",
        ('ぴ', 'ょ') => "pyo",
        ('ふ', 'ぁ') => "fa",
        ('ふ', 'ぃ') => "fi",
        ('ふ', 'ぇ') => "fe",
        ('ふ', 'ぉ') => "fo",
        ('て', 'ぃ') => "ti",
        ('で', 'ぃ') => "di",
        _ => return None,
    })
}

fn last_vowel(s: &str) -> Option<char> {
    s.chars()
        .rev()
        .find(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u'))
}

/// 含假名的标题派生罗马字串；不含假名时返回 `None`（调用方据此保持输出不变）。
///
/// 只用于**附加查询假设**：原标签值一律不改写（#1 用户故事 10）。
fn kana_to_romaji(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut saw_kana = false;
    let mut geminate = false;
    while let Some(raw) = chars.next() {
        let c = fold_kana(raw);
        if c == 'っ' {
            geminate = true;
            saw_kana = true;
            continue;
        }
        if c == 'ー' {
            if let Some(v) = last_vowel(&out) {
                out.push(v);
            }
            continue;
        }
        let Some(mut r) = single_romaji(c) else {
            out.push(raw);
            geminate = false;
            continue;
        };
        saw_kana = true;
        if let Some(&next) = chars.peek()
            && let Some(combo) = combo_romaji(c, fold_kana(next))
        {
            chars.next();
            r = combo;
        }
        if geminate {
            // 促音：双写下一音的首辅音；「ち」按 Hepburn 写成 tch。
            if r.starts_with("ch") {
                out.push('t');
            } else if let Some(first) = r.chars().next() {
                out.push(first);
            }
            geminate = false;
        }
        out.push_str(r);
    }
    if !saw_kana || out.is_empty() {
        return None;
    }
    Some(out)
}

fn push_unique(
    out: &mut Vec<QueryVariant>,
    text_title: Option<&str>,
    text_artist: Option<&str>,
    release_title: Option<&str>,
    release_artist: Option<&str>,
) {
    if out.len() >= MAX_VARIANTS {
        return;
    }
    let title = trim_nonempty(text_title);
    let artist = trim_nonempty(text_artist);
    let Some(title) = title else {
        return;
    };
    let title_for_text = strip_brackets(&title);
    let text = match artist.as_deref() {
        Some(a) => format!("{title_for_text} {a}"),
        None => title_for_text.clone(),
    };
    let key = mt_core::search::normalized(&text);
    let release_title = trim_nonempty(release_title).map(|t| strip_brackets(&t));
    let release_artist = trim_nonempty(release_artist);
    if key.is_empty()
        || out
            .iter()
            .any(|v| mt_core::search::normalized(&v.text) == key)
    {
        return;
    }
    out.push(QueryVariant {
        text,
        release: ReleaseQuery {
            title: release_title.unwrap_or_else(|| title_for_text.clone()),
            artist: release_artist,
        },
    });
}

/// 从本地标签 + 相对路径生成去重后的查询假设。
///
/// 顺序是刻意的：标签里的「标题+艺术家」最可靠；文件名假设只是兜底，
/// 不能抢在标签前，否则目录名里的「29张 wma」会被当成歌手。
pub fn build(
    title: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
    rel_path: &str,
) -> Vec<QueryVariant> {
    let mut out = Vec::with_capacity(MAX_VARIANTS);
    let title = trim_nonempty(title);
    let artist = trim_nonempty(artist);
    let album = trim_nonempty(album);

    // 1. 标签里的歌名 + 歌手
    push_unique(
        &mut out,
        title.as_deref(),
        artist.as_deref(),
        title.as_deref(),
        artist.as_deref(),
    );
    // 2. 假名标题补一条罗马字假设（#1 用户故事 10）：原名仍是第一条，不替代。
    //    第三方源常用罗马字登记日文曲目，纯假名串经常查不到。
    if let Some(romaji_title) = title.as_deref().and_then(kana_to_romaji) {
        push_unique(
            &mut out,
            Some(romaji_title.as_str()),
            artist.as_deref(),
            Some(romaji_title.as_str()),
            artist.as_deref(),
        );
    }
    // 3. 歌手 + 歌名（下载站常见读法）。MB 的 release/artist 语义不能跟着交换。
    push_unique(
        &mut out,
        artist.as_deref(),
        title.as_deref(),
        title.as_deref(),
        artist.as_deref(),
    );
    // 4. 歌名 + 专辑（整串文件名里常见的第三段）。MB 没有专辑查询位，仍按标题+歌手。
    if let Some(a) = album.as_deref() {
        push_unique(
            &mut out,
            title.as_deref(),
            Some(a),
            title.as_deref(),
            artist.as_deref(),
        );
    }
    // 5. 文件名解析出的「歌名 - 歌手」
    if !rel_path.is_empty() {
        let inferred = mt_core::infer::from_rel_path(rel_path);
        if inferred.confidence >= 0.5 {
            let h_title = inferred.tags.title.as_deref();
            let h_artist = inferred.tags.artist.as_deref().or(artist.as_deref());
            let h_album = inferred.tags.album.as_deref().or(album.as_deref());
            let mut combined_artist = h_artist.unwrap_or_default().to_string();
            if let Some(b) = h_album {
                combined_artist.push(' ');
                combined_artist.push_str(b);
            }
            let h_text_artist = if combined_artist.is_empty() {
                None
            } else {
                Some(combined_artist.as_str())
            };
            push_unique(
                &mut out,
                h_title,
                h_text_artist,
                h_title.or(title.as_deref()),
                h_artist,
            );
            if out.len() < MAX_VARIANTS && inferred.tags.artist.is_none() {
                // 只有歌名时，也试一次「歌手 + 文件名歌名」
                push_unique(
                    &mut out,
                    artist.as_deref(),
                    h_title,
                    h_title,
                    artist.as_deref(),
                );
                // 无空格「歌名-歌手-专辑」：from_rel_path/split_artist_title 只认带空格
                // 分隔符，拿不到歌手；用 infer::hypotheses 的连字符拆分补上（#20 H-4）。
                for h in mt_core::infer::hypotheses(rel_path) {
                    if out.len() >= MAX_VARIANTS {
                        break;
                    }
                    if h.artist.is_none() {
                        continue;
                    }
                    push_unique(
                        &mut out,
                        Some(&h.title),
                        h.artist.as_deref(),
                        Some(&h.title),
                        h.artist.as_deref(),
                    );
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_four_deduplicated_hypotheses() {
        let v = build(
            Some("晚风"),
            Some("陆云舟"),
            Some("晨雾岭"),
            "陆云舟/晨雾岭/晚风.flac",
        );
        assert_eq!(v.len(), MAX_VARIANTS, "四种假设应齐全：{v:?}");
        assert_eq!(v[0].text, "晚风 陆云舟");
        assert_eq!(v[1].text, "陆云舟 晚风");
        assert!(v.iter().any(|x| x.text == "晚风 晨雾岭"));
        // 交换的是文本读法，不是 MB 的 release/artist 字段
        assert!(v.iter().all(|x| x.release.title == "晚风"));
        assert!(
            v.iter()
                .all(|x| x.release.artist.as_deref() == Some("陆云舟"))
        );
        let mut keys: Vec<_> = v
            .iter()
            .map(|x| mt_core::search::normalized(&x.text))
            .collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), v.len(), "假设不能重复");
    }

    #[test]
    fn filename_hypothesis_rescues_weird_name() {
        let v = build(None, None, None, "01 晨雾岭 - 晚风 - 陆云舟.mp3");
        assert!(
            v.iter().any(|x| x.text.contains("晚风")),
            "只有怪异文件名时也要能召回：{v:?}"
        );
    }

    #[test]
    fn no_space_filename_hypotheses_are_kept() {
        // 无空格「歌名-歌手-专辑」：from_rel_path/split_artist_title 只认带空格分隔符，
        // 整串查不到时必须拆出 {title, artist} 假设，否则 MB 永远拿不到拆分查询（#20 H-4）。
        let v = build(
            Some("一千个开心的借口-陈景明-岁月留痕"),
            None,
            None,
            "一千个开心的借口-陈景明-岁月留痕.mp3",
        );
        assert!(
            v.iter().any(|x| x.release.title == "一千个开心的借口"
                && x.release.artist.as_deref() == Some("陈景明")),
            "无空格 歌名-歌手-专辑 应拆出假设：{v:?}"
        );
    }

    #[test]
    fn brackets_are_stripped_for_search_only() {
        let v = build(Some("晚风 (Live)"), None, None, "");
        assert_eq!(v[0].release.title, "晚风");
    }

    #[test]
    fn kana_title_gets_romaji_hypothesis_without_losing_original() {
        // #1 用户故事 10：假名标题多一条罗马字通道，原名必须还在第一位。
        let v = build(Some("はるかぜ"), Some("KITAKAZE"), None, "");
        assert_eq!(v[0].text, "はるかぜ KITAKAZE");
        assert_eq!(v[0].release.title, "はるかぜ");
        assert!(
            v.iter()
                .any(|x| mt_core::search::normalized(&x.text) == "harukazekitakaze"),
            "假名标题应补罗马字假设：{v:?}"
        );
    }

    #[test]
    fn kana_transliteration_handles_katakana_youon_sokuon_and_long_vowel() {
        assert_eq!(kana_to_romaji("はるかぜ").as_deref(), Some("harukaze"));
        assert_eq!(kana_to_romaji("ハルカゼ").as_deref(), Some("harukaze"));
        assert_eq!(kana_to_romaji("きょう").as_deref(), Some("kyou"));
        assert_eq!(kana_to_romaji("がっこう").as_deref(), Some("gakkou"));
        assert_eq!(kana_to_romaji("コーヒー").as_deref(), Some("koohii"));
        assert_eq!(kana_to_romaji("じゃーじゃ").as_deref(), Some("jaaja"));
        // 非假名标题不产生假设
        assert_eq!(kana_to_romaji("晚风"), None);
        assert_eq!(kana_to_romaji("Hello, World!"), None);
    }

    #[test]
    fn non_kana_hypotheses_are_unchanged() {
        // 加了罗马字通道后，纯中文/英文标题的输出必须逐条不变。
        let v = build(
            Some("晚风"),
            Some("陆云舟"),
            Some("晨雾岭"),
            "陆云舟/晨雾岭/晚风.flac",
        );
        assert_eq!(v.len(), MAX_VARIANTS);
        assert_eq!(v[0].text, "晚风 陆云舟");
        assert_eq!(v[1].text, "陆云舟 晚风");
        assert!(v.iter().any(|x| x.text == "晚风 晨雾岭"));
        assert!(v.iter().all(|x| x.release.title != "harukaze"));
    }
}
