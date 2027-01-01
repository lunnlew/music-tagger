# 第 4 片设计：mt-eval 多源融合阈值校准（2026-12-31）

> 依据：`thresholds.rs`（唯一阈值来源）、`replay.rs`（decide 用 MIN_AUTO/MIN_REVIEW/MARGIN）、
> `docs/iteration-roadmap-2026-12-31.md`。依赖第 3b-2 片（api_match 走 SourceRegistry）验证后
> 的多源融合候选数据。

## 1. 现状阈值（`thresholds.rs`，单源口径）

| 常量 | 值 | 语义 |
|---|---|---|
| `MIN_AUTO` | 0.80 | auto 判定下限（top1 分 ≥ 且与 top2 分差 ≥ MARGIN） |
| `MIN_REVIEW` | 0.50 | 低于此分判 NoMatch（否则 Review） |
| `MARGIN` | 0.05 | top1 与 top2 最小分差 |
| `MIN_AUTO_RECALL` | 0.95 | auto recall 门禁（train 子集口径） |

- `decide(&scores, MIN_AUTO, MIN_REVIEW, MARGIN)`（`mt_core::recognize::decide`）判定 auto/review/no-match。
- 单源（MB）口径：MB 候选可信度 0.9（`matcher` 的 MB 候选 trust），文本源 0.8。

## 2. 多源融合后的阈值挑战

第 3b-2 片（api_match 走 SourceRegistry + fuse_candidates）后：
- **多源同值投票**会**抬高**融合置信度（fuse_candidates 的 confidence：≥2 源一致 → 1.0）。
- 但**源质量不同**（MB 0.9 > 网易云/QQ 0.8）：投票加成不能掩盖低质源误配。
- **误配风险**：QQ/网易云逆向接口（ToS）+ 中文源噪声（已知差距 §7「加源主要带来误配」）。

## 3. 校准方法（对齐 LenoMusic `tier` 分档）

1. **数据**：跑 `cargo run -p mt-eval -- replay-gate --dir tests/golden/candidates/v1`，
   得到多源融合后的候选分数分布（golden 61 张夹具已有 expected）。
2. **分档对齐**（LenoMusic `tier`：≥85 高置信 / 70-84 核对 / 50-69 低分 / <50 未匹配）：
   - 建议多源融合后：`MIN_AUTO` 0.85（融合置信度更可信，但误配容忍降低）
     ——需实测：多源一致时 0.85 是否误杀真配对，0.80 是否放过误配。
   - `MIN_REVIEW` 0.50 保留（低分 NoMatch）。
   - `MARGIN` 0.05 保留（同分不自动选，对齐 LenoMusic 硬规则）。
3. **硬规则**（对齐 LenoMusic）：
   - 只有**单源**支持的字段 → 最高 confidence 0.5（单源自己说自己对不算笃定）——`fuse_candidates` 已实现。
   - **清单没写歌手** → 不自动采纳（最高 69 分）——需确认 `recognize` 是否已实现。

## 4. 验收

1. `replay-gate` 在多源融合后全绿（auto recall ≥ 0.95，无回归）。
2. 多源一致时自动采纳率提升；单源且低质时不自动采纳。
3. 阈值变更记录在 `thresholds.rs` 注释 + 复跑两条门禁（`--set tests/golden/v1 gate` + `replay-gate`）。

## 5. 阻塞

- **数据依赖**：第 3b-2 片（api_match 走 SourceRegistry）验证后才有融合候选。
- **运行环境**：`replay-gate` 需本地 mt-eval 运行（temp_dir 写失败问题需先修——本机环境）。

## 6. 实施与重校准记录（第 4 片后半，2027-01-01）

前半（首批 8 张融合夹具，`mt-eval fusion-gate`）的结论是「维持 `MIN_AUTO = 0.80`，
残余风险在低质源 2:1 误配」，门禁只做结构校验、不因危险误配失败。第 3b 片（PR #1114，
`25954993`）把 `/api/match` 与后台刮削统一到 `source_registry + fuse_candidates` 后，
`fuse_candidates` 的字段证据（`sources` / `alternatives`）、`confidence_tier` 展示分档、
以及候选的 `source_trust` 都可以进入评估口径，因此把融合门禁重定义为**信任校准口径**：

1. **新口径**（`crates/mt-eval/src/fusion_calib.rs`，阈值仍只来自 `thresholds.rs`）：
   - 每条融合建议：`winner_trust` = 胜出值支持源最高 `source_trust`（缺 `source_id`/非有限/负值按 0.0 fail-closed）；
     `dissent_trust` = `alternatives` 反对源最高 `source_trust`；`trust_conflict = dissent_trust > winner_trust`；
   - `auto` iff `confidence >= 0.80 && support >= 2 && winner_trust >= 0.85 && !trust_conflict`；
     否则 `confidence >= 0.50` 判 `review`，否则 `none`；
   - 整条专辑保守聚合（任一建议 review → 整条 review；无建议 → none）；
   - 用 `golden::is_holdout_id` 划分 train/holdout，**门禁只看 train**，holdout 只报告。
