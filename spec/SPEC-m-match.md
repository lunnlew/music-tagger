# SPEC-m-match · 匹配与准确率

Status: draft · 2026-11-21

## Objective

把本地文件对应到正确的 release/recording：归一化、候选召回、打分、**专辑级全局对齐**，并保证可解释与可评估（§25）。

## Scope

- 包含：归一化（大小写/全半角/标点/简繁钩子）；query 构造与多变体；候选召回；打分与 breakout；匈牙利对齐 + 时长向量指纹；消歧（合辑/多碟/版本标记）；文件名兜底解析；候选 Top3 与逐字段 diff。
- 不包含：写入（m-tagger）、源适配（m-sources）、前端展示（m-web）。

## Depends on

m-core、m-sources。

## Key decisions

| 决策 | 出处 |
|---|---|
| 专辑级联合匹配，不逐曲独立决策 | §7.1 |
| 时长向量指纹：均值差 <3s 为强证据 | §7.1 |
| 打分权重与阈值（0.85/0.60），`breakdown` 必须可展示 | §7.3 |
| 可解释性是硬要求：每个候选展示分项得分 | §7.3 |
| 歧义（Top1−Top2 < 0.05）强制人工 | §25 |

## Acceptance

- **golden-v1**（300 张分层专辑）：auto precision ≥ 99%、album exact ≥ 95%、coverage ≥ 60%、lyric accept ≥ 98%（§25.2）。
- **对齐**：正常 / 错位 / 缺轨三组用例清晰区分；多解时判定为歧义并进复核。
- **可解释**：每个候选能输出 `breakdown` 各项（标题/艺术家/时长/轨号…）。
- **回归门禁**：`mt-eval` 上 precision 降 >0.5% 或 album exact 降 >1% 即阻断合并。
- **兜底**：全空标签文件按文件名解析，置信度 `source_trust=0.4` 正确体现。

## Designs

`match` 屏（对齐表）；`review` 屏（复核与打分构成）。