//! 匹配打分：归一化 + 字段相似度 + 权重求和（§7.3）。
//! 每个候选必须能输出逐项 breakdown（可解释性是硬要求）。

use std::collections::HashSet;

/// 参与打分的曲目元数据（本地或远端）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrackMeta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_sec: u32,
    pub track_no: Option<u32>,
    pub year: Option<i32>,
    /// 源可信度 0..=1（本地 sidecar 为 1.0）
    pub source_trust: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    pub title: f32,
    pub artist: f32,
    pub album: f32,
    pub duration: f32,
    pub track: f32,
    pub trust: f32,
    pub year: f32,
}

impl Default for Weights {
    fn default() -> Self {
        // §7.3 默认权重，合计 1.0
        Self {
            title: 0.32,
            artist: 0.18,
            album: 0.14,
            duration: 0.16,
            track: 0.10,
            trust: 0.06,
            year: 0.04,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScoreBreakdown {
    pub title: f32,
    pub artist: f32,
    pub album: f32,
    pub duration: f32,
    pub track: f32,
    pub trust: f32,
    pub year: f32,
    pub total: f32,
}

impl ScoreBreakdown {
    /// 每个分项乘以权重后的贡献，UI 直接展示。
    pub fn weighted(&self, w: &Weights) -> Vec<(&'static str, f32)> {
        vec![
            ("title", self.title * w.title),
            ("artist", self.artist * w.artist),
            ("album", self.album * w.album),
            ("duration", self.duration * w.duration),
            ("track", self.track * w.track),
            ("trust", self.trust * w.trust),
            ("year", self.year * w.year),
        ]
    }
}

/// 归一化：全半角、大小写、标点、空白；保留中日韩与字母数字。
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        };
        if c.is_alphanumeric()
            || ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c)
        {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// 字符串相似度 0..=1：相等 1.0，包含 0.85，否则 bigram Jaccard。
/// 跨简繁的相似度：先做简体归一化（OpenCC t2s）+ 去标点，再算 bigram。
///
/// 直接用 `similarity` 会把「樂與怒」和「乐与怒」当成完全不同的字符串，
/// 而中文曲库简繁混用是常态。
pub fn text_similarity(a: &str, b: &str) -> f32 {
    similarity(&crate::search::normalized(a), &crate::search::normalized(b))
}

pub fn similarity(a: &str, b: &str) -> f32 {
    let (a, b) = (normalize(a), normalize(b));
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a == b {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a.contains(&b) || b.contains(&a) {
        return 0.85;
    }
    let ga = bigrams(&a);
    let gb = bigrams(&b);
    if ga.is_empty() || gb.is_empty() {
        return 0.0;
    }
    let inter = ga.intersection(&gb).count() as f32;
    let union = (ga.len() + gb.len()) as f32 - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

fn bigrams(s: &str) -> HashSet<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return chars.iter().map(|c| c.to_string()).collect();
    }
    chars.windows(2).map(|w| w.iter().collect()).collect()
}

fn duration_sim(a: u32, b: u32) -> f32 {
    if a == 0 || b == 0 {
        return 0.5; // 缺时长给中性分，不奖不罚
    }
    let d = (a as f32 - b as f32).abs();
    (1.0 - d / 30.0).clamp(0.0, 1.0)
}

fn track_sim(a: Option<u32>, b: Option<u32>) -> f32 {
    match (a, b) {
        (Some(x), Some(y)) if x == y => 1.0,
        (Some(x), Some(y)) if x.abs_diff(y) <= 1 => 0.6,
        (Some(_), Some(_)) => 0.1,
        _ => 0.5,
    }
}

fn year_sim(a: Option<i32>, b: Option<i32>) -> f32 {
    match (a, b) {
        (Some(x), Some(y)) if (x - y).abs() <= 1 => 1.0,
        (Some(_), Some(_)) => 0.0,
        _ => 0.5,
    }
}

fn opt_sim(a: &Option<String>, b: &Option<String>) -> f32 {
    match (a, b) {
        (Some(x), Some(y)) => similarity(x, y),
        _ => 0.5,
    }
}

/// 单对曲目的打分。
pub fn score(local: &TrackMeta, cand: &TrackMeta, w: &Weights) -> ScoreBreakdown {
    let mut b = ScoreBreakdown {
        title: opt_sim(&local.title, &cand.title),
        artist: opt_sim(&local.artist, &cand.artist),
        album: opt_sim(&local.album, &cand.album),
        duration: duration_sim(local.duration_sec, cand.duration_sec),
        track: track_sim(local.track_no, cand.track_no),
        trust: cand.source_trust.clamp(0.0, 1.0),
        year: year_sim(local.year, cand.year),
        total: 0.0,
    };
    b.total = b.title * w.title
        + b.artist * w.artist
        + b.album * w.album
        + b.duration * w.duration
        + b.track * w.track
        + b.trust * w.trust
        + b.year * w.year;
    b.total = b.total.clamp(0.0, 1.0);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_similarity_ignores_traditional_vs_simplified() {
        assert_eq!(
            text_similarity("樂與怒", "乐与怒"),
            1.0,
            "简繁应当视为同一专辑"
        );
        assert!(text_similarity("乐与怒", "完全无关") < 0.3);
        assert_eq!(
            text_similarity("Abbey Road", "abbey road (Remastered)"),
            similarity("abbey road", "abbey road remastered")
        );
    }

    fn local() -> TrackMeta {
        TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 0.0,
        }
    }

    #[test]
    fn exact_match_scores_high() {
        let mut cand = local();
        cand.source_trust = 0.95;
        let b = score(&local(), &cand, &Weights::default());
        assert!(b.total > 0.95, "total={}", b.total);
        assert_eq!(b.title, 1.0);
    }

    #[test]
    fn fullwidth_and_case_normalized() {
        assert_eq!(normalize("ＨＥＬＬＯ　World"), "helloworld");
        // 归一化后相同 → 1.0
        assert_eq!(similarity("晴天 (Live)", "晴天 LIVE"), 1.0);
        // 包含关系（未归一化时不等） → 0.85
        assert_eq!(similarity("晴天", "晴天 Live"), 0.85);
    }

    #[test]
    fn duration_penalty() {
        let mut cand = local();
        cand.duration_sec = 279; // 差 10s
        let b = score(&local(), &cand, &Weights::default());
        assert!(b.duration < 0.7 && b.duration > 0.6, "dur={}", b.duration);
    }

    #[test]
    fn wrong_track_penalized() {
        let mut cand = local();
        cand.track_no = Some(9);
        let b = score(&local(), &cand, &Weights::default());
        assert_eq!(b.track, 0.1);
    }

    #[test]
    fn breakdown_sums_to_total() {
        let mut cand = local();
        cand.source_trust = 0.8;
        let w = Weights::default();
        let b = score(&local(), &cand, &w);
        let sum: f32 = b.weighted(&w).iter().map(|(_, v)| *v).sum();
        assert!((sum - b.total).abs() < 1e-4);
    }
}
