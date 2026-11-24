# Implementation Plan: 音橱 Music Shelf（全量交付）

Source spec: [spec/SPEC-v1.md](../spec/SPEC-v1.md) + 12 份 SPEC-m-*.md；能力图 [spec/capability-map.md](../spec/capability-map.md)
执行清单：`tasks/todo.md`

## Overview

按「全量交付」实现：12 个模块、21 屏、三种形态（Tauri 桌面 / mt-server 浏览器 / Docker 容器 + mt-cli）。每条任务独立可验证；验证命令来自 [SPEC-v1 Commands](../spec/SPEC-v1.md)。

## Architecture Decisions

- **依赖方向不可逆**：m-core → m-db → (m-scan, m-tagger, m-sources) → m-match → m-api → (m-server, m-web) → m-app；m-tooling 并行（能力图）。
- **竖向切**：每个里程碑第一条任务就让「该里程碑的主路径」能端到端跑通（M0 用假数据表格跑通前端链路，M1 用真实扫描跑通库链路）。
- **前端一套**：m-web 只走 m-api；桌面与浏览器同一路由表。
- **先立门禁再放量**：M2 先建 100 张 golden 打基线，M6 扩到 300 张并接 CI——匹配类改动从第一天就有回归防线。
- **安全不降级**：原子写、journal、歧义不写、锁、回收区在任何里程碑都不做「简化版绕过」。

## 验证工具组合

三层验证，各管一段，不互相替代：

| 工具 | 管什么 | 用在哪 |
|---|---|---|
| `compare_design` / `check_design` | **设计保真度**：像素差异、字号、对比度、溢出、点击区 | 每屏完成后（M5 全程）、界面改动的回归 |
| `look_design` | 视觉判断：层次、留白、配色、整体观感 | 每 3 屏一次、里程碑评审前 |
| **ego-browser** | **真实交互**：点击、表单、登录态、多步流程、截图取证 | T02 真机滚动测帧、T27 鉴权/CSRF、M5 逐屏点一遍、M8 安装后全链路 |

分工理由：设计工具量的是「长得像不像」，它驱动不了多步流程；ego-browser 跑的是「用起来对不对」，但它不量像素。缺一层就会漏：只比像素会做出「静态对、一点就崩」的界面；只点流程会做出「能用、但走样」的界面。

补充约定：

- ego-browser 在**真实 Chromium**里跑，与 Tauri 的 WebView2 仍可能有差异；桌面壳内的关键路径（T03 / T49）必须**在 Tauri 窗口里再点一次**。
- CI 里用 Playwright 做可重复的无头回归；ego-browser 用于开发期与评审期的探索式验证（两者不冲突，脚本可复用选择器约定）。
- 每次 ego-browser 验证留下截图与步骤记录，附在对应任务的验证项里。

## Task List

### Phase 0 · M0 风险验证（1 周）

