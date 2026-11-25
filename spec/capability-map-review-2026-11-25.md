# Capability Map: 评审整改（2026-11-25）

来源：本轮项目评审 + 真实 NAS 验证。与项目主能力地图 spec/capability-map.md（音橱 v1 模块划分）不同，
本图只描述**本次整改的 6 个工作包**。
原则：每个模块独立可验收、有明确文件归属，便于分派给不同 agent 而不互相覆盖。

## 模块

| id | 职责 | 独占文件 | 依赖 |
|---|---|---|---|
| job-terminal | 任务必有终态（panic/早退也写 failed） | crates/mt-server/src/lib.rs（JobCtx、spawn_job） | — |
| ingest-perf | 扫描入库批量化；推断值不建版本 | crates/mt-server/src/scanim.rs | job-terminal |
| unwrap-hygiene | 生产代码消除新增 panic 面 + CI 门禁 | crates/mt-server/src/{lib,patches,scanim}.rs、.github/workflows/ci.yml | 上两者（同文件，串行） |
| progress-phase | 扫描进度区分遍历/入库，进度条不倒退 | crates/mt-server/src/lib.rs、web/src/api/client.ts、web/src/features/settings/JobDrawer.tsx | job-terminal |
| doc-freshness | 验收口径与真实 NAS 数据对齐（SC7 如实标为未验证） | docs/ACCEPTANCE.md、docs/known-gaps-scrape.md | — |
| lib-modularize | lib.rs 7814 行按领域拆分（只搬不改） | crates/mt-server/src/lib.rs + 新建 routes/、workers/ | 全部（最后） |

## 构建顺序

    job-terminal → ingest-perf → unwrap-hygiene ─┐
                        └→ progress-phase ───────┤
    doc-freshness ────────────────────────────────┤
                                                 └→ lib-modularize

可并行：doc-freshness（纯文档）可与 Lane A 并行。
不可并行：所有碰 lib.rs / scanim.rs 的模块必须串行，按上表顺序。

## 边界规则

- 每个模块只改自己「独占文件」列里的文件；需要改外部文件时停下来报告。
- 任何模块都不得改设计目标（docs/README.md 的六条关键决策）。
- 所有写路径改动必须保持：ConfirmedPatch 写入闸门、只读 403、版本链 append-only。

## 状态

待人工确认。确认后进入实现（本批次已产出各模块的 spec、plan 与 tasks）。
