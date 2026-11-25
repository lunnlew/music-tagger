# Plan: 评审整改（2026-11-25）

输入：`spec/capability-map-review-2026-11-25.md` + `spec/SPEC-*.md`（6 个模块）。
基线：`mt-server` 206 项测试通过；Docker 已恢复。

## 依赖与顺序

```
[Lane A]  job-terminal (T87–T88)
            ↓
          ingest-perf (T89–T91)
            ↓
          unwrap-hygiene (T92) ─┐
            ↓                    │
          progress-phase (T93) ──┤
                                 ├→ lib-modularize (T97–T98)
[Lane B]  doc-freshness (T94) ───┘
```

- Lane A 与 Lane B 可并行（文件不重叠）。
- `lib-modularize` 必须最后，且必须在 Lane A 全部完成后开始（否则搬的是会变的代码）。
- 同一时刻**只有一个 agent 改 `lib.rs` 或 `scanim.rs`**。

## 风险与缓解

| 风险 | 缓解 |
|---|---|
| 批量入库改变版本链语义，破坏回退 | 先补单测锁定「推断值无版本、真实标签有版本」，再改批量 |
| 批量事务与全局 Mutex 交织导致死锁 | 一批只锁一次；`BEGIN IMMEDIATE` 前释放无关锁；超时失败整批回滚 |
| Guard 覆盖已写好的 done/failed | 用 AtomicBool 只在未终态时补写 |
| clippy 门禁一次性引入数百 error | 只对新代码 + 热路径生效，存量登记清单 |
| 搬迁 lib.rs 时行为漂移 | 每次只搬一个领域，逐字搬迁，测试数量不减 |

## 验证检查点

| 检查点 | 通过后 |
|---|---|
| CP1 | `job-terminal` 三路径终态测试通过 → 放行 `ingest-perf` |
| CP2 | NAS 复测入库 ≥500 首/s、commit 数远小于 tag 数 → 放行 `unwrap-hygiene` |
| CP3 | clippy 门禁生效且测试全绿 → 放行 `progress-phase` |
| CP5 | Lane A/B 全部通过 → 开始 `lib-modularize` |

## 交付定义

T87–T96 全部打勾；每任务有证据文件；`docs/ACCEPTANCE.md` 状态与证据一致。
