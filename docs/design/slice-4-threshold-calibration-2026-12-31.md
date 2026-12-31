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
