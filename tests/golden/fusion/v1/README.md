# 多源融合校准夹具（#1031 第 4 片 / 设计 §3）

> 与 `tests/golden/candidates/v1/` 的 61 张夹具**分开存放**，不改变既有候选级 replay 的
> schema、夹具数量与 8 类硬例门禁断言。本目录由 `mt-eval fusion-gate --dir tests/golden/fusion/v1`
> 加载（`load_fusion_dir`），逐条跑 `mt_sources::fuse::fuse_candidates`（与 `mt-server::fuse`
> 同一份实现），输出机器可读的 confidence 分布与 `MIN_AUTO` 对照。

## 夹具格式（serde 向后兼容）

在既有 `CandidateAlbum` 上新增两个可选字段（`#[serde(default)]`）：

- `candidates[].source_id` / `candidates[].external_id`：源标识与源侧 id；`source_trust`
  沿用既有字段，表示该源在真实形态下的可信度。
- `fusion`: `{ current, scenario, expected_decision, note }`，其中 `current` 是融合时的
  `Current`（本地清单当前标签），`expected_decision` 是校准期望的融合建议决策
  （`auto | review | none`），`scenario` 是场景分类。

融合置信度只有三档（见 `mt_sources::fuse`）：`1.0`（≥2 源且全部一致）、
`0.8`（≥2 源支持胜出值但有分歧）、`0.5`（单源）。每条夹具按最高建议 confidence
与 `MIN_AUTO` / `MIN_REVIEW` 得到融合建议决策，与 `fusion.expected_decision` 对照。

## 场景覆盖（8 张夹具）

| 场景 | 条数 | 真实形态 | confidence | 期望 |
|---|---|---|---|---|
| `unanimous` | 2 | MB/Discogs/iTunes 对标题/年份/歌手完全一致 | 1.0 | auto |
| `majority_split` | 2 | MB+Discogs 原版值 vs iTunes 再版/改版（高质源 2:1） | 0.8 | auto |
| `single_source` | 2 | 仅 iTunes 或本地 NFO 单源给出建议 | 0.5 | review |
| `low_quality_risk` | 2 | 网易云/QQ 低质源 2:1 把歌手/专辑误配成「群星」/同名精选集，MB/Discogs 反对 | 0.8 | review |

关键观察：`fuse_candidates` 的 confidence 只看票数，不看 `source_trust`，因此
「高质源 2:1 真配对」与「低质源 2:1 误配」同属 0.8 档。

实测命令：`cargo run -p mt-eval -- fusion-gate --dir tests/golden/fusion/v1`

```text
fusion: schema=mt-eval/fusion-calibration/v1 items=8 min_auto=0.80 auto=6 pass=6 dangerous=2
  proposal_confidence_hist={"0.5": 2, "0.8": 5, "1.0": 4}
  album_max_confidence_hist={"0.5": 2, "0.8": 4, "1.0": 2}
  min_auto=0.80: auto=6 pass=6 dangerous=2 missed_auto=0
  min_auto=0.85: auto=2 pass=6 dangerous=0 missed_auto=2
```

结论：**维持 `MIN_AUTO = 0.80`，不上调至 0.85**（依据记入 `thresholds.rs`）。
把 `MIN_AUTO` 试调到 0.85 后复跑 `replay-gate --dir tests/golden/candidates/v1`：
`cand-empty-no-local-titles`（0.834）与 `cand-empty-tags-tanya-noalbum`（0.846）
两张真实 auto 夹具被误杀成 Review（train failures=2，门禁转红），违反设计 §4
「replay-gate 全绿、无回归」。因此保留 0.80；0.80 档的 2 条低质源 2:1 误配风险
记为残余，后续应在 `fuse_candidates` 的 confidence 里引入 `source_trust` 权重，
而不是靠抬高全局 auto 阈值。当前 0.80 下两条门禁复跑均绿：
`--set tests/golden/v1 gate`（train auto recall 1.000）与 `replay-gate`
（61 张全绿，train auto 43/43、holdout 9/9）。
