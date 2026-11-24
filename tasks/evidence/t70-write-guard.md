# T70 · write-guard 全量验收证据

日期：2026-11-24（Asia/Shanghai）

## 验收项

### 1. 单元测试

```
cargo test --workspace --exclude mt-app
```

| 结果 | 数量 |
|---|---|
| 全部通过 | 337 |
| 失败 | 0 |
| 忽略 | 2 |

其中：
- `mt-server` 162 passed（含 `write_guard_tests` 16 条）
- `mt-scan` 64 passed / 1 ignored
- `mt-core` 42 passed
- 其余 crate 全部 ok

### 2. 静态检查

```
cargo clippy --workspace --exclude mt-app --all-targets -- -D warnings
```

结果：**0 error**（全绿）

### 3. 前端构建

```
cd web && npm run build    # tsc --noEmit && vite build
```

结果：`✓ built in 1.40s`，0 TS 错误

### 4. 容器端到端（真实服务端 + 真实 FLAC 文件）

服务端：`music-tagger:dev`（Docker），`/music` 挂真实测试库，
`/data` 挂真实 sqlite。

```
① 手动写入                        → written
② 自动写（L1，标题非空）          → skipped / low_confidence，文件未变 ✅
③ 自动写（L1，补空字段）          → written ✅
④ 自动写（无置信度）              → skipped / no_confidence ✅
⑤ 曲目锁 → 自动写                 → skipped / locked:track ✅
   曲目锁 → 手动写                 → written（锁不挡用户自己）✅
⑥ 库级锁 → 自动写                 → skipped / locked:library ✅
```

### 5. 关键设计点已验证

- ✅ 写入闸门在 `apply_patch` 单点覆盖所有写路径
- ✅ 刮削自动写回不再冒充手动（`User` → `Policy{level:1}` + score）
- ✅ 锁挡机器推断，不挡用户显式操作
- ✅ 生效等级取小（全局只能更保守）
- ✅ 被拦字段转复核队列，带待写值与原因
- ✅ 跳过写审计（`op_log.op='write_skipped'`）

## 关联提交

- `d626309` feat(write-guard): 写入准入闸门
- `0eec628` feat(write-guard): 跳过原因分类 + TS 契约同步
- `a3bb241` feat(write-guard): 转复核队列 + 跳过写审计
- `fedf81a` test(write-guard): 闸门单测 12 条
