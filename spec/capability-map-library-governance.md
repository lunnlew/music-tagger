# Capability Map: 库治理与安全（Library Governance & Safety）

> 状态：approved by directive · 2026-11-24
> 依据：`docs/design/competitor-gaps.md`（竞品差距）、`docs/design/lock-wiring-gap.md`（锁的断点核对）
> 上级地图：[capability-map.md](capability-map.md)（项目架构的 12 个模块，**不变**）
>
> 本地图描述的是**横切既有模块的能力**，不是新的 crate。
> 每个能力落到既有模块里（表中「落在哪」一列），模块 id 与依赖方向仍以架构地图为准。

## 为什么有这张地图

核对发现一类系统性问题：**引擎写好了、测试也齐，但没接到关键路径上**。

| 能力 | 引擎 | 断点 |
|---|---|---|
| 业务锁 | `lock` 表 + `locks::*` + `/api/locks` | `patches::apply_patch` 零次查锁；前端零调用 |
| 分级自动化 L0–L3 | `policy::decide`（含 `locked → Blocked`） | 只在自己的单测里被调用；`automation_level` 写入前从不读 |
| 版本回退 | API + 界面**都已存在**，但**回退一直失败**（三处真 bug：`TagSet` 旧快照反序列化失败、`extras` 污染补丁、`lyrics` 漏回退） | 已修（见 `SPEC-revert.md`）；审计区分也已完成（2026-11-25）：回退记为 `origin=revert:<版本>`，与手工编辑/批量/文件名补全/刮削可分 |
| 文件监听 | `watch.rs::PollWatcher` | 只有 `mod watch;`，无路由、无后台线程 |

**共性**：用户以为「设了就有保护」，实际没有。这是**数据丢失类**问题，优先级高于任何新功能。

## 模块表

| Module id | 职责 | 落在哪 | 依赖 |
|---|---|---|---|
| `write-guard` | 写入准入闸门：锁与分级自动化在**唯一写入路径**上真正生效 | m-server（`patches.rs`）、m-core（`policy`）、m-db（`lock` 表） | — |
| `lock-console` | 锁的可见性与操作：曲目页锁定标识、加解锁、批量操作前提示 | m-api、m-web | `write-guard` |
| `revert` | 撤销标签写入：**已存在但一直失败**，本轮修好（见 `SPEC-revert.md` 实测三处）+ 审计可区分 + 来源展示 | m-core（`TagSet` 反序列化）、m-server、m-web | `write-guard` |
| `batch-edit` | 批量文本动作（大小写 / 查找替换 / 正则 / 去空白）+ 可保存的动作组 | m-core（`Field`）、m-server、m-web | `write-guard` |
| `name-to-tag` | 文件名 → 标签：可配置模板 + 预览 | m-scan（解析器）、m-server、m-web | — |
| `lib-integrity` | 缺失专辑/曲目追踪：按发行版应有曲目对比库内，产出「待补」清单 | m-sources、m-server、m-web | — |
| `auto-watch` | 服务端文件监听：新增文件自动排队处理 | m-scan、m-server | — |

## 构建顺序

```
write-guard  ──┬─→ lock-console
                ├─→ revert
                └─→ batch-edit

name-to-tag      （独立）
lib-integrity    （独立）
auto-watch       （独立，但最后做：先有稳定的写准入再谈全自动）
```

依赖理由：

- `lock-console` 依赖 `write-guard`：界面显示「已锁定」之前，锁必须**真的锁得住**，
  否则只是给用户虚假的安全感。
- `revert` 依赖 `write-guard`：回退本身是一次写入，**必须也受锁与分级约束**，
  否则「撤销」会成为绕过保护的漏洞。
- `batch-edit` 依赖 `write-guard`：批量写入走同一条 `apply_patch`，
  闸门接好后批量动作自动受保护，不需要重复实现。
- `auto-watch` 放最后：全自动意味着「没人在看的时候自动改文件」，
  在准入闸门与撤销都不牢靠之前开它，风险大于收益。

## 边界规则

- 本地图的能力**不新建 crate**，只扩展既有模块；新增依赖前先问。
- 每个能力的规格文件用既有六段模板：Objective / Scope / Depends on / Key decisions / Acceptance / Designs。
- 实施中新想法进各规格的 **Out of Scope (Deferred)**，不在当前能力里长。
- 跨能力的改动（例如撤销也要写审计）走 delta spec。

## 明确不在这一轮

| 不做 | 原因 |
|---|---|
| 字段级锁 | 价值低于接线成本；`write-guard` 完成后按实际需要再评估 |
| ReplayGain / 响度 | 独立能力（另起地图），且需要后台跑 |
| 歌词抓取 | 需要选源与版权判断，另起地图 |
| 古典字段（work / conductor） | 依赖上游数据源支持度，另起地图 |
| 多用户权限 | 锁是防手滑不是权限（§20.7 已定） |

## 验收口径（贯穿所有能力）

- 每个能力落地后，`cargo test --workspace` 与 `cargo clippy -- -D warnings` 全绿
- 桌面回归 `web/e2e/specs/auth-routes.spec.ts（OL-02）` 23/23、控制台 0 错误
- 涉及界面的能力，设计工作台实测（`check_design` + `look_design`）无问题项
- **能力被调用**：每个能力都要能指出「谁在调用它」——只有定义和单测不算完成
  （这条来自 `docs/design/lock-wiring-gap.md` §5 的教训）

## 交付状态（2026-11-25）

七个模块全部落地，每个都有规格、实现、自动化测试与端到端验证。

| 模块 | 规格 | 状态 | 关键验证 |
|---|---|---|---|
| write-guard | `SPEC-write-guard.md` | 已交付 | 闸门在**唯一写入路径** `apply_patch` 内（锁 → 分级 → 置信度 → 复核入队）；29 条单测（含写入准入 19、字段锁 7、来源审计 2） |
| lock-console | `SPEC-lock-console.md`、`SPEC-field-lock.md` | 已交付 | 曲目页锁定徽标与字段级锁、锁抽屉、批量前跳过已锁定；字段锁对**所有来源**生效（含手工） |
| revert | `SPEC-revert.md` | 已交付 | 三处真 bug 已修；**审计可区分**：`origin=revert:<版本>` 同时进 `commit_log.reason` 与 `decision_json`，历史页显示「回退自 V-N」 |
| batch-edit | `SPEC-batch-edit.md` | 已交付（V1） | 六种操作在服务端；只返回真会变的字段；逐首走 `apply_patch`，字段锁照样拦 |
| name-to-tag | `SPEC-name-to-tag.md` | 已交付（V1） | 九条解析单测 + 端到端；默认只补空字段 |
| lib-integrity | `SPEC-lib-integrity.md` | 已交付（V1） | 八类缺口；孤儿两类复用文件监听的发现结果，不重复遍历磁盘 |
| auto-watch | `SPEC-auto-watch.md` | 已交付（V1） | 接上原本没有调用点的 `PollWatcher`；只报告不改库 |

各模块显式推迟的增强（V1.1）写在各规格的「未做」里，不属于本图范围。

### 这个 initiative 学到的一条规律

七个模块里有五个在动手前都是「引擎写好了、测试也齐，但没接到关键路径上」
（锁、L0–L3 分级、回退、文件监听、`op_log` 读回）。所以验收一律以
**「有没有调用点，且在不在关键路径上」** 为准，不以「有没有实现」为准。