2. **新增阈值**（`thresholds.rs`）：

   | 常量 | 值 | 依据 |
   |---|---|---|
   | `FUSION_MIN_SUPPORT` | 2 | 多源同值加成硬规则（单源自己说自己对不算笃定） |
   | `FUSION_MIN_WINNER_TRUST` | 0.85 | 对齐 `source_trust_for`（discogs 0.85 / nfo 0.9 / 默认 0.9 / qq·netease 0.45）与 `TIER_HIGH_MIN` 0.85；0.80 放行中质源凑多数，0.90 卡死 Discogs 边界 |
   | `FUSION_MAX_CONFLICT_MISADOPT` | 0.0 | 冲突场景（存在 `alternatives`）不允许任何危险 auto |
   | `FUSION_MIN_TIER_AGREEMENT` | 0.95 | 高置信档（最高建议 confidence = 1.0）里符合 expected 的比例，拦「档位与信任脱节」 |

   `MIN_AUTO`（0.80）/ `MIN_REVIEW`（0.50）/ `MIN_AUTO_RECALL`（0.95）**未改**。
3. **夹具**：新增 `tests/golden/fusion/v1/c-calibrated-trust.jsonl` 11 张（高质源+低质源一致、
   全低质源一致、3 源多数、中质胜出、胜出过线但反对更高、2:2 平票两种、平票单票、无建议、
   字段级混合信任两种），合计 19 张（train 15 / holdout 4）。既有 8 张与候选级 61 张未动。
4. **实测（改前 → 改后）**：

   | 口径 | auto | 符合 expected | 危险误配 | 漏自动 | 冲突场景误采纳率 | 高置信档一致率 | 门禁 |
   |---|---|---|---|---|---|---|---|
   | 旧口径 0.80（19 张，对照） | 15 | 12 | 7 | 0 | 3/7 | 4/5 | 仅对照 |
   | 旧口径 0.85（19 张，对照） | 6 | 13 | 2 | 4 | 2/7 | 4/5 | 仅对照 |
   | **信任校准（train 15 张）** | 7 | **15/15** | **0** | **0** | **0.000** | **1.000** | **通过** |
   | 信任校准（holdout 4 张） | 1 | 4/4 | 0 | 0 | 0.000 | 1.000 | 只报告 |

   旧口径 `0.80` 下 7 条危险误配里包括 holdout 的 `fusion-unanimous-low-trust`（低质源一致 1.0 档），
   说明**抬 `MIN_AUTO` 解决不了信任问题**；信任校准把 train 危险误配打到 0 且不漏自动。
5. **门禁阻断项**（`fusion_verdict`）：夹具为空 / 缺 `fusion` 字段；无建议但 expected 非 none；
   train 失败样例非空（报告点名 id）；train 危险误配 > 0；冲突场景误采纳率 > 0.0；
   train auto recall < 0.95；高置信档一致率 < 0.95；覆盖度（train 必须含高置信档、冲突场景、
   至少一条 review 档夹具）。失败时仍写出 JSON 与人读报告（含失败样例与信任证据）。
6. **入口**：`mt-eval replay-gate --engine fusion [--dir tests/golden/fusion/v1]`
   （默认目录/输出 `target/eval/replay-gate-fusion.json` 与 `artifacts/mt-eval/replay-gate-fusion.md`）；
   `mt-eval fusion-gate` 为兼容别名，输出字节一致。人读报告 `report::render_fusion_report`
   不含时间戳与输出路径，两次运行逐字节一致。
7. **集成测试**：`crates/mt-eval/tests/fusion_gate.rs`（6 个：出厂夹具通过 + 统计字段、
   两次运行字节一致、失败仍写报告并定位 id 与信任证据、别名同字节、默认路径、
   空目录/候选目录报错不 panic）；`fusion_calib.rs` 单测覆盖校准规则各分支、平票/混合信任、
   旧口径对照、失败判定。
8. **验收复核**：
   - `cargo test --locked --workspace --exclude mt-app` 全绿；
   - `cargo clippy --locked --workspace --exclude mt-app --all-targets -- -D warnings -D clippy::unwrap_used` 无警告；
   - `cargo fmt --all --check` 通过；
   - `mt-eval --set tests/golden/v1 gate`、`mt-eval replay-gate --dir tests/golden/candidates/v1`、
     `mt-eval replay-gate --engine track --dir tests/golden/candidates/v1`、
     `mt-eval replay-gate --engine fusion --dir tests/golden/fusion/v1` 四条均通过。

### 剩余项 / 边界

- 生产侧：`fuse_candidates` 的 confidence 仍是纯票数（信任校准通过 `calibrated_decision` 单独约束
  自动采纳，不改变 confidence）；信任校准已在迭代 8 接进生产自动采纳（见 §7）：`/api/match` 融合视图
  仍只展示、不改变 `pick`，后台刮削自动采纳要求校准 `auto`，否则降为 review、不自动写。
