# 详细任务：评审整改（2026-11-25）

对应：`spec/capability-map-review-2026-11-25.md`、`spec/SPEC-*.md`、`tasks/plan-review-2026-11-25.md`。
编号 T87–T96（94 起为文档），接续 `tasks/todo.md` 的 T86。
**每任务 ≤5 文件、单 agent 一个会话可完成。完成后在 tasks/todo.md 勾选并写证据路径。**

---

## Lane A（串行）

- [ ] **T87 job-terminal · RAII 任务终态**
  - 背景：`spawn_job`（lib.rs ~L3862）建任务后线程早退/ panic → job 永远 `running`；现有 `ctx.fail()` 只覆盖 `MT_NO_WORKERS` 一处。
  - 改动：在 `spawn_job` 里加 `JobGuard`（`Drop` 写 `failed`，仅在未终态时）；正常完成路径不覆盖已有状态。
  - 验收：panic / `MT_NO_WORKERS=all` / 正常完成三条路径，job 终态分别为 failed / failed / done；`error` 有原因。
  - 验证：`powershell -File scripts/ctest.ps1 mt-server`（基线 206 项）；手工起服务 `MT_NO_WORKERS=all` + `POST /api/scan` + `GET /api/jobs`，不重启。
  - 文件：`crates/mt-server/src/lib.rs`
  - 规格：`spec/SPEC-job-terminal.md`

- [ ] **T88 job-terminal · 测试锁定三路径**
  - 改动：为 T87 的三条路径各写 1 项单测（panic、早退、正常）。
  - 验收：测试数量 ≥209；任一路径回退到永久 running 会红。
  - 验证：同上命令。
  - 文件：`crates/mt-server/src/lib.rs`（测试模块内）
  - 依赖：T87

- [ ] **T89 ingest-perf · 批量事务落库**
  - 背景：`import_root_controlled`（scanim.rs ~L84）每首一次 `db.lock()` + SELECT + INSERT + `create_commit` + `save_version`；实测入库仅 36.5 首/s。
  - 改动：按 512 首一批，`BEGIN IMMEDIATE` → 批量 upsert → `COMMIT`；`ScanImportReport` 增计数。
  - 验收：单测覆盖 0/1/512/513 条；`tag` 行数与批量前一致；事务失败整批回滚。
  - 验证：`powershell -File scripts/ctest.ps1 mt-server mt-db`
  - 文件：`crates/mt-server/src/scanim.rs`
  - 规格：`spec/SPEC-ingest-perf.md`
  - 依赖：T88（CP1）

- [ ] **T90 ingest-perf · 推断值不建版本**
  - 背景：`write_tags`（scanim.rs ~L387）对每个 `InferredFrom=filename` 的值建 commit + version；实测 40,074 个 commit 全是推断值。
  - 改动：推断值只 upsert 行不建版本；真实标签按**每批一个 commit** 建版本。
  - 验收：小库 import 后 `count(tag_version) < count(tag)`；用户/刮削写入的版本链行为不变。
  - 验证：单测 + `cargo build --release`
  - 文件：`crates/mt-server/src/scanim.rs`
  - 依赖：T89

- [ ] **T91 ingest-perf · 真实 NAS 复测（只读）**
  - 改动：运行 `python research/ego/nas_verify2.py`，把输出写入 `tasks/evidence/nas-20261125.json`。
  - 验收：入库 ≥500 首/s；`commit_log` 行数远小于 `tag`；NAS 根目录未被修改（对比 mtime）。
  - 验证：证据文件存在且数字可复算。
  - 文件：`tasks/evidence/nas-20261125.json`
  - 依赖：T90（CP2）

