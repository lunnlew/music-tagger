//! 匹配打分：归一化 + 字段相似度 + 权重求和（§7.3）。
//! 每个候选必须能输出逐项 breakdown（可解释性是硬要求）。

use std::collections::HashSet;

use crate::disambiguate::{artist_set_similarity, version_markers};
use crate::search::normalized;

/// 参与打分的曲目元数据（本地或远端）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrackMeta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_sec: u32,
    pub track_no: Option<u32>,
    /// 碟号：多碟专辑里 CD1#1 与 CD2#1 不是同一首，必须参与对齐与打分。
    /// 未知时留 None（源大多不给碟号），此时退回只按 track_no 比较。
    #[serde(default)]
    pub disc_no: Option<u32>,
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

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScoreBreakdown {
    pub title: f32,
    pub artist: f32,
    pub album: f32,
    pub duration: f32,
    pub track: f32,
    pub trust: f32,
    pub year: f32,
    pub total: f32,
    /// 每个维度是否两侧都有值。未知维度不参与归一化总分，也不该显示加权贡献。
    #[serde(default = "all_known")]
    pub known: [bool; 7],
}

fn all_known() -> [bool; 7] {
    [true; 7]
}

impl Default for ScoreBreakdown {
    fn default() -> Self {
        Self {
            title: 0.0,
            artist: 0.0,
            album: 0.0,
            duration: 0.0,
            track: 0.0,
            trust: 0.0,
            year: 0.0,
            total: 0.0,
            known: all_known(),
        }
    }
}

/// 两侧都有值的维度。**只有这些维度参与归一化总分**；源可信度恒有值。
pub(crate) fn known_dimensions(local: &TrackMeta, cand: &TrackMeta) -> [bool; 7] {
    let has_text = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
    let artist_known = has_text(&local.artist)
        && has_text(&cand.artist)
        && !crate::disambiguate::is_variety_artist(local.artist.as_deref().unwrap_or(""))
        && !crate::disambiguate::is_variety_artist(cand.artist.as_deref().unwrap_or(""));
    [
        has_text(&local.title) && has_text(&cand.title),
        artist_known,
        has_text(&local.album) && has_text(&cand.album),
        local.duration_sec > 0 && cand.duration_sec > 0,
        local.track_no.is_some() && cand.track_no.is_some(),
        true,
        local.year.is_some() && cand.year.is_some(),
    ]
}

impl ScoreBreakdown {
    /// 每个分项乘以权重后的贡献，UI 直接展示。
    ///
    /// 未知维度的 0.5 是「中性占位」，不是证据：这里直接给 0，并把其余维度
    /// 的权重归一化到已知维度上，使各项之和等于 `total`（`score_pair` 的口径）。
    pub fn weighted(&self, w: &Weights) -> Vec<(&'static str, f32)> {
        let dims: [(&'static str, f32, f32, bool); 7] = [
            ("title", self.title, w.title, self.known[0]),
            ("artist", self.artist, w.artist, self.known[1]),
            ("album", self.album, w.album, self.known[2]),
            ("duration", self.duration, w.duration, self.known[3]),
            ("track", self.track, w.track, self.known[4]),
            ("trust", self.trust, w.trust, self.known[5]),
            ("year", self.year, w.year, self.known[6]),
        ];
        let den: f32 = dims.iter().filter(|d| d.3).map(|d| d.2).sum();
        if den <= 0.0 {
            return dims.iter().map(|d| (d.0, 0.0)).collect();
        }
        dims.iter()
            .map(|(name, value, weight, known)| {
                (*name, if *known { *value * *weight / den } else { 0.0 })
            })
            .collect()
    }
}

/// 归一化：简繁统一 + 全角折半角 + 小写 + 去标点空白。
///
/// 与 `search::normalized` 是**同一份实现**——识别链路（打分、文本源比对、
/// 候选去重）必须用同一套口径，否则同一首歌在两条链路上会得到不同分数。
/// 之前这里另写了一份且**不做简繁转换**，于是「樂與怒」在文本源链路是 1.0、
/// 在七维打分链路是 0.0，正确候选被直接淘汰。
pub fn normalize(s: &str) -> String {
    crate::search::normalized(s)
}

/// 字符串相似度 0..=1。
///
/// 归一化后比较，三段规则：
/// 1. 完全相等 → 1.0；
/// 2. 一方包含另一方 → 0.85（`abbey road` vs `abbey road (remastered)`
///    仍是同一张专辑；`專輯` vs `另一專輯` 这类也会给到 0.85，是已知偏宽，
///    留给「录音版本消歧」那一轮处理）；
/// 3. 其余 → 取「编辑距离」与「词/字重叠」的较大者：
///    短标题靠编辑距离兜底（`晴天` vs `雨天` = 0.50，不再是 0），
///    长标题靠重叠度（词序无关的部分仍能匹配）。
pub fn similarity(a: &str, b: &str) -> f32 {
    // 录音版本标记先比：同一首歌的 Live/Remaster/Deluxe 版不能与录音室版同分。
    let (ba, ma) = version_markers(a);
    let (bb, mb) = version_markers(b);
    if !ma.is_empty() || !mb.is_empty() {
        let base_sim = if normalized(&ba).is_empty() || normalized(&bb).is_empty() {
            0.0
        } else {
            similarity_plain(&ba, &bb)
        };
        if ma == mb {
            return base_sim;
        }
        let factor = if ma.is_empty() || mb.is_empty() {
            0.5 // 录音版本一侧为空（spec §6：0.5）
        } else if ma.intersection(&mb).next().is_some() {
            0.3 // 部分重叠
        } else {
            0.1 // 录音版本完全不同（spec §6：0.1）
        };
        return (base_sim * factor).clamp(0.0, 1.0);
    }
    similarity_plain(a, b)
}

fn similarity_plain(a: &str, b: &str) -> f32 {
    let (na, nb) = (normalize(a), normalize(b));
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    if na.contains(&nb) || nb.contains(&na) {
        return 0.85;
    }
    edit_ratio(&na, &nb).max(overlap(a, b, &na, &nb))
}

/// 归一化编辑距离相似度：`1 - dist / max(len)`。
///
/// 字符级，对中日韩同样有意义（中文没有词边界，但「差一个字」就是差一个字）。
fn edit_ratio(a: &str, b: &str) -> f32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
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
    1.0 - prev[m] as f32 / n.max(m) as f32
}

