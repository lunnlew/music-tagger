# 多源融合校准夹具（#1031 第 4 片 / 设计 §3）

> 与 `tests/golden/candidates/v1/` 的 61 张夹具**分开存放**，不改变既有候选级 replay 的
> schema、夹具数量与 8 类硬例门禁断言。本目录由
> `mt-eval replay-gate --engine fusion --dir tests/golden/fusion/v1` 加载（`load_fusion_dir`），
> 逐条跑 `mt_sources::fuse::fuse_candidates`（与 `mt-server::fuse` 同一份实现），
> 再用 `crates/mt-eval/src/fusion_calib.rs` 的**信任校准决策规则**判定
> `auto | review | none`，与夹具的 `fusion.expected_decision` 对照。
> 兼容别名：`mt-eval fusion-gate`（同目录、同口径、同输出字节）。

## 夹具格式（serde 向后兼容）

在既有 `CandidateAlbum` 上新增两个可选字段（`#[serde(default)]`）：

- `candidates[].source_id` / `candidates[].external_id`：源标识与源侧 id；`source_trust`
  沿用既有字段，表示该源在真实形态下的可信度（校准规则按 `source_id` 从夹具候选表里取，
  缺 `source_id` 或值非有限/为负按 0.0 fail-closed）。
- `fusion`: `{ current, scenario, expected_decision, note }`，其中 `current` 是融合时的
  `Current`（本地清单当前标签），`expected_decision` 是校准期望的融合建议决策
  （`auto | review | none`），`scenario` 是场景分类。

> 夹具的 `expected.decision`（专辑级回放探针）统一写 `review`：融合夹具不进专辑级
> replay 门禁，只进 `--engine fusion` 门禁；门禁只读 `fusion.expected_decision`。

融合置信度只有三档（见 `mt_sources::fuse::fuse_candidates`）：`1.0`（≥2 源且全部一致）、
`0.8`（≥2 源支持胜出值但有分歧）、`0.5`（单源，或两源各一票的平票）。展示档位
`confidence_tier`：`high` ≥0.85（即 1.0 档）/ `review` ≥0.70（即 0.8 档）/
`low` ≥0.50（即 0.5 档）/ `unmatched`（无建议）。

## 评估口径（2027-01-01 重校准：信任校准的融合决策规则）

**旧口径（只看 confidence，仅作对照，不再门禁）**：`confidence >= MIN_AUTO` → auto，
否则 `>= MIN_REVIEW` → review，否则 none。问题：`fuse_candidates` 的 confidence 只看票数、
不看 `source_trust`，「高质源 2:1 真配对」与「低质源 2:1 误配」同属 0.8 档，
「低质源一致」还会拿 1.0 档。

**新口径**（阈值全部来自 `crates/mt-eval/src/thresholds.rs`，门禁判定在 `fusion_calib.rs`）：

```text
每条融合建议（字段级）：
  winner_trust  = 胜出值支持源（p.sources）里最高 source_trust
  dissent_trust = 反对值（p.alternatives）来源里最高 source_trust（无反对则无）
  trust_conflict = dissent_trust > winner_trust（严格大于；同级不算冲突）
  auto   iff confidence >= 0.80 && support >= 2 && winner_trust >= 0.85 && !trust_conflict
  review iff confidence >= 0.50（未满足 auto 时）
  none   否则
整条专辑（保守聚合）：
  none   没有融合建议（当前标签已与所有源一致）
  auto   全部建议都 auto
  review 任一建议 auto/review
  none   否则
train / holdout：golden::is_holdout_id(album.id) 划分（30% holdout）；门禁只看 train，holdout 只报告。
```

### 阈值与依据

