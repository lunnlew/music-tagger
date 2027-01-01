//! 文本检索源的公共打分：QQ / 网易云 / Deezer 都返回"候选列表"，
//! 差别只在 JSON 结构，挑选逻辑必须共用一份，否则三个源各写一套，
//! 阈值和理解必然漂移。
//!
//! 打分 = 0.60·标题相似 + 0.25·艺术家相似 + 0.15·时长接近度。
//! 两条硬规则：
//! - 标题相似 < 0.5 淘汰（`麦浪` 会带回 `麦浪(治愈版)` 这类翻唱）
//! - 艺术家相似 < 0.35 淘汰（同名不同人；没有艺术家信息的候选不受此限）

/// 各源候选的公共视图。
pub trait TextHit {
    fn hit_title(&self) -> &str;
    fn hit_artists(&self) -> &[String];
    fn hit_duration_sec(&self) -> Option<u32>;
}

/// 在候选里挑最好的那条：返回 (下标, 分数)。
pub fn pick_best<H: TextHit>(
    title: &str,
    artist: Option<&str>,
    duration_sec: Option<u32>,
    hits: &[H],
) -> Option<(usize, f32)> {
    pick_best_with_margin(title, artist, duration_sec, hits).map(|(i, s, _)| (i, s))
}

/// 同 `pick_best`，但把**第一名与第二名的分差**一起返回。
///
/// 为什么需要：分数阈值只能挡住「明显不像」，挡不住「两个都很像」——
/// 同名不同歌手、Live 与录音室版、feat 版本都是这种情况，那时按第一名写就是在赌。
/// 出处：Picard 的 `find_best_match_with_margin`、beets 的 `rec_gap_thresh`。
pub fn pick_best_with_margin<H: TextHit>(
    title: &str,
    artist: Option<&str>,
    duration_sec: Option<u32>,
    hits: &[H],
) -> Option<(usize, f32, f32)> {
    let q_title = normalize(title);
    if q_title.is_empty() {
        return None;
    }
    // 不能先把艺术家 normalize 成一整串：合作歌手的集合边界会丢，
    // `陆云舟 & 顾清和` 会变成 `陆云舟顾清和`，与乱序的候选集合无法匹配。
    let q_artist = artist.map(str::trim).filter(|s| !s.is_empty());
    let mut best: Option<(usize, f32)> = None;
    let mut second: f32 = 0.0;
    for (i, h) in hits.iter().enumerate() {
        let t_sim = similarity(&q_title, &normalize(h.hit_title()));
        if t_sim < 0.5 {
            continue;
        }
        let artists = h.hit_artists();
        let a_sim = match (&q_artist, artists.is_empty()) {
            (Some(q), false) => best_artist_similarity(q, artists),
            (Some(_), true) => 0.0,
            (None, _) => 1.0,
        };
        if q_artist.is_some() && !artists.is_empty() && a_sim < 0.35 {
            continue;
        }
        let d_sim = match (duration_sec, h.hit_duration_sec()) {
            (Some(a), Some(b)) => 1.0 - ((a as f32 - b as f32).abs() / 60.0).min(1.0),
            _ => 0.5,
        };
        let score = 0.60 * t_sim + 0.25 * a_sim + 0.15 * d_sim;
        if score < 0.60 {
            continue;
        }
        match best {
            Some((_, b)) if score > b => {
                second = b;
                best = Some((i, score));
            }
            Some(_) => second = second.max(score),
            None => best = Some((i, score)),
        }
    }
    best.map(|(i, s)| (i, s, s - second))
}

/// QQ 把合唱写成「甲;乙;丙」这种一整串，直接整串比相似度会误杀。
/// 先按分隔符拆成单个艺术家，再取最相似的那个。
fn best_artist_similarity(query: &str, artists: &[String]) -> f32 {
    let cand = artists.join(" & ");
    mt_core::artist_set_similarity(query, &cand)
}

/// 归一化：简繁统一（OpenCC t2s）+ 全角折半角 + 小写 + 只保留字母数字与汉字。
///
/// 必须做 t2s：中文源（网易云/QQ/Deezer）常返回**繁体**（`星輝長夜`/`晨霧嶺`），
/// 本地标签可能是简体。只做去标点小写的话，编辑距离会把「星輝長夜」和「星辉长夜」
/// 当成完全不同的串，直接把正确的候选误杀。
///
/// 与 `mt-core` 的 `score::similarity` 共用同一份归一化与相似度，
/// 避免「手动匹配」与「自动刮削」两条链路口径漂移。
fn normalize(s: &str) -> String {
    mt_core::normalized(s)
}