/// 词/字重叠度：中文按字 bigram，拉丁按**归一化前的词**切分后取 Jaccard。
///
/// 不能用归一化后的串切词：`normalized` 会去掉空白，`hello world` 会变成
/// `helloworld`，此时 `split_whitespace` 只剩一个 token，词序重叠永远为 0。
fn overlap(a: &str, b: &str, na: &str, nb: &str) -> f32 {
    if na.chars().any(is_cjk) || nb.chars().any(is_cjk) {
        jaccard(&bigrams(na), &bigrams(nb))
    } else {
        jaccard(&words(a), &words(b))
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}'
    )
}

fn words(s: &str) -> HashSet<String> {
    s.split_whitespace()
        .map(normalize)
        .filter(|w| !w.is_empty())
        .collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    let union = (a.len() + b.len()) as f32 - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

/// 跨简繁的相似度：与 `similarity` 同义（归一化已含简繁统一）。
///
/// 保留这个别名是因为它表达了调用方的意图（比对的是「文字」而不是「已归一化的键」），
/// 而封面/Discogs 的比对本来就该走同一套口径。
pub fn text_similarity(a: &str, b: &str) -> f32 {
    similarity(a, b)
}

fn bigrams(s: &str) -> HashSet<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return chars.iter().map(|c| c.to_string()).collect();
    }
    chars.windows(2).map(|w| w.iter().collect()).collect()
}

/// 时长相似度 0..=1：分级 + 超差软否决（issue #6）。
///
/// 旧实现是线性 `1 - d/30`：差 5s 和差 25s 都没有语义区分，且差 30s 直接归零，
/// 对「现场版比录音室版长 40s」这类正常差异过宽、对「完全不同录音」又不够狠。
/// 分级让相近档高位、相近但不同档明显扣分；超差 (>100s) 接近 0 而非硬 0，
/// 仍允许其它维度在极少数情况下救回来（软否决）。
fn duration_sim(a: u32, b: u32) -> f32 {
    if a == 0 || b == 0 {
        return 0.5; // 缺时长：中性，known 掩码已把它排除出分母
    }
    let d = a.abs_diff(b);
    // 分级口径照 docs/scrape-recognition-analysis-2026-11-27.md §P1.2：
    // ≤2s 1.0 / ≤5s 0.95 / ≤10s 0.8 / ≤20s 0.5 / ≤30s 0.2 / >30s 0。
    match d {
        0..=2 => 1.0,
        3..=5 => 0.95,
        6..=10 => 0.8,
        11..=20 => 0.5,
        21..=30 => 0.2,
        _ => 0.0,
    }
}

