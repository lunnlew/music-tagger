# Spec: unwrap-hygiene — V1

## Objective

生产代码里约 270 处 `unwrap()` 是静默崩进程的隐患（已被 NAS 栈溢出/_mutex 毒化反复验证）。
本期目标：**止血 + 可度量**，不要求一次改完。

## Commands

```
cargo clippy --workspace --all-targets -- -D warnings
powershell -File scripts/ctest.ps1 mt-server
```

## Project Structure

- `crates/mt-server/src/lib.rs`（133）、`patches.rs`（83）、`scanim.rs`（48）
- `.github/workflows/ci.yml` — 加门禁

## Code Style

```rust
// 锁：毒化后取回内部值继续（仓库既有约定）
let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
// 可选值：显式语义
let Some(x) = opt else { return api_err(...) };
// 测试代码允许 unwrap，用模块级 allow 明确豁免
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests { ... }
```

## Testing Strategy

CI 新增 `clippy::unwrap_used`（生产代码），测试模块豁免；存量先登记清单，
本轮至少把**扫描/写入热路径**的 unwrap 清零。

## Boundaries

- Always: 语义不变（失败返回错误而不是 panic）
- Ask first: 大规模机械改写超过 30 个文件
- Never: 用 `expect("...")` 替换 `unwrap()` 冒充修复；删除测试里的 unwrap

## Success Criteria

CI 门禁生效；热路径（`lib.rs` 扫描/任务段、`patches.rs`、`scanim.rs`）无 `unwrap`；测试全绿。

## Out of Scope (Deferred)

- 全部 270 处清零（后续增量）
- 引入 `anyhow`/`thiserror` 重构错误类型

## Open Questions

1. clippy 门禁是全 workspace 还是仅 `mt-server`？建议仅 `mt-server`，先小范围。
