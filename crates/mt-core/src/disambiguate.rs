//! 消歧用的纯函数：录音版本标记与艺术家集合。
//!
//! 只用于**比较**，绝不改写原始标签值。提取结果进入统一打分，
//! 自动刮削与手动匹配因此得到同一结论。
//!
//! 库代码**绝不在用户数据上 panic**：归一化依赖的第三方 t2s 词典若破坏
//! 「逐词归一化等长」前提，这里只 `warn` + 降级（见 `word_edges`）；
//! 前提本身由测试钉在真值来源上（评审 R297-M1）。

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
///
/// 长度前提（评审 R278-L2）：逐词归一化长度之和必须等于整段归一化长度。
/// 前提是否成立取决于第三方 t2s 词典（ferrous-opencc，短语等长、不跨词
/// 边界）—— 它不在本库的控制范围内，但输入却是用户标题（任意用户数据都会
/// 走到这里，评审 R297-M1）。因此前提不成立时**不在运行时断言**：
/// `word_edges_with` 已显式降级（不返回错位坐标），这里只补一条 `warn`
/// 说明降级发生了；前提本身由测试钉在真值来源上
/// （`opencc_ts_phrases_keep_word_boundaries_and_length` 与 BMP 扫描）。
/// 库代码绝不在用户数据上 panic —— debug 构建也一样。
fn word_edges(seg: &str, len: usize) -> (Vec<bool>, Vec<bool>) {
    let (left, right, off) = word_edges_with(seg, len, word_normalized_len);
    if off != len {
        // 前提被破坏只可能来自第三方词典（升级引入跨词/变长短语）或归一化
        // 规则变更。不记录 `seg` 本身：它来自用户标签，日志不落用户数据。
        tracing::warn!(
            off,
            len,
            "逐词归一化长度之和({off}) != 整段归一化长度({len})：t2s 长度前提被破坏，词边界已降级"
        );
    }
    (left, right)
}

/// 逐词归一化长度（生产口径：`search::normalized`）。
fn word_normalized_len(word: &str) -> usize {
    crate::search::normalized(word).chars().count()
}

/// 词边界映射 + 长度前提检查 + 显式降级。
///
/// 前提（评审 R278-L2）：`search::normalized` 先做繁→简（OpenCC t2s，整串级
/// 短语词典）再逐字符保留字母数字/汉字并小写。「逐词归一化长度之和」等于
/// 「整段归一化长度」需要同时满足两条：
/// 1. 归一化**可按词分解**：t2s 规则等长且不跨词边界（当前规则集成立）；
/// 2. 切词规则与归一化的「保留字符」规则**同一套**（`search::is_normalized_char`）——
///    否则 CJK 区间里 `is_cjk` 但非 `is_alphanumeric` 的 40 个未分配码位
///    （U+FA6E、U+FA6F、U+FADA–U+FAFF）会被归一化保留、却被切词当成分隔符，
///    前提当场失效（评审 H1）。
///
/// 前提任一条不成立时，逐词坐标就会与真实坐标错位；旧实现在越界后会
/// **静默丢弃**该词之后的全部边界，别名检测随之失准。因此本函数在前提不成立时
/// **不返回逐词坐标**，而是降级为 `degraded_edges`：边界全部作废，别名判定只剩
/// `alias_at` 自己的 ASCII 兜底规则。
///
/// `word_len` 是逐词长度的取数函数：生产用 `word_normalized_len`，测试用它
/// 注入不等长的归一化。第三个返回值是逐词长度之和（等于 `len` 才算前提成立）。
fn word_edges_with<F: Fn(&str) -> usize>(
    seg: &str,
    len: usize,
    word_len: F,
) -> (Vec<bool>, Vec<bool>, usize) {
    let (left, right, off) = map_word_edges(seg, len, word_len);
    if off != len {
        // 前提不成立：逐词坐标不可信 → 显式降级，不静默错位。
        let (l, r) = degraded_edges(len);
        return (l, r, off);
    }
    (left, right, off)
}

