# Spec: job-terminal — V1

## Objective

任何被创建的任务（job）都必须有终态。当前两条路径会留下永久 `running`：
1. `MT_NO_WORKERS` 禁用 worker 时任务已建、线程早退（已用 `ctx.fail()` 打补丁，需做成通用机制）
2. 后台线程 panic / 进程被杀后，运行期间无人收尾（只在下次启动的 `startup_recovery` 清）

成功标准：注入 panic、禁用 worker、正常完成三条路径下，job 最终状态分别是
`failed` / `failed` / `done`，且 `error` 有可读原因；运行期间（不重启）即可观测到。

## Commands

```
powershell -File scripts/ctest.ps1 mt-server
cargo build --release
# 手工：MT_NO_WORKERS=all 起服务，POST /api/scan，GET /api/jobs 看终态
```

## Project Structure

- `crates/mt-server/src/lib.rs`
  - `JobCtx` ~L3743（含刚加的 `fail()` ~L3777）
  - `spawn_job` ~L3862（应在线程退出点写终态）

## Code Style

RAII（示意，具体以评审通过的方案为准）：

```rust
struct JobGuard { ctx: JobCtx, finished: AtomicBool }
impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.finished.swap(true, Ordering::AcqRel) {
            self.ctx.fail("任务线程意外退出"); // 即使 panic unwind 也会执行
        }
    }
}
```

注意：`std::thread::spawn` 里 panic 会 unwind → `Drop` 执行；进程被 `kill -9` 时
`Drop` 不执行，这是**允许**的（由启动恢复兜底），不要承诺覆盖。

## Testing Strategy

- 单测：`spawn_job` 内 panic → 断言 job 变 `failed`（不需要子进程）
- 单测：正常完成 → 断言 job 变 `done`，且 guard 不重复写
- E2E：`MT_NO_WORKERS=all` + `POST /api/scan` → 不重启，`/api/jobs` 显示 `failed`

## Boundaries

- Always: 取消/暂停语义不变（`ctx.tick()` 已经处理）
- Ask first: 改 job 表 schema、改 `JobCtx::progress/message` 的写库频率
- Never: 把「成功但无结果」写成 `failed`；把「失败」写成 `done`

## Success Criteria

三条路径（panic/禁用/正常）均有终态；新增测试通过；任务中心不再出现"永远进行中"。

## Out of Scope (Deferred)

- 任务看门狗（运行期检测心跳超时自动失败）——本期只做线程退出终态
- 进度口径重构（`progress-phase` 模块）

## Open Questions

1. 正常完成时，谁负责把状态写成 `done`？现有代码里部分任务自己写、部分靠 `tick()`。Guard 应**只在未写终态时补写**，不能覆盖已有的 `done`/`failed`。