| 常量 | 值 | 语义 | 为什么是这个数 |
|---|---|---|---|
| `MIN_AUTO` | 0.80 | 融合建议 auto 的 confidence 下限 | 维持既有值（上调 0.85 会误杀高质源 0.8 档真配对，见 `thresholds.rs`） |
| `MIN_REVIEW` | 0.50 | 低于此分判 none（否则 review） | 保留；单源/平票固定 0.5 档 → review |
| `FUSION_MIN_SUPPORT` | 2 | 胜出值最少独立源数 | 多源同值加成硬规则：单源自己说自己对不算笃定 |
| `FUSION_MIN_WINNER_TRUST` | 0.85 | 胜出源最高信任下限 | 对齐生产 `source_trust_for`（discogs 0.85 / nfo 0.9 / 默认 0.9 / qq·netease 0.45）与展示档位 `TIER_HIGH_MIN` 0.85；0.80 会放行「iTunes 0.8 + deezer 0.85 凑多数」，0.90 会把 Discogs 0.85 边界卡死 |
| `FUSION_MAX_CONFLICT_MISADOPT` | 0.0 | 冲突场景误采纳率上限 | 冲突场景（存在 `alternatives`）里不允许任何危险 auto，与既有 `dangerous == 0` 同口径 |
| `FUSION_MIN_TIER_AGREEMENT` | 0.95 | 高置信档（最高建议 confidence = 1.0）里符合 expected 的比例 | 旧口径下高置信档会放行「低质源一致」危险 auto，一致率跌到 0.667；0.95 允许极少量边界样例但拦系统性漂移 |

### 门禁判定（`fusion_verdict`，train 口径）

阻断条件（任一成立即 `失败`，exit 1）：

- 夹具为空 / 全部夹具都没有 `fusion` 字段；
- 无融合建议（`none`）的夹具里，有 `expected_decision != "none"` 的（漏判）；
- train 失败样例（`calibrated_decision != expected_decision`）非空；
- train `dangerous`（期望非 auto、校准却 auto）> 0；
- train 冲突场景误采纳率 > `FUSION_MAX_CONFLICT_MISADOPT`（0.0）；
- train auto recall（`auto_correct / expected_auto`）< `MIN_AUTO_RECALL`（0.95）；
- train 高置信档一致率 < `FUSION_MIN_TIER_AGREEMENT`（0.95）；
- 覆盖度校验：train 必须同时包含高置信档夹具、冲突场景夹具、至少一条 review 档夹具
  （防止夹具被删到「全是 auto」而门禁虚绿）。

holdout 不参与阻断，但会在 JSON 与报告里单列。

## 场景覆盖（19 张夹具）

文件：`a-unanimous-majority.jsonl`（4 张旧）、`b-single-risk.jsonl`（4 张旧）、
`c-calibrated-trust.jsonl`（11 张，2027-01-01 新增信任校准夹具）。

| 场景 | 条数 | 真实形态 | 期望 |
|---|---|---|---|
| `unanimous` | 5 | MB/Discogs/iTunes 等对标题/年份/歌手完全一致；含「高质源 + 低质源一致」（auto）、「低质源一致」（review）、「当前标签已一致无建议」（none）、「全字段多源可信」（auto） | auto / review / none |
| `majority_split` | 5 | 高质源 2:1 或 3:1 原版值 vs 再版/改版；含 2:2 平票但胜出组信任更高（auto） | auto |
| `single_source` | 4 | 仅 iTunes 或本地 NFO 单源；两源各一票平票（0.5 档）；标题多源可信但年份只有单源（保守聚合整条 review） | review |
| `low_quality_risk` | 5 | 低质源 2:1 / 一致把歌手/专辑误配成「群星」，或胜出源信任不够 / 反对源信任更高 | review |

### 新增 11 张（`c-calibrated-trust.jsonl`）覆盖的规则分支

