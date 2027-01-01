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
    /// 碟号（多碟）：两侧都知道且不同时，曲序相似度直接降权（#1026）。
    #[serde(default)]
    pub disc_no: Option<u32>,
    /// 专辑艺术家（VA / 合辑识别；artist 缺失时作为艺术家维度的回退）。
    #[serde(default)]
    pub album_artist: Option<String>,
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
        // §7.3 默认权重，合计 1.0（单曲匹配与整张专辑匹配当前共用同一套，见 §7.4 规则 2）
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

/// 本地清单没写歌手时的分数封顶（设计 §3.3，对齐 LenoMusic 69 分档 / 0.69）。
///
/// 缺歌手时 artist 维按「未知」不参与归一化，一个歌手完全不对的候选也能拿满配；
/// 因此必须在判定层硬封顶：**不自动采纳，最高 Review**（0.69 ≥ MIN_REVIEW 0.50，
/// 且 < MIN_AUTO 0.80，即使把 min_auto 调低也不放行）。
pub const MAX_AUTO_SCORE_WITHOUT_ARTIST: f32 = 0.69;

/// 本地清单是否写了歌手（track artist 优先，缺失时回退 album_artist；纯空白算没写）。
pub fn has_artist(m: &TrackMeta) -> bool {
    artist_text(m).is_some()
}

/// 艺术家维度的取值：优先 track artist，缺失时回退 album_artist。
fn artist_text(m: &TrackMeta) -> Option<&str> {
    track_artist_text(m).or_else(|| album_artist_text(m))
}

