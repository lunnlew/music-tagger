# Spec: lib-modularize — V1

## Objective

`crates/mt-server/src/lib.rs` 7814 行、101 个 handler、9 处线程创建，是其余改动反复出锚点冲突的根源。
目标：**只搬家、不改行为**，把 lib.rs 拆成可维护的模块，同时保持所有路由与测试不变。

## Commands

```
cargo build --release
powershell -File scripts/ctest.ps1 mt-server
cd web && npm run build
```

## Project Structure

目标布局（不一次到位，按下面的顺序逐个拆）：
```
crates/mt-server/src/
  lib.rs                  ← 只留 AppState、路由注册、模块声明
  routes/
    mod.rs  tracks.rs  library.rs  scrape.rs  config.rs  jobs.rs
  workers/
    mod.rs  scan.rs  fingerprint.rs  tags.rs  scrape.rs
```

## Code Style

- 搬迁时**保持函数体逐字不变**，只移动位置与加 `pub(crate)`
- 每个 PR 只搬一个文件组，搬完立刻 UTF-8 逐字比对函数体哈希
- 禁止在搬迁 PR 里顺手修 bug（发现 bug 另开工单）

## Testing Strategy

- 每步搬迁前后：`cargo test -p mt-server` 全绿（当前基线 206 项）
- 路由数量不变（101 个 handler），`GET /` 与关键接口 smoke
- 最终 lib.rs < 1200 行

## Boundaries

- Always: 小步提交、可回滚、行为等价
- Ask first: 任何函数签名变化、任何 SQL 变化
- Never: 一次搬多个领域；在搬迁中改行为；删掉测试

## Success Criteria

lib.rs < 1200 行；测试数量不减；路由 smoke 全过；每步 PR 可单独 revert。

## Out of Scope (Deferred)

- `mt-server` 其他大文件（patches.rs 1595、coversource.rs 879）
- 引入新框架或重构错误处理
- 性能改动（另有模块）

## Open Questions

1. 是否允许把 `AppState` 拆到独立模块？建议 V1 保留在 lib.rs，减少改动面。
2. 搬迁顺序建议：`config/routes` → `jobs` → `tracks` → `library` → `scrape` → `workers`（workers 最后，依赖最多）。
