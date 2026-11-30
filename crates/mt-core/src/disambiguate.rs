//! 消歧用的纯函数：录音版本标记与艺术家集合。
//!
//! 只用于**比较**，绝不改写原始标签值。提取结果进入统一打分，
//! 自动刮削与手动匹配因此得到同一结论。

use std::collections::BTreeSet;

// 长别名在前，避免 "remaster" 先把 "remastered" 的尾巴留下。
const MARKERS: &[(&str, &str)] = &[
    ("remastered", "remaster"),
    ("remaster", "remaster"),
    ("重制版", "remaster"),
    ("重制", "remaster"),
    // 多词别名必须是「已归一化」形式（normalized 会去空格/标点）：
    // "deluxe edition" 若不写成 "deluxeedition"，归一化后永远匹配不上，
    // 反而被后续的短别名 "deluxe" + "edit" 拆开，制造虚假版本差异。
    ("deluxeedition", "deluxe"),
    ("deluxe", "deluxe"),
    ("豪华版", "deluxe"),
    ("expanded", "expanded"),
    ("扩充版", "expanded"),
    ("extended", "extended"),
    ("cover", "cover"),
    ("翻唱", "cover"),
    ("mono", "mono"),
    ("stereo", "stereo"),
    ("radioedit", "edit"),
    ("edit", "edit"),
    ("session", "session"),
    ("现场版", "live"),
    ("演唱会", "live"),
    ("现场", "live"),
    ("concert", "live"),
    ("live", "live"),
    ("acoustic", "acoustic"),
    ("不插电", "acoustic"),
    ("instrumental", "instrumental"),
    ("纯音乐", "instrumental"),
    ("伴奏", "instrumental"),
    ("karaoke", "karaoke"),
    ("卡拉ok", "karaoke"),
    ("demo", "demo"),
    ("样带", "demo"),
];

fn strip_alias(base: &mut String, alias: &str) -> bool {
    let mut found = false;
    let mut from = 0usize;
    while let Some(pos) = base[from..].find(alias) {
        let start = from + pos;
        let end = start + alias.len();
        // 输入已经 normalized（无空格/标点），标记会连在一起；按子串匹配即可。
        base.replace_range(start..end, " ");
        found = true;
        // 替换成一个空格，索引要按新长度推进，不能用原来的 end。
        from = start + 1;
    }
    found
}

/// `(Remastered 2011)` 与 `(Remastered)` 应视为同一录音版本：年份只用于比较。
/// `allowed` 只含「版本年份」；标题段里的年份不在其中，必须保留。
fn strip_years(base: &mut String, allowed: &BTreeSet<String>) {
    let chars: Vec<char> = base.chars().collect();
    let mut out = String::with_capacity(base.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 4 <= chars.len()
            && chars[i..i + 4].iter().all(|c| c.is_ascii_digit())
            && allowed.contains(&chars[i..i + 4].iter().copied().collect::<String>())
        {
            out.push(' ');
            i += 4;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    *base = out;
}

/// 按括号把输入切成片段：`Song 1999 (Remastered)` 的 1999 与标记分属不同片段，
/// 因此不会被当成版本年份剥掉；`(Remastered 2011)` 的年份则与标记同段。
/// 归一化会丢掉括号，必须在归一化之前保留这层边界。
fn split_by_parens(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' | '（' => {
                if depth == 0 {
                    if start < i {
                        parts.push(&s[start..i]);
                    }
                    start = i + c.len_utf8();
                }
                depth += 1;
            }
            ')' | '）' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    parts.push(&s[start..i]);
                    start = i + c.len_utf8();
                }
            }
            _ => {}
        }
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

/// 归一化片段里是否含版本标记（连写形式，覆盖跨括号别名）。
fn segment_has_marker(seg: &str) -> bool {
    MARKERS.iter().any(|(alias, _)| seg.contains(*alias))
}

