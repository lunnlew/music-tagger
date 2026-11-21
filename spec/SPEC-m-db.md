# SPEC-m-db · 数据层与版本链

Status: draft · 2026-11-21

## Objective

SQLite 的 schema、迁移与仓储：`track / tag / tag_version / commit / blob / op_log / job / review_item / precision_stat / lock / sidecar_state / library / library_root`，以及列表、详情、历史、队列、多库过滤的查询。

## Scope

- 包含：建表与索引；`user_version` 顺序迁移；事务边界；版本链写入与对账；分页查询；多库过滤；完整性检查与备份钩子。
- 不包含：业务语义（属于 m-core）、文件操作（属于 m-scan / m-tagger）。

## Depends on

m-core。

## Key decisions

| 决策 | 出处 |
|---|---|
| 单 DB + `library_id`，不做一库一 DB | §24.2 |
| `tag_version` 只追加，回退产生新记录（I8） | §4 |
| 标签与封面走 blob 内容寻址 + zstd，相同状态只存一份 | §21.2 |
| WAL + 启动异步 `integrity_check` + 备份轮转 7 份 | §24.2 |
| 保留策略：每首 20 版，**超限直接删除**（用户决策，不归档） | §5.1 |
| 搜索派生列 `title_norm/artist_norm/album_norm` + `*_py`（拼音），原文永远保留 | schema v2 |
| 音频指纹 `fp_status`/`fp_hash` 走队列，后台补算 | schema v2 |

## Acceptance

- **迁移**：空库一次迁到最新；N → N+1 重跑幂等；迁移失败拒绝启动且旧库完好。
- **对账**：任意批量写入后，成功写入数 == 新增 `tag_version` 数（I6）。
- **性能**：5 万首下列表分页（500 条）p95 < 20ms；单曲历史 < 5ms；任意两版本 diff < 1ms。
- **多库**：按 `library_id` 过滤不串库；离线库的行不被删除；`path_key` 唯一约束生效。
- **容错**：注入一条损坏的 blob 哈希，读取时报错但不崩溃、不影响其它行。

## Designs

无（`library` / `settings-library` 屏依赖其数据，但界面归 m-web）。
