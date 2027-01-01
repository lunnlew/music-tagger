//! 决策与门禁阈值（**唯一来源**）。
//!
//! 既有 golden 门禁（[`crate::eval`]）与候选级 replay 门禁（[`crate::replay`]）
//! 必须用同一份阈值：两处各写一份字面量时，改了一处另一处会静默沿用旧值，
//! 两道门禁口径漂移且无任何告警（评审 M-351-3）。
//!
//! 改这里的值 = 显式变更口径，必须同时复跑：
//! - `mt-eval --set tests/golden/v1 gate`（旧 golden 门禁）
//! - `mt-eval replay --dir tests/golden/candidates/v1`（候选级门禁）
//! - `mt-eval replay-gate --engine fusion --dir tests/golden/fusion/v1`（多源融合门禁）
//! - `mt-eval replay-gate --engine track --dir tests/golden/candidates/v1`（逐曲门禁）

/// auto 判定下限：top1 分 ≥ 该值且与 top2 的分差 ≥ [`MARGIN`] 才自动采纳。
///
/// **#1031 第 4 片前半多源融合校准实测（维持 0.80，不上调至 0.85）**：
/// 融合夹具 `mt-eval fusion-gate --dir tests/golden/fusion/v1` 首批 8 张
/// （每条取最高建议 confidence 后 `{"0.5": 2, "0.8": 4, "1.0": 2}`）：
/// - `MIN_AUTO=0.80`：auto 6 条、危险误配 2 条（网易云/QQ 两个低质源 2:1 误配，
///   `fuse_candidates` 的 0.8 档不看 `source_trust`）；
/// - `MIN_AUTO=0.85`：auto 2 条、危险误配 0 条，但**复跑既有 replay-gate 会红**：
///   `cand-empty-no-local-titles`（0.834）与 `cand-empty-tags-tanya-noalbum`（0.846）
///   两张真实 auto 夹具被误杀成 Review（train failures=2）。
///
/// 设计 §4 要求 `replay-gate` 全绿、无回归，因此**不**改 `MIN_AUTO`；低质源 2:1
/// 误配风险记为残余，应在 `fuse_candidates` 的置信度里引入 `source_trust` 权重，
/// 而不是靠抬高全局 auto 阈值误杀单源真配对。
///
/// **第 4 片后半（融合门禁重校准，2027-01-01）**：残余风险在 `fusion_calib` 里用
/// 「信任校准的融合决策规则」解决（[`FUSION_MIN_WINNER_TRUST`] 等），`MIN_AUTO` 仍是
/// 融合建议 auto 的 confidence 下限（0.80 档高质源 2:1 多数可自动采纳）。19 张融合夹具
/// （8 张旧 + 11 张 `c-calibrated-trust.jsonl`）上的旧口径实测：
/// - `MIN_AUTO=0.80`：auto 15 / 危险误配 7 / 漏自动 0；
/// - `MIN_AUTO=0.85`：auto 6 / 危险误配 2 / 漏自动 4（抬阈值既救不了「全低质源一致
///   1.0」的误配，又误杀高质源多数真配对）；
/// - 信任校准口径（confidence 仍以 0.80 为下限）：train 15 条全对（auto 7/7、review 7、
///   none 1），危险误配 0，冲突场景误采纳率 0.000，高置信档一致率 1.000。
pub const MIN_AUTO: f32 = 0.80;

/// 低于该分判 NoMatch（否则判 Review）。
pub const MIN_REVIEW: f32 = 0.50;

/// top1 与 top2 的最小分差：差不过说明分不清，必须人工复核。
pub const MARGIN: f32 = 0.05;

/// auto recall 下限（门禁用，train 子集口径）。
pub const MIN_AUTO_RECALL: f64 = 0.95;

