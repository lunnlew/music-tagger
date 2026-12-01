# mt-core margin / 字段置信度边界：变异实测记录（#7 AC4，#410 评审修复轮）

对象：`crates/mt-core/src/recognize.rs`、`crates/mt-core/src/quality.rs` 的边界单测
（分支 `auto/20261202-marginbounds`）。

本文件是 PR body 的证据底稿：**每条用例的鉴别力**（哪次小幅突变能让它变红），
以及 5 条「期望 fail-closed 行为」的 `#[ignore]` 用例在当前实现下的红/绿状态。

> 口径声明：5 条 `#[ignore]` 用例断言的是**期望行为**，不是当前实现。
> 口径待 **#412** 裁决（NaN / 非法统计计数的 fail-open 三条）；
> Wilson `k>n` 与 mt-eval 参考实现（`crates/mt-eval/src/replay.rs` 的
> `wilson_lower_95`）的口径分歧见 **#413**。
> 先例：`crates/mt-server/src/tests.rs:1131`（「实现 bug 不是用例问题」+ `#[ignore]`）
> + OPEN issue **#343**。
> **不要**为了让它们绿而改生产逻辑——那是 #412 的裁决范围。

## 1. 怎么跑

```sh
# 常规（含 ignored 统计）
docker run --rm -v "D:\workspace\music-tagger-wt-marginbounds:/app" \
  -v mt-cargo-reg:/usr/local/cargo/registry -v mt-target-marginbounds:/target \
  -e CARGO_TARGET_DIR=/target -w /app rust:1.96 cargo test -p mt-core

# 只看 5 条 #[ignore] 用例（它们在当前实现下应全红）
docker run --rm -v "D:\workspace\music-tagger-wt-marginbounds:/app" \
  -v mt-cargo-reg:/usr/local/cargo/registry -v mt-target-marginbounds:/target \
  -e CARGO_TARGET_DIR=/target -w /app rust:1.96 \
  cargo test -p mt-core --lib -- --ignored

# 变异矩阵用这一条（普通 + ignored 一起跑，一次拿到全部红/绿）
cargo test -p mt-core --lib -- --include-ignored
```

`mt-target-marginbounds` 是本任务专用 target 卷，不动共享的 `mt-target`。

## 2. 计数

| 阶段 | lib 单测 | trybuild | proptest | doc |
|---|---|---|---|---|
| 基线 `a4fa1e7` | 127 passed | 1 | 3 | 0 |
| 本轮（修复轮后） | **149 passed / 5 ignored** | 1 | 3 | 0 |

`--ignored` 单独跑：**0 passed / 5 failed**（当前实现未满足期望行为 = 缺陷被钉住）。
`--include-ignored` 在候选修复下：**154 passed / 0 failed**（5 条期望行为全部转绿，
149 条既有用例不受影响）。

## 3. 变异矩阵

每次只改一处、跑 `--include-ignored`、立刻还原（三文件 SHA-256 事后校验一致）。
「新用例变红 / 既有用例变红」两列分开列；`ignored` 列写该突变下 5 条期望行为用例
的状态（仍红 = 缺陷仍在；转绿 = 该突变满足了这条期望）。