| id | split | 形态 | 校准结果 |
|---|---|---|---|
| `fusion-unanimous-high-plus-low-trust` | train | MB 0.9 + Discogs 0.9 + 网易云 0.6 一致 | auto（胜出信任 0.9） |
| `fusion-unanimous-low-trust` | holdout | 网易云 0.6 + QQ 0.55 一致误配（conf 1.0） | review（胜出信任 0.6 < 0.85） |
| `fusion-three-source-majority` | holdout | MB 0.9 + Discogs 0.9 + NFO 0.95 多数 vs iTunes 0.8 | auto（胜出 0.95，无冲突） |
| `fusion-majority-medium-trust-winner` | train | iTunes 0.8 + 网易云 0.6 多数误配 vs MB 0.9 | review（胜出 0.8 < 0.85 且冲突） |
| `fusion-majority-higher-trust-dissent` | holdout | iTunes 0.8 + deezer 0.85 多数误配 vs NFO 0.95 | review（胜出 0.85 过线，但反对 0.95 > 0.85 冲突） |
| `fusion-tie-two-two-trusted-winner` | train | MB 0.9 + Discogs 0.9 vs iTunes 0.8 + 网易云 0.6（2:2，源优先级胜出） | auto |
| `fusion-tie-two-two-higher-trust-dissent` | train | iTunes 0.8 + deezer 0.85 vs NFO 0.95 + QQ 0.55（2:2，胜出组信任 0.85、反对 0.95） | review |
| `fusion-priority-tie-single-vote` | train | MB 0.9 vs Discogs 0.9 各一票（conf 0.5） | review |
| `fusion-noop-current-matches` | train | 当前标签已与全部源一致 → 无建议 | none |
| `fusion-mixed-field-trust` | train | 标题 1.0 auto，但年份只有 MB 单源 0.5 | review（保守聚合：任一 review → 整条 review） |
| `fusion-mixed-field-trusted` | train | 标题/歌手/专辑/年份全部多源可信 | auto |

> 注：`FusedProposal::alternatives` 只记每个落选值组的**首个来源**（按候选输入顺序），
> 夹具里把 trust 最高的反对源放在该组最前，保证 `dissent_trust` 反映真实最高反对信任。

## 实测命令与结果

```text
cargo run --locked -p mt-eval -- replay-gate --engine fusion --dir tests/golden/fusion/v1 \
  --json target/eval/replay-gate-fusion.json --report target/eval/replay-gate-fusion.md
# 兼容别名（同字节）：
cargo run --locked -p mt-eval -- fusion-gate --dir tests/golden/fusion/v1
```

当前结果（19 张；train 15 / holdout 4）：

```text
fusion: schema=mt-eval/fusion-calibration/v1 items=19 caliber="auto iff confidence >= 0.80 && support >= 2 && winner_trust >= 0.85 && !trust_conflict; else review iff confidence >= 0.50; else none; item = conservative min over proposals; split by is_holdout_id; gate on train"
  train:   total=15 expected_auto=7 auto=7 auto_correct=7 auto_recall=1.0 review=7 none=1 pass=15 dangerous=0 missed_auto=0
           conflict_items=7 conflict_auto=3 conflict_misadopted=0 conflict_misadopt_rate=0.0 high_tier=5 high_tier_pass=5 tier_agreement=1.0
  holdout: total=4  expected_auto=1 auto=1 auto_correct=1 auto_recall=1.0 review=3 none=0 pass=4  dangerous=0 missed_auto=0
           conflict_items=3 conflict_auto=1 conflict_misadopted=0 conflict_misadopt_rate=0.0 high_tier=1 high_tier_pass=1 tier_agreement=1.0
  legacy(confidence-only, non-gating): min_auto=0.80 auto=15 pass=12 dangerous=7
  proposal_confidence_hist={"0.5": 4, "0.8": 10, "1.0": 9}
  album_max_confidence_hist={"0.5": 3, "0.8": 9, "1.0": 6, "none": 1}
  by_tier={"high": 6, "low": 3, "review": 9, "unmatched": 1}
  legacy min_auto=0.80: auto=15 pass=12 dangerous=7 missed_auto=0
  legacy min_auto=0.85: auto=6  pass=13 dangerous=2 missed_auto=4
fusion gate: 通过
```

### 改前 / 改后对照

