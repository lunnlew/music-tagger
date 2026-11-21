# 01 · 架构与领域模型

> 本文包含 §1 – §4：目标与边界、平台选型、crate 分层、领域模型与不变量。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 1. 目标与边界

### 1.1 产品目标

给**本地音乐库**补全元数据：识别曲目 → 从数据源匹配 → 展示逐字段差异 → 安全写回标签与封面 → 按模板整理目录。

四种交付形态，**一套核心 + 一套前端**：

| 形态 | 入口 | 场景 |
|---|---|---|
| 桌面应用 | `mt-app`（Tauri 壳 + WebView） | 主力，本地大库 |
| 浏览器 | `mt-server` 托管同一套前端 | NAS / 远程访问 |
| 容器 | `mt-server` 镜像 | 群晖、Unraid、VPS |
| 命令行 | `mt-cli` | 定时任务、CI、无界面 |

四个必须做好的点：

1. **准**——匹配要给候选和理由，不能"猜一个直接写"。
2. **稳**——任何一次写入失败，原文件必须完好。
3. **可逆**——每次改动都有版本，可看差异、可一键回退；批量操作前可预演。
4. **快**——5 万首的库，滚动、搜索、筛选不能有可感知的卡顿。

> 第 3 点是本产品相对竞品的核心差异。竞品研究显示：国际工具（Mp3tag / Picard / Kid3）基本没有撤销，
> 国内工具（music-tag-web / MusicTag）有历史但粒度粗；而两次最严重的数据事故（编码误改、整理丢文件）
> 都发生在"自动执行 + 无预览 + 不可回滚"的组合上。

### 1.2 非目标（v1 明确不做）

| 不做 | 原因 |
|---|---|
| 音频播放 / 试听 | 已确认排除；去掉音频设备、解码、gapless 等整块复杂度 |
| 流媒体 / 在线曲库同步 | 与"本地库整理"是两类产品 |
| CUE 整轨分轨 | 分轨涉及音频重编码，风险与工作量都大；v2 再评估 |
| 移动端 App | Web 版在手机浏览器只保证"能看能改单条"，不做专门适配 |
| 插件市场 / 脚本沙箱外的执行 | 插件只做数据，不做 UI（§22） |

### 1.3 核心用户场景

- **S1 初次导入**：选一个音乐根目录 → 全量扫描 → 得到"未匹配"列表。
- **S2 单张专辑刮削**：选中一张专辑 → 自动匹配 → 看 Top3 候选 → 逐字段确认 → 应用。
- **S3 批量刮削**：选中 200 张专辑 → 队列执行 → 中途可暂停/取消 → 结束后看失败清单。
- **S4 整理归档**：按模板重命名并移动文件 → 冲突提示 → 执行 → 可撤销。
- **S5 修正**：发现写错了 → 打开版本历史 → 看字段 diff → 回退到任一历史版本。
- **S6 旁路消费**：库同时被 Navidrome / Jellyfin / Kodi 读取 → 导出 sidecar 让它们读到同样的元数据。
- **S7 无人值守**：容器里挂 `/music`，每天凌晨增量刮削，早上看报告。

---

## 2. 平台与选型

### 2.1 支持矩阵

| 形态 | 平台 | 说明 |
|---|---|---|
| 桌面 | Windows 10 1809+ / macOS 12+ / Linux（WebKitGTK 4.1+） | Tauri 2，WebView2 / WKWebView / WebKitGTK |
| 浏览器 | Chrome / Edge / Safari 16.4+ / Firefox 115+ | 由 `mt-server` 托管，桌面与手机浏览器同一套 |
| 容器 | linux/amd64, linux/arm64 | distroless 镜像，约 45MB（含 fpcalc 约 70MB） |

### 2.2 选型