/// 多源融合门禁（`mt-eval replay-gate --engine fusion`）：胜出值支持源里**最高**
/// `source_trust` 的下限（**信任校准**，#1031 第 4 片后半）。
///
/// 融合建议要自动采纳，除 confidence ≥ [`MIN_AUTO`] 外，还要求：
/// - 胜出值至少被 2 个不同源支持（多源同值加成；`fuse_candidates` 当前只在
///   `support >= 2` 时给 0.8/1.0，这里显式再钉一次，防 confidence 规则变化后漂移）；
/// - 胜出源里最高 `source_trust` ≥ 本值（0.85）；
/// - 没有信任冲突：`alternatives` 里反对源的最高 `source_trust` 不大于胜出源的最高值。
///
/// 取值依据：
/// - 高质源（MusicBrainz / Discogs / NFO / mt.json）生产信任度 0.85–1.0，
///   夹具取 0.9 / 0.95；
/// - 中/低质源：iTunes 夹具 0.8（`source_trust_for` 默认 0.9 但网络搜索源实际
///   命中质量低于发行库），网易云/QQ 生产 0.45、夹具 0.6 / 0.55；
/// - 与展示档位 `mt_sources::fuse::TIER_HIGH_MIN`（0.85）同值：融合置信度
///   「高置信」档的语义与「可信源多源支持」对齐。
///
/// 0.80 会把「iTunes 0.8 + deezer 0.85 凑出的 2:1 多数」在无冲突时误放行；
/// 0.90 会把 Discogs（生产 0.85）与「胜出源 0.85、反对源 0.85 同级」的边界卡死；
/// 0.85 与生产 `source_trust_for`（discogs 0.85 / nfo 0.9 / 默认 0.9 / qq·netease 0.45）
/// 及展示档位 `TIER_HIGH_MIN`（0.85）对齐，并给中/低质源（iTunes 0.8、网易云 0.6、
/// QQ 0.55）留出明确间隔。
pub const FUSION_MIN_WINNER_TRUST: f32 = 0.85;

/// 多源融合门禁：**冲突场景误采纳率**上限（train 口径）。
///
/// 冲突场景 = 该条夹具存在带 `alternatives` 的融合建议（即不同源给出不同值）。
/// 误采纳 = 校准决策为 `auto` 且 `expected_decision` 不是 `auto`。
/// 阈值 0.0：冲突场景一条都不允许危险自动采纳（这是「多源分歧」的核心安全底线，
/// 与既有 replay 门禁的 `dangerous == 0` 同一口径）。
pub const FUSION_MAX_CONFLICT_MISADOPT: f64 = 0.0;

/// 多源融合门禁：胜出值的**最少独立源数**（多源同值加成，硬规则）。
///
/// `fuse_candidates` 当前只在 `support >= 2` 时给出 0.8 / 1.0 的 confidence，
/// 单源（或两源各一票的平票）固定 0.5。这里显式再钉一次 2：单源自己说自己对
/// 不算笃定，即使未来 confidence 规则变化也不能绕过。
pub const FUSION_MIN_SUPPORT: usize = 2;

/// 多源融合门禁：**高置信档可信采纳一致率**下限（train 口径）。
///
/// 「高置信档」= 夹具最高建议 confidence 落在 `mt_sources::fuse::confidence_tier`
/// 的 `High` 档（≥ 0.85，即 `fuse_candidates` 的 1.0 档；0.8 档展示为 `review`）。
/// 「可信采纳」= 校准决策为 `auto` 且 `expected_decision == "auto"`。
/// 一致率 = 高置信档里符合 expected 的比例。
///
/// 实测（19 张融合夹具，见 `tests/golden/fusion/v1/README.md`）：
/// - 高置信档（最高 confidence = 1.0）train 5 条：4 条可信源一致 → auto 符合 expected，
///   1 条标题多源可信但年份只有单源 → 保守聚合降级 review，也符合 expected ⇒ 一致率 1.000
///   （holdout 另有 1 条「低质源一致」被信任校准降级 review，同样符合 expected）；
/// - 旧口径（只看 confidence ≥ 0.80）把「全低质源一致 1.0」放成 auto（holdout 的
///   `fusion-unanimous-low-trust` 危险误配），train 高置信档一致率 4/5 = 0.800
///   ⇒ 0.95 能拦住这种「档位与信任脱节」。
///
/// 0.95：允许极少量边界样例（如高置信档里因信任冲突被降级为 review，若夹具
/// 期望 auto 则记不一致），但任何系统性漂移（置信度分档或信任规则改了）都会把
/// 一致率打穿。当前随仓夹具下为 1.000。
pub const FUSION_MIN_TIER_AGREEMENT: f64 = 0.95;
