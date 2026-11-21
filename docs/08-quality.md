# 08 · 质量、发布与附录

> 本文包含 §11 – §18 与附录 A–B：跨平台差异、性能预算、可靠性、测试、打包、里程碑、风险。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 11. 跨平台差异清单

| 项 | Windows | macOS | Linux |
|---|---|---|---|
| 菜单 | 窗口内菜单栏 | **必须**有全局菜单栏，否则不像原生应用 | 应用内菜单（Wayland 无全局菜单） |
| 窗口装饰 | 原生标题栏 | 红绿灯按钮，需处理全屏 | 服务端/客户端装饰不一致，需测 GNOME/KDE |
| DPI | 100/125/150%，需测分数缩放 | Retina 2x | Wayland 分数缩放 |
| 字体 | 微软雅黑 / 思源黑体 | 苹方 | Noto Sans CJK（可能未安装，需 fallback 链） |
| 文件对话框 | 原生 COM 对话框 | NSOpenPanel | portal（Flatpak 下必须） |
| 剪贴板 | 文本 + 文件列表 | 同上 + promised file | 同上，Wayland 需 `wlr-data-control` 才能读选区 |
| 快捷键 | Ctrl | Cmd | Ctrl |
| 单实例 | 命名 Mutex | `LSMultipleInstancesProhibited` | D-Bus name |

---

## 12. 性能预算

| 场景 | 目标 | 度量方式 |
|---|---|---|
| 冷启动到可交互（5 万首已有索引） | < 800ms | 埋点计时 |
| 全量扫描 5 万首（SSD, 8 线程） | < 90s | 基准测试 |
| 增量扫描（无变化） | < 5s | 基准测试 |
| 表格滚动 | 稳定 60fps，单帧 < 8ms | GPUI 内置帧统计 |
| 搜索响应 | < 50ms | 内存索引基准 |
| 内存占用（5 万首 + 200 封面） | < 250MB | 三端分别测 |
| 批量写入 1000 首 | < 60s | 集成测试 |
| 版本库增长（5 万首 × 20 版） | 单文件 < 200MB | DB 基准 |

**批量任务必须分页**（对应竞品 #620）：任何后台任务单批 ≤ 500 条，事务提交后再取下一批；
禁止"先把全表读进内存再逐条处理"。10 万级任务下 DB 读取应稳定在个位数 MiB/s。

**版本库的存储**：`before/after` 是 JSON，单条约 1–2KB；5 万首 × 20 版 ≈ 100 万条 ≈ 1–2GB 文本，
因此默认开启 `zstd` 压缩列（`before_z` / `after_z`），压缩后约 100–200MB。查询时按需解压。

超预算时的处置顺序：先砍封面缓存 → 再压缩/归档旧版本 → 再分页加载曲库 → 最后才考虑引入 FTS5。

---

## 13. 可靠性与数据安全

**红线：绝不能损坏或丢失用户的音乐文件。** 这是本产品唯一的"不可接受失败"。

| 机制 | 说明 |
|---|---|
| 原子替换 | 同目录 tmp + `ReplaceFileW`/`rename`，三端均原子 |
| 快照备份 | < 8MB 的文件整份复制；大文件记录完整原始 TagSet |
| 预演（dry-run） | 批量写入、批量编码修复、批量移动，全部先出报告 |
| 版本链 | 每次写入追加 `tag_version`，可对比、可回退 |
| 撤销 | 最近 50 次操作可一键回滚，含标签与路径 |
| 崩溃恢复 | 启动扫描 journal，恢复未完成项 |
| 只读检测 | 写入前检查权限与文件锁，失败即跳过并报告，不重试 |
| 断点续传 | 批量任务记录已完成集合，重启后可继续 |
| 路径白名单 | 所有移动目标必须在已注册库根之下（§9.3） |
| 回读校验 | 移动/写入后重新 stat + 读取关键字段，不一致即回滚 |
| sidecar 防覆盖 | 哈希不一致即视为"用户改过"，跳过并报告 |

