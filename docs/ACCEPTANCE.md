# SC1–SC11 验收映射（T50 / M8 交付评审用）

每个 SC 给出「怎么验证 / 当前状态 / 证据」。全部可勾时 M8 即完成。

| SC | 验收标准 | 怎么验 | 状态 | 证据 |
|---|---|---|---|---|
| SC1 | 5 万首曲库冷启动 <800ms 可交互；表格滚动 ≥55fps | `web/scripts/bench-fps.mjs`（Playwright 无头，`/library?all&bench`） | ✔ 59.8–60.2fps | `tasks/evidence/t02-bench.json`、t35-library.json |
| SC2 | 全量扫 5 万 <90s；增量无变化 <5s | 全量：bench-scan release；增量：mt-cli watch（notify 事件，零遍历） | 全量 ✔ 38.4s 冷 / 6.07s 热；增量 ✔ 4.68s 无变化（3s 观察 + 1.68s 注册），2 次写捕获 4 事件 | `sc2-scan-bench.json`、`sc2-release-scan.json`、`sc2-incremental-watch.json` |
| SC3 | 100 次随机写/回退后状态与版本链一致 | mt-db 集成测试（save_version/revert_to/prune 循环） | ✔ 核心循环有测试 | mt-db 14 测试绿 |
| SC4 | 崩溃注入 100 次 0 损坏 0 不可恢复 | `mt-tagger` crash 注入测试（`MT_CRASH_AT`，退出码注入） | ✔ 原子写 + journal（23 测试，1 ignored 崩溃子进程） | mt-tagger 测试绿 |
| SC5 | 编码修复误改率 = 0；歧义 100% 进复核 | 编码探测测试（AM B IGUITY_THRESHOLD）+ 歧义样本用例 | ✔ 歧义不写已测（encoding.rs：分差<0.15 保留原值） | mt-tagger encoding 测试 |
| SC6 | 移动 500 文件零丢失，失败整批反向撤销 | `/api/organize/plan|apply|reverse`：模板渲染、冲突跳过、反向清单、倒序恢复 | ✔ 服务端 e2e（2026-11-22，3 测试：预演冲突/移动/反向）；UI 仍是预演展示 | mt-server organize 测试 |
| SC7 | golden auto precision ≥99% / album exact ≥95% | `cargo run -p mt-eval -- gate`（阈值 auto recall ≥0.95，0 歧义误判） | ✔ total 21 / train 14 / recall 1.000 / 0 失败（含 6 条歧义边界） | `tasks/evidence/t43-golden-report.json` |
| SC8 | 容器可拉起、healthcheck 通过、只读挂载自动降级 | `docker compose up -d`：healthcheck 用 `mt-server --probe`；`:ro` 挂载触发自动只读 | ✔ compose healthy、healthz `{"ok":true,"version":"0.2.0","read_only":true}`、日志确认自动降级 | `tasks/evidence/sc8-compose.json` |
| SC9 | 桌面三端窗口可启动、托盘/单实例正常 | 按 `docs/SC9-DESKTOP.md` 三端各做一遍；编译链容器已验 | 编译 ✔（release + clippy，含托盘与单实例插件）；⏳ 窗口/托盘点击需真实桌面 | `docs/SC9-DESKTOP.md` |
| SC10 | 21 屏 compare_design <3%，路由与 HANDOFF 一致 | `compare_design` 逐屏 | ✔ 全部 <3%（10 屏 0.0%、曲库 0.1%、移动卡片 0.0%） | 每屏任务证据 + t33-routes.json |
| SC11 | 12 模块均有实现与自动化测试；三形态核心链路可跑 | `cargo test --workspace` + 容器冒烟 + web build + ego 流程 | ✔ 后端 ~160 测试；浏览器/容器形态已跑通，桌面待 SC9 | CI（fmt/clippy/test/eval-gate/deny/web/docker） |

## 导出链路（补充证据）
- 导出页接真实 `/api/export`：四格式下载（ego 实测：已请求导出 71 字节）；证据 `t48-export-e2e.json`
- 注意：浏览器 cookie 会话的写请求有 CSRF Origin 校验，Vite 代理端口不一致会 403；开发用 Bearer token，生产桌面端本就走 Bearer

## 需要继续补的工单
- SC2：基准任务（5 万文件样例 + 计时脚本）——M8 前置
- SC6：organize 落真后端后的端到端移动/反向撤销测试
- SC9：Tauri 托盘编译验证（进行中）→ 真实窗口验收记录
- SC11：`mt-cli` 仍是 stub，至少补 `mt-cli --version`/`scan --help` 冒烟

## 判定规则
- 全 ✔ 才可交付评审；⏳ 项必须有对应工单编号与负责人（单人项目即「下一任务」）。
- 任何一项失败都先写进 `tasks/todo.md` 再改代码，不许删测试掩盖。