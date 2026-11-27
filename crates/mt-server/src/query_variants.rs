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
    // 2. 歌手 + 歌名（下载站常见读法）。MB 的 release/artist 语义不能跟着交换。
    push_unique(
        &mut out,
        artist.as_deref(),
        title.as_deref(),
        title.as_deref(),
        artist.as_deref(),
    );
    // 3. 歌名 + 专辑（整串文件名里常见的第三段）。MB 没有专辑查询位，仍按标题+歌手。
    if let Some(a) = album.as_deref() {
        push_unique(
            &mut out,
            title.as_deref(),
            Some(a),
            title.as_deref(),
            artist.as_deref(),
        );
    }
    // 4. 文件名解析出的「歌名 - 歌手」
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
            Some("晴天"),
            Some("周杰伦"),
            Some("叶惠美"),
            "周杰伦/叶惠美/晴天.flac",
        );
        assert_eq!(v.len(), MAX_VARIANTS, "四种假设应齐全：{v:?}");
        assert_eq!(v[0].text, "晴天 周杰伦");
        assert_eq!(v[1].text, "周杰伦 晴天");
        assert!(v.iter().any(|x| x.text == "晴天 叶惠美"));
        // 交换的是文本读法，不是 MB 的 release/artist 字段
        assert!(v.iter().all(|x| x.release.title == "晴天"));
        assert!(
            v.iter()
                .all(|x| x.release.artist.as_deref() == Some("周杰伦"))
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
        let v = build(None, None, None, "01 叶惠美 - 晴天 - 周杰伦.mp3");
        assert!(
            v.iter().any(|x| x.text.contains("晴天")),
            "只有怪异文件名时也要能召回：{v:?}"
        );
    }

    #[test]
    fn no_space_filename_hypotheses_are_kept() {
        // 无空格「歌名-歌手-专辑」：from_rel_path/split_artist_title 只认带空格分隔符，
        // 整串查不到时必须拆出 {title, artist} 假设，否则 MB 永远拿不到拆分查询（#20 H-4）。
        let v = build(
            Some("一千个伤心的理由-张学友-刻骨铭心"),
            None,
            None,
            "一千个伤心的理由-张学友-刻骨铭心.mp3",
        );
        assert!(
            v.iter().any(|x| x.release.title == "一千个伤心的理由"
                && x.release.artist.as_deref() == Some("张学友")),
            "无空格 歌名-歌手-专辑 应拆出假设：{v:?}"
        );
    }

    #[test]
    fn brackets_are_stripped_for_search_only() {
        let v = build(Some("晴天 (Live)"), None, None, "");
        assert_eq!(v[0].release.title, "晴天");
    }
}