fn track_artist_text(m: &TrackMeta) -> Option<&str> {
    m.artist.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn album_artist_text(m: &TrackMeta) -> Option<&str> {
    m.album_artist
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 艺术家维度 + 是否「有可比信息」。
///
/// - 两侧专辑艺术家一侧是 VA、另一侧不是 ⇒ 明确扣分（0.2），并算作已知；
/// - 两侧都是 VA ⇒ 比较 track artist；两边都没有 track artist 时未知；
/// - 其它情况沿用 track artist（缺失回退 album_artist）的集合相似度。
fn artist_dimension(a: &TrackMeta, b: &TrackMeta) -> (f32, bool) {
    let va_a = album_artist_text(a).map(crate::disambiguate::is_variety_artist);
    let va_b = album_artist_text(b).map(crate::disambiguate::is_variety_artist);
    match (va_a, va_b) {
        (Some(true), Some(true)) => match (track_artist_text(a), track_artist_text(b)) {
            (Some(x), Some(y)) => (artist_set_similarity(x, y), true),
            _ => (0.5, false),
        },
        (Some(true), Some(false)) | (Some(false), Some(true)) => (0.2, true),
        _ => match (artist_text(a), artist_text(b)) {
            (Some(x), Some(y))
                if crate::disambiguate::is_variety_artist(x)
                    || crate::disambiguate::is_variety_artist(y) =>
            {
                (0.5, false)
            }
            (Some(x), Some(y)) => (artist_set_similarity(x, y), true),
            _ => (0.5, false),
        },
    }
}

/// 两侧都有值的维度。**只有这些维度参与归一化总分**；源可信度恒有值。
pub(crate) fn known_dimensions(local: &TrackMeta, cand: &TrackMeta) -> [bool; 7] {
    let has_text = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
    let (_, artist_known) = artist_dimension(local, cand);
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
/// 之前这里另写了一份且**不做简繁转换**，于是「風暴夜」在文本源链路是 1.0、
/// 在七维打分链路是 0.0，正确候选被直接淘汰。
pub fn normalize(s: &str) -> String {
    crate::search::normalized(s)
}

/// 字符串相似度 0..=1。
///
/// 归一化后比较，三段规则：
/// 1. 完全相等 → 1.0；
/// 2. 一方包含另一方 → 0.85（`willow lane` vs `willow lane (remastered)`
///    仍是同一张专辑；`專輯` vs `另一專輯` 这类也会给到 0.85，是已知偏宽，
///    留给「录音版本消歧」那一轮处理）；
/// 3. 其余 → 取「编辑距离」与「词/字重叠」的较大者：
///    短标题靠编辑距离兜底（`晚风` vs `晚雨` = 0.50，不再是 0），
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
            // 两侧只剩录音版本标记、基准标题都为空：标记集合相同即同一标题
            // （"Live"/"Live"、"Remastered"/"Remastered"、"Demo"/"Demo"）。
            // 其余情况仍走基准相似度，一侧有标记的 0.5 口径不变。
            return if normalized(&ba).is_empty() && normalized(&bb).is_empty() {
                1.0
            } else {
                base_sim
            };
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

/// 时长相似度：线性 `1 - Δ/30`（§7.3 实现口径；Δ≥30s 归零），缺时长给中性 0.5。
fn duration_sim(a: u32, b: u32) -> f32 {
    if a == 0 || b == 0 {
        return 0.5; // 缺时长给中性分，不奖不罚
    }
    let d = (a as f32 - b as f32).abs();
    (1.0 - d / 30.0).clamp(0.0, 1.0)
}

fn track_sim(a: Option<u32>, a_disc: Option<u32>, b: Option<u32>, b_disc: Option<u32>) -> f32 {
    // 两侧都有碟号且不同：CD1#1 不是 CD2#1。碟号未知时退回旧口径（只看曲序号），
    // 不知道不等于不匹配。
    if let (Some(da), Some(db)) = (a_disc, b_disc)
        && da != db
    {
        return 0.1;
    }
    match (a, b) {
        (Some(x), Some(y)) if x == y => 1.0,
        (Some(x), Some(y)) if x.abs_diff(y) <= 1 => 0.6,
        (Some(_), Some(_)) => 0.1,
        _ => 0.5,
    }
}

fn year_sim(a: Option<i32>, b: Option<i32>) -> f32 {
    match (a, b) {
        // i32 年份极端值相减会溢出（proptest 抓到 959672289 与 -1187811359）；
        // abs_diff 走无符号差值，永不溢出，正常年份语义不变。
        (Some(x), Some(y)) if x.abs_diff(y) <= 1 => 1.0,
        (Some(_), Some(_)) => 0.0,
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
fn opt_artist_sim(a: &TrackMeta, b: &TrackMeta) -> f32 {
    artist_dimension(a, b).0
}

/// 单对曲目的打分。
///
/// **非有限 `source_trust` 的计算层行为（刻意如此，#412 选项 A）**：
/// - `NaN` 穿透 `clamp(0, 1)`（clamp 不救 NaN），原样进入 `trust` 与 `total`，
///   由判定层 `pick_by_margin` fail-closed；
/// - `±∞` 被 `clamp(0, 1)` 夹成 `1.0` / `0.0`，**计算层识别不出来**——所以上游
///   `recognize` 用 `is_finite()` 在打分前拒绝所有非有限候选（NaN 与 ±∞）。
///
/// 这一层不承担 fail-closed，也不静默改成 0（那会掩盖上游 bug）。
pub fn score(local: &TrackMeta, cand: &TrackMeta, w: &Weights) -> ScoreBreakdown {
    let mut b = ScoreBreakdown {
        title: opt_sim(&local.title, &cand.title),
        artist: opt_artist_sim(local, cand),
        album: opt_sim(&local.album, &cand.album),
        duration: duration_sim(local.duration_sec, cand.duration_sec),
        track: track_sim(local.track_no, local.disc_no, cand.track_no, cand.disc_no),
        // 非有限按本函数文档的契约处理：NaN 穿透、±∞ 夹取后由上游 decide（#412）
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
            text_similarity("風暴夜", "风暴夜"),
            1.0,
            "简繁应当视为同一专辑"
        );
        assert!(text_similarity("风暴夜", "完全无关") < 0.3);
        assert_eq!(
            text_similarity("Willow Lane", "willow lane (Remastered)"),
            similarity("willow lane", "willow lane remastered")
        );
    }

    fn local() -> TrackMeta {
        TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 0.0,
            album_artist: None,
            disc_no: None,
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
    fn disc_number_disambiguates_same_track_number() {
        let mut a = local();
        a.track_no = Some(1);
        a.disc_no = Some(1);
        let mut b = local();
        b.track_no = Some(1);
        b.disc_no = Some(2);
        assert_eq!(
            score(&a, &b, &Weights::default()).track,
            0.1,
            "CD1#1 与 CD2#1 不能等价"
        );
        b.disc_no = Some(1);
        assert_eq!(score(&a, &b, &Weights::default()).track, 1.0);
        b.disc_no = None;
        assert_eq!(
            score(&a, &b, &Weights::default()).track,
            1.0,
            "碟号未知时退回只看曲序号"
        );
    }

    #[test]
    fn album_artist_fills_missing_track_artist() {
        let mut a = local();
        a.artist = None;
        a.album_artist = Some("陆云舟".into());
        let b = local();
        let s = score(&a, &b, &Weights::default());
        assert!(s.known[1], "album_artist 应作为艺术家维度的回退");
        assert_eq!(s.artist, 1.0);

        let mut va = a.clone();
        va.artist = None;
        va.album_artist = Some("群星".into());
        let mut cand_va = b.clone();
        cand_va.artist = None;
        cand_va.album_artist = Some("群星".into());
        assert!(
            !score(&va, &cand_va, &Weights::default()).known[1],
            "两侧都是 VA 且没有 track artist ⇒ 未知维"
        );

        // 一侧 VA、另一侧单人 ⇒ 明确扣分，而不是中性放过。
        let mut single = b.clone();
        single.artist = None;
        single.album_artist = Some("陆云舟".into());
        let s = score(&va, &single, &Weights::default());
        assert!(s.known[1], "VA 对单人是已知的「不像」");
        assert_eq!(s.artist, 0.2);
    }

    #[test]
    fn year_sim_extreme_values_do_not_overflow() {
        // 回归：proptest 抓到 (x - y).abs() 在 i32 边界相减时 panic。
        let mut a = local();
        a.year = Some(959_672_289);
        let mut b = local();
        b.year = Some(-1_187_811_359);
        let x = score(&a, &b, &Weights::default());
        let y = score(&a, &b, &Weights::default());
        assert_eq!(x, y);
        assert_eq!(x.year, 0.0);
    }

    #[test]
    fn fullwidth_and_case_normalized() {
        assert_eq!(normalize("ＨＥＬＬＯ　World"), "helloworld");
        // 归一化后相同 → 1.0
        assert_eq!(similarity("晚风 (Live)", "晚风 LIVE"), 1.0);
        // 错误录音版本要扣分：同为《晚风》，Live 版不能与录音室版同分。
        let wrong_version = similarity("晚风", "晚风 Live");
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
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        let w = Weights::default();
        let cases = [
            ("晚风", "晚风 (Live)"),
            ("晚风", "晚风 (Remastered)"),
            ("晚风", "晚风 (Deluxe)"),
            ("晚风", "晚风 feat. 陆云舟"),
        ];
        for (right, wrong) in cases {
            let good = score(
                &local,
                &TrackMeta {
                    title: Some(right.into()),
                    artist: Some("陆云舟".into()),
                    source_trust: 1.0,
                    ..Default::default()
                },
                &w,
            );
            let bad = score(
                &local,
                &TrackMeta {
                    title: Some(wrong.into()),
                    artist: Some("陆云舟".into()),
                    source_trust: 1.0,
                    ..Default::default()
                },
                &w,
            );
            assert!(good.total > bad.total, "{right} 应胜 {wrong}");
        }

        let va_local = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("Various Artists".into()),
            ..Default::default()
        };
        let va = score(
            &va_local,
            &TrackMeta {
                title: Some("晚风".into()),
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
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        let good = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            source_trust: 1.0,
            ..Default::default()
        };
        let bad = TrackMeta {
            title: Some("晚风 (Live)".into()),
            artist: Some("陆云舟".into()),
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
        assert_eq!(similarity("晚风", "晚雨"), 0.5);
        assert!(similarity("晚风", "晚风") > similarity("晚风", "晚雨"));
    }

    #[test]
    fn latin_word_order_does_not_dominate_similarity() {
        // 归一化会去空白，但词重叠必须在归一化前切词，否则这一项恒为 0。
        assert!(similarity("hello beautiful world", "world beautiful hello") > 0.9);
    }

    #[test]
    fn duration_penalty() {
        let mut cand = local();
        cand.duration_sec = 279; // 差 10s
        let b = score(&local(), &cand, &Weights::default());
        assert!(b.duration < 0.7 && b.duration > 0.6, "dur={}", b.duration);
    }

    /// §7.3 实现口径：`duration_sim` 是线性 `1 - Δ/30`（Δ≥30s 归零），缺时长给中性 0.5；
    /// 不是分档阶梯。钉住边界防止文档/实现再次漂移。
    #[test]
    fn duration_sim_is_linear_and_unknown_is_neutral() {
        assert_eq!(duration_sim(0, 269), 0.5, "任一侧缺时长 → 中性");
        assert_eq!(duration_sim(269, 0), 0.5);
        assert_eq!(duration_sim(0, 0), 0.5);
        assert_eq!(duration_sim(269, 269), 1.0);
        assert!((duration_sim(269, 271) - (1.0 - 2.0 / 30.0)).abs() < 1e-6);
        assert!((duration_sim(269, 274) - (1.0 - 5.0 / 30.0)).abs() < 1e-6);
        assert!((duration_sim(269, 279) - (1.0 - 10.0 / 30.0)).abs() < 1e-6);
        assert!(
            (duration_sim(269, 284) - 0.5).abs() < 1e-6,
            "Δ=15s 恰为 0.5"
        );
        assert_eq!(duration_sim(269, 299), 0.0, "Δ=30s 归零");
        assert_eq!(duration_sim(269, 400), 0.0, "Δ>30s 保持 0");
    }

    /// §7.3 默认权重合计 1.0，与界面 breakdown 展示一致；§7.4 规则 2 的整专辑
    /// 轨号 0.25 未启用（见 `docs/04-matching.md`），默认 track 必须保持 0.10。
    #[test]
    fn default_weights_match_documented_table() {
        let w = Weights::default();
        let expected = Weights {
            title: 0.32,
            artist: 0.18,
            album: 0.14,
            duration: 0.16,
            track: 0.10,
            trust: 0.06,
            year: 0.04,
        };
        assert_eq!(w, expected);
        let sum = w.title + w.artist + w.album + w.duration + w.track + w.trust + w.year;
        assert!((sum - 1.0).abs() < 1e-6, "默认权重合计应为 1.0：{sum}");
        assert_eq!(
            w.track, 0.10,
            "整专辑轨号权重 0.25 未启用，默认 track 固定 0.10"
        );
    }

    /// §7.4 规则 3：两侧都是合辑时比较 track artist；都缺 track artist 才按未知。
    #[test]
    fn variety_artist_both_sides_compare_track_artists() {
        let mut a = local();
        a.album_artist = Some("群星".into());
        a.artist = Some("歌手甲".into());
        let mut b = local();
        b.album_artist = Some("Various Artists".into());
        b.artist = Some("歌手甲".into());
        let same = score(&a, &b, &Weights::default());
        assert!(same.known[1], "两侧 VA 且有 track artist 应可比较");
        assert_eq!(same.artist, 1.0);

        b.artist = Some("歌手乙".into());
        let diff = score(&a, &b, &Weights::default());
        assert!(diff.known[1], "track artist 不同属于已知的「不像」");
        assert!(
            diff.artist < 1.0,
            "track artist 不同应扣分：{}",
            diff.artist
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
            title: Some("晚风".into()),
            artist: None,
            album: None,
            duration_sec: 0,
            track_no: None,
            year: None,
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        };
        let cand = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 0.9,
            album_artist: None,
            disc_no: None,
        };
        let w = Weights::default();
        let (total, b) = crate::recognize::score_pair(&local, &cand, &w);
        let sum: f32 = b.weighted(&w).iter().map(|(_, v)| *v).sum();
        assert!((sum - total).abs() < 1e-4, "sum={sum} total={total}");
        assert_eq!(b.known, [true, false, false, false, false, true, false]);
    }

    #[test]
    fn marker_only_titles_with_equal_markers_score_one() {
        // 回归（issue #181 / F-16-15）：标题只剩录音版本标记时，去掉标记后的
        // 基准为空；两侧标记集合相同就是同一个标题，不能因为基准为空判 0 分。
        let cases = [
            ("Live", "Live", 1.0),
            ("Remastered", "Remastered", 1.0),
            ("Demo", "Demo", 1.0),
            // 不同标记仍是不同标题；一侧有标记仍是 spec §6 的 0.5。
            ("Live", "Demo", 0.0),
            ("晚风", "晚风 Live", 0.5),
        ];
        for (a, b, expected) in cases {
            assert_eq!(
                similarity(a, b),
                expected,
                "similarity({a:?}, {b:?}) 应为 {expected}"
            );
        }
    }
}
