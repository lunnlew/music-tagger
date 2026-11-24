//! 文本检索源的公共打分：QQ / 网易云 / Deezer 都返回"候选列表"，
//! 差别只在 JSON 结构，挑选逻辑必须共用一份，否则三个源各写一套，
//! 阈值和理解必然漂移。
//!
//! 打分 = 0.60·标题相似 + 0.25·艺术家相似 + 0.15·时长接近度。
//! 两条硬规则：
//! - 标题相似 < 0.5 淘汰（`稻香` 会带回 `稻香(治愈版)` 这类翻唱）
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
    let q_artist = artist.map(normalize).filter(|s| !s.is_empty());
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
    let mut best = 0.0f32;
    for raw in artists {
        for token in raw.split([';', '；', '/', '、', ',', '，', '&']) {
            let t = normalize(token);
            if t.is_empty() {
                continue;
            }
            let sim = similarity(query, &t);
            // 一方包含另一方（如「周杰伦」vs「周杰伦乐队」）也算强匹配
            let sim = if t.contains(query) || query.contains(&t) {
                sim.max(0.9)
            } else {
                sim
            };
            best = best.max(sim);
        }
    }
    best
}

/// 归一化：小写、只保留字母数字与汉字。
fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 相似度 = 1 - 编辑距离/较长长度。
fn similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur = vec![0usize; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let dist = prev[m] as f32;
    1.0 - dist / n.max(m) as f32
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
    fn margin_separates_clear_wins_from_ties() {
        // 明显赢：原版 vs 治愈版，分差应该够大
        let clear = vec![
            h("稻香(治愈版)", &["周杰伦."], 200),
            h("稻香", &["周杰伦"], 223),
        ];
        let (idx, score, margin) =
            pick_best_with_margin("稻香", Some("周杰伦"), Some(223), &clear).unwrap();
        assert_eq!(idx, 1);
        assert!(score > 0.9, "原版应拿高分: {score}");
        assert!(margin > 0.05, "与原版差距应明显: {margin}");

        // 真平局：同名同歌手的两条不同记录（同一首歌收录在两张专辑里）
        // 注：`稻香(Live)` 这种后缀在文本相似度里已经掉到 0.5 以下被过滤，
        // 所以文本源里真正需要 margin 拦的是「完全同分」这种情况。
        let tie = vec![h("稻香", &["周杰伦"], 223), h("稻香", &["周杰伦"], 223)];
        let (_, _, margin_tie) =
            pick_best_with_margin("稻香", Some("周杰伦"), Some(223), &tie).unwrap();
        assert!(margin_tie < 0.05, "同分时 margin 应为 0: {margin_tie}");
    }

    #[test]
    fn single_hit_has_full_margin() {
        let hits = vec![h("稻香", &["周杰伦"], 223)];
        let (idx, score, margin) =
            pick_best_with_margin("稻香", Some("周杰伦"), Some(223), &hits).unwrap();
        assert_eq!(idx, 0);
        assert!((margin - score).abs() < 1e-6, "只有一个候选时分差等于分数");
    }

    #[test]
    fn prefers_exact_over_cover_version() {
        let hits = vec![
            h("稻香(治愈版)", &["周杰伦.", "街道办GDC"], 200),
            h("稻香", &["周杰伦"], 223),
        ];
        let (idx, score) = pick_best("稻香", Some("周杰伦"), Some(223), &hits).unwrap();
        assert_eq!(idx, 1);
        assert!(score > 0.9);
    }

    #[test]
    fn rejects_same_title_different_artist() {
        let hits = vec![h("波爷", &["完全不同的歌手"], 223)];
        assert!(pick_best("波爷", Some("周杰伦"), Some(223), &hits).is_none());
    }

    #[test]
    fn accepts_multi_artist_token_match() {
        let hits = vec![h("波爷", &["周杰伦;曾志伟;麦烝玮(MAI MAI)"], 223)];
        let (idx, score) = pick_best("波爷", Some("周杰伦"), Some(223), &hits).unwrap();
        assert_eq!(idx, 0);
        assert!(score > 0.9);
    }

    #[test]
    fn duration_breaks_ties() {
        let hits = vec![
            h("光辉岁月", &["Beyond"], 200),
            h("光辉岁月", &["Beyond"], 300),
        ];
        let (idx, _) = pick_best("光辉岁月", Some("Beyond"), Some(302), &hits).unwrap();
        assert_eq!(idx, 1);
    }

    #[test]
    fn no_artist_query_still_matches() {
        let hits = vec![h("晴天", &[], 269)];
        assert!(pick_best("晴天", None, Some(269), &hits).is_some());
    }
}
