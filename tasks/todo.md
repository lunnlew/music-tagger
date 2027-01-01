# 音橱 · 执行清单（tasks）

来源：[spec/](../spec/README.md) · 详细计划：[plan.md](plan.md) · 预计 ~16 周，单人

## M0 · 风险验证（1 周）
- [x] T01 初始化 workspace 与前端脚手架（Cargo workspace + web Vite react-ts + tokens 迁移 + mt-api 空 crate）
  - 注：包管理器实测改用 **npm**（pnpm 11 拦截 esbuild 构建脚本，spec 命令已同步改）；ts-rs 生成留到 T26 正式接入
- [x] T02 5 万行虚拟表格 spike（TanStack Virtual + 性能基线）
  - 实测：Playwright 无头 **59.3fps**（avg 16.87ms / max 33.3ms，视口渲染 32 行 / 共 5 万行）
  - 关键发现：不透明面板上的 `backdrop-filter` 是滚动主要开销（每帧 ~23ms），行 memo 无收益；已从 `.panel-solid` 移除
  - 证据：`tasks/evidence/t02-bench.json`；脚本：`web/tools/bench-fps.mjs`
- [x] T03 Tauri 壳冒烟（内嵌 server + token + 三端窗口）
  - 已完成：`crates/mt-app` 内嵌 server + token；无边框窗口 + 自绘最小化/最大化/关闭已实机验证
  - **更正（2026-11-25）**：上面那句「自绘按钮已实机验证」当时是**错的**——
    三个按钮其实一直点不动（Tauri IPC 对内嵌服务提供的页面不可用，
    表现为「控件在、调用被拒、无任何报错」）。已改走同源 HTTP
    `POST /__app/window/{action}` 修好并实机验证；插件 API 仍不可用，见 T86
  - 证据：`docs/SC9-DESKTOP.md` §1c；托盘失败降级为 warning、`MT_NO_TRAY` 可关
  - 注：三端（mac/Linux）只做过 CI 打包，未实机冒烟
- [x] T04 axum 骨架 + /healthz + Docker 冒烟
  - 镜像已验证：docker run healthz 200 / index 200 / 静态 200

### Checkpoint M0
- [ ] IME 中文输入可用 · 滚动 ≥55fps · 三端窗口可开 · 容器 healthcheck 通过
- [ ] ego-browser 真机滚动测帧 + 搜索框/表格交互点一遍
- [ ] **人工评审后再进 M1**

## M1 · 核心与扫描（2 周）
- [x] T05 m-core 类型与不变量骨架（ConfirmedPatch 类型隔离）
  - 注：trybuild 编译期用例已补（T05b；2026-11-28 PR #90 → `8a3a0e3`，两个 compile_fail case 在 rust:1.96 容器内验证通过）
- [x] T06 m-core 打分 + 专辑级对齐（匈牙利 + 时长向量）
- [x] T07 m-core 模板与归一化（proptest）
  - 注：模板用固定用例（含非法字符、条件段、未知字段报错）；proptest 已补（T07b；2026-11-28 PR #92 → `da4bbe3`，三条不变量各 256 cases 容器内验证通过）
- [x] T08 m-db schema + 迁移（15 张表 + user_version）
  - 容器内 8 测试通过；修复：表名 commit → commit_log（SQLite 保留字）
- [x] T09 m-db 版本链写入与对账（I6）
  - 写入数==版本数、回退追加新版本、history 新→旧，容器内验证
- [x] T10 m-tagger 读取映射（按 NAS 真实存在的格式验收）
  - **计划修正（2026-11-24）**：原写「10 格式」，实测用户 NAS 只有 **7 种**；
    不为凑数造样本，按真实格式验收
  - 盘点：mp3 42936 / flac 22719 / wav 3223 / m4a 1402 / wma 434 / ape 60 / mp4 3
  - 读：6 种正常；wma 走自写 ASF 解析器，抽样 24 个全部无标签（文件本身如此）
  - 读回一致：6 种可写格式全部通过；wma 无写入器（只读）
  - **抓到并修掉两个真 bug**：① ASF 在 read_bytes/read_file/read_open 被误判成 Mpeg
    （扫描路径能读、CLI 报「invalid frame」）② MP4/M4A 年份写进去读不回来
    （写侧漏了 Mp4Ilst 的 RecordingDate 特判）
  - 工具：新增 `mt-cli formats [--roundtrip] [--json]`，顺手修掉 mt-cli 手写的
    7 种格式清单（漏 ape/mp4/aiff/wv/dsf）改为复用 ScanRules
  - 证据：`tasks/evidence/t10-nas-formats.json`；回归测试 4 条
  - 未验证：ogg/opus/aiff/wv/dsf/mpc（lofty 支持但 NAS 真实库无样本；按真实存在的 7 种格式验收，不为凑数造样本，证据 `tasks/evidence/t10-nas-formats.json`）
- [x] T11 m-scan 冷扫与增量（5 万 <90s / 热扫 <5s）
  - 本地 4 测试通过；jwalk 默认跳过隐藏目录
  - 注：5 万首性能基准待 M1 checkpoint（fixtures 就绪后）
  - 注：测试夹具放 target/tmp-test（沙箱拦 %TEMP% 写）
- [x] T12 m-scan 脏检查 + external commit
  - detect()：New/Modified/External/Gone/Unchanged 分类；读失败且内容疑变 → External（进复核，不静默）
  - 注：external commit 的落库在 T19/T28 接 orchestrator 时启用
- [x] T13 m-scan 离线 / 卷指纹 / 边界（嵌套、符号链接、云占位）
  - mt-vol：Windows 卷序列号（工作区唯一 FFI 点，SAFETY 注释+审计）；其他平台回退 None
  - offline：指纹换卷=离线、缺卷宽限内 Unknown、超期 Offline、无轨不下线
  - nested：大小写不敏感嵌套根检测；符号链接/云占位在 scan 规则里
- [x] T13b 搜索键（拼音+简体归一化，原文保留）— 用户裁决后新增
- [x] T13c schema v2：搜索派生列 + 指纹队列 + 版本压缩直接删除 — 容器 11 测试

### Checkpoint M1
- [ ] 性能达标 · I6 对账 · 外部修改可追溯
- [ ] **人工评审**（顺带定 Open Questions #1–#4）

## M2 · 匹配（2 周）
- [x] T14 m-sources 内置源（MB 1rps）+ 限流缓存
  - RateLimiter 100ms 实测；TtlCache；MB JSON 解析；全部容器内验证（ring 需 C 编译）
- [x] T15 m-sources 本地 nfo / .mt.json
  - parse_nfo（Kodi 风格，容错非 XML）；.mt.json 反序列化 TagSet；trust nfo 0.9 / mt.json 1.0
- [x] T16 m-match 召回与消歧（Top10 + 三类消歧 + 文件名兜底）
  - 注：召回变体/消歧/决策在 mt-core::candidates；文件名兜底留在 T30 的解析器
- [x] T17 golden set v0.1（100 张）+ mt-eval 最小版
  - 当前 5 张手写夹具（精确/轨错位/歧义/无匹配/翻唱诱饵），跑出 precision 1.000 / coverage 0.600
  - 扩到真实 100 张需人工标注（T43），先以夹具验证管线
- [ ] T18 对齐接入 + breakdown（50 张抽检 ≥90%）
  - 现状：接入与 breakdown 已完成（`/api/match` 返回 `CandidateDto.breakdown`，`/match` 页可视化）
  - 缺的是 50 张人工抽检结论 → 属于人工节点

### Checkpoint M2
- [ ] golden 基线落定 · 抽检达标 · 打分构成可输出
- [ ] **人工评审**

## M3 · 写入与版本（3 周）
- [x] T19 m-tagger 写映射 + noop
  - 写接口只收 ConfirmedPatch；diff 空→Noop 不触盘；未知项保留
  - 关键：lofty save_to 是原地重写标签（目标文件须已有音频）→ 复制原文件→改→原子替换→回读校验
  - WAV 合成夹具端到端：写/读/Noop/清除/无 .mtpart 残留
- [x] T20 编码修复（歧义不写，误改率 0）
  - Latin-1 字节还原 + GB18030/BIG5/SJIS/CP1252/UTF-8 候选解码打分
  - 常用汉字表 + 字符类型分级（common 75/rare 15/kana 45/…）区分真中文与乱码汉字
  - 分差 <15 → Ambiguous 永不写；纯西文保护；干净中文/ASCII 不碰
- [x] T21 原子写 + journal + 快照
  - journal.jsonl（prepared→swapped→done / aborted），recover() 清半成品、补 done、标可疑
  - 写前快照 <8MB 整份复制；错误路径统一 abort 标记 + 清 tmp
  - 集成测试：prepared/swapped/done 三态、快照=写前字节、恢复无异常