| 关注点 | 选择 | 理由 |
|---|---|---|
| 桌面壳 | **Tauri 2** | Rust 后端复用现有 core；安装包 ~8MB；系统 WebView 不打包 Chromium |
| 前端 | **React 19 + Vite + TypeScript** | 生态最全（TanStack Virtual/Table、React Aria）；招人容易 |
| 服务端 | **axum + tower-http + rust-embed** | 单二进制内嵌前端产物，容器里只需要一个文件 |
| 前后端契约 | **`mt-api` + `ts-rs` 生成 TS 类型** | 类型同源，避免手写两套接口定义 |
| 进度推送 | **SSE**（Server-Sent Events） | 单向、自动重连、比 WebSocket 简单；100ms 节流发送 |
| 标签读写 | `lofty` | 覆盖 MP3/FLAC/MP4/OGG/Opus/WAV/AIFF/APE/WV/MPC |
| 编码探测 | `encoding_rs` + `chardetng` | GB18030/BIG5/Shift_JIS 全覆盖，可做启发式打分 |
| 数据库 | SQLite（`rusqlite`，bundled） | 单文件、零部署、事务可靠 |
| 异步运行时 | `tokio` | 网络、文件 IO、任务调度 |
| CPU 并行 | `rayon` | 扫描解码、哈希、图片缩放 |
| 指纹 | `chromaprint`（FFI）或外挂 `fpcalc` | AcoustID 必需 |
| 封装 | `cargo-packager` / Inno Setup / `create-dmg` | 三端可控 |

> 前端框架不是不可替换的：所有业务逻辑都在 Rust，前端只做"状态 → 视图"，换 Svelte 也不影响后端。

### 2.3 ADR-001（已作废）：最初选择 GPUI 自绘

最初选 GPUI 的理由：原生虚拟化表格、自绘带来的极致滚动性能、无 WebView 的体积与内存优势，
同品类有 rox（5 万首 / 2.3s 载入 / 134MB）验证。

**作废原因**：产品确定需要"浏览器 + 容器"形态（§30）。此时 GPUI 意味着**两套 UI、两套设计、两份交互**，
而它换来的性能优势在 5 万行虚拟列表上并不显著。同时 GPUI 的两个高风险（中文 IME、API 频繁破坏性变更）直接消失。

### 2.4 ADR-002：统一 Web UI + Tauri 壳（现行）

| 维度 | 决策 |
|---|---|
| 前端唯一 | 一套 React 应用，桌面、浏览器、手机浏览器共用 |
| 桌面壳 | Tauri 2：Rust 侧直接 `invoke` 或起本地 `mt-server`（二选一，见 §30.2） |
| 服务端 | axum 提供 REST + SSE + 静态资源；容器与桌面共用同一二进制 |
| 状态管理 | 服务端为准；前端只缓存视图状态（选中、排序、滚动位置） |

**代价与缓解**：

| 代价 | 缓解 |
|---|---|
| 5 万行表格滚动 | 虚拟列表只渲染 40 行；行高固定；避免行内动画与复杂 DOM |
| 内存 ~200MB（WebView） | 可接受；容器版无 UI，常驻 < 60MB |
| IPC 大对象传输 | 分页 API（单页 ≤ 500）；列表只传渲染字段，详情按需拉 |
| 原生感 | 自绘标题栏 + 系统菜单 + 托盘；文件对话框走 Tauri API |

### 2.5 ADR-003：为什么不做纯 Web（放弃桌面壳）

桌面场景有三个 Web 做不到的点：本地文件系统直连（不用上传/下载）、大库扫描不经过网络、
系统集成（托盘、双击打开、文件关联）。Tauri 壳的成本只有 ~1 周，值得保留。

---

## 3. 总体架构

### 3.1 crate 分层

