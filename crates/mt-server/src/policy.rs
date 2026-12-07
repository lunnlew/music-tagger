//! 自动化策略（§19.2 / T31）：L0–L3 分级与决策。
//!
//! 铁律：L4（完全自动、无人工）永远不存在。
//!
//! 级别 = **机器能替人做多少事**，必须单调：越高做的事越多、门槛越松。
//! 之前的定义是反的（L2 覆盖阈值 0.85 比 L3 的 0.95 更松），
//! 用户读「L3」以为是「更自动」，实际更保守——现在按单调重排：
//!
//! | 级别 | 允许写什么 | 置信度门槛 |
//! |---|---|---|
//! | L0 | 只生成建议 | — |
//! | L1 | 只补空字段 | ≥ 0.90 |
//! | L2 | 可覆盖已有字段 | ≥ 0.90 |
//! | L3 | 可覆盖已有字段 | ≥ 0.85（更松 = 自动化更多） |
//!
//! L1 不许覆盖已有值：补空是「加法」，写错只是多个错值；覆盖是「减法」，
//! 会抹掉原本正确的信息——竞品最严重的数据事故都出在覆盖式批量写入上。
//!
//! 熔断状态在分级之上再加一道闸（`decide` 里先判）：
//! `Suspended` 全部转建议；`Probation` 只补空——试探期重新放行写入，
//! 但还不许覆盖已有标签，避免刚熔断过又立刻做减法。

use std::collections::BTreeMap;

use mt_core::CircuitState;

/// 置信度段（§19.7 分层抽检）：≥0.99 / 0.95–0.99 / 0.90–0.95 / <0.90。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConfidenceBand {
    VeryHigh,
    High,
    Medium,
    Low,
}

impl ConfidenceBand {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConfidenceBand::VeryHigh => "ge0.99",
            ConfidenceBand::High => "0.95-0.99",
            ConfidenceBand::Medium => "0.90-0.95",
            ConfidenceBand::Low => "lt0.90",
        }
    }
}

pub fn confidence_band(confidence: f32) -> ConfidenceBand {
    if confidence >= 0.99 {
        ConfidenceBand::VeryHigh
    } else if confidence >= 0.95 {
        ConfidenceBand::High
    } else if confidence >= 0.90 {
        ConfidenceBand::Medium
    } else {
        ConfidenceBand::Low
    }
}

/// 文件类型（按扩展名归类，解码器类型与扩展名一一对应时等价）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    Flac,
    Mp3,
    Other,
}

impl FileKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            FileKind::Flac => "flac",
            FileKind::Mp3 => "mp3",
            FileKind::Other => "other",
        }
    }
}

pub fn file_kind(name_or_ext: &str) -> FileKind {
    let ext = name_or_ext
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or(name_or_ext)
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    match ext.as_str() {
        "flac" => FileKind::Flac,
        "mp3" => FileKind::Mp3,
        _ => FileKind::Other,
    }
}

/// 分层键：数据源 × 置信度段 × 文件类型。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SampleKey {
    pub source: String,
    pub band: ConfidenceBand,
    pub file: FileKind,
}

/// 一次自动判定的抽检上下文（自动写入，或熔断期间自动产出的建议）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutoWrite {
    pub track_id: i64,
    pub version_id: Option<i64>,
    /// 数据源（metadata source 或 policy/import 标签）
    pub source: String,
    pub confidence: f32,
    /// 文件类型标签（flac / mp3 / other）
    pub file_type: String,
    /// 这条样本从哪种自动动作来：`policy` = 真的写了盘，`suggest` = 熔断期间只出了建议
    /// （#9 AC2 / #633 选项 1）。批次里两种会混在一起，抽检标签要按**每条**记，
    /// 不能按整批记——否则熔断期间的建议会被标成「自动写入」。
    ///
    /// 老缓存批次里没有这个字段：`serde(default)` 空串，落库时退回整批的口径。
    #[serde(default)]
    pub origin: String,
}

impl AutoWrite {
    pub fn sample_key(&self) -> SampleKey {
        SampleKey {
            source: self.source.clone(),
            band: confidence_band(self.confidence),
            file: file_kind(&self.file_type),
        }
    }
}