/// 逐词坐标映射（前提成立时使用）。第三个返回值是逐词长度之和。
///
/// 切词规则必须与归一化的「保留字符」规则一致（`search::is_normalized_char`）：
/// 归一化保留的字符（含 CJK 区间里未分配但 `is_cjk` 的码位）必须留在词内，
/// 否则逐词长度之和会与整段长度不等，坐标错位。
fn map_word_edges<F: Fn(&str) -> usize>(
    seg: &str,
    len: usize,
    word_len: F,
) -> (Vec<bool>, Vec<bool>, usize) {
    let mut left = vec![false; len + 1];
    let mut right = vec![false; len + 1];
    let mut off = 0usize;
    for word in seg.split(|c: char| !crate::search::is_normalized_char(c)) {
        if word.is_empty() {
            continue;
        }
        let n = word_len(word);
        if n > 0 && off + n <= len {
            left[off] = true;
            right[off + n] = true;
        }
        off += n;
    }
    (left, right, off)
}

/// 降级边界：全部作废。于是 `alias_at` 只剩它自己的 ASCII 兜底规则
/// （左右相邻字符不是 ASCII 字母即算边界），不会用错位坐标判版本标记。
///
/// 降级态的两条事实（评审 L2）：
/// 1. `alias_at` 的 ASCII 兜底要求 `start > 0`，因此**位于片段第 0 个字符的
///    标记在降级态下不被识别**——而这恰是 `Remastered 2011`、`現場版` 这类
///    最常见的标记位置。
/// 2. 后果链：`segment_has_marker` 由 true 翻 false → `version_year_ranges`
///    不再剥版本年份 → 基准标题保留年份 → 相似度下降。方向是**保守**的
///    （宁可漏配不错配）。
///
/// 降级态并不等价于「#278 之前的行为」：那时是词边界完全不存在、裸子串即可
/// 命中别名，与这里的「边界全部作废 + 只留 ASCII 兜底」不是一回事。
fn degraded_edges(len: usize) -> (Vec<bool>, Vec<bool>) {
    (vec![false; len + 1], vec![false; len + 1])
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
        // 片段起点是边界：`晚风 (Remastered 2011)` 里标记段的 remastered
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
/// 例：`晚风 (Live) (Remastered)` → `("晚风", {"live","remaster"})`。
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
    // 连起来，段内空格（willow lane remastered）也仍是合法边界。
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
    // 括号里的别名：`陆云舟 (Lu Yunzhou)` 整串包含中文名，仍是同一人。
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
            ("晚风", "晚风", 1.0),
            ("晚风 (Live)", "晚风 LIVE", 1.0),
            ("晚风 (Remastered)", "晚风 重制版", 1.0),
            ("晚风 (Deluxe)", "晚风 豪华版", 1.0),
            ("晚风 (Remastered 2011)", "晚风 (Remastered)", 1.0),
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
        let (base, marks) = version_markers("晚风 (Live) (Remastered)");
        assert!(marks.contains("live") && marks.contains("remaster"));
        assert!(crate::normalized(&base).starts_with('晚'));
    }

    #[test]
    fn multiword_version_aliases_survive_normalization() {
        // "Deluxe Edition"/"Radio Edit" 含空格；输入先被 normalized 去空格后，
        // 必须仍按整词命中，不能被拆成 deluxe + edit 制造虚假版本差异。
        let (base_a, marks_a) = version_markers("晚风 (Deluxe Edition)");
        let (base_b, marks_b) = version_markers("晚风 (Deluxe)");
        assert_eq!(
            marks_a, marks_b,
            "Deluxe Edition 与 Deluxe 应是同一版本标记"
        );
        assert_eq!(marks_a, BTreeSet::from(["deluxe".to_string()]));

        let (base_radio, marks_radio) = version_markers("晚风 (Radio Edit)");
        let (base_edit, marks_edit) = version_markers("晚风 (Edit)");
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
            crate::score::similarity("晚风 (Remastered 2011)", "晚风 (Remastered)"),
            1.0,
            "紧邻标记的年份仍应被剥掉"
        );
    }

    #[test]
    fn cross_segment_version_year_is_stripped() {
        // PR #186 把年份剥离限制到「与标记同段」后，标记在裸段、年份在括号段
        // 的同一录音被误判成不同版本（R55-1）。
        for variant in ["晚风 Remastered (2011)", "晚风 (Remastered) (2011)"] {
            assert_eq!(
                crate::score::similarity(variant, "晚风 (Remastered)"),
                1.0,
                "{variant} 应与 晚风 (Remastered) 是同一录音版本"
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
        for a in ["晚风 (Radio) (Edit)", "晚风 (Radio Edit)"] {
            assert_eq!(
                version_markers(a).1,
                BTreeSet::from(["edit".to_string()]),
                "{a} 应识别为单一 edit 标记"
            );
            assert_eq!(
                crate::score::similarity(a, "晚风 (Edit)"),
                1.0,
                "{a} 应与 晚风 (Edit) 同分"
            );
        }
        for a in ["晚风 (Deluxe) (Edition)", "晚风 (Deluxe Edition)"] {
            assert_eq!(
                version_markers(a).1,
                BTreeSet::from(["deluxe".to_string()]),
                "{a} 应识别为单一 deluxe 标记"
            );
            assert_eq!(
                crate::score::similarity(a, "晚风 (Deluxe)"),
                1.0,
                "{a} 应与 晚风 (Deluxe) 同分"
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
            ("陆云舟", "陆云舟", 1.0),
            ("陆云舟", "陸雲舟", 1.0),
            ("陆云舟 & 顾清和", "顾清和 & 陆云舟", 1.0),
            ("陆云舟", "陆云舟 & 顾清和", 0.9),
            ("陆云舟 & 顾清和", "陆云舟", 0.7),
            ("Various Artists", "陆云舟", 0.5),
            ("群星", "陈景明", 0.5),
            ("陆云舟", "沈听澜", 0.0),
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
        let (base, marks) = version_markers("晚风 feat. 陆云舟");
        assert!(marks.is_empty(), "feat. 不是录音版本标记");
        assert!(crate::normalized(&base).contains("晚风"));
        let set = artist_set("晚风 feat. 陆云舟");
        assert!(set.iter().any(|a| a == "晚风"));
        assert!(set.iter().any(|a| a == "陆云舟"));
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
        let (base, marks) = version_markers("晚风 (Deluxe Edition)");
        assert_eq!(marks, BTreeSet::from(["deluxe".to_string()]));
        assert_eq!(crate::normalized(&base), "晚风");
        assert_eq!(
            crate::score::similarity("晚风 (Deluxe Edition)", "晚风 (Deluxe)"),
            1.0,
            "Deluxe Edition 仍应与 Deluxe 同分"
        );
        // 归一化前的段内空格也是合法词边界（归一化后只剩 willowlaneremastered）。
        assert_eq!(
            crate::score::similarity("willow lane remastered", "willow lane (Remastered)"),
            1.0,
            "裸段里的 remastered 仍应识别为版本标记"
        );
    }

    #[test]
    fn word_edges_degrades_instead_of_misaligning_when_lengths_differ() {
        // 评审 R278-L2：`word_edges` 用「逐词归一化长度之和」推断词在归一化串中的
        // 位置，隐含前提「逐词长度之和 == 整段归一化长度」。前提一旦不成立
        // （OpenCC t2s 的短语规则跨词边界或改变字符数、或切词规则与归一化的
        // 「保留字符」规则不是同一套——见评审 H1），逐词坐标就会与真实坐标
        // 错位；旧实现在越界后**静默丢弃**该词之后的全部边界，别名检测随之失准。
        //
        // 这里注入「每个词多 1 个字符」的假归一化，模拟前提不成立。
        let seg = "Live at Wembley";
        let len = crate::search::normalized(seg).chars().count(); // 13
        let (left, right, off) = word_edges_with(seg, len, |w| word_normalized_len(w) + 1);
        assert_ne!(off, len, "注入的归一化应让前提不成立");
        assert!(
            left.iter().all(|b| !b),
            "前提不成立时不得返回逐词坐标（错位坐标会让别名检测失准）"
        );
        assert!(
            right.iter().all(|b| !b),
            "前提不成立时不得返回逐词坐标（错位坐标会让别名检测失准）"
        );
    }

    #[test]
    fn misaligned_word_edges_would_drop_later_boundaries() {
        // 记录「前提不成立」时的具体错位形态（评审 R278-L2 的隐患本身）：
        // 逐词坐标整体偏移，越界那个词的边界被**静默丢弃**。
        let seg = "Live at Wembley";
        let len = crate::search::normalized(seg).chars().count(); // 13
        let (left, right, off) = map_word_edges(seg, len, |w| word_normalized_len(w) + 1);
        assert_eq!(off, 16, "逐词长度之和（注入后）应大于整段长度");
        assert!(left[5], "第 2 个词（at）的左边界被推到 5，真实位置是 4");
        assert!(!right[13], "第 3 个词（Wembley）越界 → 右边界被静默丢弃");
    }

    #[test]
    fn degraded_edges_keep_only_ascii_fallback_boundaries() {
        // 判别部分：多词片段在「错位态」与「降级态」下的输出不同——错位态会留下
        // left[0]/left[5] 这类逐词坐标，降级态一个边界都不留。（单词片段没有
        // 判别力：越界后守卫会跳过它，输出与降级态逐位相同。）
        let seg = "Live at Wembley";
        let len = crate::search::normalized(seg).chars().count(); // 13
        let (left, right, off) = word_edges_with(seg, len, |w| word_normalized_len(w) + 1);
        assert_ne!(off, len, "注入的归一化应让前提不成立");
        assert!(
            !left[0] && !left[5],
            "降级后不得保留任何逐词坐标（错位坐标会让别名检测失准）"
        );
        assert!(
            right.iter().all(|b| !b),
            "降级后不得保留任何逐词坐标（错位坐标会让别名检测失准）"
        );

        // ASCII 兜底语义（独立断言，不作为「降级发生了」的证据）：
        // 降级后别名判定只剩 `alias_at` 的兜底规则，词内子串仍不算标记。
        let seg = "Olive";
        let len = crate::search::normalized(seg).chars().count(); // 5
        let (left, right, off) = word_edges_with(seg, len, |w| word_normalized_len(w) + 1);
        assert_ne!(off, len, "注入的归一化应让前提不成立");
        let chars: Vec<char> = crate::search::normalized(seg).chars().collect();
        let live: Vec<char> = "live".chars().collect();
        assert!(
            !alias_at(&chars, 1, &live, left[1], right[1 + live.len()]),
            "降级后词内子串仍不应算版本标记"
        );
    }

    #[test]
    fn degraded_edges_do_not_recognize_marker_at_segment_start() {
        // 降级态的语义边界（评审 L2）：`alias_at` 的 ASCII 兜底要求 `start > 0`，
        // 因此**片段第 0 个字符的标记在降级态下不被识别**——而这恰是
        // `Remastered 2011`、`現場版` 这类最常见的标记位置。
        // 对照：前提成立时，片段首字符的标记照常识别。
        let seg = "Remastered 2011";
        let len = crate::search::normalized(seg).chars().count(); // 14
        let chars: Vec<char> = crate::search::normalized(seg).chars().collect();
        let alias: Vec<char> = "remastered".chars().collect();

        let (left, right, off) = word_edges_with(seg, len, word_normalized_len);
        assert_eq!(off, len, "前提应成立");
        assert!(
            alias_at(&chars, 0, &alias, left[0], right[alias.len()]),
            "前提成立时片段首字符的标记应被识别"
        );

        let (left, right, off) = word_edges_with(seg, len, |w| word_normalized_len(w) + 1);
        assert_ne!(off, len, "注入的归一化应让前提不成立");
        assert!(
            !alias_at(&chars, 0, &alias, left[0], right[alias.len()]),
            "降级态下片段首字符的标记不被识别"
        );
    }

    #[test]
    fn word_length_premise_holds_for_representative_titles() {
        // 前提（评审 R278-L2）：逐词归一化长度之和 == 整段归一化长度。
        // 成立需要两条：(1) 归一化可按词分解——当前 OpenCC t2s 规则集
        // （TSCharacters/TSPhrases）每个规则的第一个候选值都与源串等长，且规则的
        // key 全是词内字符（不会跨词边界）；(2) 切词规则与归一化的「保留字符」规则
        // 同一套（`search::is_normalized_char`）——CJK 区间里 `is_cjk` 但非
        // `is_alphanumeric` 的 40 个未分配码位若被切词当成分隔符，前提当场失效
        // （评审 H1）。这里把前提钉住：哪天有人改了归一化规则或切词规则，
        // 这个用例会先失败，而不是等到别名判定悄悄错位。
        let cases = [
            "Live at Wembley",
            "Cover",
            "Cover Me",
            "晚风 (Live)",
            "風暴夜 (Remastered 2011)",
            "現場版 演唱會",
            "ＨＥＬＬＯ Ｗｏｒｌｄ",
            "willow lane remastered",
            "Song 1999 (Remastered)",
            "",
            // H1 回归：`is_cjk` 但非 `is_alphanumeric` 的未分配码位。
            "Live\u{FADA} at Wembley",
            "Willow Lane Remastered\u{FADA}",
            "Willow Lane Remastered\u{FA6E}",
            "晚风 (Remastered\u{FA6F} 2011)",
        ];
        for seg in cases {
            let len = crate::search::normalized(seg).chars().count();
            let (_left, _right, off) = word_edges_with(seg, len, word_normalized_len);
            assert_eq!(off, len, "「{seg}」的逐词长度之和应等于整段归一化长度");
        }
    }

    #[test]
    fn exotic_cjk_code_points_keep_base_marker_behavior() {
        // H1 回归：这 40 个未分配码位（`is_cjk` 但非 `is_alphanumeric`）必须留在词内，
        // 否则长度前提失效、别名判定错位。这批标题的判定必须与普通标题一致：
        //   * `Live\u{FADA} at Wembley`：开头别名不算标记 → marks 为空；
        //   * `Willow Lane Remastered\u{FADA}`：remastered 仍是标记；
        //   * `晚风 (Remastered\u{FA6F} 2011)`：版本年份 2011 仍被剥掉。
        let (base, marks) = version_markers("Live\u{FADA} at Wembley");
        assert_eq!(
            marks,
            BTreeSet::new(),
            "开头别名仍不算标记（base={base:?}）"
        );

        let (base, marks) = version_markers("Willow Lane Remastered\u{FADA}");
        assert_eq!(
            marks,
            BTreeSet::from(["remaster".to_string()]),
            "remastered 仍应是标记（base={base:?}）"
        );

        let (base, marks) = version_markers("晚风 (Remastered\u{FA6F} 2011)");
        assert_eq!(
            marks,
            BTreeSet::from(["remaster".to_string()]),
            "remastered 仍应是标记（base={base:?}）"
        );
        assert!(
            !crate::normalized(&base).contains("2011"),
            "版本年份 2011 仍应被剥掉（base={base:?}）"
        );
    }

    #[test]
    fn leading_alias_is_not_a_version_marker() {
        // 口径固化（GitHub issue #287 / 评审 R278-M1）：
        // **紧贴标题开头（整串第 0 位）的别名不参与版本标记提取**，
        // 这是有意口径，不是回归。括号/后缀段内的标记不受影响
        // （`Live at Wembley (Live)` 仍产出 {live}）。
        //   * 放开整串起点会让 #275 的修复回退（Cover vs Cover Me 塌成 0.0）；
        //   * spec「版本标记从括号、后缀、分隔符中提取」也是这个口径。
        // 代价：与把标记放进括号的同族标题相比，标记集合从「两侧相同」退化为
        // 「一侧为空」，标题相似度落到 spec §5 的 0.5 系数（0.425；注意
        // `recognize::MIN_SCORE` 的 0.60 是**总分**口径，两者不可直接比较）。
        let (base, marks) = version_markers("Live at Wembley");
        assert_eq!(
            marks,
            BTreeSet::new(),
            "紧贴标题开头的别名不应产出版本标记（base={base:?}）"
        );
        assert_eq!(crate::normalized(&base), "liveatwembley");

        // 括号/后缀段内的标记不受影响。
        assert_eq!(
            version_markers("Live at Wembley (Live)").1,
            BTreeSet::from(["live".to_string()]),
            "括号段内的标记仍应被识别"
        );

        // 整串第 0 位若是括号段：该段内的标记同样不提取（整串起点规则优先），
        // 但**后续**段落里的别名仍照常提取。
        let (lead_base, lead_marks) = version_markers("(Live)");
        assert_eq!(
            lead_marks,
            BTreeSet::new(),
            "首位括号段按标题文本处理，其标记同样不提取（base={lead_base:?}）"
        );
        assert_eq!(
            version_markers("(Live) Live at Wembley").1,
            BTreeSet::from(["live".to_string()]),
            "尾段的别名仍应产出标记"
        );

        let sim = crate::score::similarity("Live at Wembley", "Wembley (Live)");
        assert!(
            sim < 0.85,
            "开头别名不算标记 → 标记集合一侧为空 → 相似度应低于 0.85，实际 {sim}"
        );
        assert!(
            (sim - 0.425).abs() < 1e-6,
            "口径已变：当前实际值 {sim}（钉死值 0.425）"
        );

        // #275 的验收红线：任何「放开整串起点」的改法都必须仍满足它。
        let cover = crate::score::similarity("Cover", "Cover Me");
        assert!(cover >= 0.8, "Cover vs Cover Me 不应塌到 0.0，实际 {cover}");
    }

    /// ferrous-opencc 0.4.0 的 t2s 短语词典快照（UTF-8 / LF，首行注明来源）。
    const OPENCC_TS_PHRASES: &str = include_str!("../testdata/opencc_tsphrases.tsv");

    #[test]
    fn opencc_ts_phrases_keep_word_boundaries_and_length() {
        // 评审 R297-M1：`word_edges` 的长度前提（逐词归一化长度之和 == 整段
        // 归一化长度）由第三方 t2s 词典保证 —— 短语规则的 key 全是「归一化
        // 保留字符」（不跨切词边界），且 t2s 之后保持等长。前提是否成立取决于
        // 依赖数据，输入却是用户标题，因此运行时**不再断言**（改为 warn +
        // 降级），前提改由这里钉在真值来源上。
        //
        // 局限（如实记录，不假装覆盖）：
        // * ferrous-opencc 的公开 API 不暴露 FST 条目，无法逐条枚举**运行期**
        //   真实词典 —— 本 fixture 是 0.4.0 打包资产的快照；
        // * 依赖升级新增的跨词/变长短语不会被本测试捕获：升级 ferrous-opencc
        //   时必须重新生成 fixture（来源见文件首行）并重跑本测试；
        // * `search::is_normalized_char` 若改判定，本测试与
        //   `word_length_premise_holds_for_representative_titles` 都会先红。
        let mut checked = 0usize;
        for line in OPENCC_TS_PHRASES.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = match line.split_once('\t') {
                Some((k, v)) => (k, v),
                None => panic!("fixture 行缺少 TAB 分隔：{line:?}"),
            };
            assert!(!key.is_empty(), "fixture 行缺少 key：{line:?}");
            assert!(!value.is_empty(), "fixture 行缺少 value：{line:?}");
            for c in key.chars() {
                assert!(
                    crate::search::is_normalized_char(c),
                    "短语「{key}」含非保留字符 {c:?}：t2s 短语跨切词边界，前提被破坏"
                );
            }
            // 词典数据本身的等长断言（真值来源处）：每个候选值都必须与 key 等长，
            // 且值里没有切词分隔符 —— 这是「t2s 规则等长」在词典数据上的形态。
            let key_len = key.chars().count();
            for candidate in value.split(' ') {
                assert!(!candidate.is_empty(), "短语「{key}」有空候选值：{value:?}");
                for c in candidate.chars() {
                    assert!(
                        crate::search::is_normalized_char(c),
                        "短语「{key}」的候选值「{candidate}」含非保留字符 {c:?}"
                    );
                }
                assert_eq!(
                    candidate.chars().count(),
                    key_len,
                    "短语「{key}」的候选值「{candidate}」与 key 不等长：t2s 规则会改变短语长度，前提被破坏"
                );
            }
            // 活词典复核：对真实 key，运行中的 t2s 实际转换结果也必须等长
            // （fixture 与 ferrous-opencc 0.4.0 打包资产同源，逐条覆盖）。
            assert_eq!(
                crate::search::normalized(key).chars().count(),
                key.chars().count(),
                "短语「{key}」t2s 后长度改变：word_edges 的等长前提被破坏"
            );
            checked += 1;
        }
        // fixture 被误清空/误写坏时不得静默通过（0.4.0 实际 277 条）。
        assert!(
            checked >= 200,
            "fixture 条目过少（{checked}），疑似被截断或写坏"
        );
    }

    #[test]
    fn bmp_single_char_normalization_keeps_length() {
        // 评审 R297-M1 的另一半前提：t2s 对**单字符**等长（TSCharacters 全 1:1，
        // 单字符也命中不了 TSPhrases 的多字 key）。这里扫整个 BMP：凡归一化
        // 会保留的字符（`is_normalized_char`），单字符归一化的长度只能等于
        // 它自身小写展开的长度 —— 除小写展开外任何变长（t2s 把单字符映射成
        // 多字符）都会破坏「逐词长度之和 == 整段长度」。
        //
        // 已知例外（不是 t2s 破坏）：U+0130（İ）的全小写展开为 "i\u{307}"
        // 两个字符。小写展开是**逐字符**应用在整段与逐词两条路径上的，
        // 逐词之和仍等于整段长度，前提不受影响；所以断言写成长度相等 ==
        // 小写展开长度，并把例外钉死成精确断言，Unicode 升级若引入新的
        // 展开字符（或去掉这个），本测试先红再重新评估。
        let started = std::time::Instant::now();
        let mut checked = 0usize;
        let mut lowercase_expanding: Vec<char> = Vec::new();
        for cp in 0u32..=0xFFFF {
            // 代理区（U+D800–U+DFFF）没有标量值，跳过。
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            if !crate::search::is_normalized_char(c) {
                continue;
            }
            let normalized_len = crate::search::normalized(&c.to_string()).chars().count();
            let lower_len = c.to_lowercase().count();
            assert_eq!(
                normalized_len, lower_len,
                "U+{cp:04X} 单字符归一化长度 {normalized_len} != 小写展开长度 {lower_len}：t2s 变长，前提被破坏"
            );
            if lower_len == 1 {
                // 常态断言：除小写展开外，单字符归一化必须仍是 1 个字符。
                assert_eq!(
                    normalized_len, 1,
                    "U+{cp:04X} 单字符归一化后不再是 1 个字符：t2s 变长，前提被破坏"
                );
            } else {
                lowercase_expanding.push(c);
            }
            checked += 1;
        }
        // 例外集必须恰好是 U+0130（İ → "i\u{307}"）：新增/减少都先红再评估。
        assert_eq!(
            lowercase_expanding,
            vec!['İ'],
            "BMP 里小写展开非 1 的保留字符应恰好是 U+0130"
        );
        assert_eq!(
            crate::search::normalized("İ"),
            "i\u{307}",
            "U+0130 的归一化结果应恰为 i + 组合上点"
        );
        assert!(
            checked >= 40000,
            "BMP 保留字符过少（{checked}），扫描疑似被截断"
        );
        eprintln!(
            "BMP 单字符等长扫描：{checked} 个保留字符，小写展开例外 1 个，耗时 {:?}",
            started.elapsed()
        );
    }
}