/// 收集归一化片段里的所有 4 位年份。
fn collect_years(norm: &str, years: &mut BTreeSet<String>) {
    let chars: Vec<char> = norm.chars().collect();
    let mut i = 0;
    while i + 4 <= chars.len() {
        if chars[i..i + 4].iter().all(|c| c.is_ascii_digit()) {
            years.insert(chars[i..i + 4].iter().copied().collect());
            i += 4;
        } else {
            i += 1;
        }
    }
}

/// 圈定可剥的「版本年份」：与标记同段的年份，以及紧邻标记段的纯年份段。
/// `normalized` 丢掉括号，因此必须回到 `split_by_parens` 的原始边界判断；
/// 标题段里的年份（如 `Song 1999 (Remastered)` 的 1999）不是版本年份。
fn version_years(s: &str) -> BTreeSet<String> {
    // 归一化后丢掉纯空白段（相邻括号之间的空格），否则 `(Remastered) (2011)`
    // 的年份段会被空白段隔开，认不出紧邻的标记段。
    let parts: Vec<String> = split_by_parens(s)
        .into_iter()
        .map(crate::search::normalized)
        .filter(|seg| !seg.is_empty())
        .collect();
    let mut years = BTreeSet::new();
    for (i, seg) in parts.iter().enumerate() {
        let has_marker = segment_has_marker(seg);
        let year_only = seg.len() == 4 && seg.chars().all(|c| c.is_ascii_digit());
        let neighbor_has_marker = (i > 0 && segment_has_marker(&parts[i - 1]))
            || (i + 1 < parts.len() && segment_has_marker(&parts[i + 1]));
        if has_marker || (year_only && neighbor_has_marker) {
            collect_years(seg, &mut years);
        }
    }
    years
}

/// 从标题中提取录音版本标记，返回「去掉标记的基准标题」与规范化标记集合。
///
/// 例：`晴天 (Live) (Remastered)` → `("晴天", {"live","remaster"})`。
/// 输入字符串本身不被修改。
pub fn version_markers(s: &str) -> (String, BTreeSet<String>) {
    // 先在整串归一化文本上识别/剥离别名：括号被 normalized 去掉后，
    // `(Radio) (Edit)` / `(Deluxe) (Edition)` 会连写成 MARKERS 里的多词别名（R55-2）。
    let mut base = crate::search::normalized(s);
    let mut marks = BTreeSet::new();
    for (alias, canonical) in MARKERS {
        if strip_alias(&mut base, alias) {
            marks.insert((*canonical).to_string());
        }
    }
    // 只有存在版本标记时才可能有版本年份；具体哪些年份可剥由原始分段决定（R55-1）。
    if !marks.is_empty() {
        strip_years(&mut base, &version_years(s));
    }
    (base, marks)
}

/// 供打分把 VA/群星的艺术家维度标成 unknown，而不是拿单人艺术家硬比。
pub fn is_variety_artist(s: &str) -> bool {
    is_variety(&artist_set(s))
}

fn is_variety(set: &BTreeSet<String>) -> bool {
    set.iter().any(|a| {
        matches!(
            a.as_str(),
            "va" | "various" | "variousartists" | "群星" | "合辑" | "多种艺术家"
        )
    })
}

/// 把「甲 feat. 乙 / 甲;乙 / 甲、乙」拆成规范化艺术家集合。
pub fn artist_set(s: &str) -> BTreeSet<String> {
    let mut lower = s.to_lowercase();
    for (from, to) in [
        ("featuring", " & "),
        ("feat.", " & "),
        ("feat ", " & "),
        ("ft.", " & "),
        (" with ", " & "),
        ("与", " & "),
        ("和", " & "),
    ] {
        lower = lower.replace(from, to);
    }
    lower
        .split(['&', ';', '；', '/', '、', ',', '，', '|'])
        .map(crate::search::normalized)
        .filter(|t| !t.is_empty())
        .collect()
}