/// 分层抽样（§19.7）：每层至少 1 条；总量 = `min(ceil(1% × 本批), 30)`。
///
/// 层数是硬下限：1% 在小数量的批上可能不足一层一条，此时至少给每层留一条；
/// 但总上限 30 永远不突破（层数 >30 时按层键排序取前 30 层）。
/// 轮转选取保证「先覆盖所有层，再在同一层取第二条」，结果按索引升序返回。
pub fn stratified_sample(items: &[AutoWrite]) -> Vec<usize> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut groups: BTreeMap<SampleKey, Vec<usize>> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        groups.entry(item.sample_key()).or_default().push(i);
    }
    let one_percent = items.len().div_ceil(100);
    let cap = one_percent.min(30).max(groups.len().min(30));
    let max_depth = groups.values().map(Vec::len).max().unwrap_or(0);
    let mut picked = Vec::with_capacity(cap);
    'outer: for depth in 0..max_depth {
        for idxs in groups.values() {
            if let Some(&idx) = idxs.get(depth) {
                picked.push(idx);
                if picked.len() >= cap {
                    break 'outer;
                }
            }
        }
    }
    picked.sort_unstable();
    picked
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// 只读：扫描与建议，不写
    L0,
    /// 只补空字段，置信度 ≥ 0.90
    L1,
    /// 可覆盖非空字段，置信度 ≥ 0.90
    L2,
    /// 可覆盖非空字段，置信度 ≥ 0.85（门槛更松，自动化更多）
    L3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 自动写入
    Write,
    /// 生成建议，等待复核
    Suggest,
    /// 锁/门控阻止
    Blocked,
}

#[derive(Debug, Clone, Copy)]
pub struct PolicyInput {
    pub level: Level,
    pub confidence: f32,
    /// 目标字段当前为空（L1 只此情形可写）
    pub field_empty: bool,
    pub circuit: CircuitState,
    /// 该曲目被锁（业务锁/工程锁）
    pub locked: bool,
    /// 来源可信度（本地 sidecar 更高）
    pub source_trust: f32,
}

/// 各级别的置信度门槛（**唯一来源**）。
///
/// 分级必须单调：级别越高、门槛越松（L1/L2 都是 0.90，L3 更松是 0.85）。
///
/// 以前这里与调用方各写一份映射，两份还正好相反（L2/L3 互换了），
/// 于是「精度不够」的跳过原因标签在 L2/L3 上是错的。现在只此一份，
/// `decide` 与调用方都从这里取。
pub fn confidence_threshold(level: Level) -> f32 {
    match level {
        // L0 根本不写（decide 直接 Suggest），门槛给谁看都不生效，
        // 但给个 1.0 让「永远不够」这件事在日志里也说得通。
        Level::L0 => 1.0,
        Level::L1 => 0.90,
        Level::L2 => 0.90,
        Level::L3 => 0.85,
    }
}