- [ ] **T01** 初始化 workspace 与前端脚手架
  - 建 Cargo workspace（crates/*）+ `web/`（Vite react-ts + react-router-dom）；把 tokens.css 与公共样式迁入 `web/src/styles/`；接入 `mt-api` 空 crate + ts-rs。
  - 验收：`cargo build` 全绿；`pnpm build` 出产物；tokens.css 47 个变量原样可用。
  - 验证：`cargo build --workspace` · `pnpm --dir web build` · `compare_design` 打开一张空屏不报样式缺失。
  - 依赖：无｜文件：`Cargo.toml`、`web/`、`crates/mt-api/`｜规模：L（拆为脚手架+样式两子步，半天内完成）
- [ ] **T02** 5 万行虚拟表格 spike
  - 用 TanStack Virtual 渲染 5 万行假曲目，列宽/行高/选中/悬停照 library 设计稿；建立滚动性能基线脚本。
  - 验收：5 万行滚动 ≥55fps；CPU 空闲 <10%；滚动位置恢复正确。
  - 验证：性能脚本输出 + `look_design` 对照 `design/library.html`。
  - 依赖：T01｜文件：`web/src/features/library/`｜规模：M
- [ ] **T03** Tauri 壳冒烟
  - 窗口（最小 1024×680）内嵌 127.0.0.1 随启随停的 `mt-server` 占位；token 注入 `window.__MT_TOKEN__`；Windows 右上角留 138px。
  - 验收：三端窗口可开；页面能请求到 token；关闭窗口 server 退出。
  - 验证：`cargo run -p mt-app` 三端手动冒烟。
  - 依赖：T01｜文件：`crates/mt-app/`｜规模：M
- [ ] **T04** axum 骨架 + Docker 冒烟
  - `/healthz`、`/files` 静态占位、SSE 占位；distroless 多架构 Dockerfile + compose。
  - 验收：`docker build` 成功；`healthcheck` 3 连通过；`--bind 127.0.0.1` 默认生效。
  - 验证：`docker compose up --build` + `curl :8080/healthz`。
  - 依赖：T01｜文件：`crates/mt-server/`、`Dockerfile*`｜规模：M

**Checkpoint M0**：IME 中文输入在搜索框/内联编辑可用 · 滚动 ≥55fps · 三端窗口可开 · 容器 healthcheck 通过 → 人工评审后再进 M1。若表格性能或 Tauri 三端 WebView 有硬伤，停止并按 ADR 调整。

### Phase 1 · M1 核心与扫描（2 周）

- [ ] **T05** m-core 类型与不变量骨架
  - `TagSet / TagPatch / ConfirmedPatch / TagVersion / Commit / MatchCandidate / ScoreBreakdown` + newtype id；I3/I10 用类型隔离。
  - 验收：无 `ConfirmedPatch` 无法构造写操作（编译期）；类型文档齐全。
  - 验证：`cargo test -p mt-core` + `trybuild`。
  - 依赖：T01｜文件：`crates/mt-core/src/{model.rs,id.rs}`｜规模：M
- [ ] **T06** m-core 打分与专辑级对齐
  - 权重打分（§7.3）、匈牙利对齐 + 时长向量指纹、多解判定。
  - 验收：正常/错位/缺轨三用例判定正确；分数确定性。
  - 验证：proptest + 三用例单测。
  - 依赖：T05｜文件：`crates/mt-core/src/score.rs`、`match/`｜规模：M
- [ ] **T07** m-core 模板与归一化
- 验收：`{field}`/`{field:02}`/`[...]` 渲染正确；归一化不影响写回值。
- 验证：proptest（任意 TagSet 不 panic + 可逆）。
- 依赖：T05｜文件：`template.rs`、`normalize.rs`｜规模：S
- [ ] **T08** m-db schema 与迁移
  - 15 张表 + 索引 + `user_version` 递进迁移（§5.1/§21/§24）。
  - 验收：空库→最新一次成功；重跑幂等；迁移失败保旧库。
  - 验证：`cargo test -p mt-db` 迁移组。
  - 依赖：T05｜文件：`crates/mt-db/src/{schema.rs,migrate.rs}`｜规模：M
- [ ] **T09** m-db 版本链写入与对账
  - `commit + tag_version + blob` 同事务；写入数==版本数（I6）；保留策略。
  - 验收：100 批随机操作后对账一致；超限只删备份文件。
  - 验证：集成测试对账 + 5 万行性能基准。
  - 依赖：T08｜文件：`version_repo.rs`｜规模：M
- [ ] **T10** m-tagger 读取映射
  - lofty → TagSet 双向；未知帧保留（I5）；格式 roundtrip 读侧。
  - 验收：10 种格式各 ≥10 文件读解析正确；`unknown` 原样保留。
  - 验证：语料测试（含 GBK/ID3v1/损坏文件）。
  - 依赖：T05｜文件：`crates/mt-tagger/src/read.rs`｜规模：M
- [ ] **T11** m-scan 冷扫与增量
  - jwalk 遍历、`(size,mtime)` 判定、进度节流（≤10 次/秒）。
  - 验收：5 万首冷扫 <90s（8 线程）；热扫 <5s。
  - 验证：基准会话 + 临时目录树测试。
  - 依赖：T08、T10｜文件：`crates/mt-scan/src/{walk.rs,incremental.rs}`｜规模：M
- [ ] **T12** m-scan 脏检查与 external commit
  - `tags_hash` 比对（§21.3）；外部改动生成 `commit(actor=external)`。
  - 验收：外部改文件后扫描必留痕；历史可回退该改动。
  - 验证：Mp3tag 模拟修改用例。
  - 依赖：T11｜文件：`dirty.rs`｜规模：M
- [ ] **T13** m-scan 离线/卷指纹/边界
  - 可达性 + `volume_id`；离线 30 天；嵌套根/符号链接/云占位。
  - 验收：拔盘→offline 不删行；换盘符认出；三边界用例齐全。
  - 验证：挂载模拟测试。
  - 依赖：T12｜文件：`offline.rs`、`rules.rs`｜规模：M

**Checkpoint M1**：5 万首冷扫 <90s · 热扫 <5s · I6 对账 · 外部修改可追溯 → 人工评审。

### Phase 2 · M2 匹配（2 周）

- [ ] **T14** m-sources 内置源 + 限流缓存
  - MusicBrainz（1rps 强制）+ `http_cache`（ETag/离线）。
  - 验收：超速被排队；cache 命中零网络；离线直读缓存。
  - 验证：mock 服务器测试。
  - 依赖：T06｜文件：`crates/mt-sources/src/musicbrainz.rs`、`ratelimit.rs`｜规模：M
- [ ] **T15** m-sources 本地源
  - `.nfo`/`.mt.json` 解析，`source_trust=1.0` 参与匹配。
  - 验收：换机导入 .mt.json 后匹配以 sidecar 为最高可信源。
  - 验证：roundtrip 用例。
  - 依赖：T14｜文件：`local_nfo.rs`｜规模：S
- [ ] **T16** m-match 召回与消歧
  - query 构造、Top10 召回、合辑/多碟/版本标记消歧、文件名兜底。
  - 验收：三组消歧用例正确；兜底 `source_trust=0.4`。
  - 验证：单测 + 夹具。
  - 依赖：T06、T14｜文件：`crates/mt-core/src/match/`｜规模：M
- [ ] **T17** golden set v0.1 + mt-eval 最小版
  - 100 张专辑（分层抽样）、录制备夹具、`mt-eval --set golden-v0.1`。
  - 验收：离线可回放；两次运行逐字节一致；输出 precision/album exact/coverage。
  - 验证：`cargo run -p mt-eval`（无网络）。
  - 依赖：T16｜文件：`crates/mt-eval/`、`tests/golden/`｜规模：L→拆：夹具规范（S）+ eval 骨架（M）
- [ ] **T18** 对齐接入与打分构成
  - 专辑级对齐接入候选流；`breakdown` 每项可输出。
  - 验收：50 张抽检准确率 ≥90%；breakdown 齐全。
  - 验证：`mt-eval` + 抽检表。
  - 依赖：T16、T17｜文件：`crates/mt-core/src/match/align.rs`｜规模：M

**Checkpoint M2**：golden 100 张基线落定 · 50 张抽检 ≥90% · breakdown 可展示 → 人工评审。

### Phase 3 · M3 写入与版本（3 周）

- [ ] **T19** m-tagger 写映射与 noop
  - 写回 + `tags_hash` 相同不写盘、不产生版本。
  - 验收：roundtrip 逐字段相等；noop 零副作用。
  - 验证：roundtrip 测试。
  - 依赖：T10｜文件：`crates/mt-tagger/src/write.rs`｜规模：M
- [ ] **T20** m-tagger 编码修复
  - Latin-1 回转 + GB18030/BIG5/Shift-JIS/cp1252 打分；歧义即不写；西文保护。
  - 验收：200 中 + 20 西/日样本，误改率 0；歧义 100% `NeedsReview`。
  - 验证：语料 + golden。
  - 依赖：T19｜文件：`encoding.rs`｜规模：M（高风险，先行）
- [ ] **T21** 原子写 + journal + 快照
  - 整文件重写、同目录 rename、`<8MB` 快照、journal 追加 fsync。
  - 验收：状态机全路径；失败不留半成品。
  - 验证：状态机测试。
  - 依赖：T19｜文件：`atomic.rs`、`journal.rs`｜规模：L→拆：atomic（M）+ journal（M）
- [ ] **T22** 崩溃恢复 + 回读校验
  - 启动扫描 journal 恢复；写/移后 stat+读关键字段。
  - 验收：Swap/Commit 前后各 50 次 SIGKILL，0 损坏、0 不可恢复。
  - 验证：崩溃注入集成测试。
  - 依赖：T21｜文件：`recovery.rs`｜规模：M
- [ ] **T23** blob/commit 内容寻址
  - 相同 TagSet/封面只存一份；zstd；refs GC。
  - 验收：12 首同专辑共用封面仅 1 份；GC 不误删在用。
  - 验证：blob 去重测试。
  - 依赖：T09｜文件：`crates/mt-db/src/blob.rs`｜规模：M
- [ ] **T24** 版本回退 / blame / 外部折叠
  - revert 语义（新版本）+ 按需回溯 blame + external 版本折叠语境。
  - 验收：100 步随机回退状态一致；blame 逐字段正确。
  - 验证：回退序列测试。
  - 依赖：T09、T23｜文件：`crates/mt-db/src/version_repo.rs`、`crates/mt-core/src/version.rs`｜规模：M
- [ ] **T25** m-sidecar 四件套
  - nfo/cover/lrc/.mt.json + 所有权哈希 + 1s 防抖 + 失败隔离。
  - 验收：三方写入不覆盖用户文件；防抖只写一次；只读挂载不动标签。
  - 验证：顺序测试 + 只读用例。
  - 依赖：T19｜文件：`crates/mt-sidecar/src/`｜规模：M

**Checkpoint M3**：崩溃注入 100 次零损坏 · 误改率 0 · 回退序列正确 · sidecar 天然安全 → 人工评审。

### Phase 4 · M4 服务端与自动化（2 周）

- [ ] **T26** m-api DTO + ts-rs
  - 端点 DTO、错误模型、分页、SSE 事件枚举；生成物进仓库 + CI diff。
  - 验收：生成物与 Rust 类型一致；无 DB 类型泄漏；`POST /patches` 只收 `ConfirmedPatch`。
  - 验证：CI 契约任务。
  - 依赖：T05｜文件：`crates/mt-api/src/`｜规模：M
- [ ] **T27** m-server 路由与鉴权
  - REST + SSE + rust-embed + Cookie/token 鉴权 + `Origin` 校验 + 路径白名单。
  - 验收：未认证 401；CSRF 被拒；默认只绑 127.0.0.1。
  - 验证：axum 集成测试。
  - 依赖：T26、T04｜文件：`crates/mt-server/src/`｜规模：M
- [ ] **T28** 任务系统
  - 队列、SSE 进度（100ms）、暂停/取消、断点续跑、心跳（30s 假死检测）。
  - 验收：5 万首任务进度 ≤10 次/秒；`last_beat` 超时判定可用。
  - 验证：集成测试 + jobs 屏联调。
  - 依赖：T27｜文件：`crates/mt-server/src/jobs.rs`｜规模：L→拆：队列(核心)（M）+ 断点/心跳（M）
- [ ] **T29** 评审队列
  - `review_item` 落库、期望损失排序、专辑聚合、噪声预算（5%/200）。
  - 验收：低分/歧义/冲突样本全部入列且排序正确。
  - 验证：构造样本测试。
  - 依赖：T26、T28｜文件：`crates/mt-server/src/review.rs`｜规模：M
- [ ] **T30** 抽检与熔断
  - 分层抽样、Wilson 下界、AUTO→SUSPENDED→PROBATION 状态机、恢复需确认。
  - 验收：构造低精度批次触发熔断；恢复需人工。
  - 验证：状态机测试。
  - 依赖：T29｜文件：`circiut.rs`、`precision.rs`｜规模：M
- [ ] **T31** 自动化策略 L0–L3 + watch
  - 分级、`min_confidence`、单批 500、watch 目录（稳定性判定/去抖/幂等/poll 降级）。
  - 验收：L1 默认只补空；L2 解锁需抽检达标；watch 不重复处理。
  - 验证：策略测试 + watch 用例。
  - 依赖：T28｜文件：`policy.rs`、`watcher.rs`｜规模：L→拆：策略（M）+ watch（M）
- [ ] **T32** 锁（业务/工程/自保）
  - `lock` 表、继承只收紧、per-file 排他、乐观并发、磁盘余量闸、自保锁。
  - 验收：子级不能解父锁；并发写只有一个成功；余量 <5% 暂停 L2/L3。
  - 验证：锁语义测试。
  - 依赖：T26、T21｜文件：`crates/mt-server/src/locks.rs`、`crates/mt-tagger/src/lock.rs`｜规模：M

**Checkpoint M4**：未认证 401 · 任务可控 · 熔断可触发可恢复 · 锁生效 → 人工评审（此后进前端大阶段）。

### Phase 5 · M5 前端 21 屏（3 周）

- [ ] **T33** 前端骨架与共享组件
  - 路由表（21 条）+ Appbar/Brand/Btn/Panel/Shell/Statusbar/Link/HideMobile/Meta/SectionTitle/Actions/Kv/SideDivider + 跨屏卡片样式迁移。
  - 验收：路由可跳；同一组件多处渲染一致；无行内 `grid-template-columns`。
  - 验证：`compare_design`（空路由对照壳）+ 组件目检。
  - 依赖：T01、T26｜文件：`web/src/{routes.tsx,components/}`｜规模：XL→拆：路由（S）+ 8 个基础组件（M）+ 5 个跨屏卡片（M）
- [ ] **T34** /login /onboarding
  - 登录（错误态/锁定提示）与接线（目录/库名/扫描方式/力度）。
  - 验收：两屏差异 <3%；输入校验有错误态。
  - 验证：`compare_design` + Playwright 冒烟。
  - 依赖：T33｜文件：`web/src/features/auth/`、`onboarding/`｜规模：M
- [ ] **T35** /library
  - 虚拟表格真实数据：库切换、智能列表、筛选、详情右栏、候选与 diff、写入。
  - 验收：5 万行 55fps；与 library 设计稿差异 <3%。
  - 验证：`compare_design` + 性能基线（复用 T02）。
  - 依赖：T33、T31（数据就绪）｜文件：`web/src/features/library/`｜规模：L→拆：列表/表格（M）+ 详情/候选（M）
- [ ] **T36** /match /review
  - 对齐表与打分构成；复核队列（reason chips、diff、键盘流、底栏动作）。
  - 验收：两屏差异 <3%；键盘 A/R/S/Z 可用。
  - 验证：`compare_design` + Playwright。
  - 依赖：T35｜文件：`web/src/features/match/`、`review/`｜规模：L→拆：match（M）+ review（M）
- [ ] **T37** /encoding /organize
  - 编码预演报告表；整理 dry-run（模板预览、冲突策略、安全校验）。
  - 验收：两屏差异 <3%；样例行（GBK/Big5/Latin-1）准确呈现。
  - 验证：`compare_design`。
  - 依赖：T36｜文件：`web/src/features/encoding/`、`organize/`｜规模：M×2
- [ ] **T38** /history /jobs
  - 版本时间线（含 external）与 diff、回退；任务中心与报告导出。
  - 验收：两屏差异 <3%；回退按钮走 `POST /patches` 链路。
  - 验证：`compare_design` + 回退 E2E。
  - 依赖：T36、T28｜文件：`web/src/features/history/`、`jobs/`｜规模：M×2
- [ ] **T39** /import /import/map /export
  - 导入向导、CSV 列映射、导出范围与格式。
  - 验收：三屏差异 <3%；列映射往返一致。
  - 验证：`compare_design` + 往返用例。
  - 依赖：T37｜文件：`web/src/features/import/`、`export/`｜规模：L→拆：三屏各 M
- [ ] **T40** /locks /duplicates /trash
  - 锁管理、重复报告、回收区（恢复/清空双钥匙）。
  - 验收：三屏差异 <3%；双钥匙确认流程可用。
  - 验证：`compare_design` + Playwright。
  - 依赖：T39、T32｜文件：`web/src/features/{locks,duplicates,trash}/`｜规模：M×3
- [ ] **T41** /settings ×4 + /plugin-detail
  - settings-general/automation/sources/library + 插件详情（域名/凭据/测试连接）。
  - 验收：五屏差异 <3%；`.shell-settings` 无状态栏；滑块/开关有真实变化。
  - 验证：`compare_design`。
  - 依赖：T40｜文件：`web/src/features/settings/`、`plugins/`｜规模：L→拆：settings 四屏（M）+ plugin-detail（S）
- [ ] **T42** 响应式四档 + 移动端动作栏
  - 390/820/1280/1440 检查；`.panel-actions` 底栏；表格卡片化。
  - 验收：四档无截断/重叠/压内容；动作在手机进底栏。
  - 验证：`check_design` 四档全量。
  - 依赖：T34–T41｜文件：`web/src/styles/responsive.css`｜规模：M

**Checkpoint M5**：21 屏 `compare_design` 差异 <3% · 四档响应式通过 · 关键路径 E2E（登录→接线→扫描→复核→应用→回退）→ 人工评审（此阶段最长，中途每 3 屏插一次复核）。

### Phase 6 · M6 评估与 CI（1 周）

- [ ] **T43** golden set v1（300 张）
  - 分层抽样到 300、标注规范、holdout 30%。
  - 验收：覆盖表全满；30% 不参与调参。
  - 验证：标注审查清单。
  - 依赖：T17｜文件：`tests/golden/`｜规模：M（标注为主，陪跑）
- [ ] **T44** mt-eval 完整
  - 夹具回放、确定性、报告（混淆矩阵 + 错误归因 Top20）。
  - 验收：无网络可跑；两次逐字节一致；门禁可拦截人为劣化。
  - 验证：`cargo run -p mt-eval` + 故意改坏阈值。
  - 依赖：T43｜文件：`crates/mt-eval/`｜规模：M
- [ ] **T45** CI 三端矩阵与门禁
  - windows/macos/ubuntu matrix；clippy、deny、fmt、`cargo tree` 断言、eval 门禁；镜像构建。
  - 验收：三端全绿；改坏权重 CI 变红。
  - 验证：推 PR 观察。
  - 依赖：T44、T01｜文件：`.github/workflows/`｜规模：M

**Checkpoint M6**：300 张跑通 · 门禁能拦劣化 · CI 三端绿 → 人工评审。

### Phase 7 · M7 交换与运维（1.5 周）

- [ ] **T46** 导入导出全套
  - CSV（有损，BOM/公式注入防护）/ JSON（无损）/ M3U8 / `.mtlib`；根重映射。
  - 验收：往返一致；zip 穿越/炸弹/注入全部拒绝。
  - 验证：安全用例 + 往返用例。
  - 依赖：T33、T08｜文件：`crates/mt-sidecar/src/csv.rs`、`crates/mt-server/src/io.rs`｜规模：M
- [ ] **T47** 通知/托盘/i18n/回收区
  - 通知分级与降级；托盘三端；Fluent；`.mt-trash` 生命周期与恢复。
  - 验收：blocker 必达、info 可关；回收区 30 天/10GB、恢复不覆盖。
  - 验证：三端冒烟 + 生命周期测试。
  - 依赖：T46、T32｜文件：`crates/mt-app/src/tray.rs`、`web/src/i18n/`、`crates/mt-server/src/trash.rs`｜规模：L→拆：通知+托盘（M）、i18n（M）、回收区（S）
- [ ] **T48** 多库 UI 与跨库操作
  - 库切换器、离线横幅、根管理、跨库批量与去重报告、导出库。
  - 验收：库状态点正确；跨库写默认禁；被拒嵌套根提示。
  - 验证：`compare_design` + 集成测试。
  - 依赖：T41、T46｜文件：`web/src/features/library/roots.tsx`｜规模：M

**Checkpoint M7**：换机迁移成功 · 删除可完整恢复 · 三端通知/托盘可用 → 人工评审。

### Phase 8 · M8 发布（1 周）

- [ ] **T49** 打包与更新
  - 三端安装包（wix/notarize/appimage+deb）；自动更新签名；镜像 tag 与升级迁移。
  - 验收：三端安装卸载正常；更新校验签名；迁移前自动备份。
  - 验证：安装冒烟清单。
  - 依赖：T45、T47｜文件：CI packaging 步骤｜规模：M
- [ ] **T50** 文档与冒烟总清单
  - README、部署文档、故障排查；SC1–SC11 全量过一遍。
  - 验收：SC1–SC11 全部可勾。
  - 验证：跑一遍 `tasks/todo.md` 的最终检查点。
  - 依赖：T49｜文件：`README.md`、`docs/`｜规模：M

**Checkpoint M8（完成）**：SC1–SC11 全绿 · 三端安装包 + 镜像可用 → 交付评审。

## Risks and Mitigations

| 风险 | 影响 | 缓解 |
|---|---|---|
| 5 万行表格在 WebView 掉帧 | 高 | T02 先做 spike；固定行高 + 只渲染 40 行；M5 再验一次 |
| 崩溃注入暴露出原子写缺陷 | 极高 | T21 先行（M3 第 1 条）；Swap 唯一临界区；不缩减保险 |
| golden 集标注慢 | 中 | T17 先 100 张打基线，T43 再扩；标注清单化 |
| 21 屏视觉漂移 | 高 | 每屏 compare_design <3%；组件先抽；中途每 3 屏评审 |
| WASM 插件沙箱拖工期 | 中 | m-sources 的 L3 放最后（T47 之后窗口）；先声明式 L2 |
| 单人顺柜 15.5–16 周被拉长 | 中 | 竖向切片保证每里程碑互不依赖；M2/M5 后可并行补 m-tooling |

## Open Questions

来自 [SPEC-v1 Open Questions](../spec/SPEC-v1.md)（#1 拼音搜索、#2 简繁、#3 指纹查重、#4 版本压缩语义、#5 国内源首发、#6 索引托管、#7 匿名上报）。不影响脚手架启动的（#6/#7）可后置，影响 schema/扫描的（#1–#4）建议在 M1 结束前定。

## Phase 9 · 库治理与安全（2026-11-24 起）

> 起因：核对发现一类系统性问题——**引擎写好了、测试也齐，但没接到关键路径上**。
> 业务锁、分级自动化 L0–L3、版本回退、文件监听，四项都是「设了不生效」。
> 这是数据丢失类问题，优先级高于任何新功能。
>
> 能力地图：[../spec/capability-map-library-governance.md](../spec/capability-map-library-governance.md)
> 规格：[SPEC-write-guard](../spec/SPEC-write-guard.md) · [SPEC-lock-console](../spec/SPEC-lock-console.md) · [SPEC-revert](../spec/SPEC-revert.md)

### 顺序与依赖

```
write-guard ──┬─→ lock-console
              ├─→ revert
              └─→ batch-edit

name-to-tag / lib-integrity / auto-watch（各自独立，auto-watch 最后）
```

- `lock-console` 依赖 `write-guard`：界面显示「已锁定」之前，锁必须**真的锁得住**
- `revert` 依赖 `write-guard`：回退本身是一次写入，必须也过闸门
- `batch-edit` 依赖 `write-guard`：批量写走同一条 `apply_patch`，闸门接好即自动受保护

### 本阶段的完成定义

不是「代码写完」，而是**每项都能指出「谁在调用它」**：

| 能力 | 调用点必须是 |
|---|---|
| write-guard | `patches::apply_patch` 内部单点（所有写路径自动覆盖） |
| lock-console | `locksApi` 在 `web/src/**/*.tsx` 有真实调用（当前 0 处） |
| revert | `repo::revert_to` 有外部调用点 + API + 界面按钮（当前 0 处） |

### 风险

| 风险 | 缓解 |
|---|---|
| 闸门接上后**现有自动化行为变严**，大批建议转为待复核 | `automation_level` 默认 L1（只补空字段），与设计 §19 默认一致；先在只读库验证 |
| 手动编辑与自动写的边界判断错，误挡用户 | 语义统一为「锁挡自动、不挡手动」；单测覆盖两条 |
| 跳过原因塞进写入结果会破坏既有响应契约 | `WriteResultDto` 新增**可选**字段，不改既有字段语义；前端按可选读 |

### 与其它阶段的关系

Phase 9 不动 m-core 的决策规则、m-db 的 schema（`lock` 表已有）、m-tagger 的写入实现。
只在 `m-server` 的写入入口与 `m-web` 的界面上接线。