/// 艺术家集合相似度。
///
/// - 完全相同 → 1.0；
/// - 本地是候选的子集（候选多了合作歌手）→ 0.9：不算误杀；
/// - 候选是本地的子集（合作歌手被抹掉）→ 0.7：要罚但不能直接否掉；
/// - 部分重叠 → Jaccard；
/// - VA/群星/合辑 → 0.5 中性：不能拿单人艺术家去比。
pub fn artist_set_similarity(a: &str, b: &str) -> f32 {
    let sa = artist_set(a);
    let sb = artist_set(b);
    if sa.is_empty() || sb.is_empty() {
        return 0.5;
    }
    if sa == sb {
        return 1.0;
    }
    if is_variety(&sa) || is_variety(&sb) {
        return 0.5;
    }
    if sa.is_subset(&sb) {
        return 0.9;
    }
    if sb.is_subset(&sa) {
        return 0.7;
    }
    // 括号里的别名：`周杰伦 (Jay Chou)` 整串包含中文名，仍是同一人。
    let (na, nb) = (crate::search::normalized(a), crate::search::normalized(b));
    if na.contains(&nb) || nb.contains(&na) {
        return 0.9;
    }
    let inter = sa.intersection(&sb).count() as f32;
    let union = sa.union(&sb).count() as f32;
    (inter / union).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_marker_table() {
        let cases = [
            ("晴天", "晴天", 1.0),
            ("晴天 (Live)", "晴天 LIVE", 1.0),
            ("晴天 (Remastered)", "晴天 重制版", 1.0),
            ("晴天 (Deluxe)", "晴天 豪华版", 1.0),
            ("晴天 (Remastered 2011)", "晴天 (Remastered)", 1.0),
        ];
        for (a, b, expected) in cases {
            let (ba, ma) = version_markers(a);
            let (bb, mb) = version_markers(b);
            assert_eq!(ma, mb, "{a} vs {b} 标记应相同");
            assert_eq!(
                crate::score::similarity(&ba, &bb),
                expected,
                "{a} vs {b} 基准标题应一致"
            );
        }
        let (base, marks) = version_markers("晴天 (Live) (Remastered)");
        assert!(marks.contains("live") && marks.contains("remaster"));
        assert!(crate::normalized(&base).starts_with('晴'));
    }

    #[test]
    fn multiword_version_aliases_survive_normalization() {
        // "Deluxe Edition"/"Radio Edit" 含空格；输入先被 normalized 去空格后，
        // 必须仍按整词命中，不能被拆成 deluxe + edit 制造虚假版本差异。
        let (base_a, marks_a) = version_markers("晴天 (Deluxe Edition)");
        let (base_b, marks_b) = version_markers("晴天 (Deluxe)");
        assert_eq!(
            marks_a, marks_b,
            "Deluxe Edition 与 Deluxe 应是同一版本标记"
        );
        assert_eq!(marks_a, BTreeSet::from(["deluxe".to_string()]));

        let (base_radio, marks_radio) = version_markers("晴天 (Radio Edit)");
        let (base_edit, marks_edit) = version_markers("晴天 (Edit)");
        assert_eq!(
            marks_radio, marks_edit,
            "Radio Edit 与 Edit 应是同一版本标记"
        );
        assert_eq!(marks_radio, BTreeSet::from(["edit".to_string()]));
        assert_eq!(
            crate::score::similarity(&base_radio, &base_edit),
            1.0,
            "Radio Edit 不应在基准标题里留下 radio 尾巴"
        );

        assert_eq!(
            crate::score::similarity(&base_a, &base_b),
            1.0,
            "同一版本标记的标题不应被虚假标记差异打折扣"
        );
    }

    #[test]
    fn version_year_strip_is_limited_to_marker_adjacent_years() {
        // 标题自身的年份不是「版本年份」：即使存在版本标记也不能剥掉，
        // 否则 Song 1999/2000 等同名不同发行年份会归约成同一基准、相似度 1.0。
        let distinct = [
            ("Song 1999 (Remastered)", "Song 2000 (Remastered)"),
            ("Song 1999 (Live)", "Song 2000 (Live)"),
            ("Blade Runner 2049 (Live)", "Blade Runner 2048 (Live)"),
        ];
        for (a, b) in distinct {
            let (ba, ma) = version_markers(a);
            let (bb, mb) = version_markers(b);
            assert_eq!(ma, mb, "{a} vs {b} 版本标记应相同");
            assert_ne!(ba, bb, "{a} vs {b} 的标题年份不应被剥掉");
            assert!(
                crate::score::similarity(a, b) < 1.0,
                "{a} vs {b} 不应同分：标题年份是区分信息"
            );
        }

        // 同一括号内、紧邻版本标记的年份仍应剥掉。
        assert_eq!(
            crate::score::similarity("晴天 (Remastered 2011)", "晴天 (Remastered)"),
            1.0,
            "紧邻标记的年份仍应被剥掉"
        );
    }

    #[test]
    fn cross_segment_version_year_is_stripped() {
        // PR #186 把年份剥离限制到「与标记同段」后，标记在裸段、年份在括号段
        // 的同一录音被误判成不同版本（R55-1）。
        for variant in ["晴天 Remastered (2011)", "晴天 (Remastered) (2011)"] {
            assert_eq!(
                crate::score::similarity(variant, "晴天 (Remastered)"),
                1.0,
                "{variant} 应与 晴天 (Remastered) 是同一录音版本"
            );
        }

        // 标题自身的年份仍不能被跨段标记连带剥掉。
        assert!(
            crate::score::similarity("Song 1999 (Remastered)", "Song 2000 (Remastered)") < 1.0,
            "标题年份是区分信息，跨段剥离不得吃掉它"
        );
    }

    #[test]
    fn cross_segment_multiword_aliases_normalize_joined() {
        // MARKERS 里的多词别名是归一化后的连写形式；跨括号片段也必须先拼回
        // 整串再识别，否则 Radio/Edit、Deluxe/Edition 会漏判（R55-2）。
        for a in ["晴天 (Radio) (Edit)", "晴天 (Radio Edit)"] {
            assert_eq!(
                version_markers(a).1,
                BTreeSet::from(["edit".to_string()]),
                "{a} 应识别为单一 edit 标记"
            );
            assert_eq!(
                crate::score::similarity(a, "晴天 (Edit)"),
                1.0,
                "{a} 应与 晴天 (Edit) 同分"
            );
        }
        for a in ["晴天 (Deluxe) (Edition)", "晴天 (Deluxe Edition)"] {
            assert_eq!(
                version_markers(a).1,
                BTreeSet::from(["deluxe".to_string()]),
                "{a} 应识别为单一 deluxe 标记"
            );
            assert_eq!(
                crate::score::similarity(a, "晴天 (Deluxe)"),
                1.0,
                "{a} 应与 晴天 (Deluxe) 同分"
            );
        }
    }

    #[test]
    fn artist_set_table() {
        let cases = [
            ("周杰伦", "周杰伦", 1.0),
            ("周杰伦", "周杰倫", 1.0),
            ("周杰伦 & 费玉清", "费玉清 & 周杰伦", 1.0),
            ("周杰伦", "周杰伦 & 费玉清", 0.9),
            ("周杰伦 & 费玉清", "周杰伦", 0.7),
            ("Various Artists", "周杰伦", 0.5),
            ("群星", "张学友", 0.5),
            ("周杰伦", "林俊杰", 0.0),
        ];
        for (a, b, expected) in cases {
            assert_eq!(
                artist_set_similarity(a, b),
                expected,
                "{a} vs {b} 艺术家集合判定"
            );
        }
    }

    #[test]
    fn feat_is_artist_not_version_marker() {
        let (base, marks) = version_markers("晴天 feat. 周杰伦");
        assert!(marks.is_empty(), "feat. 不是录音版本标记");
        assert!(crate::normalized(&base).contains("晴天"));
        let set = artist_set("晴天 feat. 周杰伦");
        assert!(set.iter().any(|a| a == "晴天"));
        assert!(set.iter().any(|a| a == "周杰伦"));
    }
}