**整理专项**（因为这是竞品丢文件最多的地方）：

1. dry-run 必出报告，报告可保存。
2. 目标路径必须通过 §9.3 的 5 项校验。
3. 每个文件移动成功后立刻更新 `track.path`，**不允许**"先全移完再统一更新"。
4. 整批失败可一键反向移动。
5. 移动日志保留 90 天。

日志：`tracing` + 文件滚动，默认 Info，可在设置里开 Debug（含每个文件的决策过程，便于用户报障时提供）。

---

## 14. 测试策略

| 层 | 方式 |
|---|---|
| `mt-core` | 纯单元测试 + `proptest`（模板渲染、打分单调性、diff 对称性、版本链可达性） |
| `mt-tagger` | **语料库 roundtrip**：每种格式 ≥ 10 个真实文件，写→读→逐字段比对；含 GBK、ID3v1、大封面、空标签、损坏文件、超长字段 |
| 编码修复 | 200 个中文老 MP3 + 20 个西文/日文样本；断言"误改率 = 0"，歧义样本必须进 `NeedsReview` |
| 版本链 | 随机 100 次写入/回退序列，断言最终状态 == 某个历史版本，且记录数 = 写入数 + 回退数 |
| sidecar | 三方写入顺序测试（我方写 → 用户改 → 我方再写），断言不覆盖用户内容；`album.nfo` 防抖只生成一次 |
| `mt-scan` | 临时目录树 + 模拟 mtime 变更，验证增量正确性 |
| 路径校验 | 表驱动：相对路径、`..`、`${parent_path}`、跨盘、库根外路径，全部必须拒绝 |
| 崩溃注入 | 子进程在 `Swap` 前后、`Commit` 前后被 `SIGKILL`，重启后断言文件完好、journal 可恢复 |
| `mt-app` | GPUI `test-support` + `#[gpui::test]`，关键屏 headless 截图对比 |
| 端到端 | `mt-cli` 跑通"扫描→匹配→写入→回退→导出 sidecar"全链路（用 mock 源） |
| **准确率回归** | `mt-eval` 跑 golden set（§25）：auto precision / album exact / coverage 三项门禁；改动打分或源适配必跑 |
| 评审队列 | 构造低分、歧义、指纹冲突、重复映射等样本，断言全部进队列且 priority 排序正确 |
| 导入导出 | 往返测试（CSV/JSON/M3U8/.mtlib）；zip 穿越、超大包、CSV 注入全部拒绝 |
| 回收区 | 删除→中断→恢复；30 天清理；跨卷移动失败不半删 |
| CI | matrix：`windows-latest` / `macos-14` / `ubuntu-24.04`，含 `cargo clippy -D warnings`、`cargo deny`（依赖许可证）、`cargo tree -i gpui` 断言 |

语料库是长期资产：放 `tests/fixtures/`，用 Git LFS 或独立下载脚本管理，**不要**提交版权音乐。

---

## 15. 打包与发布

| 平台 | 产物 | 工具 |
|---|---|---|
| Windows | `.msi` + 便携版 zip | `cargo-wix` / Inno Setup |
| macOS | `.dmg`（Universal） | `create-dmg` + `codesign` + `notarytool` |
| Linux | `.AppImage` + `.deb` | `cargo-appimage` / `cargo-deb` |

- 自动更新：自建清单（JSON + 签名），启动时检查；不做静默更新，必须提示。
- 崩溃上报：v1 只落本地日志 + 用户手动导出，不接第三方（隐私）。
- 版本策略：`0.x` 阶段 minor 可破坏，`1.0` 后遵循 SemVer。
- 数据库迁移：`user_version` + 顺序迁移脚本，迁移前自动备份 `.db` 到 `.mt-backup/db/`；从单库结构升到多库（§24）时，自动创建「默认库」并接管所有现有根与曲目。

---