- `FusedProposal::alternatives` 只记每个落选值组的首个来源，真实候选顺序下 `dissent_trust`
  可能低估（只会更保守）。
- 19 张为固定样本，门禁防口径漂移与回归，不构成线上 precision 统计承诺。
- CI：`.github/workflows/ci.yml` 的 `eval-gate` job 新增融合门禁步骤并上传
  `target/eval/replay-gate-fusion.{json,md}`。

## 7. 迭代 8：信任校准接入生产（2027-01-02）

把 §6 的评估口径接到生产自动采纳决策，评估与生产共用同一份实现：

1. **共享口径**（`crates/mt-sources/src/trust.rs`，`mt-sources` re-export）：
   - 阈值唯一来源迁到此模块：`MIN_AUTO` 0.80 / `MIN_REVIEW` 0.50 / `FUSION_MIN_SUPPORT` 2 /
     `FUSION_MIN_WINNER_TRUST` 0.85 / `FUSION_MAX_CONFLICT_MISADOPT` 0.0 /
     `FUSION_MIN_TIER_AGREEMENT` 0.95；`crates/mt-eval/src/thresholds.rs` 改为 re-export，
     `fusion_calib.rs` 复用 `normalize_trust` / `trust_lookup` / `calibrated_proposal_decision` /
     `conservative_item_decision` / `calibrate_proposal_with`（同一组常量 + 同一份决策函数）。
   - 生产来源信任表 `source_trust(source_id)`（大小写/空白不敏感），数值与出厂融合夹具逐项一致：
     `acoustid` 1.0、`mt.json` 1.0、`nfo` 0.95、`musicbrainz` 0.9、`discogs` 0.9、`deezer` 0.85、
     `itunes` 0.8、`netease` 0.6、`qq`/`qqmusic` 0.55、未知源 `UNKNOWN_SOURCE_TRUST` 0.0（保守默认）。
     一致性由 `mt-eval::fusion_calib::tests::production_trust_table_matches_shipped_fixture_trust_values`
     守卫；`normalize_trust` 对 NaN/±∞/负值 fail-closed 为 0.0。
   - 注意：`mt-server::patches::source_trust_for`（写入闸门）语义与取值不动（未知仍 0.9），
     两张表用途不同；已知源在 0.85 阈值两侧判定一致。
2. **展示/输出带出校准**：
   - `matcher::FusedFieldView` 新增 `winner_trust` / `dissent_trust` / `trust_conflict` /
     `calibrated_decision`；`CandidateFusion` 新增 `calibrated_decision`（冲突字段保守计 none 后聚合）；
     `merge_candidate_fusion_fields` 合并来源后按合并结果重新校准；
     `overall_calibrated_decision` 保守聚合顶层决策。
   - `/api/match` 顶层与候选/字段 `fusion` 都带出校准决策（仍只展示，不改 `pick`/安全阈值）；
     后台刮削 `ProposeOutcome::to_payload` 的 `fusion` 带出 `calibrated_decision` 与逐字段校准证据。
3. **自动采纳闸**（只收紧，不放宽任何既有条件）：
   - `routes/scrape.rs::outcome_from_hits`：`ok` 在既有 `accepted && !ambiguous &&
     source=="acoustid" && !fingerprint_miss` 之上叠加
     `conservative_fusion_decision(&fusion) == "auto"`；不满足降为 review（`ok=false`），仍进待确认队列。
   - `routes/scrape.rs::auto_apply_pending_proposal`：解析 payload 后（空变更 noop 分支之后）要求
     `fusion.calibrated_decision == "auto"`，否则保持 pending 返回 `Kept`；旧 payload 缺该字段按
     `none` fail-closed。既有写入门控（分级/置信度/分差/字段锁/熔断/冲突闸）继续在其后生效。
   - 口径结果：单源（含单源 AcoustID 指纹，support=1）、低质源多数、信任冲突、未知源、非有限 trust
     一律不得 auto。
4. **测试**（虚构占位数据）：`mt-sources::trust` 9 个单测（表大小写/空白、非有限/负值 fail-closed、
   可信多数 vs 低质源多数、信任冲突、未知源、support<2、保守聚合、trust_lookup 缺映射为 0）；
   `mt-eval::fusion_calib` 同步 3 个测试（非有限 trust、缺 source_id/未知源、表-夹具一致性）；
   `mt-server` 覆盖 `/api/match` 校准字段（可信 auto / 低质 review / 单源 review）、
   刮削多源可信一致 auto、单源 AcoustID 降 review、低质源多数、未知源、非有限 trust，
   以及 `auto_apply_pending_proposal` 在 review/none/缺 fusion 时留 pending。
5. **门禁不退化**：四条 eval-gate 命令全部通过，融合门禁数值不变（train 15/15、auto 7/7、
   dangerous 0、conflict_misadopt_rate 0.000、tier_agreement 1.000；旧口径对照 0.80: auto 15/pass 12/
   dangerous 7，0.85: auto 6/pass 13/dangerous 2/missed_auto 4）。
