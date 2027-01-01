//! 文件名 → 标签解析（SPEC-name-to-tag / T79）。
//!
//! 只做**解析**，不写文件、不写库：解析结果是「猜测」，要经人确认。
//! 常见形态：
//! - `Artist - Title.flac`
//! - `01 Title.mp3` / `01 - Title.mp3`
//! - `Artist - Album - Title.flac`
//! - `Album/01 Title.flac`（目录名当专辑）
//!
//! 解析出的值置信度低（见 `CONFIDENCE`）：它一定是猜的，联网源应该能覆盖它。

use serde::{Deserialize, Serialize};

/// 文件名推断的置信度。刻意低于任何联网源（0.8+），
/// 这样 `policy` 在覆盖判定时会把它当「可覆盖的低可信值」。
pub const CONFIDENCE: f32 = 0.5;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedName {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub title: Option<String>,
    pub track_no: Option<i32>,
    /// 原始文件名（不含目录），便于界面显示「从什么推出来的」
    pub raw: String,
    /// 用了哪条规则，界面可以据此解释
    pub rule: &'static str,
}

fn clean(s: &str) -> String {
    s.trim().to_string()
}

fn non_empty(s: &str) -> Option<String> {
    let v = clean(s);
    if v.is_empty() { None } else { Some(v) }
}

/// 去掉开头的音轨号：`01 `、`01. `、`01 - `、`1-`、`[01] `、`01_`。
///
/// 只在「数字后面紧跟分隔符或空格」时才剥，避免把 `1984` 这种标题吃掉。
fn split_track_no(s: &str) -> (Option<i32>, String) {
    let t = s.trim_start();
    let t = t.strip_prefix('[').unwrap_or(t);

    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 3 {
        return (None, clean(s));
    }
    let rest = &t[digits.len()..];
    // 数字后面必须是分隔符；否则可能是年份或标题的一部分
    let trimmed = rest.trim_start();
    let sep_ok = trimmed.starts_with('-')
        || trimmed.starts_with('.')
        || trimmed.starts_with('_')
        || trimmed.starts_with(']')
        || (rest.len() != trimmed.len()); // 原样就是空格分隔
    if !sep_ok {
        return (None, clean(s));
    }
    let Ok(n) = digits.parse::<i32>() else {
        return (None, clean(s));
    };
    if n <= 0 || n > 999 {
        return (None, clean(s));
    }
    let mut tail = trimmed.trim_start_matches(['-', '.', '_', ']']).trim();
    if tail.is_empty() {
        tail = trimmed;
    }
    (Some(n), clean(tail))
}

/// 主解析：`rel_path` 是相对库根的路径（用 `/` 分隔）。
pub fn parse(rel_path: &str) -> ParsedName {
    let parts: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    let Some(file) = parts.last().copied() else {
        return ParsedName::default();
    };
    let stem = std::path::Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file);
    let raw = file.to_string();

    // 目录层级：`Artist/Album/01 Title` → artist, album
    let dirs: Vec<&str> = parts[..parts.len().saturating_sub(1)].to_vec();

    let (track_no, rest) = split_track_no(stem);

    // 按 " - " 切段判断 A - B / A - B - C
    let segs: Vec<String> = rest
        .split(" - ")
        .map(clean)
        .filter(|s| !s.is_empty())
        .collect();

    let mut out = ParsedName {
        track_no,
        raw,
        ..Default::default()
    };

    match segs.len() {
        1 => {
            // 纯标题。目录名可能给出专辑/艺术家
            out.title = non_empty(&segs[0]);
            out.rule = "title";
            match dirs.len() {
                0 => {}
                1 => {
                    out.album = non_empty(dirs[0]);
                    out.rule = "dir-album";
                }
                _ => {
                    out.artist = non_empty(dirs[dirs.len() - 2]);
                    out.album = non_empty(dirs[dirs.len() - 1]);
                    out.rule = "dir-artist-album";
                }
            }
        }
        2 => {
            out.artist = non_empty(&segs[0]);
            out.title = non_empty(&segs[1]);
            out.rule = "artist-title";
            if out.album.is_none() && dirs.len() >= 2 {
                out.album = non_empty(dirs[dirs.len() - 1]);
            }
        }
        _ => {
            // 三段及以上：A - B - C 视为 艺术家 - 专辑 - 标题
            out.artist = non_empty(&segs[0]);
            out.album = non_empty(&segs[1]);
            out.title = non_empty(&segs[2..].join(" - "));
            out.rule = "artist-album-title";
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artist_title() {
        let p = parse("Echowave - 划破长夜.flac");
        assert_eq!(p.artist.as_deref(), Some("Echowave"));
        assert_eq!(p.title.as_deref(), Some("划破长夜"));
        assert_eq!(p.track_no, None);
        assert_eq!(p.rule, "artist-title");
    }

    #[test]
    fn track_no_prefix_is_split() {
        for (input, no, title) in [
            ("01 Song.mp3", 1, "Song"),
            ("01 - Song.mp3", 1, "Song"),
            ("01. Song.mp3", 1, "Song"),
            ("1_Song.flac", 1, "Song"),
            ("[03] Song.flac", 3, "Song"),
        ] {
            let p = parse(input);
            assert_eq!(p.track_no, Some(no), "{input}");
            assert_eq!(p.title.as_deref(), Some(title), "{input}");
        }
    }

    #[test]
    fn year_like_prefix_is_not_a_track_no() {
        // `1984` 是数字开头，但后面不是分隔符 → 不能被当成音轨号
        let p = parse("1984.mp3");
        assert_eq!(p.track_no, None);
        assert_eq!(p.title.as_deref(), Some("1984"));
    }

    #[test]
    fn album_dir_gives_album() {
        let p = parse("晨雾岭/03 晚风.flac");
        assert_eq!(p.album.as_deref(), Some("晨雾岭"));
        assert_eq!(p.track_no, Some(3));
        assert_eq!(p.title.as_deref(), Some("晚风"));
        assert_eq!(p.rule, "dir-album");
    }

    #[test]
    fn artist_album_dir() {
        let p = parse("陆云舟/晨雾岭/03 晚风.flac");
        assert_eq!(p.artist.as_deref(), Some("陆云舟"));
        assert_eq!(p.album.as_deref(), Some("晨雾岭"));
        assert_eq!(p.title.as_deref(), Some("晚风"));
    }

    #[test]
    fn three_segments() {
        let p = parse("A - B - C.mp3");
        assert_eq!(p.artist.as_deref(), Some("A"));
        assert_eq!(p.album.as_deref(), Some("B"));
        assert_eq!(p.title.as_deref(), Some("C"));
        assert_eq!(p.rule, "artist-album-title");
    }

    #[test]
    fn longer_title_keeps_extra_segments() {
        let p = parse("A - B - C - D.mp3");
        assert_eq!(p.artist.as_deref(), Some("A"));
        assert_eq!(p.album.as_deref(), Some("B"));
        assert_eq!(p.title.as_deref(), Some("C - D"));
    }

    #[test]
    fn raw_is_preserved() {
        // 原始信息必须保留：界面要能显示「从哪个文件名推出来的」
        let p = parse("Echowave - 划破长夜.flac");
        assert_eq!(p.raw, "Echowave - 划破长夜.flac");
    }

    #[test]
    fn empty_and_weird_inputs_do_not_panic() {
        for s in ["", "/", "////", ".flac", " - - .mp3", "a/b/c"] {
            let _ = parse(s);
        }
    }
}