/// 相似度：与 `mt-core` 的 `score::similarity` **同一份实现**。
///
/// 之前这里自己写了一份纯编辑距离，和七维打分用的相似度是两套：
/// 同一首歌在文本源链路与手动匹配链路会得到不同分数，阈值也没法共用。
fn similarity(a: &str, b: &str) -> f32 {
    mt_core::score::similarity(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct H(&'static str, Vec<String>, Option<u32>);
    impl TextHit for H {
        fn hit_title(&self) -> &str {
            self.0
        }
        fn hit_artists(&self) -> &[String] {
            &self.1
        }
        fn hit_duration_sec(&self) -> Option<u32> {
            self.2
        }
    }

    fn h(t: &'static str, a: &[&str], d: u32) -> H {
        H(t, a.iter().map(|s| s.to_string()).collect(), Some(d))
    }

    #[test]
    fn reversed_order_duet_is_not_killed() {
        let hits = vec![h("麦浪", &["顾清和", "陆云舟"], 223)];
        let picked = pick_best_with_margin("麦浪", Some("陆云舟 & 顾清和"), Some(223), &hits);
        assert!(picked.is_some(), "乱序合作歌手仍应命中：{picked:?}");
    }

    #[test]
    fn artist_set_is_shared_with_scoring() {
        assert_eq!(
            best_artist_similarity("陆云舟", &["陆云舟 & 顾清和".into()]),
            0.9,
            "合作歌手不该把对唱误杀"
        );
        assert_eq!(
            best_artist_similarity("陆云舟", &["Various Artists".into()]),
            0.5,
            "VA 不按单人艺术家比较"
        );
    }

    #[test]
    fn margin_separates_clear_wins_from_ties() {
        // 明显赢：原版 vs 治愈版，分差应该够大
        let clear = vec![
            h("麦浪(治愈版)", &["陆云舟."], 200),
            h("麦浪", &["陆云舟"], 223),
        ];
        let (idx, score, margin) =
            pick_best_with_margin("麦浪", Some("陆云舟"), Some(223), &clear).unwrap();
        assert_eq!(idx, 1);
        assert!(score > 0.9, "原版应拿高分: {score}");
        assert!(margin > 0.05, "与原版差距应明显: {margin}");

        // 真平局：同名同歌手的两条不同记录（同一首歌收录在两张专辑里）
        // 注：`麦浪(Live)` 这种后缀在文本相似度里已经掉到 0.5 以下被过滤，
        // 所以文本源里真正需要 margin 拦的是「完全同分」这种情况。
        let tie = vec![h("麦浪", &["陆云舟"], 223), h("麦浪", &["陆云舟"], 223)];
        let (_, _, margin_tie) =
            pick_best_with_margin("麦浪", Some("陆云舟"), Some(223), &tie).unwrap();
        assert!(margin_tie < 0.05, "同分时 margin 应为 0: {margin_tie}");
    }

    #[test]
    fn single_hit_has_full_margin() {
        let hits = vec![h("麦浪", &["陆云舟"], 223)];
        let (idx, score, margin) =
            pick_best_with_margin("麦浪", Some("陆云舟"), Some(223), &hits).unwrap();
        assert_eq!(idx, 0);
        assert!((margin - score).abs() < 1e-6, "只有一个候选时分差等于分数");
    }

    #[test]
    fn prefers_exact_over_cover_version() {
        let hits = vec![
            h("麦浪(治愈版)", &["陆云舟.", "西街坊GDC"], 200),
            h("麦浪", &["陆云舟"], 223),
        ];
        let (idx, score) = pick_best("麦浪", Some("陆云舟"), Some(223), &hits).unwrap();
        assert_eq!(idx, 1);
        assert!(score > 0.9);
    }

    #[test]
    fn rejects_same_title_different_artist() {
        let hits = vec![h("饼爷", &["完全不同的歌手"], 223)];
        assert!(pick_best("饼爷", Some("陆云舟"), Some(223), &hits).is_none());
    }

    #[test]
    fn accepts_multi_artist_token_match() {
        let hits = vec![h("饼爷", &["陆云舟;顾大勇;许嘉明(XU JIAMING)"], 223)];
        let (idx, score) = pick_best("饼爷", Some("陆云舟"), Some(223), &hits).unwrap();
        assert_eq!(idx, 0);
        assert!(score > 0.9);
    }

    #[test]
    fn duration_breaks_ties() {
        let hits = vec![
            h("星辉长夜", &["Echowave"], 200),
            h("星辉长夜", &["Echowave"], 300),
        ];
        let (idx, _) = pick_best("星辉长夜", Some("Echowave"), Some(302), &hits).unwrap();
        assert_eq!(idx, 1);
    }

    #[test]
    fn no_artist_query_still_matches() {
        let hits = vec![h("晚风", &[], 269)];
        assert!(pick_best("晚风", None, Some(269), &hits).is_some());
    }

    #[test]
    fn traditional_source_hits_simplified_query() {
        // 中文源返回繁体时不能被误杀：本地存简体「星辉长夜」，源返回繁体「星輝長夜」
        let hits = vec![h("星輝長夜", &["Echowave"], 302)];
        let (idx, score) =
            pick_best("星辉长夜", Some("Echowave"), Some(302), &hits).expect("繁体候选应命中");
        assert_eq!(idx, 0);
        assert!(score > 0.9, "简繁应视为同一曲，score={score}");
    }

    #[test]
    fn traditional_artist_hits_simplified_query() {
        // 艺术家也走简繁统一：本地「陆云舟」，源返回「陸雲舟」
        let hits = vec![h("晚风", &["陸雲舟"], 269)];
        let (idx, _) = pick_best("晚风", Some("陆云舟"), Some(269), &hits).expect("繁体歌手应命中");
        assert_eq!(idx, 0);
    }

    #[test]
    fn traditional_album_field_in_hit_title() {
        // 混合场景：标题简体、歌手繁体
        let hits = vec![h("晨霧嶺", &["陸雲舟"], 200)];
        let result = pick_best("晨雾岭", Some("陆云舟"), Some(200), &hits);
        assert!(result.is_some(), "标题和歌手都是繁体时仍应命中");
    }
}
