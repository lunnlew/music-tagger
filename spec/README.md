# spec/ — 音橱规格集

> 状态：v1 规格已获准进入实施 · 2026-11-21
> 本目录是「做什么、做到什么算完」的唯一来源；`docs/` 是「为什么这样做」的技术设计。

## 流程与门禁

```
SPECIFY ──→ PLAN ──→ TASKS ──→ IMPLEMENT
   │          │        │          │
 人工过     人工过    人工过     每任务验证
```

- 规格未批准，不写计划；计划未批准，不拆任务；任务未验收，不合并。
- 实施中的新想法一律进主规格的 **Out of Scope (Deferred)**，不在当前版本里长。
- 变更走 **delta spec**：`SPEC-<change>.md`，落地后折回主规格。

## 文档地图

| 文件 | 作用 | 状态 |
|---|---|---|
| [capability-map.md](capability-map.md) | 12 个模块、依赖方向、构建顺序 | approved |
| [capability-map-library-governance.md](capability-map-library-governance.md) | **横切能力地图**：写入准入/锁台/撤销/批量编辑/命名解析/库完整性/监听 | approved |
| [SPEC-v1.md](SPEC-v1.md) | 项目级规格：目标、命令、结构、风格、测试、边界、验收 | approved |
| [SPEC-m-core.md](SPEC-m-core.md) | 领域模型、打分、版本语义、不变量 | draft |
| [SPEC-m-db.md](SPEC-m-db.md) | schema、版本链、多库 | draft |
| [SPEC-m-scan.md](SPEC-m-scan.md) | 遍历、增量、脏检查、离线 | draft |
| [SPEC-m-tagger.md](SPEC-m-tagger.md) | 读写、编码、原子写、journal | draft |
| [SPEC-m-sources.md](SPEC-m-sources.md) | 源接口、限流缓存、插件宿主 | draft |
| [SPEC-m-match.md](SPEC-m-match.md) | 匹配、专辑级对齐、准确率 | draft |
| [SPEC-m-sidecar.md](SPEC-m-sidecar.md) | nfo / cover / lrc / .mt.json | draft |
| [SPEC-m-api.md](SPEC-m-api.md) | DTO、ts-rs、SSE 事件 | draft |
| [SPEC-m-server.md](SPEC-m-server.md) | axum、鉴权、容器 | draft |
| [SPEC-m-web.md](SPEC-m-web.md) | 21 屏、路由、共享组件、验收 | draft |
| [SPEC-m-app.md](SPEC-m-app.md) | Tauri 壳、托盘、更新 | draft |
| [SPEC-m-tooling.md](SPEC-m-tooling.md) | CLI、mt-eval、CI 门禁 | draft |
| [SPEC-write-guard.md](SPEC-write-guard.md) | 写入准入：锁 + 分级自动化真正生效 | approved |
| [SPEC-lock-console.md](SPEC-lock-console.md) | 锁的可见性与操作界面 | approved |
| [SPEC-revert.md](SPEC-revert.md) | 撤销标签写入（恢复到历史版本） | approved |
| [SPEC-batch-edit.md](SPEC-batch-edit.md) | 批量文本动作（服务端执行，非前端循环） | draft |
| [SPEC-name-to-tag.md](SPEC-name-to-tag.md) | 文件名 → 标签解析 | draft |
| [SPEC-lib-integrity.md](SPEC-lib-integrity.md) | 曲库完整性：缺口分类与孤儿处理 | draft |
| [SPEC-auto-watch.md](SPEC-auto-watch.md) | 服务端文件监听（轮询，接上已有 PollWatcher） | draft |
| [SPEC-field-lock.md](SPEC-field-lock.md) | 字段级锁：只锁一个字段，不锁整首 | approved |

## 与其它目录的关系

| 目录 | 角色 | 冲突时以谁为准 |
|---|---|---|
| `docs/` | 技术设计与决策依据（29 章） | 规格与设计冲突：先改规格，再改设计 |
| `design/` + `handoff/` | 21 屏界面与交接说明 | 界面细节以 `design/` 源码为准，路由以 HANDOFF 表为准 |
| `spec/` | 范围、验收、边界 | **规格优先** |

## 模块规格模板

每份模块规格固定六段：Objective / Scope / Depends on / Key decisions / Acceptance / Designs。
`Acceptance` 必须可测（能跑命令或能对照一屏设计），不写「体验良好」这类词。