## 16. 里程碑

| 阶段 | 周期 | 交付 | 门禁 |
|---|---|---|---|
| **M0 风险验证** | 1 周 | Web 表格 5 万行 + 虚拟滚动 + Tauri 壳 + axum 服务 + 容器跑通 | 滚动 ≥ 55fps；三端窗口可启动；容器 `healthcheck` 通过 |
| **M1 扫描与索引** | 2 周 | 库/根管理、增量扫描、表格真实数据、搜索、最近导入 | 5 万首 < 90s；搜索 < 50ms |
| **M2 匹配** | 2 周 | MusicBrainz 源、专辑级联合匹配、打分构成、diff 面板 | 50 张专辑抽检准确率 ≥ 90% |
| **M3 写入与版本** | 3 周 | 原子写、journal、blob/commit 版本模型、blame、撤销/回退、封面 | 崩溃注入 100 次零损坏；100 次随机回退序列正确 |
| **M4 批处理与编码** | 2 周 | 任务中心、批量匹配/写入、编码修复 + 预演、评审队列、抽检与熔断 | 1000 批稳定；编码误改率 = 0；熔断可触发可恢复 |
| **M5 整理与侧车** | 2 周 | 重命名模板、路径校验、移动预演、sidecar、自动化策略、watch 目录、锁 | 移动 500 文件零丢失；锁生效；sidecar 不覆盖用户文件 |
| **M6 准确率评估** | 1 周 | golden set、`mt-eval`、CI 门禁、线上漂移监控 | 300 张跑通；门禁能拦截一次人为劣化 |
| **M7 导入导出与集成** | 1.5 周 | CSV/JSON/M3U8/`.mtlib`、通知与托盘、i18n、回收区、容器镜像与 compose | 换机迁移成功；删除可完整恢复；镜像可拉起 |
| **M8 发布** | 1 周 | 三端打包、迁移、文档 | 三端安装包 + 镜像可用 |

合计约 **15.5 周**（单人，熟悉 Rust + React 的前提下）。相比 GPUI 方案：少一周 IME 试探、多一周 API 层，总体持平。

**可裁剪路径**：只做"最小可用"（扫描 → 匹配 → 写入 → 回退）可砍掉 M5 的自动化/watch 与 M7 的导入导出，回落到约 11 周；多库 UI、插件生态（§23）、WASM 运行时放到 v1.1。

**关键路径**：M0 的表格性能与三端窗口 → M3 的版本正确性 → M5 的路径安全 → M6 的门禁可信度。四者任一失守，产品不可交付。

---

## 17. 风险登记

| # | 风险 | 概率 | 影响 | 应对 |
|---|---|---|---|---|
| R1 | WebView 里 5 万行表格掉帧 | 中 | 高 | M0 实测；虚拟列表只渲染 40 行 + 固定行高 + 禁行内动画 |
| R2 | 标签写入损坏文件 | 低 | **极高** | 原子写 + 快照 + 崩溃注入测试 |
| R3 | GBK 误判导致乱码写回 | 中 | 高 | 多编码打分 + 歧义不写 + 预演 + 版本回退 |
| R4 | 三端 WebView 行为不一致（WebKitGTK / WKWebView / WebView2） | 中 | 中 | M0 打通三端；CSS 特性分级 + 运行时检测降级 |
| R5 | 国内数据源失效 | 高 | 中 | 插件化 + 多源 + 本地缓存 |
| R6 | 三端打包签名成本超预期 | 中 | 中 | M1 就打通 CI 构建，不拖到最后 |
| R7 | Linux WebKitGTK 版本过旧导致界面错乱或崩溃 | 中 | 低 | 启动检测版本并提示；Tauri 壳固定最低版本 |
| R8 | 版本库膨胀拖慢 DB | 中 | 中 | zstd 压缩 + 保留策略 + 分页查询 |
| R9 | sidecar 覆盖用户手工维护的 nfo | 中 | 高 | 所有权哈希 + 不一致即跳过 |
| R10 | 大批量移动半途失败 | 中 | 高 | 单批上限 + 逐文件更新路径 + 反向撤销 |

