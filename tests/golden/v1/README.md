# golden v1 规范（T43）

## 分层
- `known-good.jsonl`：人工精选、字段可信（fidelity=known-good），门禁只统计此层训练子集
- （扩展中）`registry.jsonl`：fidelity=registry，只做覆盖性回归，不进 recall 门禁
- holdout：按 id 稳定哈希取 30%，门禁只用 train 70%

## 字段
| 字段 | 必填 | 说明 |
|---|---|---|
| id | 是 | 稳定 id，前缀 fidelity（known-/reg-） |
| artist/album/year | 是 | 专辑级 |
| tracks[].title | 否 | 建议写全；缺省时评分走专辑级 |
| tracks[].duration_sec | 否 | 缺省给中性分 0.5 |
| expected.decision | 是 | auto/review/none |
| expected.release | auto 时 | 期望命中 release（source_trust 是源可信度） |

## 标注原则
1. 不写不确定的曲目标题/时长：宁可缺省，不编造（编造会污染回归）。
2. 决策标注与「把这个 release 灌给 decide 应得到什么」一致：期望 release 必须是候选里对的那个。
3. 干扰项由 mt-eval 确定性生成（冒名合辑 / 现场版 1/3 曲目），改动需重跑 gate。

## 歧义样例（ambiguous.jsonl）
- 4 条 `decision=review`：低可信度 / 缺标题 / 艺术家错 / 专辑+年份错 —— 专打 decide 的阈值与 margin 边界
- 2 条 `decision=auto` 近邻：短专辑（2 轨）仍应自动采用
- 门禁对 ambiguous 的要求：**failures 必须 0**（任何歧义/近邻误判即失败）

## 门禁
`cargo run -p mt-eval -- gate`，训练集 auto recall < 0.95 即失败（CI 用）。
当前基线（2026-11-21）：15 张 / train 12 / holdout 3 / recall 1.000。

## 待办
- [ ] 300 张：其中 known-good ≥ 120（每周补 20–30，标注清单化）
- [ ] 歧义样例（expected=review/none）各 ≥ 20，专打 decide 边界
- [ ] registry 覆盖中文老歌、欧美冷门、多碟等形态