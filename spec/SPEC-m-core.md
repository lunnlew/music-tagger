# SPEC-m-core · 领域模型与不变量

Status: draft · 2026-11-21

## Objective

全系统的类型契约与纯逻辑：`TagSet`、`TagPatch`/`ConfirmedPatch`、`TagVersion`/`Commit`、`MatchCandidate`、`ScoreBreakdown`；打分、专辑级对齐、模板渲染、归一化、字段 diff、版本比较。

## Scope

- 包含：类型定义；打分函数与权重；匈牙利对齐 + 时长向量；模板解析与渲染；规范化（大小写/全半角/标点/简繁钩子）；结构化 diff；版本链可达性判定。
- 不包含：任何 IO、数据库、HTTP、UI（依赖规则 #1：不得依赖 tokio / rusqlite / lofty / axum）。

## Depends on

无。仅 `serde` / `thiserror` / `chrono` / `uuid`。

## Key decisions

| 决策 | 出处 |
|---|---|
| `ConfirmedPatch` 与 `TagPatch` 是两个类型，写接口只收前者（I3、I10） | §4 |
| 打分权重：标题 .32 / 艺术家 .18 / 专辑 .14 / 时长 .16 / 轨号 .10 / 源可信 .06 / 年份 .04 | §7.3 |
| 专辑级对齐用全局最优分配，硬约束时长 >10s 禁边 | §7.1 |
| 模板支持 `{field}`、`{field:02}`、`[...]` 条件段 | §9.1 |
| 归一化不改变写回值，只用于比较 | §7.4 |

## Acceptance

- **proptest**：任意 `TagSet` 渲染模板不 panic；同一输入两次打分完全相等；`diff(a,b)` 与 `diff(b,a)` 的增删集合互反。
- **对齐**：正常 / 轨号错位 / 缺轨三组用例，唯一最优解与多解（歧义）都能判定。
- **编译期**：没有 `ConfirmedPatch` 时无法调用写接口（`trybuild` 用例）。
- **版本**：随机 100 步「写入 → 回退」序列后，可达版本集合闭包正确。
- 单元测试覆盖率不作为指标；以不变量用例全绿为准。

## Designs

无（后端）。