- [x] T22 崩溃恢复 + 回读校验（SIGKILL ×100）
  - MT_CRASH_AT 三点（after-copy / after-save / after-replace）+ 子进程 exit 模拟断电
  - 100 次注入：文件始终可解析（原始无标签或新版本）、无 tmp 残留、恢复无可疑；替换前字节完全不变
  - 效率修正：abort 触发 WerFault 472s → process::exit 后 2.35s
- [x] T23 blob/commit 内容寻址 + GC
  - store_blob（zstd 压缩 + 引用计数）/ load_blob / release_blob / gc_blobs，容器验证去重与解压一致
- [x] T24 版本回退 / blame / 外部折叠
  - blame：每字段最后一次改动版本（含从未变过字段归属最早版）；revert_to 在 T09 已就绪
- [x] T25 m-sidecar 四件套 + 所有权哈希
  - render_nfo/mt.json/lrc + track_stem 命名；sync_sidecars 幂等 + 用户改动保护
  - 修复真实 bug：先查所有权再判幂等（否则用户改过文件会因“内容没变”被漏检）

### Checkpoint M3
- [ ] 崩溃注入 100 次零损坏 · 误改率 0 · 回退序列正确
- [ ] **人工评审**

## M4 · 服务端与自动化（2 周）
- [x] T26 m-api DTO + ts-rs（生成物 CI diff）
  - 13 个 DTO（含 tagged union SseEvent/ConfirmSourceDto）；i32 保证 JSON number
  - 生成 web/src/api/types.gen.ts；前端类型化助手；tsc 通过
- [x] T27 m-server 路由 / 鉴权 / 静态资源（ego-browser 验 Cookie 登录与伪造 Origin 的 CSRF）
  - 鉴权单元 3 + 集成 5：401/403/会话/Cookie/CSRF/SPA 深链；发现并补 schema v3（duration_sec 存不了）
- [x] T28 任务系统（队列 / SSE / 暂停取消 / 断点 / 心跳）
  - JobHub：spawn/暂停/恢复/取消；100ms 节流事件；心跳 10s 写库；完成释放控制块
  - /api/jobs（demo）、/api/jobs/{id}、pause/resume/cancel、/api/events（SSE）
  - 13 测试：完成后释放、暂停进度停滞、取消落 cancelled；容器 clippy 绿
- [x] T29 评审队列（排序 / 聚合 / 噪声预算）
  - review.rs：入库/期望损失降序/预算 clamp(5%,10,200)/超预算报警
  - /api/review + resolve；17 测试；契约新增 ReviewListDto
- [x] T30 抽检与熔断（Wilson + 状态机）
  - mt-core::quality：Wilson 下界 + AUTO/SUSPENDED/PROBATION 状态机（本地 4 测试）
  - mt-server::automation：逐条抽检落库、状态持久化、人工批次、强制熔断；/api/automation/state
  - 发现：99/100 的下界仅 0.943，Wilson 会要求更大样本才敢回 AUTO（安全语义正确）
- [x] T31 自动化策略 L0–L3 + watch
  - policy：L1 只补空/0.90、L2 覆盖/0.85、L3 保守/0.95；熔断一律降级；锁定一律 Blocked
  - watch：轮询式，双轮稳定才入队、按 (size,mtime) 幂等、变化重置计时、消失 Gone
- [x] T32 锁（业务 / 工程 / 自保）
  - 排他（UNIQUE+OR IGNORE）：并发只一成功；owner 不匹配不可解；库级锁覆盖曲目且阻止子级解锁
  - 过期锁回收；磁盘余量闸 ≥5% 且 ≥2GB 才允许 L2/L3

### Checkpoint M4
- [ ] 未认证 401 · 任务可控 · 熔断可触发可恢复 · 锁生效
- [ ] **人工评审**

## M5 · 前端 21 屏（3 周）
- [x] T33 骨架与共享组件（21 路由 + 13 组件 + 5 跨屏卡片）
  - Appbar/Brand/Btn/Panel/Shell/Statusbar/Link/HideMobile/Meta/SectionTitle/Actions/Kv/SideDivider
  - AppLayout 统一外壳（设置页无状态栏）；ego-browser 扫 21 路由，全部可加载
  - 证据 tasks/evidence/t33-routes.json；跨屏卡片类（al-card/ru-item/opt-row/rv-card/tl-item）随屏接入
- [x] T34 /login /onboarding
  - compare_design：login 0.0%、onboarding 0.1%（1280 与 390 均 <3%）；输入受控、登录/开始扫描可跳转
- [x] T35 /library（虚拟表格真实数据）
  - compare_design 1280：0.1%；?all=1 载入 5 万行实测 60.2fps（视口 29 行）
  - 移动端 390 堆叠留给 T42 响应式四档；证据 tasks/evidence/t35-library.json
- [x] T36 /match /review
  - /match 1.7%（对齐表 11 行、候选 pill、偏差项+al-card 82%）
  - /review 1.2%（队列 chips+active、diff 表带 mini 徽标、打分 bars）+ 复核键盘流 J/K/A/R/S 与移动端动作栏（#216 已实现：`acceptTargets.planReviewKey`/`runReviewPlan` + `AppShell` 的 `mobileBar`；证据 `web/scripts/review-keys.test.mjs`、`web/e2e/specs/review-keyboard.spec.ts`）
  - 教训：match 右栏先凭想当然写了 kv 列表，对照后改用设计实际有的 al-card 结构
- [x] T37 /encoding /organize
  - /encoding 0.9%（312/2204 检测卡 + det-bar + 7 行修复表 + 安全规则/执行后）
  - /organize 0.3%（模板/变量/预览 + 9 行移动表 + 冲突处理/安全校验 4/4）
  - 新坑：esbuild 用 %TEMP% 被沙箱拒（Access denied）→ 构建/开发时 TMP 指到 web/.tmp；整理请以后 npm build 前先设
- [x] T38 /history /jobs
  - /history 0.4%（时间线 5 个版本 + 单曲历史 + rv-card 回退卡 + diff 表）
  - /jobs 0.0%（任务列表 + 运行中详情 312/6/2 + 失败原因 bars + 暂停/重试）
- [x] T39 /import /import/map /export
  - /import 0.0%、/import/map 0.0%、/export 0.2%
  - 覆盖/仅填空/跳过三选项、al-card 2180/2204、列映射 6 行 + 解析选项 + 样本、四格式 card + 字段 chips
- [x] T40 /locks /duplicates /trash
  - /locks 0.0%（范围/类型筛选、锁列表、继承规则 help-card）
  - /duplicates 0.0%（A/B 版本对比卡、两版差异、指纹判定说明）
  - /trash 1.5%→已修（批次/统计、30 天规则、DELETE 二次确认）
- [x] T41 /settings ×4 + /plugin-detail
  - 已完成：`/settings`、`/settings-automation`、`/settings-sources`、`/settings-library`、`/plugins/x`（20 条路由）
  - 证据：`web/src/App.tsx` 路由表；`research/routes.mjs` 输出
- [x] T42 响应式四档 + 移动端动作栏
  - 已完成：`web/src/styles/responsive.css` 覆盖 480/640/900/1080/1200 断点
  - 已完成：移动端动作栏（`AppShell` 的 `mobileBar` → `.mbar` + `data-testid="mobile-action-bar"`，复核/曲库/任务/整理四页挂载）；#216 缺口 2 已实现
  - 证据：`web/e2e/specs/responsive.spec.ts`（OL-30 四档，390/820 可见、1280/1440 隐藏）、`web/e2e/specs/review-keyboard.spec.ts`、`web/scripts/mobile-action-bar.test.mjs`

### Checkpoint M5（本阶段最长，每 3 屏插一次复核）
- [ ] 21 屏 compare_design <3% · 四档响应式 · 关键路径 E2E
- [ ] ego-browser 逐屏点关键交互（表单、勾选、键盘流、底栏动作）
- [ ] **人工评审**

## M6 · 评估与 CI（1 周）
- [ ] T43 golden set v1（300 张分层 + holdout 30%）
  - 现状：只有 15 张（硬编码在 `crates/mt-eval/src/golden.rs`），train 12 / holdout 3
  - 阻塞：需要人工标注来源（见 `plan-phase2.md` T8 与 Open Questions）
- [x] T44 mt-eval 完整（门禁可用）
  - 确定性干扰项（冒名合辑/现场版 1/3）+ score_album/decide 回放
  - 混淆矩阵报告 + 错误归因 Top20（期望分升序）；`gate` 子命令 CI 用
  - 教训：干扰项必须降 track 级元数据——评分有 track 时用 track 级 artist/title
  - 基线（v1 首批）：train 12 / holdout 3 / auto recall 1.000（确定性 / 报告 / 门禁拦截）
