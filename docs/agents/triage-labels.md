# Triage Labels

本仓库的标签词表。**标签不是唯一状态载体** —— 每个 issue 正文首行还要写 `状态：<值>`。
任何一处被改动都不应让门禁失效（2026-12-02 的门禁③失效就是这么来的：一个并发任务把
`needs-decision` 改成了 `ready-for-agent`，门禁随即认为"无 needs-decision 指向"）。

| 标签 | 含义 | 谁能建 | 谁能改 |
|---|---|---|---|
| `auto-detected` | 自动化检测到的缺陷（真实测试失败 / 真实行为 bug） | 巡检、迭代 | 任何人 |
| `needs-decision` | **需要人做产品/设计裁决，自动化不得动** | 任何任务 | 仅人 |
| `bug` | 用户可感知的缺陷 | 任何任务 | 任何人 |
| `legacy` | 遗留前端模式（现在应由 lint 规则覆盖，不再建单） | — | — |
| `needs-triage` | 维护者待评估。**只在新建时打，受理后摘除** | 任何任务 | 任何人 |
| `ready-for-agent` | 口径已明确、可直接开工 | 人 | 人 |
| `ready-for-human` | 需要人写代码 | 人 | 人 |
| `wontfix` | 不做 | 人 | 人 |

## 硬规则

1. **`needs-decision` 与 `ready-for-agent` 互斥。** 前者是"停下等人"，后者是"可以开工"。
   2026-12-02 之前 7 个 `需裁决` 单全挂在 `ready-for-agent` 下，等于告诉 agent"这些可以领走"。
2. **`needs-triage` 挂满全部自动单等于没挂。** 受理即摘。
3. **门禁③查的是「标签 ∪ 正文 `状态：needs-decision`」的并集**，不只看标签。
4. `legacy` 标签下的守卫类 issue 不再新建 —— 结构约束交给 ESLint / clippy，
   见 `docs/automation/testing.md`。