/// 写盘授权判定。
///
/// **非有限输入 fail-closed**：`confidence` 或 `source_trust` 为 NaN/∞ 时一律
/// `Suggest`。`NaN < threshold` 与 `NaN < 0.5` 恒为 `false`，不显式拦住就会
/// 让不可信数据走到 `Action::Write`（#412 选项 A）。
pub fn decide(i: &PolicyInput) -> Action {
    if i.locked {
        return Action::Blocked;
    }
    if !i.confidence.is_finite() || !i.source_trust.is_finite() {
        return Action::Suggest;
    }
    // 熔断期间所有等级都降级为建议
    if matches!(i.circuit, CircuitState::Suspended) {
        return Action::Suggest;
    }
    // 试探期只补空（#9 AC2）：熔断后重新放行，但覆盖已有值要先等精度回来。
    // 与级别无关——L2/L3 在 Probation 下也只做加法。
    if matches!(i.circuit, CircuitState::Probation) && !i.field_empty {
        return Action::Suggest;
    }

    let threshold = match i.level {
        Level::L0 => return Action::Suggest,
        _ => confidence_threshold(i.level),
    };
    if i.confidence < threshold {
        return Action::Suggest;
    }
    if !i.field_empty && i.level == Level::L1 {
        return Action::Suggest; // L1 不许覆盖已有值
    }
    // 低可信来源不允许自动覆盖（插件的信任上限 0.05 体现在 confidence 里）
    if !i.field_empty && i.source_trust < 0.5 {
        return Action::Suggest;
    }
    Action::Write
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(level: Level, conf: f32, empty: bool) -> PolicyInput {
        PolicyInput {
            level,
            confidence: conf,
            field_empty: empty,
            circuit: CircuitState::Auto,
            locked: false,
            source_trust: 0.9,
        }
    }

    #[test]
    fn l0_never_writes() {
        assert_eq!(decide(&input(Level::L0, 0.99, true)), Action::Suggest);
    }

    #[test]
    fn l1_only_fills_empty_fields() {
        assert_eq!(decide(&input(Level::L1, 0.95, true)), Action::Write);
        assert_eq!(decide(&input(Level::L1, 0.95, false)), Action::Suggest);
        assert_eq!(decide(&input(Level::L1, 0.85, true)), Action::Suggest);
    }

    #[test]
    fn l2_can_overwrite_above_threshold() {
        assert_eq!(decide(&input(Level::L2, 0.91, false)), Action::Write);
        assert_eq!(decide(&input(Level::L2, 0.89, false)), Action::Suggest);
    }

    #[test]
    fn l3_is_more_permissive_than_l2() {
        // 级别越高做的事越多、门槛越松：L3 能在 L2 够不着的分数上写入
        assert_eq!(decide(&input(Level::L3, 0.86, false)), Action::Write);
        assert_eq!(decide(&input(Level::L2, 0.86, false)), Action::Suggest);
        assert_eq!(decide(&input(Level::L3, 0.84, false)), Action::Suggest);
        assert_eq!(decide(&input(Level::L3, 0.96, false)), Action::Write);
    }

    #[test]
    fn suspended_downgrades_everything() {
        let mut i = input(Level::L3, 0.99, true);
        i.circuit = CircuitState::Suspended;
        assert_eq!(decide(&i), Action::Suggest);
    }

    /// #9 AC2：试探期（Probation）只补空——覆盖已有值转建议，补空仍放行。
    /// 同时用 Auto 行做对照，证明差异只来自熔断状态而非级别/置信度。
    #[test]
    fn probation_only_fills_empty_fields() {
        let mut overwrite = input(Level::L3, 0.99, false);
        overwrite.circuit = CircuitState::Probation;
        assert_eq!(
            decide(&overwrite),
            Action::Suggest,
            "Probation 下 L3 也不许覆盖已有值"
        );

        let mut l2_overwrite = input(Level::L2, 0.95, false);
        l2_overwrite.circuit = CircuitState::Probation;
        assert_eq!(decide(&l2_overwrite), Action::Suggest, "L2 同样受限");

        let mut fill = input(Level::L3, 0.99, true);
        fill.circuit = CircuitState::Probation;
        assert_eq!(decide(&fill), Action::Write, "补空仍应放行");

        let mut l1_fill = input(Level::L1, 0.95, true);
        l1_fill.circuit = CircuitState::Probation;
        assert_eq!(decide(&l1_fill), Action::Write);

        // 对照：Auto 下同一组覆盖输入必须写入，否则上面几条证明不了是熔断拦的
        let mut auto = input(Level::L3, 0.99, false);
        auto.circuit = CircuitState::Auto;
        assert_eq!(decide(&auto), Action::Write);
    }

    #[test]
    fn locked_is_blocked_even_at_l3() {
        let mut i = input(Level::L3, 0.99, true);
        i.locked = true;
        assert_eq!(decide(&i), Action::Blocked);
    }

    /// 分层抽检：三个维度都有样本时每个维度都至少被抽到一条。
    #[test]
    fn stratified_sample_covers_every_dimension() {
        let mut items = Vec::new();
        for i in 0..300 {
            items.push(AutoWrite {
                track_id: i,
                version_id: None,
                source: format!("source-{}", i % 3),
                confidence: [0.995, 0.96, 0.91][(i % 3) as usize],
                file_type: ["flac", "mp3", "other"][(i % 3) as usize].to_string(),
                origin: "policy".to_string(),
            });
        }
        let picked = stratified_sample(&items);
        assert_eq!(picked.len(), 3, "300 条 → 1% = 3 条");
        let sources: std::collections::BTreeSet<_> =
            picked.iter().map(|i| items[*i].source.as_str()).collect();
        let bands: std::collections::BTreeSet<_> = picked
            .iter()
            .map(|i| confidence_band(items[*i].confidence))
            .collect();
        let files: std::collections::BTreeSet<_> = picked
            .iter()
            .map(|i| file_kind(&items[*i].file_type))
            .collect();
        assert_eq!(sources.len(), 3, "每个数据源至少一条");
        assert_eq!(bands.len(), 3, "每个置信度段至少一条");
        assert_eq!(files.len(), 3, "每种文件类型至少一条");
    }

    #[test]
    fn stratified_sample_respects_cap_and_empty_batch() {
        assert!(stratified_sample(&[]).is_empty(), "空批不抽");
        let items: Vec<AutoWrite> = (0..1000)
            .map(|i| AutoWrite {
                track_id: i,
                version_id: None,
                source: format!("s{}", i % 2),
                confidence: [0.995, 0.91][((i / 2) % 2) as usize],
                file_type: if i % 2 == 0 { "flac" } else { "mp3" }.to_string(),
                origin: "policy".to_string(),
            })
            .collect();
        let picked = stratified_sample(&items);
        assert_eq!(picked.len(), 10, "1000 条的 1% = 10，不超上限");
    }

    #[test]
    fn confidence_bands_and_file_kinds_are_stable() {
        assert_eq!(confidence_band(0.99), ConfidenceBand::VeryHigh);
        assert_eq!(confidence_band(0.9899), ConfidenceBand::High);
        assert_eq!(confidence_band(0.95), ConfidenceBand::High);
        assert_eq!(confidence_band(0.9499), ConfidenceBand::Medium);
        assert_eq!(confidence_band(0.90), ConfidenceBand::Medium);
        assert_eq!(confidence_band(0.8999), ConfidenceBand::Low);
        assert_eq!(file_kind("01.flac"), FileKind::Flac);
        assert_eq!(file_kind("MP3"), FileKind::Mp3);
        assert_eq!(file_kind("a.wav"), FileKind::Other);
    }

    #[test]
    fn confidence_thresholds_are_monotonic_and_shared() {
        // 分级必须单调：级别越高门槛越松
        assert_eq!(confidence_threshold(Level::L1), 0.90);
        assert_eq!(confidence_threshold(Level::L2), 0.90);
        assert_eq!(confidence_threshold(Level::L3), 0.85);
        assert!(confidence_threshold(Level::L3) < confidence_threshold(Level::L2));
        // decide 与门槛表必须一致（以前两份映射是相反的）
        for level in [Level::L1, Level::L2, Level::L3] {
            let t = confidence_threshold(level);
            assert_eq!(
                decide(&input(level, t, true)),
                Action::Write,
                "{level:?} 刚好到门槛就该写"
            );
            assert_eq!(
                decide(&input(level, t - 0.01, true)),
                Action::Suggest,
                "{level:?} 差一点点就不该写"
            );
        }
    }

    #[test]
    fn low_trust_source_cannot_overwrite() {
        let mut i = input(Level::L2, 0.99, false);
        i.source_trust = 0.3;
        assert_eq!(decide(&i), Action::Suggest);
    }

    /// 非有限输入：写盘授权必须 fail-closed 为建议（#412 选项 A）。
    /// 不显式拦住时 `NaN < threshold` 与 `NaN < 0.5` 恒 false ⇒ 会走到 Write。
    #[test]
    fn non_finite_inputs_are_suggest_not_write() {
        let mut nan_conf = input(Level::L3, 0.99, true);
        nan_conf.confidence = f32::NAN;
        assert_eq!(decide(&nan_conf), Action::Suggest, "NaN 置信度不得写入");

        let mut inf_conf = input(Level::L2, 0.99, false);
        inf_conf.confidence = f32::INFINITY;
        assert_eq!(
            decide(&inf_conf),
            Action::Suggest,
            "∞ 置信度同样 fail-closed"
        );

        let mut nan_trust = input(Level::L2, 0.99, false);
        nan_trust.source_trust = f32::NAN;
        assert_eq!(
            decide(&nan_trust),
            Action::Suggest,
            "NaN 来源可信度不得覆盖已有值"
        );
    }
}