| # | 突变 | 新用例变红 | 既有用例变红 | ignored 5 条 |
|---|---|---|---|---|
| M1 | `margin < min_margin` → `<=` | `min_margin_equal_is_not_ambiguous`、`zero_margin_with_zero_threshold_is_adopted` | — | 5 条仍红 |
| M2 | `margin < min_margin` → `>` | `all_equal_scores_have_zero_margin`、`min_margin_slightly_above_is_not_ambiguous`、`min_margin_slightly_below_is_ambiguous`、`min_score_equal_is_adopted`、`single_candidate_margin_equals_its_score`、`zero_margin_with_positive_threshold_is_ambiguous` | `recognize::duplicate_candidates_are_ambiguous`、`recognize::exact_match_is_adopted_with_margin` | 5 条仍红 |
| M3 | 单候选第二名 `unwrap_or(0.0)` → `unwrap_or(*first)` | `min_score_equal_is_adopted`、`single_candidate_below_min_score_keeps_its_margin`、`single_candidate_margin_equals_its_score` | — | 5 条仍红 |
| M4 | 关掉 `min_score` 闸门 | `min_score_below_is_rejected`、`negative_scores_never_pass_min_score`、`single_candidate_below_min_score_keeps_its_margin` | — | 5 条仍红 |
| M5 | `min_score` 的 `<` → `<=` | `min_score_equal_is_adopted` | — | 5 条仍红 |
| M6 | NaN margin 判为歧义 | — | — | **`nan_second_score_must_be_ambiguous` 转绿**（该突变满足了它） |
| M7 | NaN 最高分不采纳（`best=None` + `ambiguous=true`） | — | — | **`nan_top_score_must_not_be_adopted`、`nan_source_trust_must_not_be_auto_adopted` 转绿** |
| M8 | `normalized_total` 去掉 `.clamp(0,1)` | `normalized_total_clamps_out_of_range_confidence` | — | 5 条仍红 |
| M9 | `normalized_total` 的 `if known` → `if !known` | `normalized_total_accepts_confidence_endpoints`、`normalized_total_all_unknown_is_zero`、`normalized_total_clamps_out_of_range_confidence`、`normalized_total_ignores_unknown_field`、`score_pair_unknown_field_is_not_penalized` | `recognize::duplicate_candidates_are_ambiguous`、`recognize::empty_string_counts_as_missing`、`recognize::exact_match_is_adopted_with_margin`、`recognize::fullwidth_and_punctuation_variants_match`、`recognize::traditional_candidate_still_wins`、`recognize::wrong_version_is_not_ambiguous_with_correct`、`score::sparse_breakdown_sums_to_normalized_total` | 5 条仍红 |
| M11 | `normalized_total` 的 `if known` → `if true`（未知维度也计入） | `normalized_total_all_unknown_is_zero`、`normalized_total_ignores_unknown_field`、`score_pair_unknown_field_is_not_penalized` | `score::sparse_breakdown_sums_to_normalized_total` | 5 条仍红 |
| M12 | Wilson `p = k/n` → `p = (k+1)/n` | `min_samples_equality_starts_deciding`、`threshold_equality_branches_use_not_below`、`wilson_all_correct_lower_bound_is_below_one`、`wilson_zero_correct_lower_bound_is_zero` | `quality::state_machine_flows`、`quality::wilson_counts_wrong_answers`、`quality::wilson_penalizes_small_samples` | 5 条仍红 |
| M13 | Suspended 的 `lb >= threshold` → `>` | `threshold_equality_branches_use_not_below` | — | 5 条仍红 |
| M14 | Auto 的 `lb < threshold` → `<=` | `threshold_equality_branches_use_not_below` | — | 5 条仍红 |
| M15 | `n < min_samples` → `n <= min_samples` | `min_samples_equality_starts_deciding` | — | 5 条仍红 |
| M17 | `wilson_lower`：`n == 0` → `n == 0 \|\| k > n`（返回 None） | — | — | **`wilson_k_greater_than_n_should_be_none`、`out_of_range_lower_bound_must_not_release_probation` 转绿** |
| M18 | 空列表 `ambiguous: false` → `true` | `empty_scores_have_no_best_and_zero_margin`、`min_score_below_is_rejected`、`negative_scores_never_pass_min_score`、`single_candidate_below_min_score_keeps_its_margin` | `recognize::no_candidate_is_not_adopted` | 5 条仍红 |
| M19 | `source_trust` 去掉 `.clamp(0,1)` | `score_pair_clamps_source_trust_to_unit_interval` | — | 5 条仍红 |
| FIX | 候选修复（M6+M7+M17 合并：NaN 守卫 + `k>n → None`） | — | — | **5 条全部转绿**，149 条既有用例全绿 |

## 4. 5 条「期望 fail-closed 行为」用例（`#[ignore]`）

| 用例 | 期望行为（一句话） | 当前实现 | 状态 |
|---|---|---|---|
| `recognize::nan_top_score_must_not_be_adopted` | NaN 最高分 → 不采纳（`best == None`）且判歧义 | 绕过 `min_score`/`min_margin`，直接采纳 | ignored（当前实现下红） |
| `recognize::nan_second_score_must_be_ambiguous` | 第二名 NaN → margin 不可算，必须判歧义 | margin=NaN，`NaN < min_margin` 恒 false → 不歧义 | ignored（当前实现下红） |
| `recognize::nan_source_trust_must_not_be_auto_adopted` | `source_trust = NaN` + ≥2 候选 → NaN 排第一但不得自动采纳、必须判歧义 | NaN 候选被自动采纳且不标歧义 | ignored（当前实现下红） |
| `quality::wilson_k_greater_than_n_should_be_none` | `k > n` 属非法计数 → 返回 `None`（与 mt-eval `wilson_lower_95` 一致） | 返回 `Some(NaN)` | ignored（当前实现下红） |
| `quality::out_of_range_lower_bound_must_not_release_probation` | 非法计数下状态机**不放行**（Probation 不得回 Auto） | NaN 比较恒 false → Probation 被放回 Auto | ignored（当前实现下红） |

`nan_source_trust_must_not_be_auto_adopted` 刻意用**两个**候选：只有一个候选时排序
不发生比较，「NaN 排第一」根本没被钉住（把 `total_cmp` 换成
`partial_cmp(...).unwrap_or(Equal)` 后 lib 用例仍全绿）。

## 5. 仍未覆盖

- `min_score` / `min_margin` 传 NaN 或负值的调用侧（`MIN_SCORE`/`MIN_MARGIN` 是常量，
  但 `pick_by_margin` 是 `pub`，外部可传任意 `f64`）。
- `min_margin` 为负（恒满足，等于关掉闸门）——只覆盖了 `min_margin == 0`。
- Wilson `n` 极大（`u64::MAX`）时的 `k as f64 / n as f64` 精度损失。
- 端到端写入授权链（`crates/mt-server/src/policy.rs` 的 `NaN < threshold` → `Action::Write`）
  属于 mt-server 范围，本切片只在 mt-core 钉住上游语义。
