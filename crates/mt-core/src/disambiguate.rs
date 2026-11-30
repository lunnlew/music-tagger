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

/// 归一化片段里的 4 位年份，返回 `(字符起始位置, 长度)`。
/// 位置是必要的：同值的标题年份与版本年份不能按「值」一起剥掉。
fn year_runs(seg: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = seg.chars().collect();
    let mut runs = Vec::new();
    let mut i = 0;
    while i + 4 <= chars.len() {
        if chars[i..i + 4].iter().all(|c| c.is_ascii_digit()) {
            runs.push((i, 4));
            i += 4;
        } else {
            i += 1;
        }
    }
    runs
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

/// 圈定可剥版本年份的**出现位置**（坐标系为归一化片段拼接后的整串）：
/// 与标记同段的年份，或紧邻标记段的纯年份段。标题段里的年份不在其中。
/// `normalized` 丢掉括号，必须回到 `split_by_parens` 的原始分段边界判断。
fn version_year_ranges(segs: &[String]) -> Vec<(usize, usize)> {
    let has_marker: Vec<bool> = segs.iter().map(|seg| segment_has_marker(seg)).collect();
    let mut ranges = Vec::new();
    let mut offset = 0usize;
    for (i, seg) in segs.iter().enumerate() {
        let year_only = seg.chars().count() == 4 && seg.chars().all(|c| c.is_ascii_digit());
        // 相邻括号之间可能夹一个纯空白段，跳过后才是真正的「紧邻标记段」。
        let prev = (0..i).rev().find(|&j| !segs[j].is_empty());
        let next = (i + 1..segs.len()).find(|&j| !segs[j].is_empty());
        let neighbor_has_marker =
            prev.is_some_and(|j| has_marker[j]) || next.is_some_and(|j| has_marker[j]);
        if has_marker[i] || (year_only && neighbor_has_marker) {
            for (start, len) in year_runs(seg) {
                ranges.push((offset + start, len));
            }
        }
        offset += seg.chars().count();
    }
    ranges
}

/// 从标题中提取录音版本标记，返回「去掉标记的基准标题」与规范化标记集合。
///
/// 例：`晴天 (Live) (Remastered)` → `("晴天", {"live","remaster"})`。
/// 输入字符串本身不被修改。
pub fn version_markers(s: &str) -> (String, BTreeSet<String>) {
    // 归一化会丢掉括号，先按原始分段边界圈定版本年份的出现位置（R55-1）。
    let segs: Vec<String> = split_by_parens(s)
        .into_iter()
        .map(crate::search::normalized)
        .collect();
    let whole: String = segs.concat();
    let year_ranges = version_year_ranges(&segs);

    // 在整串上按 MARKERS 顺序逐字符剥离别名：跨括号的 `(Radio) (Edit)` /
    // `(Deluxe) (Edition)` 会先连写成多词别名（R55-2）。同一次扫描只按位置剥年份，
    // 同值的标题年份不会被误剥。
    let aliases: Vec<(Vec<char>, &str)> = MARKERS
        .iter()
        .map(|(alias, canonical)| (alias.chars().collect(), *canonical))
        .collect();
    let chars: Vec<char> = whole.chars().collect();
    let mut base = String::with_capacity(whole.len());
    let mut marks = BTreeSet::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((len, canonical)) = aliases.iter().find_map(|(alias, canonical)| {
            (chars.len() - i >= alias.len() && chars[i..i + alias.len()].iter().eq(alias.iter()))
                .then_some((alias.len(), *canonical))
        }) {
            marks.insert(canonical.to_string());
            base.push(' ');
            i += len;
        } else if year_ranges
            .iter()
            .any(|&(start, len)| start == i && len == 4)
        {
            base.push(' ');
            i += 4;
        } else {
            base.push(chars[i]);
            i += 1;
        }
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
    fn title_years_survive_when_version_year_is_present() {
        // 标题年份与版本年份同值时，只能剥版本年份那一段，不能按「年份值」全局剥。
        let a = "Song 2011 (Remastered 2011)";
        let b = "Song 2010 (Remastered 2010)";
        let (ba, ma) = version_markers(a);
        let (bb, mb) = version_markers(b);
        assert_eq!(ma, mb, "两侧版本标记应相同");
        assert!(ba.contains("2011"), "标题年份 2011 不应被剥掉: {ba}");
        assert!(bb.contains("2010"), "标题年份 2010 不应被剥掉: {bb}");
        assert!(
            crate::score::similarity(a, b) < 1.0,
            "标题年份是区分信息，即使同段存在版本年份也不能同分"
        );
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
