# 候选级 golden v1（#8 切片A）

> 状态：2026-12-01 首批 10 张。父 issue #8「候选级 golden + replay + CI 门禁」的窄切片 A。
> 与 `tests/golden/v1/` 的分工：v1 测「答案候选自己的分够不够」；本目录测**真实候选
> 列表**——候选来自多源，差异是真实世界的（艺人写法、Live/Remaster、错年份、部分曲目），
> **禁止从答案合成候选**。

## 为什么单独一套

`mt-eval::eval::candidates_for(album)` 用 `expected.release` 反推候选（decoy 也是答案变换）。
这能测打分尺度，但测不到「候选生成/取舍」本身错了：真实链路里正确 release 可能输给
同名的 Live/Remaster 版、错年份版或部分曲目源。本目录把候选**手写死**，replay 只跑
`mt_core::score_album` + `mt_core::decide` 这条真实识别路径。

## 文件与字段

一行 = 一张本地专辑 + 该专辑的真实候选列表：

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 稳定 id；同时是 holdout 哈希输入（见下） |
| `hard_case` | 是 | 硬例类别，小写 `a-z0-9_`；首批要求覆盖 8 类（见下表） |
| `note` | 建议 | 人读说明：这条在测哪种真实差异 |
| `artist` / `album` / `year` | 是 | 本地专辑标签（缺 artist/album 会被校验拒绝） |
| `tracks[]` | 是 | 本地曲目；`title` 可缺省（空标签），`duration_sec` 缺省按 0（缺时长） |
| `tracks[].artist/album/year` | 否 | 逐曲覆盖；合辑用逐曲 artist，缺省回落到专辑值 |
| `candidates[]` | 是 | 真实候选；顶层字段与 `mt_core::ReleaseCandidate` 对齐 |
| `candidates[].tracks[]` | 否 | 逐曲字段可省，artist/album/year/source_trust 从候选层继承 |
| `expected.decision` | 是 | `auto` / `review` / `none` |
| `expected.release_id` | auto 必填 | 必须是 `candidates[].release_id` 之一；review 可选（优先核对项） |

`mt-eval::replay::validate_album` 会逐条检查：id/hard_case 非空且合法、本地曲目非空、
候选非空、同专辑 release_id 唯一、decision 合法、auto 必须有 release_id、expected
release 必须存在。`load_dir` 另外检查 id 全局唯一与 8 类硬例齐全。

## 首批覆盖（train / holdout 是稳定哈希划分，不是手工指定）

| 文件 | hard_case | 张数 | 当前 split | 期望 |
|---|---|---|---|---|
| `script-variant.jsonl` | `script_variant` | 1 | train | auto |
| `short-cjk.jsonl` | `short_cjk` | 1 | train | auto |
| `live-remaster.jsonl` | `live_remaster` | 1 | holdout | auto |
| `feat-collab.jsonl` | `feat_collab` | 1 | holdout | auto |
| `va-compilation.jsonl` | `va_compilation` | 1 | train | auto |
| `multi-disc.jsonl` | `multi_disc` | 1 | train | auto |
| `japanese.jsonl` | `japanese` | 1 | train | auto |
| `empty-tags.jsonl` | `empty_tags` | 1 | train | review |
| `wrong-year-duplicate.jsonl` | `wrong_year_duplicate`（扩展类） | 1 | holdout | review |
| `no-match.jsonl` | `no_plausible_candidate`（扩展类） | 1 | holdout | none |

8 类必检硬例见 `mt_eval::replay::REQUIRED_HARD_CASES`；`wrong_year_duplicate` 与
`no_plausible_candidate` 是额外覆盖（多源年份冲突、无候选可认），不参与「8 类齐全」判定。

## holdout 与门禁

- holdout：沿用 golden v1 的 `is_holdout_id`（`stable_fnv1a(id)` 前 8 位 mod 100 < 30）。
  **只报告，不阻断**；门禁只用 train。
- 候选级门禁（`mt_eval::replay::run_replay_gate`）：
  1. 夹具集合非空且 8 类齐；
  2. train 没有任何失败（expected review/none 却 auto、auto 选错 release、漏 auto 都算）；
  3. train auto recall ≥ 0.95（沿用既有 golden 门禁阈值，不改旧阈值）。
- 当前基线（2026-12-01，10 张）：
  - train 6：auto 5/5 正确，auto precision 1.000，Wilson 95% 下界 0.566，dangerous 0，失败 0；
  - holdout 4：auto 2/2 正确，auto precision 1.000，Wilson 95% 下界 0.342，dangerous 0，失败 0。

## 报告（`mt-eval replay --json <path>`）

确定性 JSON（`schema=mt-eval/candidate-replay/v1`）：
- `total` / `train` / `holdout`；
- `hard_case_coverage`（BTreeMap，键序稳定）与 `missing_hard_cases`；
- `train_stats` / `holdout_stats`：expected/got 计数、3×3 `confusion`（auto/review/none）、
  `auto_precision`、`auto_precision_wilson_lower_95`（公式手写，z=1.96）、`auto_recall`、
  `decision_accuracy`、`dangerous`、`failures`（失败样例带 id、expected/got、`diff` 字段、
  expected/got release id 与全部候选分数对照）；
- `items`：全部条目按 id 升序，逐条含决策与候选分数；候选分数按
  （score 降序，同分 release_id 升序）排序——同一输入连续 replay 的序列化值逐字节一致
  （库测试 + `tests/replay_cli.rs` 双重守护）。

## 标注原则

1. 候选必须是多源真实形态：同一张碟的不同版次/写法、部分曲目、错年份、VA 拍平、
   bonus track、KTV 伴奏等，不得从 `expected.release` 反推生成。
2. `expected` 标的是**正确行为**，不是「引擎现在的输出」：无法在近似候选间可靠区分时
   标 `review`；候选全不沾边时标 `none`；只有确定该自动采纳时才标 `auto`。
3. 改候选或 expected 必须重跑 `cargo test -p mt-eval` 与候选级门禁，并在 PR 说明原因。

## 剩余 AC（父 issue #8）

- [ ] fixtures ≥ 60 张（本批只 10 张；按类别补齐更多真实专辑）；
- [ ] CI 接线（`mt-eval replay` 进 CI；当前仓库 PR/push 不跑 CI，需随 tag/dispatch 方案落地）；
- [ ] 字段级 F1（当前只到专辑级决策与 release 命中，不评逐字段 precision/recall）。