- [x] T45 CI 三端矩阵（clippy / deny / eval / 镜像）
  - 已完成：`.github/workflows/ci.yml` 11 个 job（fmt/clippy/versions/deny/eval-gate/web/docker + ubuntu/windows/macos/tauri-linux）
  - 证据：最近一次全绿 run `45122374015`（sha `a121075`）

### Checkpoint M6
- [ ] 改坏阈值 CI 变红 · 三端全绿
- [ ] **人工评审**

## M7 · 交换与运维（1.5 周）
- [x] T46 导入导出全套（CSV / JSON / M3U8 / .mtlib + 安全）
  - 已完成：`crates/mt-server/src/io.rs` 的 export_csv/json/m3u/`mtlib` + `parse_mtlib` + `plan_import`/`apply_import`
  - 证据：`tasks/evidence/t48-export-e2e.json`
- [x] T47 通知 / 托盘 / i18n / 回收区
  - **核对（2026-11-24）**：四件套都在——
    通知 API `/api/notifications` + 界面 `components/NotificationBell.tsx`；
    托盘 `mt-app/src/tray.rs` 已接进 `main.rs`（`tray::setup`，可用 MT_NO_TRAY 跳过）；
    i18n 三语字典齐全；回收区有 `features/trash` 页 + `/api/trash` 系列
  - 之前一直没勾是漏勾，不是没做
  - 已完成：托盘（`crates/mt-app/src/tray.rs`）、i18n（`t()` + zh-Hant/en 词典）、回收区（`crates/mt-server/src/trash.rs`）
  - 未完成：**系统通知**（tray 只做常驻菜单，没有桌面通知）
- [x] T48 多库 UI
  - LibraryProvider（localStorage 持久化）+ 切换器弹层 + 离线横幅
  - 侧栏库切换 active；ego 实测：切离线库横幅出现、切回消失、saved=3/1
  - 根目录对话框：添加/去重/移除 + localStorage（ego 实测 D:\Music2 落盘）
  - 桌面 compare 0.1% 无回归 与跨库操作

### Checkpoint M7
- [ ] 换机迁移成功 · 删除可恢复 · 三端通知 / 托盘可用
- [ ] **人工评审**

## M8 · 发布（1 周）
- [x] T49 三端打包 / 自动更新 / 镜像发布
  - 已完成：`release.yml` 三端 tauri-action 打包 + `ghcr.io/.../music-shelf` 镜像
  - 自动更新（2026-11-23 完成）：`tauri-plugin-updater` 2.14 + `createUpdaterArtifacts` + 清单地址
    `/releases/latest/download/latest.json`；minisign 密钥已生成（公钥进 `tauri.conf.json`，私钥进 Actions secret）
  - 版本比较在 `mt_core::version_is_newer`（3 个单测：新版/同版/非法输入失败即保守）
  - 界面：设置 → 常规 →「关于更新」卡片（仅桌面壳显示「检查更新/下载并安装」）
  - 文档：`docs/AUTO-UPDATE.md`（含 secret 设置、发布流程、换密钥的代价）
  - 注：代码签名（SmartScreen/Gatekeeper）仍未做——与自动更新是两件事
  - **v0.2.1 已发布**（2026-11-23，run 45157541943）：14 个产物 + latest.json，签名已用配置公钥实际验签通过
  - **更新通道暂不可用**：仓库是 private，GitHub 对私有仓库 Release 路径一律 404（应用匿名取不到）
    - 决定（用户）：不处理，等后续可能放开；配置不改，放开后无需改代码/重发版
    - 记录在 docs/AUTO-UPDATE.md「已知限制」
