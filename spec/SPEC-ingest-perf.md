# Spec: ingest-perf — V1

## Objective

真实 NAS 上，服务端扫描的**入库阶段**只有 36.5 首/秒（7 万首约 32 分钟），
而同一 NAS 的纯遍历能力是 1231 首/秒（57.5 秒）。目标是让入库不再成为瓶颈，
并让版本链只记录真实变更。

成功标准：
- 7 万首入库速率 ≥ 500 首/秒（目标 1000+），端到端扫描 < 3 分钟
- `commit_log` 与 `tag_version` 行数**不再等于** `tag` 行数；推断值不产生版本
- 真实标签读入与用户/刮削写入的版本链语义不变

## Commands

```
powershell -File scripts/ctest.ps1 mt-server mt-db
cargo build --release
python research/ego/nas_verify2.py          # 真实 NAS 复测（只读挂载）
```

## Project Structure

- `crates/mt-server/src/scanim.rs` — 唯一允许修改的源文件
  - `import_root_controlled` ~L84：入库主循环
  - `write_tags` ~L387：当前每首建 commit + save_version
  - `upsert_meta_batch` ~L415：已有的批量写，可作为模板

## Code Style

```rust
// 批量写：事务边界在批次，不在单曲
conn.execute_batch("BEGIN IMMEDIATE")?;
for entry in &batch {
    // 单曲只 upsert 行，不建 commit
}
// 需要版本的真实标签：整个批次共用一个 commit
let commit = mt_db::create_commit(conn, Some(lib), "scan", Some("import"))?;
for (id, tags) in real_tags {
    mt_db::save_version(conn, TrackId(id), commit, &tags)?;
}
conn.execute_batch("COMMIT")?;
```

命名：`batch_size` 常量放模块顶部；`ScanImportReport` 增加统计字段时保持 `Default`。

## Testing Strategy

- 单元：批处理函数对 0 / 1 / 512 / 513 条输入都正确；推断值不产生版本
- 集成：小库 import 后断言 `count(tag_version) <= count(tag)` 且 `tag` 行数正确
- NAS 实测：`research/ego/nas_verify2.py` 的入库阶段速率与 commit 行数

## Boundaries

- Always: 保留 `upsert_tag` 对 extras/字段来源的既有语义；只读挂载下不写文件
- Ask first: 修改 schema、改 `mt-db` API、动 `patches.rs` 写入闸门
- Never: 删掉版本链；把推断值标成 `source=file`；在 NAS 上写入

## Success Criteria

见 Objective 三条。以 NAS 复测输出为准，不以本地小库推算。

## Out of Scope (Deferred)

- `lib.rs` 拆分（另一个模块）
- 读标签并行度调优（130ms/首已是常数成本，当前不是瓶颈）
- `mt-core::align` 专辑级对齐

## Open Questions

1. 后台补标签 worker 读到**真实标签**时目前不建版本（`lib.rs` 直接调 `upsert_tag`）。是否也要补建版本？本 spec 默认**不改**（避免扩大写路径），留待确认。
2. 批次大小取 512 还是 1024？先按 512，以 NAS 实测为准。