| 口径 | auto | 符合 expected | 危险误配 | 漏自动 | 冲突场景误采纳率 | 高置信档一致率 | 门禁 |
|---|---|---|---|---|---|---|---|
| 改前（旧口径 `confidence >= 0.80`，首批 8 张夹具，仅结构校验） | 6 | 6 | 2 | 0 | 未统计 | 未统计 | 不因误配失败 |
| 改前（旧口径 `confidence >= 0.80`，19 张夹具，仅作对照） | 15 | 12 | 7 | 0 | 3/7 = 0.429（train 7 条冲突里 3 条危险 auto） | 4/5 = 0.800（train 高置信档 5 条） | — |
| 改前（旧口径 `confidence >= 0.85`，19 张夹具，仅作对照） | 6 | 13 | 2 | 4 | 2/7 = 0.286 | 4/5 = 0.800 | — |
| **改后（信任校准口径，train 15 条）** | 7 | **15/15** | **0** | **0** | **0.000**（7 条冲突里 0 条误采纳） | **1.000**（5/5） | **通过（阻断项全部生效）** |
| 改后（holdout 4 条，只报告） | 1 | 4/4 | 0 | 0 | 0.000（3 条冲突里 0 条误采纳） | 1.000（1/1） | — |

> 对照口径的冲突场景误采纳率 / 高置信档一致率按同样定义（冲突场景 = 有 `alternatives`
> 的融合建议；高置信档 = 最高建议 confidence = 1.0）由逐条结果手工汇总，仅用于说明
> 「只看 confidence」会放过哪些危险 auto；正式数字以 JSON `fusion.train.*` / `fusion.holdout.*`
> 为准（这些字段只在信任校准口径下产出）。
> 另：0.80 档的旧 `low_quality_risk` 夹具（`fusion-low-quality-netease-qq`、
> `fusion-low-quality-qq-netease-album`）与新增的两条多数误配、两条「胜出信任不够/反对源信任更高」
> 夹具、以及 `fusion-unanimous-low-trust`（1.0 档）在旧口径下全部是危险 auto。

结论：

1. **信任校准规则把「票数多数」与「可信源支持」分开**：高质源 2:1 / 2:2 胜出仍可 auto
   （`fusion-majority-remaster-title`、`fusion-majority-year-reissue`、`fusion-tie-two-two-trusted-winner`），
   低质源一致（1.0 档）与低质源多数（0.8 档）一律降级 review。
2. **抬全局 `MIN_AUTO` 到 0.85 解决不了信任问题**：低质源一致的 1.0 档照样 auto（危险误配 2），
   还误杀高质源 0.8 档真配对（漏自动 4）。因此 `MIN_AUTO` 保持 0.80，信任约束放在
   `FUSION_MIN_WINNER_TRUST` / 信任冲突 / `FUSION_MIN_SUPPORT` 上。
3. **`--set tests/golden/v1 gate` 与 `replay-gate`（候选级 61 张）不受影响**，复跑均绿
   （阈值未变，夹具未改）。

## 已知边界与后续

- 生产侧已在迭代 8 接入同一份信任校准口径（共享实现 `mt-sources::trust`，本模块与生产侧共用同一组
  阈值/决策函数与同一张来源信任表，表值由 `production_trust_table_matches_shipped_fixture_trust_values`
  与出厂夹具逐项对齐；未知源默认 0.0 fail-closed）。`/api/match` 的 `CandidateFusion` 与顶层/字段级
  `fusion` 仍只展示（带出 `winner_trust`/`dissent_trust`/`trust_conflict`/`calibrated_decision`，不改变 `pick`）；
  后台刮削的自动采纳在既有 `MIN_SCORE`/`MIN_MARGIN`/AcoustID 等安全条件之上，要求
  `fusion.calibrated_decision == "auto"`，否则降为 review、不自动写。`fuse_candidates` 的 confidence
  仍是纯票数（信任校准通过 `calibrated_decision` 单独约束自动采纳）。
- `FusedProposal::alternatives` 只记每个落选值组的首个来源，`dissent_trust` 在真实候选顺序下
  可能低估反对源信任（只会让规则更保守，不会放宽）。
- 19 张夹具是固定样本，规模不足以给出统计意义上的 precision 承诺；门禁的作用是
  防口径漂移与规则回归，不是宣称线上精度。
- 当前随仓夹具上 `FUSION_MIN_TIER_AGREEMENT = 0.95` 实测 1.000；未来增删夹具若改到该档
  分母，需同步复核此值与 `thresholds.rs` 注释。