---

## 18. 待定问题

1. ~~**多库**~~ **已决策**：支持，采用「库 → 根 → 曲目」三级模型，单 DB + `library_id` 隔离，方案见 **§24**。
2. **拼音搜索**：是否默认开启拼音首字母匹配（"zjl" → 周杰伦）？需要 `pinyin` crate 与额外索引。
3. **简繁转换**：是否在归一化阶段统一为简体？会影响打分准确率与写回值。
4. **重复检测**：是否要按音频指纹查重（同曲不同码率）？会显著增加扫描时间。
5. **CLI**：是否需要一个 headless 批量入口（定时任务/服务器场景）？`mt-cli` 已在架构中预留。
6. **首发的国内源**：由谁维护、如何分发，需要单独评估合规边界。
7. **版本的"压缩"语义**：超过保留数后，是只删备份文件（保留记录），还是连记录一起归档到冷表？影响 DB 体积与"能回退多久"。

---

## 附录 A：关键依赖

```toml
[workspace.dependencies]
# 桌面壳 + 服务端（ADR-002：统一 Web UI）
tauri        = { version = "2", features = ["tray-icon", "protocol-asset"] }
tauri-plugin-dialog = "2"
tauri-plugin-updater = "2"
axum         = "0.8"
tower-http   = { version = "0.6", features = ["fs", "trace", "cors"] }
rust-embed   = "8"
ts-rs        = "10"
lofty        = "0.24"
rusqlite    = { version = "0.32", features = ["bundled"] }
tokio       = { version = "1", features = ["rt-multi-thread", "sync", "time"] }
rayon       = "1"
reqwest     = { version = "0.12", features = ["json", "rustls-tls", "stream", "socks"] }
encoding_rs = "0.8"
chardetng   = "0.1"
nucleo      = "0.5"
image       = { version = "0.25", features = ["webp", "jpeg", "png"] }
jwalk       = "0.8"
serde       = { version = "1", features = ["derive"] }
serde_json  = "1"
zstd        = "0.13"
quick-xml   = "0.37"
tracing     = "0.1"
```

前端（`web/package.json`）：

```json
{
  "dependencies": {
    "react": "^19",
    "react-dom": "^19",
    "@tanstack/react-virtual": "^3",
    "@tanstack/react-query": "^5"
  },
  "devDependencies": { "vite": "^6", "typescript": "^5.7" }
}
```

> 版本号在 M0 时按实际 crates.io 状态校准；`gpui` 系一律锁 workspace 单点。

## 附录 B：目录结构

```
music-tagger/
├─ Cargo.toml            # workspace
├─ crates/
│  ├─ mt-core/src/{model.rs, diff.rs, version.rs, score.rs, template.rs, normalize.rs}
│  ├─ mt-db/src/{schema.rs, repo.rs, migrate.rs, version_repo.rs}
│  ├─ mt-scan/src/{walk.rs, incremental.rs, parse_name.rs}
│  ├─ mt-tagger/src/{read.rs, write.rs, encoding.rs, journal.rs, atomic.rs, artwork.rs}
│  ├─ mt-sidecar/src/{nfo.rs, cover.rs, lrc.rs, own_json.rs, owner.rs}
│  ├─ mt-artwork/src/{fetch.rs, resize.rs, cache.rs}
│  ├─ mt-sources/src/{lib.rs, musicbrainz.rs, discogs.rs, local_nfo.rs, ratelimit.rs}
│  ├─ mt-app/src/{main.rs, app.rs, views/{library,detail,history,jobs,settings}.rs, widgets/, theme.rs, keymap.rs}
│  └─ mt-cli/src/main.rs
├─ tests/fixtures/       # 音频语料（LFS 或下载脚本）
└─ docs/
```
