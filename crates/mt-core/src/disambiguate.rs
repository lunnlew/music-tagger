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

/// 归一化会丢掉空格/标点，词边界必须在归一化之前取：先按原串切词，
/// 再把每个词的起止位置映射到归一化串的字符坐标上。复用 `search::normalized`
/// 逐词归一化，保证与打分链路同一口径；`len` 是该片段归一化后的字符数。
fn word_edges(seg: &str, len: usize) -> (Vec<bool>, Vec<bool>) {
    let mut left = vec![false; len + 1];
    let mut right = vec![false; len + 1];
    let mut off = 0usize;
    for word in seg.split(|c: char| !c.is_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        let n = crate::search::normalized(word).chars().count();
        if n > 0 && off + n <= len {
            left[off] = true;
            right[off + n] = true;
        }
        off += n;
    }
    (left, right)
}

/// 别名 `alias` 在归一化串的 `start` 处是否命中，且左右都落在词/片段边界。
/// `left`/`right` 是原串切词得到的边界；`Discovery`/`Olive`/`Edition` 这类
/// 词内子串两侧没有边界，不能当版本标记。跨括号连写的多词别名靠片段拼接
/// 后的边界连起来，不受影响。
fn alias_at(chars: &[char], start: usize, alias: &[char], left: bool, right: bool) -> bool {
    let end = start + alias.len();
    if end > chars.len() || !chars[start..end].iter().eq(alias.iter()) {
        return false;
    }
    // 兜底：CJK/数字天然是边界，ASCII 字母说明仍在同一个词里。
    let left_ok = left || (start > 0 && !chars[start - 1].is_ascii_alphabetic());
    let right_ok = right || end == chars.len() || !chars[end].is_ascii_alphabetic();
    left_ok && right_ok
}

/// 归一化片段里是否含版本标记（连写形式，覆盖跨括号别名）。
/// `raw` 是归一化前的原片段，词边界只能从它身上取。
fn segment_has_marker(raw: &str) -> bool {
    let chars: Vec<char> = crate::search::normalized(raw).chars().collect();
    let (left, right) = word_edges(raw, chars.len());
    MARKERS.iter().any(|(alias, _)| {
        let alias: Vec<char> = alias.chars().collect();
        // 片段起点是边界：`晴天 (Remastered 2011)` 里标记段的 remastered
        // 从片段起点开始，年份才应被剥掉。
        (0..chars.len()).any(|i| {
            i + alias.len() <= chars.len()
                && alias_at(&chars, i, &alias, left[i], right[i + alias.len()])
        })
    })
}

/// 圈定可剥版本年份的**出现位置**（坐标系为归一化片段拼接后的整串）：
/// 与标记同段的年份，或紧邻标记段的纯年份段。标题段里的年份不在其中。
/// `normalized` 丢掉括号，必须回到 `split_by_parens` 的原始分段边界判断。
fn version_year_ranges(raw_segs: &[&str], segs: &[String]) -> Vec<(usize, usize)> {
    let has_marker: Vec<bool> = raw_segs.iter().map(|seg| segment_has_marker(seg)).collect();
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
    let raw_segs = split_by_parens(s);
    let segs: Vec<String> = raw_segs
        .iter()
        .map(|seg| crate::search::normalized(seg))
        .collect();
    let whole: String = segs.concat();
    let year_ranges = version_year_ranges(&raw_segs, &segs);

    // 在整串上按 MARKERS 顺序逐字符剥离别名：跨括号的 `(Radio) (Edit)` /
    // `(Deluxe) (Edition)` 会先连写成多词别名（R55-2）。同一次扫描只按位置剥年份，
    // 同值的标题年份不会被误剥。
    let aliases: Vec<(Vec<char>, &str)> = MARKERS
        .iter()
        .map(|(alias, canonical)| (alias.chars().collect(), *canonical))
        .collect();
    let chars: Vec<char> = whole.chars().collect();
    // 归一化前的词/片段边界映射到拼接整串的字符坐标：跨括号别名靠片段边界
    // 连起来，段内空格（abbey road remastered）也仍是合法边界。
    let mut left_edge = vec![false; chars.len() + 1];
    let mut right_edge = vec![false; chars.len() + 1];
    let mut off = 0usize;
    for (raw, norm) in raw_segs.iter().zip(&segs) {
        let n = norm.chars().count();
        let (l, r) = word_edges(raw, n);
        for k in 0..=n {
            if l[k] {
                left_edge[off + k] = true;
            }
            if r[k] {
                right_edge[off + k] = true;
            }
        }
        off += n;
    }
    // 整串起点刻意不算左边界：整条标题就是 "Cover"/"Live" 时，那是标题本身，
    // 不是给某个标题加的版本标记（否则 Cover vs Cover Me 会被压成 0 分）。
    left_edge[0] = false;
    let mut base = String::with_capacity(whole.len());
    let mut marks = BTreeSet::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((len, canonical)) = aliases.iter().find_map(|(alias, canonical)| {
            (chars.len() - i >= alias.len()
                && alias_at(&chars, i, alias, left_edge[i], right_edge[i + alias.len()]))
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

    #[test]
    fn cover_vs_cover_me_keeps_title_similarity() {
        // 回归 #275：标题 Cover 与 Cover Me 不应因误判的版本标记掉到 0.0。
        let sim = crate::score::similarity("Cover", "Cover Me");
        assert!(
            sim >= 0.8,
            "Cover vs Cover Me 不应被误判的版本标记压低，实际 {sim}"
        );
    }

    #[test]
    fn discovery_is_not_a_cover_version() {
        // 回归 #275：别名裸子串匹配会把 Discovery 里的 "cover" 当版本标记。
        let (base, marks) = version_markers("Discovery");
        assert!(
            !marks.contains("cover"),
            "Discovery 不应含 cover 版本标记，实际 {marks:?}（base={base:?}）"
        );
        assert_eq!(
            crate::normalized(&base),
            "discovery",
            "Discovery 的基准标题不应被拆成 dis y"
        );
    }

    #[test]
    fn embedded_aliases_in_words_are_not_version_markers() {
        // 同一类词边界问题：Olive 里的 live、Edition 里的 edit 都不是版本标记。
        for title in ["Olive", "Edition"] {
            let (base, marks) = version_markers(title);
            assert!(
                marks.is_empty(),
                "{title} 不应产生版本标记，实际 {marks:?}（base={base:?}）"
            );
            assert_eq!(
                crate::normalized(&base),
                crate::normalized(title),
                "{title} 的基准标题不应被拆开"
            );
        }
    }

    #[test]
    fn boundary_fix_keeps_normal_version_aliases() {
        // 守门：加词边界后正常版本标记仍须识别，不得误伤既有用例。
        let (base, marks) = version_markers("晴天 (Deluxe Edition)");
        assert_eq!(marks, BTreeSet::from(["deluxe".to_string()]));
        assert_eq!(crate::normalized(&base), "晴天");
        assert_eq!(
            crate::score::similarity("晴天 (Deluxe Edition)", "晴天 (Deluxe)"),
            1.0,
            "Deluxe Edition 仍应与 Deluxe 同分"
        );
        // 归一化前的段内空格也是合法词边界（归一化后只剩 abbeyroadremastered）。
        assert_eq!(
            crate::score::similarity("abbey road remastered", "abbey road (Remastered)"),
            1.0,
            "裸段里的 remastered 仍应识别为版本标记"
        );
    }
}