- [ ] **T92 unwrap-hygiene · 热路径清理 + CI 门禁**
  - 背景：`lib.rs` 133 / `patches.rs` 83 / `scanim.rs` 48 处 `unwrap()`。
  - 改动：清理扫描/写入热路径的 unwrap（锁用 `unwrap_or_else(|e| e.into_inner())`）；`.github/workflows/ci.yml` 加 `clippy::unwrap_used`（测试模块豁免）。
  - 验收：热路径无 `unwrap`；CI 门禁能拦住新增；存量清单写入 `docs/known-gaps-scrape.md`。
  - 验证：`cargo clippy --workspace --all-targets -- -D warnings` + `ctest.ps1 mt-server`
  - 文件：`crates/mt-server/src/{lib,patches,scanim}.rs`、`.github/workflows/ci.yml`、`docs/known-gaps-scrape.md`
  - 规格：`spec/SPEC-unwrap-hygiene.md`
  - 依赖：T91

- [ ] **T93 progress-phase · 阶段字段与前端文案**
  - 背景：扫描进度 `113299/0` → `320/70772`，倒退。
  - 改动：`/api/jobs` 增 `phase: walk|ingest|null`；前端显示「正在遍历目录（N 个文件）」/「正在入库（N / M 首）」。
  - 验收：扫描全过程文案不倒退；构建通过；ego 实测截图存 `tasks/evidence/`。
  - 验证：`cd web && npm run build` + `python research/ego/nas_watch.py`
  - 文件：`crates/mt-server/src/lib.rs`、`web/src/api/client.ts`、`web/src/features/settings/JobDrawer.tsx`
  - 规格：`spec/SPEC-progress-phase.md`
  - 依赖：T92（CP3）

## Lane B（可与 Lane A 并行）

> 原 T94/T95「300 条人工标注 + golden gate」已按用户决定**取消**：
> 无法进行人工标注，不用模型生成标签冒充标注，也不拿 21 条样本报“≥99%”。
> `ACCEPTANCE.md` 的 SC7 如实标为「未验证（无标注集）」并说明这一限制。

- [ ] **T94 doc-freshness · 验收表与证据对齐**
  - 改动：`ACCEPTANCE.md` 每个 ✔ 标注日期/规模/证据；SC2 拆成「索引达标 / 入库未达标」；
    SC7 改为「未验证：无人工标注集，21 条样本不足以支撑 ≥99% 断言」；
    SC8 用恢复后的 Docker 重跑。
  - 验收：逐条打开证据能复算数字；不确定的写「未复测」；无伪造精度数字。
  - 验证：`docker compose up -d` + healthcheck；文档审查。
  - 文件：`docs/ACCEPTANCE.md`、`docs/known-gaps-scrape.md`、`tasks/evidence/`
  - 规格：`spec/SPEC-doc-freshness.md`

## 最后

- [ ] **T97 lib-modularize · 路由模块搬迁（第一步）**
  - 改动：只搬 `config` + `jobs` 两组 handler 到 `routes/`，函数体逐字不动。
  - 验收：测试数 ≥206 不减；路由 smoke 全过；lib.rs 行数下降。
  - 验证：`cargo build --release` + `ctest.ps1 mt-server`
  - 文件：`crates/mt-server/src/lib.rs` + 新建 `crates/mt-server/src/routes/`
  - 规格：`spec/SPEC-lib-modularize.md`
  - 依赖：T93、T94（Lane A/B 全部完成）

- [ ] **T98 lib-modularize · 其余路由与 worker 搬迁**
  - 改动：按 `tracks → library → scrape → workers` 顺序，每领域一个提交。
  - 验收：lib.rs < 1200 行；测试数不减；每步可单独 revert。
  - 验证：同上 + `cd web && npm run build`
  - 文件：`crates/mt-server/src/lib.rs`、`routes/`、`workers/`
  - 依赖：T97

---

## 任务分派提示（给新 agent）

1. 只看自己任务的「文件」列；越界先报告。
2. 先读对应 `spec/SPEC-*.md`，再读代码；不要带着整份评审进上下文。
3. 用 TDD：先补测试见红，再改实现见绿。
4. 完成后在 `tasks/todo.md` 勾选 T 编号，并写一行证据路径。
5. 不要实现其他任务；特别是不要在搬迁 PR 里修 bug。
