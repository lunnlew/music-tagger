# SPEC-write-guard · 写入准入闸门

Status: approved by directive · 2026-11-24
能力地图：[capability-map-library-governance.md](capability-map-library-governance.md)
依据：`docs/design/lock-wiring-gap.md` §2.3 / §3

## Objective

让**唯一写入路径**真正遵守两件事，用户设了才有效：

1. **业务锁**：被锁的曲目/库，自动流程不得覆盖其标签。
2. **分级自动化 L0–L3**：`automation_level` 决定自动流程能写到什么程度——
   L0 只读不写、L1 只补空字段、L2/L3 按精度门控覆盖。

现状是**两者都只是设置项**：`patches::apply_patch` 零次查锁；
`policy::decide` 只在自己的单测里被调用；`automation_level` 写入前从不读。
本能力把它们接到写入路径上。

## Scope

- 包含：
  - `patches::apply_patch` 写前做准入判断（`policy::decide` + `locks::effective_locks`）
  - 区分**手动**（`ConfirmSource::User`）与**自动**（Policy / Import）：
    手动绕过自动分级，但**仍尊重业务锁**（锁是用户自己设的，不该挡住用户自己改）
  - `Action::Blocked` → 跳过该字段，回报 `skip_reason = "locked:<scope>"`
  - `Action::Suggest` → 不自动写，转复核队列
  - 审计：因锁跳过写 `op_log`；准入决策结果进任务报告
- 不包含：
  - 锁的界面（→ `lock-console`）
  - 撤销（→ `revert`）
  - 字段级锁（见能力地图「明确不在这一轮」）
  - 改 `policy.rs` 的决策规则本身（规则已定且有单测，本能力只负责调用它）

## Depends on

m-core（`policy::Level/Action/PolicyInput`）、m-db（`lock` 表、`op_log`）、
m-server（`patches.rs` 是唯一写入路径）。

## Key decisions

| 决策 | 理由 |
|---|---|
| 准入判断放在 `apply_patch` **内部**而不是各调用方 | 各调用方（`/api/patches`、`/api/scrape/mark-applied`、批量、导入）都走它，接一处就全覆盖；漏一个就是一个漏洞 |
| **所有**用户手动动作（改字段、回退）都绕过业务锁 | 业务锁的语义统一为「**挡自动流程，不挡用户自己**」。分级自动化管的是「自动流程能写多狠」；业务锁同理。回退也是用户动作，见 `SPEC-revert.md` |
| `Action::Suggest` 落在复核队列而非直接拒绝 | 复核队列已存在（`scrape_proposal`），复用它；用户可在队列里一键应用 |
| `skip_reason` 写进写入结果而不是日志 | 设计 §20.6 要求「因锁跳过要出现在任务报告里，而不是静默消失」；写入结果已经有 `fields/outcome` 字段可扩展 |
| 锁的判定用 `locks::effective_locks`（含库级继承） | 已有实现且有单测（库级锁必须覆盖曲目）；不重复实现继承逻辑 |
| 曲目级锁与库级锁都阻断**自动写入**，但不阻断**读取与建议** | 锁的语义是「别改我的数据」，不是「别看我的数据」 |

## Acceptance

- **锁住的不被自动覆盖**：给曲目加业务锁 → 自动写回（`scrape/mark-applied`）被跳过，
  结果里含 `skip_reason = "locked:track"`，且文件标签未变。
- **库级锁覆盖曲目**：`lock` 表插一条 `scope=library` → 该库任意曲目自动写回被跳过，
  `skip_reason = "locked:library"`。
- **手动编辑不受分级影响**：`automation_level = 0` 时，`/api/patches` 手动改字段仍然写入成功。
- **手动编辑不被业务锁挡住**：手动 patch 不检查业务锁（统一语义：锁挡自动流程，不挡用户自己）。
- **L0 真的只读**：`automation_level = 0` → 自动写回全部不落盘，转为建议。
- **L2 精度门控生效**：自动写回置信度 0.80 的字段在 L2 下不写（policy 规则已有单测，
  本能力要保证它被调用）。
- **不回归**：现有 `patches` / `scrape` / `organize` 测试全绿；workspace 测试 0 失败；
  clippy `-D warnings` 干净。
- **有调用点**：能指出「谁调用了准入判断」——`apply_patch` 内部单点。

## Designs

`docs/design/lock-wiring-gap.md` §3「S0-1 让写入路径遵守锁与分级」。

## Out of Scope (Deferred)

- 字段级锁（`lock` 表加 `field` 列）
- 「因锁跳过率」统计（→ `lock-console` 一起做，需要界面看）
- 自保锁 / 工程锁接入写入路径（本轮只做业务锁）
- 把 `op_log` 纳入现有审计查询接口的展示（`/api/logs` 已存在，本轮只写进去）

## Open Questions

- 手动编辑是否也该被业务锁挡住？**已决：不挡**（锁是防自动流程，不是防用户自己）。
  统一语义已写进本规格与 `SPEC-revert.md`。
- `automation_level` 的置信度从哪来？当前建议：建议 payload 里的置信度，缺失时按 1.0
  （等价于「来源已确认」）。**实现时按现有 `scrape_proposal` payload 结构核对**。