```
music-tagger/
├─ crates/
│  ├─ mt-core/      领域模型、纯逻辑（匹配打分、模板、diff、版本比较）。无 IO，无 UI
│  ├─ mt-db/        SQLite schema 与仓储层（含 tag_version 版本链）
│  ├─ mt-scan/      目录遍历、增量扫描、索引入库
│  ├─ mt-tagger/    标签读取/写入/编码修复/原子替换/撤销日志/版本记录
│  ├─ mt-sidecar/   NFO / cover / LRC / 自有 JSON 的导出与导入
│  ├─ mt-artwork/   封面下载、缩放、缓存
│  ├─ mt-sources/   MetadataSource trait + musicbrainz / discogs / 本地 nfo + 插件宿主
│  ├─ mt-api/       请求/响应 DTO + ts-rs 导出 TS 类型（前后端唯一契约）
│  ├─ mt-server/    axum 路由、SSE、鉴权、静态资源（rust-embed）
│  ├─ mt-app/       Tauri 壳（窗口、菜单、托盘、文件对话框、自动更新）
│  └─ mt-cli/       headless 入口（容器、cron、CI）
├─ web/             React + Vite 前端（唯一 UI）
└─ assets/          图标、主题令牌、字体子集
```

**依赖规则（CI 强制）**

1. `mt-core` 不得依赖 `tokio` / `rusqlite` / `lofty` / `axum`，保持可被任意前端复用。
2. `mt-api` 只依赖 `serde` 与 `ts-rs`；**禁止**依赖 `mt-db`、`mt-server`、`mt-app`。
3. `web/` 只能通过 HTTP/SSE 或 Tauri `invoke` 访问后端，**禁止**直接读数据库或文件系统。
4. `mt-app` 不依赖 `web/` 源码，只嵌入构建产物（`dist/`）。
5. 跨 crate 只通过 `mt-core` 与 `mt-api` 的类型通信，禁止直接传递 `lofty::Tag`。

### 3.2 三条流水线

```mermaid
flowchart LR
  A[文件系统] -->|walk| B[mt-scan]
  B -->|TagSet + 文件指纹| C[(SQLite 索引)]
  C --> D[匹配引擎 mt-core]
  D -->|候选 + 打分| E[前端确认]
  E -->|ConfirmedPatch| F[mt-tagger 写入]
  F -->|tag_version| C
  F -->|原子替换| A
  F -->|CommitOutcome| G[mt-sidecar]
  G -->|nfo / cover / lrc| A
  E -.->|REST / SSE| H[mt-server / Tauri IPC]
```

- **扫描线**：IO 密集，8 线程并行读标签；只读不写。
- **匹配线**：网络密集，每源单并发 + 令牌桶；结果写缓存表。
- **写入线**：严格串行（同一目录内禁止并发），保证 journal / 版本链顺序与回滚一致性。

### 3.3 线程与进程模型

| 载体 | 职责 | 约束 |
|---|---|---|
| WebView UI 线程 | 渲染、输入 | 只做视图；长列表虚拟化；不跑业务逻辑 |
| tokio runtime（4–8 线程） | HTTP、文件 IO、任务调度 | 后端全部 async |
| rayon pool（N-1 核） | 标签解码、图片缩放、哈希 | 可取消（按 chunk 检查 token） |
| 写者线程（唯一） | 标签写入、移动 | 串行，避免同目录并发 |
| 容器内 | 无 UI，只有 tokio + rayon | 常驻 < 60MB |

**进度回传必须是"覆盖式"**：后端只维护 `Progress` 快照，SSE 每 100ms 推一次最新值，
前端用同一帧合并渲染。5 万个文件逐个推送会打满浏览器主线程。

---

## 4. 领域模型（`mt-core`）