/// 轨号 / 碟号相似度（issue #6）。
///
/// 同碟同轨号=1.0；同轨号跨碟=0.1（CD1#1 与 CD2#1 不是同一首）。
/// 差 1 轨=0.6；其余=0.1；任一侧缺轨号=0.5（中性）。
/// 只有两侧都给了碟号时才用碟号判定；源一般不给碟号，此时退回只按 track_no。
fn track_sim(a: Option<u32>, b: Option<u32>, da: Option<u32>, db: Option<u32>) -> f32 {
    match (a, b) {
        (Some(x), Some(y)) => {
            let disc_conflict = matches!((da, db), (Some(p), Some(q)) if p != q);
            if x == y {
                if disc_conflict { 0.1 } else { 1.0 }
            } else if x.abs_diff(y) <= 1 {
                if disc_conflict { 0.1 } else { 0.6 }
            } else {
                0.1
            }
        }
        _ => 0.5,
    }
}

/// 年份相似度 0..=1：可接受值集合，不是「差 1 年以内否则 0」（issue #6）。
///
/// 精确=1.0；±1=0.9；±2=0.7；±3=0.5（再版/跨年发行仍可接受）；
/// 差 ≥4 年=0.05（基本不是同一发行）。缺值=0.5（中性，由 known 掩码排除）。
fn year_sim(a: Option<i32>, b: Option<i32>) -> f32 {
    match (a, b) {
        (Some(x), Some(y)) => {
            let d = (x - y).unsigned_abs();
            match d {
                0 => 1.0,
                1 => 0.9,
                2 => 0.7,
                3 => 0.5,
                _ => 0.05,
            }
        }
        _ => 0.5,
    }
}

