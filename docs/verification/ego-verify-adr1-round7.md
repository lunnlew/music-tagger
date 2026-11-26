# ego 真机复验 · ADR-0001 落地后（round 7）

- 时间：2026-11-26
- 工具：ego-browser v2.2.0，`taskSpace("ui-redesign-verify")` / page `p1`，视口 1280×800（CDP 设置）
- 脚本：`target/ego-verify-round7.mjs`
- 服务：mt-server（ADR-0001 新二进制，`127.0.0.1:8080`，数据 `target/srvdata`）+ vite dev `127.0.0.1:5199`

## 结果：10 / 10 通过

| # | 检查 | 证据 |
|---|---|---|
| 1 | 顶栏显示 库 › 根 | `ego验证库 › empty-root 196 首` |
| 2 | 左栏方向 A（无阶段流水线） | `曲库 / 全部曲目 196 / 整理归档 / 缺口与重复 / 工具 / …` |
| 3 | 按钮改名「查标签」 | 顶栏与待办条两处都显示「查标签」 |
| 4 | 曲库有「待写盘」智能视图 | tabs 第 8 项：`待写盘 0` |
| 5 | 曲库页无错误边界 | 无「这一页出了点问题」 |
| 6 | 复核页警告条已改为只写库语义 | 「接受后只写入数据库，不改动音频文件。要写到文件请到下一步」 |
| 7 | 复核页 tabs 由建议派生 | `全部 / 有改动 / 多源冲突 / 仅简繁差异 / 已处理` |
| 8 | 复核页无错误边界 | — |
| 9 | 单曲页无错误边界 | — |
| 10 | 单曲页有「写入文件」按钮 | 按钮存在（ADR-0001 前是禁用的） |

## 非 ego 的端到端验证（真实服务 + 合成库）

- schema：user_version 23、`review_item` 已删、`tag.pending_write` / `tag_version.snapshot` / `lock.effect` 三列就位、存量待写盘 = 0
- 注入建议 → 接受（`POST /api/patches`）：
  - **音频文件 SHA256 前后一致（一个字节都没变）** ✅
  - DB 标题已更新、`pending_write=true`、标签级版本落库、`mark-accepted` 200 ✅
- 写入文件（`POST /api/write-file/preview|apply`）：合成 MP3 的哑帧 lofty 写不进去，预演与执行都如实回报 `read_failed/failed`，文件未被触碰、待写盘保留 ✅（Rust 层 231 项测试用合法文件已覆盖写入成功）
- `npm run build`（含导航守卫 + i18n 守卫）全绿；`shell-regression` 29 项 0 失败
- Rust：`cargo test -p mt-server -p mt-db` 232 项全绿（含 Q27 回填测试）

## 观察

- 并发会话的服务进程占用 18640 端口、并数次停掉 8080 的服务，导致前两次 ego 轮次取到空 DOM。
  最后一次在同一条命令里「拉起后端 → 立刻验证」后稳定通过。
- 测试库 `ego验证库` 的根显示为 `empty-root`——这是数据本身，不是显示 bug（顶栏结构正确）。