```rust
pub struct TrackId(pub i64);

pub struct Track {
    pub id: TrackId,
    pub path: PathBuf,
    pub format: AudioFormat,   // Mp3, Flac, M4a, Ogg, Opus, Wav, Aiff, Ape, Wv, Mpc
    pub size: u64,
    pub mtime_ns: i64,
    pub duration_ms: Option<u32>,
    pub imported_at: i64,      // 首次入库时间，支撑"最近导入"
    pub tags: TagSet,
    pub status: TrackStatus,   // Scanned | Matched | Conflict | NeedsReview | WriteFailed
}

/// 与具体格式无关的统一标签视图
pub struct TagSet {
    pub title: Option<String>,
    pub artist: Vec<String>,
    pub album_artist: Vec<String>,
    pub album: Option<String>,
    pub track: Option<u32>,
    pub track_total: Option<u32>,
    pub disc: Option<u16>,
    pub disc_total: Option<u16>,
    pub year: Option<i32>,
    pub date: Option<String>,        // 保留原始 "2004-06-01"
    pub genre: Vec<String>,
    pub composer: Vec<String>,
    pub comment: Option<String>,
    pub isrc: Option<String>,
    pub bpm: Option<u16>,
    pub mb: MbIds,                   // recording/release/artist/release_group
    pub unknown: BTreeMap<String, Vec<String>>, // 未识别帧原样保留，写回时不动
}

/// 一次待应用的修改
pub struct TagPatch {
    pub track: TrackId,
    pub deltas: Vec<FieldDelta>,
    pub artwork: ArtworkOp,          // Keep | Replace(ArtworkRef) | Remove
}

pub struct FieldDelta {
    pub field: Field,                // 枚举，含 Custom(String)
    pub current: Value,
    pub proposed: Value,
    pub selected: bool,              // UI 勾选状态（前端持有，提交时回传）
}

pub struct MatchCandidate {
    pub source: SourceId,
    pub item: SourceItemId,
    pub score: f32,                  // 0..=1
    pub breakdown: ScoreBreakdown,   // 各维度得分，UI 要展示"为什么"
    pub release: ReleaseDetail,
    pub track_map: Vec<(TrackId, SourceTrackId)>,
}

/// 一次已提交的写入 = 一个版本。版本链是"可逆"能力的最小单位。
/// 注：§21.2 起 before/after 以 blob 哈希存储，此处保留结构语义。
pub struct TagVersion {
    pub id: VersionId,
    pub track: TrackId,
    pub parent: Option<VersionId>,   // 链式，便于连续 diff 与回退
    pub commit: CommitId,
    pub ts: i64,
    pub op: OpKind,                  // Manual | Scrape | Batch | FixEncoding | Rename | Sidecar
    pub source: Option<SourceId>,
    pub before: TagSet,
    pub after: TagSet,
    pub undoable: bool,              // 备份已过期时为 false，只可查看不可回退
}

/// 一次提交对下游的副作用描述，交给 mt-sidecar 消费
pub struct CommitOutcome {
    pub track: TrackId,
    pub version: VersionId,
    pub path_before: PathBuf,
    pub path_after: PathBuf,
    pub artwork_changed: bool,
    pub album_dir: PathBuf,          // 用于 album.nfo / cover.jpg 的聚合写入
}
```

### 关键不变量

| 编号 | 不变量 | 校验方式 |
|---|---|---|
| I1 | 任何写操作前，journal 记录已 fsync | 单元测试 + 崩溃注入 |
| I2 | 写入要么完整成功、要么文件保持原样，不存在中间态残留 | 状态机测试 |
| I3 | 匹配结果永不自动落盘（除用户显式开启的规则） | 类型隔离：写接口只接受 `ConfirmedPatch` |
| I4 | 同一文件两次扫描产生完全相同的 `Track` 记录 | 幂等性测试 |
| I5 | 未知标签帧（`unknown`）在写回时原样保留 | roundtrip 语料测试 |
| I6 | 每次写盘成功必须在**同一事务**内追加一条 `tag_version` | 集成测试对账 |
| I7 | 任何 `undoable = true` 的版本，都可用 `before` 快照独立还原 | 回滚 roundtrip 测试 |
| I8 | 回退本身也产生新版本，**不删除历史** | 版本链完整性测试 |
| I9 | 文件内容变化必须留有记录：`tags_hash` 变了就必须有 `commit(actor=external)` | 脏检查集成测试 |
| I10 | 前端展示的每个写操作，都必须能对应到一个 `ConfirmedPatch` | API 契约测试（禁止 `PUT /track` 直写） |

I3 与 I10 用**类型与接口**兜底：`POST /patches` 只接受带确认标记的补丁，没有"直接改字段"的接口。