- [x] T50 文档与 SC1–SC11 总验收（2026-11-24 实测）
  - 改掉两处过期口径：SC11「mt-cli 是 stub」（实际 311 行五个子命令）、
    SC10「21 屏与设计稿像素一致」（用户明确原设计不再用，已重定义）
  - **实测**：路由 21/21 返回 200、0 控制台错误；渲染布局缺陷 35→11（余为测量假阳性）；
    桌面端真启动（窗口标题正确 + 单实例生效）；SC7 gate 复跑 recall 1.000
  - **修掉 9 类真缺陷**：顶栏切换折行、两个抽屉胶囊重叠、任务中心窄屏队列撑破面板、
    详情页窄屏长标题顶出、原因标签被压成多行、歌词溢出压说明、一批 10–11px 字号、
    开关与复选框点击区、3 条指向占位页的死链
  - 仍未达标（如实记）：SC1/SC2 的「5 万首」规模、SC7 的 300 张 golden、SC8 容器
    （本机 Docker 引擎 500）
  - 证据：`tasks/evidence/t50-acceptance-2026-11-24.json`、`docs/design/RETIRED.md`
  - 现状：`docs/`（ACCEPTANCE/SMOKE/SC9-DESKTOP/design/*）已在库
  - 缺的是逐条总验收结论 → 人工节点

### Checkpoint M8（完成）
- [ ] SC1–SC11 全绿 · 三端安装包 + 镜像可用
- [ ] ego-browser 连本地 server 走全链路（登录→接线→扫描→复核→应用→回退）留证
- [ ] **交付评审**
---

## 端到端冒烟进 CI（2026-11-23）

- [x] `fixtures/audio/`：4 个 ffmpeg 生成的 1 秒静音（~23KB，3 专辑 / 3 容器格式）
- [x] `web/e2e/specs/auth-routes.spec.ts / library-readonly.spec.ts / covers.spec.ts`：16 项断言，全程不联网（封面用本地 1x1 PNG）
- [x] CI 的 `docker` 任务追加：装 chromium → 构建前端 → 起容器 → 跑冒烟
- [x] 统一为 `web/e2e` 全系列测试：外部源打桩，CI 跑 `npx playwright test` + `npm run test:coverage`（2026-11-30）

## 第二阶段 · 封面闭环收尾与准确率增强

详细计划（架构决策、验收标准、验证方式、风险）见 [plan-phase2.md](plan-phase2.md)。
本节的勾选状态是第一手事实来源；plan 文档只描述「做什么 / 怎么算完成」。

### Phase 0 · 清理历史状态
- [ ] T0 审计本文件的历史未勾项（已完成项勾掉并补证据，未做项写明原因）
  - 本次已处理：T03/T41/T42/T45/T46 勾掉；T10/T18/T43/T47/T49/T50 补原因
  - 剩余：下方各里程碑 Checkpoint 属于人工评审节点，保留未勾

### Phase 1 · 三个直接见效的增量（互相独立）
- [x] T51 曲序建议（Discogs tracklist → track_no，Review 级）
  - 已完成：`discogssource::track_no_from_tracklist`（归一化相等 + 唯一命中）+ `track_no_proposal`
  - 刻意取舍：**只认归一化后完全相等**，不做模糊匹配（现场版指到录音室版会写错序号）
  - 证据：单测 5 个；容器内实测 `track_no "7" -> "1"`，source=discogs
- [x] T52 「补封面」支持同时写入音频（默认关，只读模式禁用）
  - 已完成：预览横幅加 `data-testid=fill-embed` 开关，默认关；只读模式禁用并给 tooltip
  - 报告新增 `embedded` 计数；界面显示「已写入音频 N 首」
  - 证据：`web/e2e/specs/covers.spec.ts（OL-22）` 5 项全 PASS；track 5 内嵌封面数 = 1
- [x] T53 冷却结束自动续跑（批量任务不再置 paused 等人工恢复）
  - 已完成：`busy_action`（纯策略）+ `with_busy_retry`（可注入 sleep/取消检查）
  - 行为：繁忙时等冷却后**重试同一首**；等待期间可暂停/取消；超出预算（默认 900s，`MT_SCRAPE_WAIT_SECS` 可调）才置 paused 并写明等了多久
  - 证据：5 个单测（等到成功 / 取消即停 / 超预算收工 / 普通错误不重试 / 预算 0 立刻收工）
  - 已补（2026-11-23）：加 `MT_MB_BASE` 打桩，容器里用 std-only 的 503 桩完整复现：
    `running` +「已等 30/60 秒」→ 桩恢复后**自动** done 13/13，期间无任何人工操作
  - 复现时抓到并修了两个真 bug：
    1. 等待期间不可取消（一次睡满冷却）→ 改为 1 秒分片检查，暂停生效 90s → **0.26s**
    2. `JobHub::pause/cancel` 对「裸 SQL 建行」的任务完全无效（scrape-recheck 就是）
       → 没有控制块时也要落库；新增测试 `pause_and_cancel_work_for_unregistered_jobs`

### Checkpoint：Phase 1
- [ ] workspace 测试全绿 + clippy/fmt 干净
- [ ] 桌面回归 23/23、控制台 0 错误
- [ ] CI 11/11 全绿

### Phase 2 · 索引化续作
- [x] T54 内嵌封面状态入库（M16 `cover_embedded` + 懒校验 + refresh=1）
  - 已完成：NULL=从未检测 → 首次读文件并回填；本应用写入/移除封面后直接写 0/1
  - 6 处写入路径全部同步：上传、历史恢复、写入音频、from-url、批量 fill、删除封面
  - 实测：首次 20ms（读文件）→ 二次 6ms（命中缓存）→ refresh=1 重读；删除后缓存变 0
  - 证据：单测 `embedded_state_is_cached_in_db`；容器内 4 组请求
- [~] T55 列表缩略图预生成 —— **暂缓**，改做零依赖的 HTTP 缓存（已完成）
  - 重新评估：封面存在**本地** `{data_dir}/covers`，不在 NAS，浪费的是本地 I/O 不是网络
  - 已替代：`GET /cover` 加 `Cache-Control: private, max-age=31536000, immutable` + `ETag`
    （版本号本来就在 URL 的 `?t=` 里，换封面自然失效），来回切视图不再重复读文件
  - 仍可做：真要缩略图再引入 `image`（jpeg/png/webp 特性），收益是内存与首屏，不是带宽
  - 证据：容器内 `curl` 封面响应头 `cache-control: private, max-age=31536000, immutable`、`etag: "5-1795421567-jpg"`

### Checkpoint：Phase 2
- [ ] 验收项全绿；文档 §8 更新实测数字；CI 全绿

### Phase 3 · 多源扩展（可选）
- [x] T56 Discogs images 作为第三封面源
  - 已完成：`mt_sources::DiscogsImage`（uri/uri150/width/height/primary）+ `rank_images`
    （primary 优先、面积大优先，缺 uri 丢弃）；`DiscogsRelease.images` / `DiscogsInfo.images` 贯通
  - 候选：`coversource::candidates_from_discogs`（自己再排一次序，不依赖上游顺序）
  - 合并顺序：**CAA > Discogs > iTunes**（前两者都是「这张发行自己的图」，CAA 跟 MB 发行更准；
    iTunes 是通用数字封面，放最后）
  - 未配置 token 时 `discogssource::lookup` 返回 None，静默跳过（不影响原有两个源）
  - 证据：单测 2 个（解析 / 候选与合并顺序）+ 真实网络测试 `live_release_images_have_primary`
    （`--ignored`；实测 Old Timber Lane release 14186441：5 张图，首图 592×600，primary 排第一）
- [~] T57 统一 provider 抽象（**骨架完成，匹配路径未接入**）
  - 已完成：`mt-sources/src/provider.rs` 有 `MetadataSource` trait +
    MusicBrainz / iTunes / Discogs 三个实现 + `SourceRegistry` + 健康度与退避
  - 缺口：registry **只被 `/api/source-providers` 用来列描述**；
    真正的匹配（`/api/match`、后台刮削）仍走各源的老函数
    （musicbrainz.rs / itunes / discogs / qqsource / textsource）
  - 收尾动作：让匹配路径改走 registry，删掉各源重复的选优与限流代码
  - **暂不动**：这是重构，改的是现在能正常工作的匹配链路，收益是内部整洁而非用户可见

### Phase 4 · 需要人工或外部条件
- [ ] T58 golden 扩容到 300 张（等标注来源确认）
- [~] T59 SMB 端到端复测 —— **已实测（2026-11-23，NAS 已上线）**，仍有两处待办
  - 实测：music 根目录 **95,230 个直接子项**，单层 readdir **237 秒**；FARLAND（9 文件）完整扫描 4.43 秒
  - 元数据遍历（T60 改造后）：**70,001 个文件 / 172 秒 ≈ 406 文件/s**，之后吞吐塌陷
    （进程仍在、CPU 低、SMB 单目录 106ms 正常）→ 疑某个目录异常大，待定位
  - 待办 A ✅ 已定位（2026-11-23）：不是目录慢，是 `DirEntry::metadata()` 在 SMB 上每文件一次往返（~255ms）
    → 索引阶段默认不取元数据，改从打开的文件句柄顺带拿；整库索引 **61 分钟 → 2.6 分钟**
  - 待办 B：端到端验收要服务端能访问 SMB —— 容器挂不了 UNC，需桌面版或 `net use Z:` 后共享给 Docker

## T60 大库首屏：遍历即入库（2026-11-23）

- [x] `mt_scan::scan_streaming`：遍历途中成批交付元数据（worker 每 64 条 / 主线程 250ms 排空）
- [x] `scanim::upsert_meta_batch`：单事务批量 upsert，只写路径/大小/时间，不覆盖 size/mtime
- [x] `ScanImportReport.indexed`；`added = indexed + 标签阶段补建`
- [x] 界面：扫描中每 ~3 秒刷新曲目列表与计数
- [x] 测试 `rows_are_visible_before_tags_are_read`（跑红过：阈值 256 对小库不生效 → 降到 64）
- [x] 实测记录写进 `docs/design/scrape-accuracy-speed.md` §9
- [ ] 后续：根目录按一级目录分片、标签阶段独立后台任务、两段进度分开显示

## T61 耗时任务后台化（2026-11-23）

目标：任何可能跑几分钟的操作都走后台任务（有进度、可取消、进任务中心），接口只回 `job_id`。

- [x] 通用基础设施：`JobCtx`（progress / note / cancelled / finish）+ `spawn_job`（建 job 行、注册取消、起线程、结束摘除）
- [x] 前端通用助手：`waitJob(jobId, onProgress)` + client 里的透明轮询
- [x] `POST /api/covers/fill`：预览仍同步（毫秒级），真跑进后台任务（按专辑组回报进度、可取消）
      - 单测 `fill_with_reports_progress_and_can_cancel`
      - 容器实测：预览 ok+report；执行回 job_id；任务 done 2/2，payload 带报告
- [x] `POST /api/import/apply`：进后台任务；client 透明轮询，调用方无需改动
      - 补**逐行进度**：`io::apply_import` 增加进度回调（返回 false 即取消）
      - 实测：0/0 → 1/3 → 2/3 → 3/3 → done，payload {updated:3, failed:0}
- [x] 已经是 job 的：`/api/scan`、`/api/scrape/{batch,apply-all,recheck}`、`/api/organize/{apply,reverse}`、指纹 worker
- [x] `POST /api/trash/purge`：改后台任务（按根回报进度、可取消）；client 透明轮询
      - 容器实测：返回 job_id=11，任务 done 2/2，payload {purged, errors}
- [ ] `POST /api/import/mtlib`：纯 CPU/DB，暂不需要
- [ ] `POST /api/export`：返回内容给下载，暂保持同步
- [x] 任务中心自动刷新：有 running/queued 时每 2 秒刷新（否则后台任务等于看不见）
- [x] 任务中心列表做真（2026-11-23）：
  - 去掉演示数据（`FILES: any[] = []` 与各处 "live ? … : 演示值"），全部走真实接口
  - kind / status 中文名映射（后端是英文标识，界面不该露出）
  - total=0（还在数）显示**不确定进度**（流动条纹 + "进行中…"），不再画假百分比
  - 修掉选中错位：列表用筛选后的数组，之前拿 `jobs[i]` 会选错任务
  - 详情区显示 payload 摘要（新增/更新/已补/失败…）与错误原文
  - 进度条语义与左侧小条统一：完成=绿、失败=红、进行中=蓝
  - 暂停/恢复/取消按状态启用；"全部"筛选
  - 浏览器实测：11 条真实任务、中文类型名、进度 2/2、0 页面错误
- [ ] `POST /api/encoding/scan`：只读数据库（毫秒级），不需要

## T63 任务生命周期统一（2026-11-23）

目标：所有后台任务都有**同一套**生命周期（运行/暂停/恢复/取消/结束）+ 进度 + 人话消息。

- [x] 迁移 M17：`job.message`（进度是数字，消息是「正在做什么」）
- [x] `JobCtx::tick() -> JobFlow`：每一步问一次
      - running → Continue；paused → **原地等待**（持续写心跳），恢复后继续；cancelled/标志置位 → Cancelled
      - 这样暂停/恢复/取消对**所有**任务一致生效，不用每个任务各写一套
- [x] `JobCtx::message(msg)`：写当前在做什么
- [x] 并入同一套 runner：扫描任务原本自建 job 行 + 取消标志，现改用 `spawn_job` + `tick`
- [x] 补封面 / 导入 / 清理回收站：回调改为 `ctx.tick()` + 写消息
- [x] API：任务列表与详情都带 `message`（列表同时带 payload 摘要）
- [x] 界面：列表与详情显示当前消息
- [x] 单测 `job_tick_follows_status_lifecycle`：running→继续 / paused→真的阻塞后继续 /
      cancelled→退出 / 标志置位→退出 / message 落库
- [x] E2E：起 500 行导入 → 暂停 → 进度冻结在 1/500 → 恢复 → 继续跑到 47/500
      （消息：`正在写入标签（47/500 行）`）

## T64 真实 NAS 端到端实测（2026-11-24）

详见 `docs/design/nas-measurements.md`。

- [x] 索引阶段：114,738 文件 **109 秒**（改造前 61 分钟），首批 82.5 秒可见
- [x] 服务端流式入库：首批 **42.5 秒**可见（三次实测 42.6 / 45.6 / 42.5）
- [x] 修：遍历进度只在 condvar 超时时回调 → 改成每轮按时间判断
- [x] 修：交接文件时没移交计数 → seen 恒为 0（已加单测守不变量）
- [x] 修：JobCtx 在 Mutex 毒化后静默跳过写入 → 改用 into_inner
- [x] 修：后台线程栈 2 MiB → 64 MiB（Windows 栈溢出是静默终止进程）
- [x] **已定位并复测**（2026-11-25）：「静默死亡」= **进程被环境回收**，不是崩溃。
      同一二进制，`Start-Process` 10 秒死 / node spawn 52 秒死 /
      **WMI 分离启动 11 分钟无死亡**，扫描完整跑通（74 秒入库 70,735 首）。
      顺带修了真 bug：两处 scoped 线程用默认 2 MiB 栈（见下条），并加了 phase.txt 取证。
      证据：`docs/design/nas-measurements.md` §4
- [x] 顺带修掉的真 bug（2026-11-25）：两处 scoped 线程用默认 2 MiB 栈 ——
      sc.spawn（指纹批次、补读标签批次），CLI 的扫描线程是 64 MiB。
      Windows 上栈溢出是静默终止进程，和所有现象吻合。
      修：统一成 spawn_scoped_worker（64 MiB）；加同步阶段标记 phase.txt\n      与 panic.log 做取证。NAS 当前不可达，待真机复测确认。
- [x] **读标签并行化已见效**（2026-11-25 复测）：8 线程并行读、单线程写库，
      实测 **66 首/秒** → 7 万首约 **18 分钟**（原推算 2 小时）
- [x] **新问题 A 已修**（2026-11-25）：写锁治理 —— 写连接 busy_timeout 5s→30s、
      fp 主连接与 scoped worker 统一 `worker_conn`（30s + 关自动 checkpoint）、
      只读连接 2s 快失败、扫描写失败不再被吞（有日志）。
      复测：fp 失败 5 次/5.5 分 → 2 次/7 分 → **0 次（并行算+串行写结构改造后）**；
      另补 fp worker 的 walk 让路闸（漏配，曾把首批拖到 234 秒）
- [x] **新问题 B 已修**（2026-11-25）：`GET /api/jobs/{id}` 与任务列表改走只读连接，
      实测 3~11 秒 → **p50=2ms / p95=3ms**（377 次采样）

## T65 锁与分级自动化接线（2026-11-24）

> 背景：用户指出「锁并没有良好地体现在界面编辑层次」。逐处核对后发现问题比界面更严重——
> **锁在写入路径里根本没被查**。详见 `docs/design/lock-wiring-gap.md`。

- [x] 核对并记录现状（文档，不是代码）：
      - `lock` 表、`locks::*` 纯函数、`/api/locks` 三个接口都在，继承规则有单测
      - **断点 B1**：`patches::apply_patch` 零次查 lock → 加锁后自动刮削照样覆盖
      - **断点 B2**：前端 `locksApi` 定义了但 0 个组件调用 → 没有任何锁界面
      - **断点 B3**：scope 只有 library/track，设计要求五级（库/目录/专辑/曲目/字段）
      - **断点 B4**：没有 `skip_reason = locked:<scope>`
      - **断点 B5**：锁的增删不进 `op_log`
      - **断点 B6**：没有「因锁跳过率」统计
      - **断点 B7**：counts 里有 `locked` 桶但没入口看清单
- [x] 顺带查出同类问题：**分级自动化 L0–L3 也没接线**
      （`policy::decide` 只在自己的单测里被调用；`automation_level` 只被读来显示）
- [x] 修正文档：把「锁」从竞品分析的「我们领先」表移到「建了一半」一节，
      并写明核对方法（有定义+单测≠有功能，要看调用点）
- [ ] **S0-1**：`apply_patch` 写前做准入判断（`policy::decide` + `effective_locks`）
      —— 手动编辑绕过自动分级但仍尊重业务锁；自动写回命中锁则跳过并回报 `skip_reason`
- [ ] **S0-2**：界面让锁看得见可操作（曲目页锁定标识 + 解锁；列表锁定标识；
      counts 的 locked 桶可点开；批量操作前提示「将跳过 N 个已锁定项」）
- [ ] **S0-3**：锁的增删进 `op_log`；补「因锁跳过率」统计
- [ ] **S0-4**（可选）：字段级锁（`lock` 表加 `field` 列，与 `tag_field_source` 对齐）


## Phase 9 · 库治理与安全（2026-11-24）

> 规格：`spec/SPEC-write-guard.md` · `spec/SPEC-lock-console.md` · `spec/SPEC-revert.md`
> 地图：`spec/capability-map-library-governance.md`
> 核对依据：`docs/design/lock-wiring-gap.md`

### P9-1 write-guard · 写入准入闸门（阻塞项）

- [x] T66 `patches::apply_patch` 接入准入判断（锁 + 分级自动化）
  - 验收：加业务锁 → 自动写回被跳过且 `skip_reason="locked:<scope>"`；文件标签未变
  - 验收：`automation_level=0` → 自动写回不落盘，转建议；手动 `/api/patches` 仍写入成功
  - 验收：库级锁覆盖曲目级；手动动作不受锁阻挡
  - 验证：`cargo test -p mt-server`；新单测 `write_guard_*`
  - 文件：`crates/mt-server/src/patches.rs`、`crates/mt-server/src/lib.rs`、`crates/mt-api/src/lib.rs`
  - **证据（已完成，2026-11-24）**：12 条单测 `write_guard_tests` 全绿；mt-server 158/158；
    容器 E2E 六场景实测：手动写→written；自动写(L1,标题非空)→skipped/low_confidence 且**文件未变**；
    自动写(L1,补空字段)→written；自动写(无置信度)→skipped/no_confidence；
    曲目锁→skipped/locked:track，但手动写仍 written；库级锁→skipped/locked:library
  - 注：刮削自动写回原先冒充 `ConfirmSourceDto::User`（正是闸门失效的原因之一），
    已改为 `Policy{level:1}` 并带上 proposal 的 score 作置信度
- [x] T67 写入结果带跳过原因（`WriteResultDto.skipped`）
  - 验收：锁住字段被跳过时，结果里能看到字段名与原因；既有字段语义不变
  - 验证：`cargo test -p mt-api`（ts-rs 生成类型同步）
  - 文件：`crates/mt-api/src/lib.rs`、`crates/mt-server/src/patches.rs`
- [x] T68 自动写回转建议（`Action::Suggest` → 复核队列）
  - 验收：L0 下自动建议不写盘，出现在 `/api/review`；用户可一键应用
  - 验证：`cargo test -p mt-server`；容器 E2E
  - 文件：`crates/mt-server/src/lib.rs`
- [x] T69 因锁跳过写审计（`op_log`）
  - 验收：因锁跳过在 `/api/logs` 能查到（谁、何时、哪首、哪个 scope）
  - 验证：`cargo test -p mt-server`
  - 文件：`crates/mt-server/src/patches.rs`、`crates/mt-server/src/lib.rs`
- [x] T70 write-guard 全量验收
  - 验收：workspace 测试 0 失败；clippy `-D warnings` 干净；桌面回归 23/23、控制台 0 错误
  - 证据：`tasks/evidence/t70-write-guard.md`
  - **已出证据（2026-11-24）**：workspace 337 passed / 0 failed；clippy 0 error；
    前端 `npm run build` 通过；容器 E2E 六场景全过。详见上述文件。
  - **Checkpoint P9-1**：✅ 已自验通过（2026-11-24）——锁真的挡住了（容器 E2E ⑤⑥），
  分级真的生效了（②③④）。待人工复核设计语义。

### P9-2 lock-console · 锁的界面（依赖 P9-1）

- [x] T71 曲目页锁定态与加解锁按钮
  - 验收：加锁后曲目页显示 🔒 + 范围 + 时间；解锁后自动流程确实能覆盖了
  - 验证：设计工作台实测 + 桌面回归
  - 文件：`web/src/features/track/`、`web/src/api/client.ts`
  - **证据（2026-11-24）**：Playwright 实测全 PASS（按钮存在 / Lock→Locked /
    aria-pressed false→true / API 确认锁已写入 / 解锁恢复 false / 0 控制台错误）。
    脚本 `web/e2e/specs/locks.spec.ts（OL-11/25）`。
- [x] T72 曲库列表锁定标识 + `locked` 桶可点开（计数部分）
  - 验收：列表里被锁曲目有**可读出**的标识（不能只有颜色）；桶能点开看清单
  - 文件：`web/src/features/library/`
  - **已完成（2026-11-24）**：侧栏「已锁定」桶显示真实 `counts.locked`，图标换锁形，
    label 从错误的「冲突」改为「已锁定」。清单点开走既有 filter 机制。
  - **T73 已完成（2026-11-24）**：发现真 bug——批量刮削用 `source:User` 绕过闸门，
    界面暗示会跳过锁定项但实际照写。已改为提交前剔除锁定曲目，确认框与结果消息都报数。
  - 剩余：锁列表抽屉（T74）。
- [x] T73 批量操作前提示「将跳过 N 个已锁定项」
  - 验收：对 10 首批量写回、3 首被锁 → 提示并可展开看是哪 3 首
  - 文件：`web/src/features/library/`、批量操作相关组件
- [x] T82 字段级锁（SPEC-field-lock）——只锁一个字段，不锁整首
  - 验收：锁住 title → 自动与手动写都跳过该字段（`locked:field`），同批的 album 照写
  - 验收：界面该字段输入框只读 + 锁图标高亮；解锁后立即可写
  - 验收：字段锁**不进**复核队列；因字段锁跳过写 `op_log`
  - **证据（2026-11-24）**：单测 6/6（`field_lock_tests`）；浏览器实测 10/10；
    存储零迁移（`scope='field'` + `target_key='<曲目id>:<字段>'`）
  - 文件：`crates/mt-server/src/locks.rs`、`patches.rs`、`web/src/features/track/TrackPage.tsx`
- [x] T83 `op_log` 接上读取接口（原来只写不读）
  - 验收：`GET /api/tracks/{id}/ops` 返回操作记录；曲目页侧栏显示「最近被跳过」
  - **证据**：接口返回 `{"op":"write_skipped","detail":{"reason":"locked:field"}}`；
    浏览器确认侧栏区块出现
- [x] T84 修：写流派从未成功过（apply 与读侧的 genre/genres 不一致）
  - 现象：写 genre 后写后回读校验必然失败，自动补流派 100% 不落盘
  - 根因：`apply` 只更新 `genre`，读侧把 GENRE 帧按 `/` 拆成
    `genre`（首段）+ `genres`（全部），不变量 `apply == read` 断裂
  - **证据（2026-11-24）**：mt-core 不变量测试（单/多风格/清空）通过；
    mt-server 端到端 `policy_write_fills_empty_genre` 通过；
    容器实测 Policy 写空流派 → written
  - 文件：`crates/mt-core/src/diff.rs`、`crates/mt-server/src/patches.rs`
- [x] T85 字段来源改为悬停显示（不占横向空间）
  - 行内不再出现「源：手动 100%」；悬停字段标签看完整来源
  - 机器来源的标签加点状下划线，手动字段不加装饰
  - **证据**：浏览器实测 6/6（无行内来源文字、title 带来源、下划线生效、
    仅 1/9 字段有标记）
- [x] T74 锁列表（抽屉）+ 按库筛选 + 释放（字段锁也应在列表里可筛）
  - 文件：`web/src/features/library/` 或新增抽屉组件
  - **证据（2026-11-24）**：抽屉实测 9/9——入口在没打开时也显示真实数量；
    三种 scope（库/曲目/字段）都列出、字段锁带字段名与曲目标题、按范围筛选、
    单个释放生效、0 控制台错误
  - 服务端新增 `GET /api/locks?library_id=N`：库级锁按 target_key 匹配，
    曲目/字段锁按所属曲目的库匹配；顺带 join 出 track_id 与曲目标题
    （只给 target_key 数字没人看得懂锁了哪首）

### P9-3 revert · 撤销（依赖 P9-1）

- [x] T75 回退 API（恢复历史版本 → 写回文件 → 记新版本）
  - 验收：回退后**音频文件**的标签真的回到旧值（用 `read_file` 读回断言，不只查库）
  - 验收：版本链 +1；`commit_log` 有 `reason="revert"`
  - 文件：`crates/mt-server/src/lib.rs`、`crates/mt-server/src/patches.rs`
  - **原已存在但一直失败**（2026-11-24 修）：① `TagSet` 缺 `#[serde(default)]`
    → 旧快照全部反序列化失败，回退一律报「版本不存在」；② 回退补丁把 `extras`
    算进变更 → 回读校验必然失败（键名 `Unknown("ACOUSTID_FINGERPRINT")` vs `acoustid`）；
    ③ `patch_between` 漏了 `lyrics`。另修错误消息把「找不到」与「解析失败」混为一谈。
    修后容器 E2E 实测通过（标题复原、版本链 +1）。
  - ~~剩余：审计里回退与普通编辑不可区分~~ → **已完成（2026-11-25）**
  - `patches::apply_patch_with_origin(.., origin)`：origin 同时进 `commit_log.reason`
    与 `tag_version.decision_json.origin`；`apply_patch` 原签名内部转调（origin=None），
    20 处既有调用与测试一字未改
  - 五个来源可分：None（手工）/ `revert:<版本>` / `batch` / `name-to-tag` / `scrape`
  - 界面：`/history` 版本条目显示来源徽标（回退显示「回退自 V-42」）
  - 证据：单测 2 条（`origin_audit_tests`）+ 端到端 4 项（实测序列
    `["name-to-tag", null, "batch", "revert:6"]`）
- [x] T76 历史版本列表 + 「恢复到这次」+ 差异预览（原已存在，本轮验证可用）
  - 验收：能看到历史版本（时间 + 变更摘要）；回退前显示将被改动 N 个字段
  - 文件：`web/src/features/track/`
- [x] T77 字段来源追溯（`/api/tracks/{id}/field-sources` 有，界面 0 调用）
  - 验收：能看到「标题来自 MusicBrainz（置信度 0.95，2026-11-23 写入）」
  - 文件：`web/src/features/track/`、`crates/mt-server/src/lib.rs`

  - 验收：开启后能发现新增/丢失；临时文件不误报；库根掉线不刷「全部丢失」
  - **证据（2026-11-24）**：单测 4 条 + 端到端 4 项（新增 / 丢失 / 忽略 .part / 确认）
    + 界面 6/6；V1 只做「新增 / 丢失」，修改与改名的偏差见规格的「实现状态」表
  - 文件：crates/mt-server/src/watch.rs、lib.rs、crates/mt-db/src/schema.rs（M20）、
    web/src/features/settings/WatchPanel.tsx

### P9-4 后续（各自独立，另起规格）

- [x] T78 batch-edit · 批量文本动作（动作组持久化未做）
  - 验收：六种操作可选、先预览再执行、只返回真会变的字段、字段锁拦得住
  - **证据（2026-11-24）**：`mt_core::batch` 单测 10 条 + 端到端 9/9 + 界面 6/6
  - 修掉真 bug：`request_id` 用「曲目id+动作数」会撞幂等缓存，导致批量报成功却没写
  - 偏差：只做字面替换（不做正则）、动作组未持久化，均写在规格的「实现状态」
  - 文件：`crates/mt-core/src/batch.rs`、`crates/mt-server/src/lib.rs`、
    `web/src/features/library/BatchBar.tsx`
- [x] T79 name-to-tag · 文件名 → 标签解析
  - **证据（2026-11-24）**：解析核心 `mt_core::nametag::parse` + 单测 9 条；
    预览/采纳两个接口；批量条「按文件名补全」入口；
    端到端 3/3（清空 artist → 预览可补 → 采纳补回 → 再预览为空）
  - 文件：`crates/mt-core/src/nametag.rs`、`crates/mt-server/src/lib.rs`、
    `web/src/features/library/BatchBar.tsx`
- [x] T80 lib-integrity · 缺失专辑/曲目追踪
  - 验收：八类缺口有计数、可展开清单、孤儿记录可标记、孤儿文件有处置指引
  - **证据（2026-11-24）**：端到端 7/7 + 界面 9/9 + 设计工作台 0 问题
  - 孤儿两类**复用 T81 的 watch_event**，不重复遍历磁盘（同一件事只算一次）
  - 文件：`crates/mt-server/src/lib.rs`、`web/src/features/library/GapsPage.tsx`
- [x] T81 auto-watch · 服务端文件监听（接上已有 PollWatcher）

- [x] T86 自动更新真正可用（updater 插件）+ 插件 API 恢复 —— 插件 API 部分已完成（2026-11-25 路线 A）
  - **问题（2026-11-25 记录）**：桌面端前端由内嵌服务提供（`http://127.0.0.1:18081`），
    origin 不是 Tauri 协议 → **插件 API 全部不可用**（更新检查、同实例通知等）
  - 窗口按钮已先绕过去（同源 HTTP `POST /__app/window/{action}`，已实机验证），
    更新检查还没绕
  - 方案见 `docs/AUTO-UPDATE.md`「已知限制二」：**倾向路线 A**
    （前端改从 Tauri 协议加载 + API 绝对地址 + 服务端开 CORS），
    路线 B 是后端自建更新通道
  - 验收：更新检查能看到新版本；验签失败的包被拒；登录态不因跨域改造掉线；
    标题栏三按钮仍工作
  - 前置：仓库私有导致 GitHub Releases 匿名取不到（`docs/AUTO-UPDATE.md` 上一节），
    仓库转 public 或另开 public 的 releases-only 仓库

## 2026-11-25 评审整改（T87–T98）

来源：项目评审（spec/capability-map.md）+ 真实 NAS 验证。
详细任务、验收与验证命令见 	asks/tasks-review-2026-11-25.md；
计划与检查点见 	asks/plan-review-2026-11-25.md；
规格见 spec/SPEC-*.md（按 capability-map 的模块 id 命名）。

- [x] T87 job-terminal · RAII 任务终态（panic / 早退 / 正常三路径）
  - ✅ 已实现（commit `5a08839`）：`crates/mt-server/src/routes/infra.rs` L424 `struct JobGuard` + L426 `impl Drop`（仅在未写终态时补写 `failed`）、L475 `spawn_job` 内 `let _guard = JobGuard(...)`；`JobCtx::fail`（L324）供业务显式写终态。
- [x] T88 job-terminal · 三路径单测锁定
  - ✅ 已实现：`crates/mt-server/src/tests.rs` 的 `job_guard_writes_failed_when_task_panics` / `job_guard_does_not_overwrite_normal_finish` / `job_guard_respects_explicit_fail` 覆盖 panic / 正常完成 / 显式 fail 三路径。
- [x] T89 ingest-perf · 扫描入库批量事务（基线 36.5 首/s → 目标 ≥500）
  - ✅ 完成（2026-11-28）：真实 NAS 70,735 首 walk+ingest ≈40.1s（≈1,764 首/s），远超 ≥500 目标；证据 `tasks/evidence/nas-2026-11-28.json`。
- [x] T90 ingest-perf · 推断值不建版本，真实标签按批建版本
  - ✅ 完成（2026-11-28）：`scanim.rs` 批量写标签路径按 `InferredFrom` 区分推断值/真实标签，真实标签按批一个 commit；复测与既有单测通过，证据 `tasks/evidence/nas-2026-11-28.json`。
- [x] T91 ingest-perf · 真实 NAS 只读复测，证据 `tasks/evidence/nas-2026-11-28.json`
  - ✅ 完成（2026-11-28）：全量只读复测 + 补标签 + 刮削采样；NAS 抽样 31 文件 (size,mtime) 前后零改动；入库 ≈1,764 首/s；8 分钟刮削窗口 379 条 proposal（333 noop / 46 pending）。SC7 仍如实标未验证。
- [x] T92 unwrap-hygiene · 热路径清理 + clippy 门禁（2026-11-25：CI 双门禁 -D clippy::unwrap_used 全绿；生产 unwrap 清零：mt-sources cache/rate、mt-server auth、scanim 死代码垫片移除；测试模块 crate 级 cfg_attr 豁免）
- [x] T93 progress-phase · /api/jobs 增 phase，进度文案不倒退
  - ✅ 已实现（commit `5a08839`）：`crates/mt-server/src/routes/jobs.rs` L156 输出 `phase` 字段（扫描任务为 `scan`），供前端进度文案使用。
- [x] T94 doc-freshness · ACCEPTANCE 状态与当期证据对齐（SC7 如实标为未验证，无人工标注集）
  - ✅ 完成（2026-11-28）：用户明确「人工标注的不需要」；SC7 保持 ⚠ 未验证、不以历史 n=21 冒充达标，ACCEPTANCE 已注明口径；证据 `docs/ACCEPTANCE.md` SC7 行、`tasks/evidence/t43-golden-report.json`（仅历史参考）。
- [x] T97 lib-modularize · 路由模块搬迁第一步（config/proxy/sources → routes/config.rs；2026-11-25）
- [x] T98 lib-modularize · 其余路由与 worker 搬迁 —— **已完成（2026-11-25）**：lib.rs 8773 → **1186 行**（-86%，达成 <1200 目标）；拆出 20 个模块（routes/ 20 个域 + src/tests.rs 测试模块）；211 项测试全绿、fmt + clippy -D clippy::unwrap_used 双门禁通过；handler 逐字搬迁、行为等价。

## 界面重设计 V1 实现（2026-11-26 · 规格 spec/SPEC-ui-redesign-v1.md · 计划 tasks/plan.md）

- [x] **S1** 设计变量与外壳样式：tokens.css 换新（primary #2457F5 / danger #C2410C），
      app.css 搬设计稿骨架样式；旧 app.css/screens.css/views.css 对应规则删除
  - ✅ 完成（2026-11-26）：tokens.css 换新（primary #2457F5 / danger #C2410C）+ shell.css（设计稿骨架搬入）
  - Acceptance: 主色变蓝、危险色与主色色相差 ≥60°；旧 class 无同名残留
  - Verify: `cd web && npm run build`；截图看主色
  - Files: web/src/styles/{tokens,app}.css

- [x] **S2** 统一外壳 AppShell：顶栏（6 元素）+ 左栏（阶段流水线 + 曲库导航）
      + 主区 + 右抽屉 + 底栏；删 WorkbenchNav，改写 Appbar/AppLayout
  - ✅ 完成（2026-11-26）：AppShell + StageRail（阶段流水线）+ Topbar（6 元素）；AppLayout 内部并入 AppShell
  - Acceptance: 左栏常驻显示 4 阶段与 8 个页面；顶栏无页面下拉；桌面端右侧留 140px
  - Verify: 截图 + CDP 点击导航
  - Files: web/src/components/{AppShell,StageRail,Topbar}.tsx、Appbar.tsx、nav.ts、AppLayout.tsx

- [x] **S3** 曲库页：待办条（唯一主数字 + 主行动）+ 视图 tabs（横向可滚动）
      + 操作行（范围计数常驻）+ 右抽屉（分页签）；智能列表从左栏移入 tabs
  - ✅ 完成（2026-11-26）：视图 tabs 8 个 + 待办条 + 操作行范围常驻 + 右抽屉分页签 + 表格列按设计稿
  - Acceptance: 首屏回答「还剩多少、先做哪件」；操作范围永远可见
  - Verify: 截图比对 + CDP 点击
  - Files: web/src/features/library/{LibraryPage,Sidebar,DetailPanel}.tsx、components/LibrarySwitcher.tsx

- [x] **S4a** 复核页：Picard 式三列对照（原值/新值/置信度）+ 批量条 + 常驻范围计数
  - ✅ 完成（2026-11-26）：新建 /review 复核页（Picard 三列对照）+ 逐行接受/跳过 + 「只写库」警告条
  - Acceptance: 每行能一眼看出「哪个字段从什么变成什么」；写盘措辞与「只写库」一致
  - Verify: 截图 + CDP
  - Files: web/src/features/review/*（新建）

- [x] **S4b** 写入页：foobar2000 式预览表（操作/源/目标）+ 危险条 + 默认跳过冲突
  - ✅ 完成（2026-11-26）：写入页映射到整理归档：预览表 + 冲突默认跳过 + danger 色主按钮 + 7 天可还原
  - Acceptance: 写盘前逐行看得见会发生什么；主按钮用 danger 色
  - Verify: 截图 + CDP
  - Files: web/src/features/write/*（新建）

- [x] **S5** onboarding（只选目录 + 承诺）/ jobs（人话结论）/ track（密集三栏对照）
  - ✅ 完成（2026-11-26）：onboarding 两字段 + 承诺条；jobs 人话统计（无百分比）；track 三栏密集页
  - Acceptance: onboarding 不预先问 4 个决定；jobs 不出现「32/32 100%」
  - Verify: 三屏截图 + CDP
  - Files: web/src/features/{onboarding,jobs,track}/*

- [x] **S6** import（分步向导）/ organize（冲突默认跳过）/ trash（空状态教学）/ history（回退二次确认）
  - ✅ 完成（2026-11-26）：import 四步向导；organize 模板+预览表；trash 空状态教学；history 回退二次确认
  - Acceptance: 危险操作都有预览与二次确认；空状态给出「是什么 + 下一步」
  - Verify: 四屏截图 + CDP
  - Files: web/src/features/{import1,organize,trash,history}/*

- [x] **S7** i18n 收口：默认语言改中文；zh-Hans 词典补全；硬编码中文收进 t()；
      加 `npm run check:i18n` 守卫（禁止同屏混排）
  - ✅ 完成（2026-11-26）：默认语言改中文；英文词典 961→1477；新增 check-i18n 守卫并接进 build
  - Acceptance: 中文模式 8 屏零英文；英文模式零中文；守卫在 build 里跑
  - Verify: `npm run check:i18n` + 两语言截图
  - Files: web/src/i18n/*、web/src/components/*、web/src/features/*、web/package.json

- [x] **S8** 验收：`npm run build`；`cargo test -p mt-server`；导航回归（28 项）；
      8 屏 `compare_design` <3% 或逐条说明；CDP 逐链接点击全通过
  - ✅ 完成（2026-11-26）：build 全绿（导航+i18n+tsc+vite）；cargo test 211 项全绿（后端零改动）；shell-regression 28 项 0 失败；英文模式零中文残留。
  - ⚠️ compare_design 库屏 26.9% 差异——主要来自数据不同（设计稿 70,415 首示意 vs 真实测试库 196 首）与三处有意决策（抽屉改分页签、无标签标题显文件名、# 列删除），逐条记录在案。
  - 未做：桌面安装包重建（cargo build -p mt-app --features custom-protocol + NSIS），等用户确认界面后再做。
  - Acceptance: 10 屏全部达标；桌面端可启动、窗口按钮可用、导航无 400
  - Verify: 上述四项全跑
  - Files: —

---

## 2026-11-26 下午轮：/grill-with-docs 裁决落地（全部完成 ✅）

grilling 会话 27 项裁决 → 词汇表/ADR/实现全部落地，提交 `e6242e4…5497412`。

- [x] **G1** 领域词汇表 GLOSSARY.md（唯一来源，收编 README 术语表）+ 跨层术语审计表
  - ✅ 完成（`e6242e4`）：领域概念 + 界面用词两栏、每条带 _Avoid_；审计表 ⚠️/❌ 8 条全清
- [x] **G2** ADR-0001「接受建议只写数据库 + 待写盘」全链路
  - ✅ 完成（`cc823b9`/`23fcd18`）：迁移 M23、`accept_proposal`/`write_tags_to_file` 两条路径、
    `/api/write-file/preview|apply`、待写盘视图/徽标、扫描不覆盖待写盘、存量 snapshot 回填 'file'（Q27）
  - 验证：Rust 246 项全绿；端到端「接受后文件 SHA256 前后一致」；ego 10/10
- [x] **G3** ADR-0002 锁三维（kind × effect × scope，五档继承链）+ M24 唯一约束含 effect
  - ✅ 完成（`d98c696`）：business 挡自动不挡手动（Q14，改 SPEC-field-lock 对齐）、
    engine/selfprotect 拦所有、nomove/nosidecar/nooverwrite 按 effect 生效、父级锁在场拒绝子级解锁
- [x] **G4** Q20 后台补标签建标签级版本（snapshot=NULL，actor=scan）；Q24 分层抽检
  （源 × 置信度段 × 文件类型，每层至少 1 条，总量 min(1%×本批, 30)）
- [x] **G5** 复核页真数据源修复（review_item 恒空 bug → scrape_proposal）+ 文案诚实化 +「查标签」改名
  - ✅ 完成（`adeaea2`）：注入建议端到端验证通过
- [x] **G6** 文档事实修正：四级自动化（删 L4）、插件三层改名、§18 已裁决项、「评审队列」→「复核」、
  顶栏显示「库 › 根」（Q7）、方向 A 左栏采纳（并发会话实现，本轮验证采纳）
  - ✅ 完成（`dfd3982`/`bcd9e92`/`dbac69f`）
- [x] **G7** ego 真机复验两轮：round7 10/10（docs/verification/ego-verify-adr1-round7.md）、
  round8 7/7（ego-verify-locks-round8.md，含并发会话卡片流改造后的复核）
- [x] **U1** UI 重设计（浅红玻璃质感）：用户否决深色工作台方向，要求找回 `882374e` 的浅红风格
  - ✅ 设计稿四屏：`design/music-shelf-ui/`（library / review / settings / match + tokens.css），
    `check_design` 1280×800 全屏零问题、跳转全通
  - ✅ 实现同步：tokens（冰蓝底 #EAF0F6 + 砖红主色 #CC4520 + 桃红/浅蓝光斑 + 毛玻璃）、
    右栏文件信息网格 + 完整度、库卡三格真实计数、复核页卡片流（CSS 重排，数据逻辑未动）
  - ✅ 布局修复：`.shell-main` 改 flex 后内容体没撑满 —— review/history/import/export/trash/organize
    六页下半屏死白与底色断层，全部归零（`9d56e9a`）；空 `.sel` 容器不再露白方块（`6a23806`）
  - ✅ 验证：浅色 + 深色双主题 20 个路由全量走查；mt-server 224 项测试全绿
- [x] **U2** NAS 7 万首真实库复测（2026-11-28 完成）—— 70,735 首全量扫描 + 补标签 + 刮削采样；NAS 抽样 31 文件零改动；证据 `tasks/evidence/nas-2026-11-28.json`
- [x] **U3** 候选打分构成（多候选分字段打分）—— 已随 `a8cecf5`（PR #110）落地，「单候选分数」缺口已关闭
   - ✅ 完成（`a8cecf5` / PR #110）：ScoreBreakdown 多候选分字段打分全链路 shipped——
     `crates/mt-api/src/lib.rs`（ScoreBreakdown DTO）、`crates/mt-server/src/routes/misc.rs`（路由）、
     `web/src/features/match/ScoreBreakdownTable.tsx`（表格）、`web/src/styles/page-match.css`（样式）
   - 验证：`npm test` 绿（含 `web/scripts/u3-doc-sync.test.mjs` 守卫）、`npm run build` 绿、Docker `gate.sh` 绿
- [ ] **G8** 桌面安装包重出（等用户发话）—— UI 与后端都变了，旧安装包已过时

## 2026-12-10 音频格式扩展（格式能力表 + DSD/TTA 解析）

- [x] **F1 格式能力表**：`mt-tagger/formats.rs` 作为唯一真源，扫描白名单 / `scanim::is_audio` /
  写入 TagType / 无损判定 / CLI 抽样全部派生；补上 `.mp4 .m4b .aif .aifc .oga .spx .mp2`，
  修正 `.aac`（ID3v2，不是 MP4 ilst）、`.ape/.wv/.mpc`（APEv2，不是 ID3v2）
- [x] **F2 自写解析器**：`dsd.rs`（DSF/DSDIFF：时长 + 内嵌 ID3v2）、`tta.rs`（22 字节头 +
  前置 ID3v2 / 尾部 APEv2）、`id3v2.rs`、`apev2.rs`
- [x] **F3 尾部标签**：WavPack/APE/MPC 头读「成功但空」时按 APEv2 footer 补读；
  MP4 moov 在尾部且 >8MB 返回 `TagsMayBeAtEnd`，补标签 worker 整读一次而不是打
  `UnreadableFormat`（否则 1400 个 m4a 里那批大文件会被永久放弃）
- [x] **F4 写入闸门**：DSD/TTA/WMA 无写入器 → `WriteError::UnsupportedFormat`（写入与封面都拦）
- [x] **F5 成本评估**：`examples/read_cost.rs` 逐文件统计字节数；120MB DSD 只读 1.05MB（0.8%），
  wv/tta 1.3MB 拿到尾部标签；证据 `tasks/evidence/format-expansion-2026-12-10.json`
- [x] **F6 写入往返**：`every_writable_format_roundtrips` 逐个复制夹具、写 5 个字段再读回比对
  （flac/mp3/mp2/wav/wave/aiff/aif/aifc/m4a/m4b/mp4/aac/ogg/oga/opus/wv）；
  `readonly_formats_are_refused_before_touching_disk` 覆盖 DSD/TTA/WMA 的拒绝；
  `open_tagged` 修掉 `.oga` 这类别名「扫描能读、写入说读不出」
- 测试：mt-tagger 69 项（容器内）、mt-scan 32 项、mt-server 784 项；新增 9 个 ffmpeg 夹具
  （aiff/wv/opus/ogg/aac/mp2/mp4/alac-m4a/tta）
- 未验证：DSF/DFF 只有合成样本（无真实 DSD 文件）；mpc/spx 的写入只有 lofty 能力背书（无样本）；
  MP4 moov 定向读取未做（当前 >8MB 且 moov 在尾部的 m4a 每首多读一遍）
