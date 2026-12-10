# AGENTS.md — 音乐刮削管理工具（音橱 Music Shelf）

> 状态：2026-11-26 首次建立
> 技术栈：Rust（workspace，13 crates）+ React/TS 前端（web/）
> 设计文档：`docs/README.md`（六条关键决策）· 架构评审：`docs/09-architecture-review.md`

## Agent skills

### Issue tracker

GitHub Issues（`lunnlew/music-tagger`，用 `gh` CLI 操作）。See `docs/agents/issue-tracker.md`.

### Triage labels

使用五个标准 triage 标签（与角色同名，已在 GitHub 创建）。See `docs/agents/triage-labels.md`.

### Domain docs

single-context：根目录 `GLOSSARY.md` + `docs/adr/`（尚不存在时静默跳过）。See `docs/agents/domain.md`.

### 界面设计

**真源是 `docs/design/ui-system.md`**（令牌 / 6 套主题 × 昼夜 / 状态层 / 尺寸 / 自检），
结构交互约定在 `docs/05-ui.md`。`design/*.html`、`design-demos/`、`design/handoff/`、
`design/music-shelf-ui/`、`design/redesign/` **均已退役**（见 `docs/design/RETIRED.md`），
只作历史参考，不要照着旧稿把行高 28、整块高亮、状态四色做回去。

- 改颜色：改 `design-tokens/tokens/themes/*.json` → `node design-tokens/build.mjs`，**不要手改生成的 CSS**；
- 改状态表达：只改 `web/src/styles/design-system.css`，页面里不写自己的高亮；
- 交付前跑 `node design-tokens/build.mjs --check-only`（72 组对比度，不达标退出码 1）。

---

## 项目速览（给新 agent 的最小上下文）

- **设计目标**（不可违背）：三端桌面 + Web，不含播放；自动化承担主要工作量，但每个自动动作可解释、可复核、可回退。关键决策见 `docs/README.md`「关键决策速查」。
- **写入闸门**：ConfirmedPatch 写入闸门、只读挂载 403（**只拦改音频文件的写入**；纯库内元数据动作放行，见 `docs/adr/0003-readonly-only-blocks-file-writes.md`）、版本链 append-only——任何改动必须保持这三条。
- **任务清单**：`tasks/todo.md`（T 编号）；规格在 `spec/`（含项目主能力地图 `spec/capability-map.md` 与本轮整改 `spec/capability-map-review-2026-11-25.md`）。
- **测试**：宿主无法编译 rusqlite 的 sqlite3.c（MSVC），一律走 `powershell -File scripts/ctest.ps1 <crate>`（Docker 容器）。
- **出包**：`pwsh -File scripts/tauri-build.ps1`（只有这一个可靠入口）。
  签名取值、产物校验、宿主编译坑、PowerShell 引号陷阱全部写在
  **`docs/RELEASE.md`「本机（Windows）手动出包」与「构建环境的硬约束」**——照它做，
  别再自己拼 CLI 参数（上一轮为此踩了 4 次签名错误）。
- **门禁**：`scripts/gate.sh`（容器内跑 fmt + clippy，含 `-D clippy::unwrap_used`）。
- **NAS 数据**（真实库 7 万首）：只允许读取，索引写本地可写目录；`research/ego/*.py` 是只读验证脚本。
- **桌面端改动**：`cargo test` 过了不等于用户能用——接口对、界面错的情况已经出现过两次
  （深链被当文件下载、扫描后统计不刷新）。改完按
  `docs/verification/installed-app-e2e-nas.md` 覆盖安装后从界面走一遍。

## 工作约定

- 修改前先读相关 `spec/SPEC-*.md` 与任务条目，不要带着整份评审进上下文。
- 每个 PR/提交保持单一意图；搬迁类改动不夹带行为变更。
- 需要人工决策的事项（如精度标注）用 ask_user_question，不替用户做产品决定。
- 未经用户明确要求不执行 commit/push/部署；用户说「提交」才提交。