/// 缺值处理：任一侧没有值（None / 空串 / 纯空白）→ 中性 0.5。
///
/// 空串是「没有值」而不是「一个空的值」：把它当 0 分会无端惩罚，
/// 当成已知值又会把它算进归一化分母，虚增总分的可信度。
fn opt_sim(a: &Option<String>, b: &Option<String>) -> f32 {
    fn text(v: &Option<String>) -> Option<&str> {
        v.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
    match (text(a), text(b)) {
        (Some(x), Some(y)) => similarity(x, y),
        _ => 0.5,
    }
}

/// 艺术家维度用集合比较：feat./合作歌手不丢，VA 不按单人比。
fn opt_artist_sim(a: &Option<String>, b: &Option<String>) -> f32 {
    match (a.as_deref(), b.as_deref()) {
        (Some(x), Some(y)) if !x.trim().is_empty() && !y.trim().is_empty() => {
            artist_set_similarity(x, y)
        }
        _ => 0.5,
    }
}

/// 单对曲目的打分。
pub fn score(local: &TrackMeta, cand: &TrackMeta, w: &Weights) -> ScoreBreakdown {
    let mut b = ScoreBreakdown {
        title: opt_sim(&local.title, &cand.title),
        artist: opt_artist_sim(&local.artist, &cand.artist),
        album: opt_sim(&local.album, &cand.album),
        duration: duration_sim(local.duration_sec, cand.duration_sec),
        track: track_sim(local.track_no, cand.track_no, local.disc_no, cand.disc_no),
        trust: cand.source_trust.clamp(0.0, 1.0),
        year: year_sim(local.year, cand.year),
        total: 0.0,
        known: known_dimensions(local, cand),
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
            disc_no: None,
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
        // 错误录音版本要扣分：同为《晴天》，Live 版不能与录音室版同分。
        let wrong_version = similarity("晴天", "晴天 Live");
        assert!(
            wrong_version < 0.85,
            "错误录音版本应被扣分：{wrong_version}"
        );
        assert!(
            wrong_version >= 0.5,
            "仍是同一首歌，按 spec 给 0.5：{wrong_version}"
        );
    }

    #[test]
    fn version_and_artist_tables_prefer_correct_candidate() {
        let local = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            ..Default::default()
        };
        let w = Weights::default();
        let cases = [
            ("晴天", "晴天 (Live)"),
            ("晴天", "晴天 (Remastered)"),
            ("晴天", "晴天 (Deluxe)"),
            ("晴天", "晴天 feat. 周杰伦"),
        ];
        for (right, wrong) in cases {
            let good = score(
                &local,
                &TrackMeta {
                    title: Some(right.into()),
                    artist: Some("周杰伦".into()),
                    source_trust: 1.0,
                    ..Default::default()
                },
                &w,
            );
            let bad = score(
                &local,
                &TrackMeta {
                    title: Some(wrong.into()),
                    artist: Some("周杰伦".into()),
                    source_trust: 1.0,
                    ..Default::default()
                },
                &w,
            );
            assert!(good.total > bad.total, "{right} 应胜 {wrong}");
        }

        let va_local = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("Various Artists".into()),
            ..Default::default()
        };
        let va = score(
            &va_local,
            &TrackMeta {
                title: Some("晴天".into()),
                artist: Some("群星".into()),
                source_trust: 1.0,
                ..Default::default()
            },
            &w,
        );
        assert!(!va.known[1], "VA 的艺术家维度应视为 unknown");
    }

    #[test]
    fn version_disambiguation_prefers_correct_version() {
        let local = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            ..Default::default()
        };
        let good = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            source_trust: 1.0,
            ..Default::default()
        };
        let bad = TrackMeta {
            title: Some("晴天 (Live)".into()),
            artist: Some("周杰伦".into()),
            source_trust: 1.0,
            ..Default::default()
        };
        let w = Weights::default();
        let gb = score(&local, &good, &w);
        let bb = score(&local, &bad, &w);
        assert!(
            gb.title > bb.title,
            "正解标题分应更高：{} vs {}",
            gb.title,
            bb.title
        );
        assert!(gb.total > bb.total);
    }

    #[test]
    fn short_cjk_title_uses_edit_distance() {
        assert_eq!(similarity("晴天", "雨天"), 0.5);
        assert!(similarity("晴天", "晴天") > similarity("晴天", "雨天"));
    }

    #[test]
    fn latin_word_order_does_not_dominate_similarity() {
        // 归一化会去空白，但词重叠必须在归一化前切词，否则这一项恒为 0。
        assert!(similarity("hello beautiful world", "world beautiful hello") > 0.9);
    }

    #[test]
    fn duration_penalty() {
        let mut cand = local();
        cand.duration_sec = 279; // 差 10s（分级档 ≤10s → 0.8）
        let b = score(&local(), &cand, &Weights::default());
        assert!(
            b.duration >= 0.75 && b.duration <= 0.85,
            "dur={}",
            b.duration
        );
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

    #[test]
    fn sparse_breakdown_sums_to_normalized_total() {
        let local = TrackMeta {
            disc_no: None,
            title: Some("晴天".into()),
            artist: None,
            album: None,
            duration_sec: 0,
            track_no: None,
            year: None,
            source_trust: 1.0,
        };
        let cand = TrackMeta {
            disc_no: None,
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 0.9,
        };
        let w = Weights::default();
        let (total, b) = crate::recognize::score_pair(&local, &cand, &w);
        let sum: f32 = b.weighted(&w).iter().map(|(_, v)| *v).sum();
        assert!((sum - total).abs() < 1e-4, "sum={sum} total={total}");
        assert_eq!(b.known, [true, false, false, false, false, true, false]);
    }

    // ---- Issue #6 / 时长·碟号·年份·缺失维度（表驱动，TDD 红灯）----

    #[test]
    fn duration_tiers_and_large_gap_soft_veto() {
        // 时长分级 + 超差软否决：近似高分、越大越低、超差接近零。
        let base = 200u32;
        let cases: [(u32, f32, f32); 7] = [
            (199, 0.95, 1.01), // Δ1 → 1.0
            (195, 0.90, 1.01), // Δ5 → 0.95
            (190, 0.75, 0.85), // Δ10 → 0.8
            (180, 0.45, 0.55), // Δ20 → 0.5
            (175, 0.15, 0.25), // Δ25 → 0.2
            (150, 0.00, 0.01), // Δ50 → 0（超差）
            (0, 0.45, 0.55),   // 缺时长：中性
        ];
        for (cand_dur, lo, hi) in cases {
            let got = duration_sim(base, cand_dur);
            assert!(
                got >= lo && got <= hi,
                "dur diff {} -> {} not in [{lo},{hi}]",
                cand_dur.abs_diff(base),
                got
            );
        }
    }

    #[test]
    fn disc_number_blocks_cross_disc_same_track_no() {
        // 多碟：CD1#1 与 CD2#1 不能等价。同 track_no、不同 disc_no 应显著低于同碟。
        let local = TrackMeta {
            disc_no: Some(1),
            track_no: Some(1),
            duration_sec: 200,
            source_trust: 1.0,
            ..Default::default()
        };
        let same = TrackMeta {
            disc_no: Some(1),
            track_no: Some(1),
            duration_sec: 200,
            source_trust: 1.0,
            ..Default::default()
        };
        let other = TrackMeta {
            disc_no: Some(2),
            track_no: Some(1),
            duration_sec: 200,
            source_trust: 1.0,
            ..Default::default()
        };
        let w = Weights::default();
        let same_b = score(&local, &same, &w);
        let other_b = score(&local, &other, &w);
        assert!(
            other_b.track < 0.5,
            "跨碟同轨号 track 分应显著低：{}",
            other_b.track
        );
        assert!(
            same_b.track > other_b.track + 0.3,
            "同碟应胜跨碟：{} vs {}",
            same_b.track,
            other_b.track
        );
        assert!(same_b.total > other_b.total, "同碟总分应胜跨碟");
    }

    #[test]
    fn year_acceptance_set_not_binary_one_year() {
        // 年份按可接受值集合：精确=1.0，±1 高但不是唯一，±2 仍可接受，差很大才惩罚。
        let base = 2003;
        let cases: [(i32, f32, f32); 4] = [
            (2003, 0.95, 1.01),
            (2004, 0.80, 1.01),
            (2005, 0.55, 0.95),
            (1990, 0.00, 0.35),
        ];
        for (cand_year, lo, hi) in cases {
            let got = year_sim(Some(base), Some(cand_year));
            assert!(
                got >= lo && got <= hi,
                "year {cand_year} -> {got} not in [{lo},{hi}]"
            );
        }
        assert_eq!(year_sim(None, Some(2003)), 0.5, "缺年份中性");
        assert_eq!(year_sim(Some(2003), None), 0.5, "缺年份中性");
    }

    #[test]
    fn missing_dimensions_excluded_from_weighted_contributions() {
        // 空串/缺值从加权贡献中剔除（issues #6「空串与缺值从分母剔除」的可验证部分）：
        // 只有标题与源信任有值时，artist/album/duration/track/year 不贡献加权分。
        // 注：总分尺度（标题相等是否仍 ≈0.968）是精度/阈值口径，需人工裁决，本轮不改。
        let local = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("".into()),
            album: None,
            duration_sec: 0,
            track_no: None,
            year: None,
            source_trust: 0.9,
            ..Default::default()
        };
        let cand = TrackMeta {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 0.9,
            ..Default::default()
        };
        let (total, b) = crate::recognize::score_pair(&local, &cand, &Weights::default());
        assert_eq!(b.known, [true, false, false, false, false, true, false]);
        // 只有标题 + 源信任已知：归一化总分 = (0.32*1 + 0.06*0.9)/(0.38) ≈ 0.984，
        // 但缺失维度不再贡献 0.5 中性分；这里断言 artist/album 分项不被计入。
        let w = Weights::default();
        let weighted_known: f32 = b
            .weighted(&w)
            .iter()
            .zip(b.known.iter())
            .filter(|(_, k)| **k)
            .map(|((_, v), _)| *v)
            .sum();
        assert!(
            (weighted_known - total).abs() < 1e-4,
            "只有已知维度贡献总分"
        );
        assert!(b.title == 1.0);
    }

    #[test]
    fn missing_dimension_boundaries_are_neutral() {
        // 缺时长/缺轨号/缺年份的边界（表驱动）：各分项为中性 0.5，known 标未知。
        // (标签, 缺值构造, 期望分项, known 下标)
        let base = TrackMeta {
            duration_sec: 200,
            track_no: Some(3),
            disc_no: Some(1),
            year: Some(2003),
            source_trust: 1.0,
            ..Default::default()
        };
        // 表驱动：逐个把某一维度改成缺值，验证分项中性 + known 标未知。
        for which in 0..3 {
            let mut cand = base.clone();
            match which {
                0 => cand.duration_sec = 0,
                1 => cand.track_no = None,
                _ => cand.year = None,
            }
            let b = score(&base, &cand, &Weights::default());
            let (idx, value) = match which {
                0 => (3, b.duration),
                1 => (4, b.track),
                _ => (6, b.year),
            };
            assert_eq!(value, 0.5, "维度 {which} 分项应中性");
            assert!(!b.known[idx], "维度 {which} known 应标未知");
        }
    }
}
