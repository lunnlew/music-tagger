# 多数据源集成接入 · 评估与设计

Status: proposal · 2026-11-23 · 对应 SPEC-m-sources（draft）

## TL;DR

- **现状**：已接 MusicBrainz（录音/发行）、AcoustID（指纹）、本地 `.nfo` / `.mt.json`；提案模型 `Proposal{field, from, to, source}` 是**单源**的，无融合、无封面、无健康/熔断实现。
- **建议路径**：先做 M1（trait 抽象 + 注册表 + 健康，纯重构不改行为）→ M2（Cover Art Archive + Deezer + iTunes，三者都**不需要 key**，中文/华语覆盖好，立刻可交付）→ M3（Discogs / TheAudioDB 需要 token，做增强）→ M4（声明式插件 / WASM / keyring）。
- **明确不接**：网易云音乐、QQ 音乐（无官方公开 API、ToS 风险）；Last.fm（商用条款限制，价值主要在标签而非结构化字段）。

## 1. 现状盘点（代码级）

| 能力 | 现状 | 位置 | 缺口 |
|---|---|---|---|
| MB 录音查询（指纹→recording） | 已实现：UA、1100ms 串行、preference 30 天缓存 | `crates/mt-server/src/musicbrainz.rs` | 与 mt-sources 的 MB 客户端重复 |
| MB 发行搜索（标题+艺术家） | 已实现：1 rps、内存 TTL 1h | `crates/mt-sources/src/musicbrainz.rs` | 未接入主流程（只给 Candidate） |
| AcoustID | 已实现：key 配置、POST 查询、结果缓存 | `crates/mt-server/src/acoustid.rs` | 限流靠全局串行，无 per-source |
| 本地来源 | `.nfo`、`.mt.json` | `crates/mt-sources/src/nfo.rs` | 无候选/融合概念 |
| 提案 | `Proposal{field,from,to,source}`，单源 | `mt-server/musicbrainz.rs` | 多源冲突无表达、无置信度 |
| 配置 | preference 表（`acoustid.enabled/key`）+ `GET/PUT /api/sources` 开关 | `lib.rs`、`SettingsSourcesPage.tsx` | 无优先级、无 key 管理、无测试连接 |
| 批量刮削 | `scrape-recheck` 后台 worker，逐曲 proposal | `lib.rs`（job） | 单源串行，无分源重试/降权 |
| 健康/降权/熔断 | SPEC 要求 ≥5 次失败标记 | 未实现 | 需要 per-source 状态机 |
| 封面 | 已支持「封面写回音频内嵌」 | 前端/写入链路 | 无封面来源（CAA/Deezer/iTunes） |

## 2. 候选数据源评估矩阵

| 源 | 类型 | 认证 | 限流 | 华语/中文覆盖 | 封面 | 合规与稳定性 | 建议 |
|---|---|---|---|---|---|---|---|
| MusicBrainz | 元数据（发行/录音） | 无 key，**必须带 UA 联系方式** | 1 req/s 强制 | 一般（华语条目少但结构化好） | 无（用 CAA） | 开源、稳定、需守 UA/限速 | **核心（已有）** |
| Cover Art Archive | 封面 | 无 key（跟随 MB release id） | 宽松 | 跟随 MB | ✅ 500/1200px | 开源项目 | **M2 必接** |
| AcoustID | 指纹→录音 | 免费 key | ~3 req/s | 不适用（按指纹） | 无 | 开源 | 已有 |
| Deezer API | 元数据+封面 | 无 key | ~50 req / 5 s | **较好**（华语曲库较全） | ✅ 500px | 公开 API，商用需确认条款 | **M2 推荐** |
| iTunes Search API | 元数据+封面 | 无 key | 约 20 req/min（经验值） | **最好**（中文曲库最全） | ✅ 600px | 公开 API；仅搜索用途 | **M2 推荐** |
| Discogs | 发行/厂牌/封面 | token（个人） | 25 rpm 匿名 / 60 rpm 认证 | 一般 | ✅ 质量高 | ToS 限制批量抓取；商用需许可 | M3 可选增强 |
| TheAudioDB | 元数据+艺人图 | 免费 key（test key 可用） | 宽松 | 弱 | ✅ | 免费层稳定 | M3 可选 |
| Last.fm | 标签/艺人画像 | api key | 5 rps | 一般 | 无 | 商用受限 | 不接（v1） |
| 网易云音乐 / QQ 音乐 | 元数据+封面 | 无官方公开 API | — | 极好 | ✅ | **无授权接口，法务风险** | **不接** |
| 本地 .nfo / .mt.json | 元数据 | 无 | — | 按用户文件 | 用户自带 | 无 | 已有 |

**结论**：M2 的三个零 key 源（CAA / Deezer / iTunes）即可把「封面 + 中文标题/艺人/专辑」补齐，且不引入凭据与合规负担；Discogs/TheAudioDB 作为 key 增强留 M3。

## 3. 架构设计

### 3.1 统一抽象（mt-sources 新增 `provider.rs`）

```rust
pub enum SourceKind { Metadata, Cover, Fingerprint }

pub struct SourceDescriptor {
    pub id: &'static str,          // "musicbrainz" | "coverart" | "deezer" | "itunes" | "discogs"
    pub name: &'static str,
    pub kind: SourceKind,
    pub requires_key: bool,
    pub rate_per_sec: f64,         // 0 = 不限
    pub homepage: &'static str,
}

pub struct SearchQuery {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i32>,
    pub duration_ms: Option<u64>,
    pub isrc: Option<String>,
}

pub struct SourceCandidate {
    pub source_id: String,
    pub external_id: String,       // MB release id / deezer id / itunes trackId
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    pub isrc: Option<String>,
    pub cover_urls: Vec<(String, u32)>, // (url, 边长)
    pub score_hint: f32,           // 源自评分（≤0.05 影响，见 SPEC §22.6）
    pub raw: serde_json::Value,    // 原始片段，调试用
}

pub trait MetadataSource: Send + Sync {
    fn descriptor(&self) -> &SourceDescriptor;
    fn enabled(&self) -> bool;
    fn search(&self, q: &SearchQuery) -> Result<Vec<SourceCandidate>, SourceError>;
    /// 无 key/未启用时返回明确原因
    fn unavailable_reason(&self) -> Option<String>;
}
```

**约束**：所有 HTTP 仍由宿主代理（`HttpGet`）；provider 只做「请求描述 + 解析」，不碰文件系统、不持 DB 句柄（缓存由宿主注入 `&dyn SourceCache`）。

### 3.2 注册表与健康

```rust
pub struct SourceRegistry {
    sources: Vec<Box<dyn MetadataSource>>,
    health: HashMap<String, Health>,   // 连续失败计数、熔断截止时间
}
pub struct Health { pub consecutive_failures: u32, pub open_until: Option<Instant>, pub last_error: Option<String> }
```

- 失败 ≥5 次 → `degraded`（仍可手动重试），指数退避（30s→5min→30min），成功清零。
- `health()` 暴露给 API 与设置页状态点。

### 3.3 融合层（mt-server 新增 `fuse.rs`）

输入：`Vec<SourceCandidate>` + 当前标签 → 输出：`FusedProposal`

```rust
pub struct FusedProposal {
    pub field: String,             // title/artist/album/year/track_no...
    pub value: String,             // 加权胜出值
    pub from: Option<String>,
    pub alternatives: Vec<(String, String)>, // (source_id, value)：不同源的不同值
    pub sources: Vec<String>,      // 支持该值的源
    pub confidence: f32,           // 0..1
}
```

融合规则（可解释、可测试）：
1. 每个源一个基础权重（MB 0.50、Discogs 0.45、Deezer 0.35、iTunes 0.35、CAA 封面专用）。
2. 字段值归一化（简体、去空白、大小写）后分组；组权重 = Σ 源权重 × 源内置信度。
3. **多数一致加成**：同一归一化值 ≥2 个源支持 → ×1.25（封顶 1.0）。
4. 与当前标签一致的不产生 proposal（现有语义保留）。
5. 阈值：`confidence ≥ 0.6` 才进「待确认」；低于阈值进「候选」区（只展示不采纳）。
6. 冲突展示：同一字段不同值都保留在 `alternatives`，UI 让用户按源采纳。

### 3.4 缓存 / 限流 / 凭据

- **限流**：`mt-sources/src/rate.rs` 已有 `RateLimiter`，改为 `RateLimiter::per_source(f64)` 单例表；AcoustID 的全局串行改成 per-source。
- **缓存两级**：内存 `TtlCache`（热查询）+ preference 表 JSON（跨重启，key 形如 `src.<source>.<query_hash>`）；TTL 按源：MB 30 天、Deezer/iTunes 7 天、Discogs 14 天、CAA 图片 30 天。
- **凭据**：`CredentialStore` trait；v1 沿用 preference（现状），M3 迁 `keyring`（Windows Credential Manager / macOS Keychain / Linux Secret Service）；日志永不打印 key，UI 只显示 `key_hint`（现有 acoustid 已这样做）。
- **配置**：`GET /api/sources` 返回 descriptor + enabled + requires_key + health；`PUT /api/sources` 保存启用与优先级（`src.priority`）；`PUT /api/sources/{id}/credentials`；`POST /api/sources/{id}/test`。

### 3.5 任务与 API 变更

- 批量 `scrape-recheck`：逐 track × 逐 enabled 源（受限流），结果落 `scrape_proposal.payload`，扩展为：
  ```json
  { "proposals": [...], "sources": [{"id":"musicbrainz","score":0.93,"external_id":"..."}] }
  ```
- 新增 `GET /api/tracks/{id}/candidates`：实时多源候选（进入单曲页「匹配」时按需拉取）。
- 现有单源字段：`Proposal` 继续兼容（source 字段保留，新增 confidence 可选）。

### 3.6 UI（settings-sources 改造）

- 源卡片列表：图标、名称、状态点（绿/黄/红）、启用开关、是否需要 key（已配置显示 key_hint + 清除按钮）、优先级 ↑↓、测试连接、失败原因。
- 单曲页匹配候选：每行显示源徽章（`MB` `DZ` `iT` `DC`）+ 置信度；可「按源采纳」或「全部采纳」；冲突字段展开 alternatives。
- 空库/未配置时引导：先开零 key 源（MB/CAA/Deezer/iTunes）即可用。

## 4. 实施路线

| 里程碑 | 内容 | 验收 |
|---|---|---|
| **M1（1–2 天）** | `provider.rs` trait + registry + health；MB/AcoustID 适配；`/api/sources` 扩展字段；行为不变 | 现有 81 测试全绿；设置页显示健康状态；手动测试连接可用 |
| **M2（2–3 天）** | CAA / Deezer / iTunes 适配器（零 key）；封面下载 + 写回（复用现有写回链路）；多源候选 API + UI 徽章 | 真实 NAS 数据上出现 Deezer/iTunes 候选与封面；下载图片校验尺寸/格式 |
| **M3（3–5 天）** | Discogs（token）/ TheAudioDB（key）；凭据 UI；优先级排序；融合投票 + 冲突展示 + 阈值分源 | 多源冲突能正确展示；阈值可调；key 不明文日志 |
| **M4（可选）** | YAML 声明式插件、wasmtime 沙箱、keyring | SPEC §22 全部验收项 |

## 5. 风险与合规

- **MusicBrainz**：UA 必须带联系邮箱（现用 `admin@example.invalid` 占位，发布前需改真实地址）；1 rps 强限速写入队列，违反会封 IP。
- **Discogs**：ToS 明确限制批量抓取频率与再分发；默认关闭，仅用户显式启用；商用需单独许可。
- **封面版权**：图片仅用于用户本地文件的展示/嵌入，不二次分发；iTunes/Deezer 图片直链可能随 CDN 变化，需缓存失败回退。
- **网易云/QQ**：无官方 API，第三方逆向接口违反 ToS 且不稳定 → 不接。
- **隐私**：key 明文存 preference 仅是过渡；M3 迁钥匙串；`/api/sources` 永不回显完整 key。

## 6. 结论

1. **先做 M1 抽象**：现在 MB 在 mt-sources 与 mt-server 两处重复实现，且 Proposal 单源；不抽象直接加源会失控。
2. **M2 是性价比最高的一步**：CAA+Deezer+iTunes 零 key、覆盖中文、提供封面，一周内可显著提升真实可用性。
3. **Discogs/TheAudioDB 作为可选增强**，不阻塞主线；插件/WASM 留 M4。
4. 合规底线：不接无授权 API；MB 限速与 UA 必须保真。

## 7. 已落地：Discogs 接入（2026-11-23）

按官方文档（<https://www.discogs.com/developers>）实现，关键约定：

| 项目 | 官方要求 | 我们的实现 |
|---|---|---|
| User-Agent | **必填**且需标识应用；缺失/过于通用 → 403 | `MusicShelf/0.2 +https://github.com/lunnlew/music-tagger` |
| 认证 | `Authorization: Discogs token=<TOKEN>`（或 `?token=`） | 用 Authorization 头；token 来自 `MT_DISCOGS_KEY` 或设置页 |
| 限流 | 认证 60/min、未认证 25/min | 0.9/s（认证）/ 0.4/s（未认证），并复用 `retry` |
| 搜索 | `GET /database/search?type=release&q=&artist=&per_page=` | 用 q + artist 双重过滤降噪 |
| 详情 | `GET /releases/{id}` 含 `labels[].catno`、`tracklist[]`、`images[]` | 命中后取详情补年份/主厂牌+目录号/曲目数/主图 |

实现位置：

- `crates/mt-sources/src/discogs.rs`：`Discogs::search_release` / `Discogs::release`，
  7 天 TTL 缓存、`retry`（**不共用** MB 的全局忙碌冷却）、厂牌去重、
  搜索结果的 `label` 只取首个（其余多为压片厂/出版方致谢）。
- `crates/mt-server/src/discogssource.rs`：配置（`discogs.enabled` / `discogs.key`，
  优先级 **界面 > 环境变量 > 默认**）、按相似度 `pick_best`（阈值 0.6，
  标题 0.7 + 艺术家 0.3）、生成 Review 级建议（只补 MB 没给的字段）。
- API：`GET/PUT /api/discogs/config`（回显 `source=env|db`、`key_hint` 只给末 4 位、
  `rate_limit`），`POST /api/discogs/test`（真查一次，返回 `count` / `best_matched` / 首条）。
- UI：设置页「Discogs（增强源）」卡片——开关、token 输入、env 来源提示、
  测试连接（专辑名 + 艺术家 → 显示最佳匹配）。

### 实测（真实 token，容器内）

| 输入 | 结果 |
|---|---|
| Harbour Road / The Pebbles | 10 条，`pick_best` → **The Pebbles - Harbour Road（2019）**，厂牌已净化成 `Orchard Records` |
| 海风与火 / Farland | 0 条（Discogs 对中文专辑名覆盖差，符合 M3 评估） |

- 配置来源：`.env` 的 `MT_DISCOGS_KEY` → `source=env`、`key_hint=…AB12`。
- 单元测试：`mt-sources` 6 个（搜索解析/详情解析/缓存/标题拆分）+ `mt-server` 5 个
  （pick_best/缓存/空专辑/建议只补缺失/env 优先级）；mt-server 共 96 个全绿。
- 桌面回归 23/23、控制台 0 错误。

### 已知限制

- **中文专辑名覆盖差**：Discogs 全文检索对中文几乎无命中（实测 0 条），
  华语库的实际收益主要来自拼音/英文原名标签的曲目。
- **未接封面**：详情里的 `images[]` 已取到 `cover_url`，但还没接入封面写回链路
  （下一步与 CAA/iTunes 一起做）。
- **曲序**：详情 `tracklist[]` 已用于推 `track_no`（见 §8.5），只认归一化后唯一相等，不做模糊匹配。
- Discogs ToS 限制批量抓取：默认关闭、仅用户显式启用；0.9/s 远低于 60/min 上限。

## 8. 已落地：封面来源（CAA + iTunes，2026-11-23）

两个源都**不需要 key**，直接接进既有封面链路
（`{data_dir}/covers/{id}.jpg` → `POST /cover/embed` → `set_cover` 写音频）。

### 8.1 Cover Art Archive

| 项目 | 行为 |
|---|---|
| 列表 | `GET /release/{mbid}` → `images[]`（`front` / `types` / `image` / `thumbnails.250` / `approved`） |
| 无封面 | 返回 **404**，按「没有」处理（`HttpGet` 把 404 映射成空串） |
| URL 协议 | 返回的是 **`http://`**，必须升级成 `https://` 再下载（已自动升级） |
| 排序 | 正面优先 → 已确认优先 |
| 依赖 | 需要 MB 发行 id：复用 `albumsource` 的 30 天缓存查询 |

### 8.2 iTunes Search

实测踩到的坑（都已处理）：

- `country=CN` 会让华语专辑**返回 0 条**（`Harbour Road The Pebbles` 加 CN 也是 0）；
  去掉 country 反而正常，所以**不传 country**。
- 响应 `Content-Type` 是 `text/javascript`，按 JSON 解析即可。
- 检索很模糊：`旧时光 顾云舟` 会返回完全无关的古典专辑 →
  必须用专辑/艺术家相似度过滤（阈值 0.6 / 0.5）。
- 大图：把 `artworkUrl100` 里的 `100x100bb` 换成 `600x600bb`（同 CDN，无需额外请求）。
- **中文覆盖好**：`海风与火 Farland` 能命中 Farland - 海風與火（Discogs 同查询 0 条）。

### 8.3 简繁问题（顺带修的一个真 bug）

`mt_core::score::similarity` 只做小写/去标点，不做简繁转换，于是
「海風與火」与「海风与火」相似度极低 → iTunes 结果被误过滤。
新增 `mt_core::score::text_similarity`（先 OpenCC t2s 归一化再比），
封面与 Discogs 的匹配都改用它，并有测试
`text_similarity_ignores_traditional_vs_simplified`。

### 8.4 实测（真实数据，容器内，可写副本）

| 步骤 | 结果 |
|---|---|
| `GET /api/tracks/{id}/cover/candidates` | **7 条**：CAA 6 张（正面排第一）+ iTunes 1 张 |
| `POST /cover/from-url`（CAA 正面） | 下载 64013 B → 存 `covers/5.jpg` |
| 写入音频 | 27,823,461 → 27,797,002 B，`/cover/embedded` 报 `cover_front: 1` |
| UI 全流程 | 「查找封面」→ 7 张缩略图 → 点选 → “Cover applied (coverartarchive, 63 KB) · written into the audio file” |
| 桌面回归 | 23/23，控制台 0 错误 |

### 8.5 顺带修的可靠性问题：容器重启被锁死

单实例锁用「锁新鲜（<90s）+ pid 存活」判断，但容器里旧实例的 `pid=1`
与本次进程的 `pid=1` 相同，看起来永远「活着」，只能手删 `server.lock`。
修法：`pid == 自己` 时一律视为陈旧锁（同命名空间活进程 pid 唯一）。
验证：杀掉容器后**直接用旧锁启动成功**，不再需要手删。

### 8.6 批量补封面（2026-11-23）

`POST /api/covers/fill`：**按专辑归组，同专辑只查一次、只下载一次再分发**。

| 参数 | 含义 |
|---|---|
| `track_ids` / `library_id` | 二选一；给了库就取该库全部 active 曲目 |
| `only_missing` | 默认 true：已有封面文件就跳过（重复点不会重下） |
| `dry_run` | 只统计能补多少，不下载不写盘 |
| `embed` | 是否顺便写进音频（默认 false：批量重写 30MB 文件很慢） |
| `limit` | 单次上限，默认 200（防误点整库），超出返回 `truncated` |

报告字段：`considered / groups / applied / skipped_existing / no_source / failed / errors /
groups_detail[]`。`groups_detail` 每张专辑给出 `tracks / need / source / error`，
界面据此显示「哪些专辑没找到封面」。

实测（13 首真实数据、2 张专辑）：

| 场景 | 结果 |
|---|---|
| dry-run（covers 目录清空） | `applied=1, groups=2, no_source=12` |
| 执行 | 16.4 s，落地 `covers/5.jpg`（64013 B） |
| 再执行一次 | `applied=0, skipped_existing=1`（幂等） |
| UI 预览 | “Can fill 1 tracks (1 albums)… 1 more albums had no cover found” |
| UI 执行 | “Filled 1 tracks (failed 0, no source 12) · No cover found: 方远作品精选集” |

**诚实的失败**：`方远作品精选集` 是合辑，CAA/iTunes 都没有这张，
所以 11 首被判「没找到封面」而不是随便配一张错图——这是刻意的取舍。
同专辑简繁混写（`海风与火` / `海風與火`）会归到同一组，
有单测 `groups_by_album_with_script_normalization` 锁定。

### 8.7 列表页封面可见性（2026-11-23）

补完封面如果列表看不出来，等于没补。做法：

- `TrackDto` 新增 `has_cover: bool` 与 `cover_ver: u32`（封面文件 mtime 秒）。
- 列表一次 `read_dir(covers/)` 建 `id → mtime` 映射回填，
  **不是逐行 stat**（500 行时差别明显）。
- 前端每行标题前显示 22×22 缩略图；没有封面时显示专辑首字的灰色占位，
  一眼能看出哪些还没补。
- `cover_ver` 拼进图片 URL（`/cover?t=<mtime>`），换封面后列表立刻刷新，
  不会被浏览器缓存挡住。

实测：13 行里 1 行有图（500×504 真实加载），12 行是占位；控制台 0 错误。

### 8.8 封面状态入库索引（2026-11-23，取代早期的扫目录方案）

**问题**：封面文件在数据目录里，早期为了列表显示和「缺封面」筛选，
每次请求都要扫一遍 `covers/` 目录、再把 id 以 JSON 传进 SQL —— 请求越频繁越亏，
而且库大了之后「有封面」这个事实本该是 DB 里的一条记录。

**做法**：迁移 `M15`：`ALTER TABLE track ADD COLUMN cover_at INTEGER` +
`CREATE INDEX idx_track_cover ON track(library_id, cover_at)`。

- `cover_at` 既是「有没有封面」，也是版本号（文件 mtime 秒），做图片 URL 的 `?t=`；
- 所有写路径同步维护索引：上传封面、`cover/from-url`、批量 `fill`、删除封面；
- `list_tracks` / 单曲详情直接读 `t.cover_at`，**不再扫目录**；
- `smart=no_cover` 变成一句 `AND t.cover_at IS NULL`（走索引），
  `counts.no_cover` 也是普通 `count(*)`；
- 启动对账 `reconcile_covers`：目录有文件但库里没记 → 补记（老库升级），
  库里记了但文件没了 → 清掉；只扫一次 `covers/`，代价与封面数成正比，不随曲库规模增长。

**验证**（用老数据升级，库里原来有 `covers/5.jpg` 但没有 `cover_at` 列）：

| 步骤 | 结果 |
|---|---|
| 启动迁移 + 对账 | track 5 自动补记 `cover_at=1795408896`（与该文件 mtime 一致） |
| `counts.no_cover` | 12（13 首里 1 首有封面） |
| `smart=no_cover` | 12 行，`ids` 不含 5 |
| `DELETE /tracks/5/cover` | `has_cover` 立刻变 false；3 秒 counts 缓存过期后 `no_cover=13`、筛选 13 行 |
| 单测 | `cover_index_reconcile_syncs_db_with_disk`：补记 2、清理 1、再跑幂等 (0,0) |

**踩过的坑**：早期用 `json_each(?9)` 把 id 列表传进 SQL 时，子句写成条件拼接
（不筛选就不引用 `?9`），导致绑定参数个数与占位符不一致，
直接报 `Wrong number of parameters`。现在不需要这个技巧了——这正是「索引入库」的收益。

### 8.10 曲序建议（track_no，2026-11-23）

Discogs 详情的 `tracklist[]` 本来就拿得到，但没有被用起来。现在：

- `track_no_from_tracklist(title, &titles)`：先做简体归一化（简繁/大小写/标点），
  **只认完全相等且全碟唯一**；两首同名（同名不同版本）直接放弃；
- `track_no_proposal(info, current_title, current_track_no)`：序号已正确就不产生建议，
  避免制造噪音；
- 接在专辑级建议链路里，与 album/artist/year 一起进「待确认」，来源标 `discogs`，
  **不额外发请求**（tracklist 随详情缓存 7 天）。

实测（容器内，把一首临时改成 Discogs 认识的专辑）：建议 `track_no: "7" → "1"`、`source=discogs`，
同批其它字段来自 MusicBrainz 不冲突。

**刻意的取舍**：不做模糊匹配。`一路向前 (Live)` 若模糊命中碟里的 `一路向前`，
会把现场版写成录音室版的序号——写错序号比不给建议更糟。

### 8.11 批量写音频（T52，2026-11-23）

`fill` 的 `embed` 参数之前后端有、界面没暴露。现在预览横幅里给一个**默认关闭**的开关：

- 关：只存 `covers/{id}.{ext}`（快，无风险）；
- 开：逐首调 `set_cover` 写进音频文件，报告里新增 `embedded` 计数，界面显示「已写入音频 N 首」；
- 只读模式：开关禁用并说明原因（能存本地，不能写文件）。

实测（13 首库，先清空封面再补）：dry-run → 执行 → `embed=true` 请求确实发出，
track 5 `/cover/embedded` 返回 1；`fill-embed-check.mjs` 5 项全 PASS。
踩坑：检查脚本用 Playwright 的 `page.request` 删封面时被 CSRF 拦成 403——
Cookie 鉴权的写请求必须带 `Origin`。

### 8.12 内嵌封面状态入库（T54，2026-11-23）

`/cover/embedded` 以前每次调用都打开音频文件数一遍封面（单文件 20–40MB，很贵）。
现在和 `cover_at` 同一思路：

- 迁移 M16：`track.cover_embedded INTEGER`，**NULL = 从未检测**，0/1 = 已确认张数；
- 6 处写入路径同步维护：上传封面、历史恢复、写入音频、`from-url`、批量 `fill`、删除封面；
- 端点默认读缓存（返回 `cached: true`），值为 NULL 才读文件并回填；
- `?refresh=1` 强制重读——外部工具改过封面时用它纠正；
- 返回值多一个 `cached` 字段，调用方可以判断是否真的读了盘。

实测（track 5，40MB FLAC）：首次 20ms（`cached:false`）→ 二次 6ms（`cached:true`）
→ `refresh=1` 10ms；删除封面后缓存立刻变 0，`refresh=1` 与缓存一致。

### 8.13 Discogs 作第三封面源（T56，2026-11-23）

封面原来只有两个来源：CAA（跟着 MusicBrainz 发行）和 iTunes（覆盖中文）。
Discogs 之前只用了 `cover_image` 这个**小缩略图**字段，大图白白浪费。

现在接上 `images[]`：

- `mt_sources::DiscogsImage { uri, thumb, width, height, primary }`
  - `uri` 是原图（实测 592×600 这类），`uri150` 只作缩略图
  - `rank_images` 排序：`type == "primary"` 先，其次像素面积大的先，缺 `uri` 的直接丢
- `DiscogsRelease.images` → `DiscogsInfo.images`（走已有的 7 天缓存，不额外请求）
- `coversource::candidates_from_discogs` 会**再排一次序**：不依赖上游顺序，
  任何人把原始数组传进来都能得到正确顺序
- 合并优先级：**CAA > Discogs > iTunes**
  - CAA 跟着 MB 发行走，最准
  - Discogs 是「这张具体发行」的扫描图，同样可信
  - iTunes 是通用数字封面（干净但可能不是同一版），放最后
- 没配 token → `lookup` 返回 None → 静默跳过，不影响原有链路

实测（真实 API，token 走 env）：`Harbour Road` release 14186441 有 5 张图，
primary 592×600，排序后 primary 在最前。中文专辑 Discogs 覆盖仍差（`海风与火` 搜不到），
所以这条源主要补西方专辑。

### 8.14 端到端冒烟进 CI（2026-11-23）

之前 `web/scripts/*.mjs` 那堆检查脚本只在本机跑（依赖 `target/cov-music` 这份真实库副本），
CI 里没有 UI 回归网 —— 改封面/列表这类改动只能靠人眼。

现在有了确定性冒烟：

- `fixtures/audio/`：4 个 ffmpeg 生成的 1 秒静音，共 ~23KB
  （alpha01.flac / alpha02.flac 同专辑、beta01.mp3、gamma01.m4a → 3 张专辑、3 种容器）
- `web/e2e/specs/auth-routes.spec.ts / library-readonly.spec.ts / covers.spec.ts`：16 项断言，**全程不联网**
  （封面用本地 1x1 PNG 上传，不走 CAA/iTunes/Discogs）
  - 建库 → 扫描 → 4 首 / 3 张专辑
  - 上传封面 → 列表 `has_cover` → 封面接口 `image/*` + `immutable` 缓存
  - `no_cover` 计数 -1（**轮询等 3 秒 TTL**，顺带验证「3 秒内可见」这个承诺）
  - `smart=no_cover` 排除该曲 → 删除封面 → 计数复原
  - 浏览器打开列表：行数 ≥4、无 JS 错误
- CI 挂在已有的 `docker` 任务后面（它本来就构建镜像），只多装 chromium + 跑一次冒烟

踩到的两个坑（都是脚本写错，不是产品问题）：
1. 上传封面是 `POST /api/tracks/{id}/cover`，不是 PUT（PUT 会 405）
2. `counts` 有 3 秒 TTL 缓存，上传后立刻读会看到旧值 —— 必须轮询

> 依赖外网的脚本（`fill-ui-check`、`dg-ui-check` 等）仍然只在本机跑，
> 因为它们要打 CAA/iTunes/Discogs，放 CI 会因限流和抖动变红。

### 8.9 仍然没做

- 封面**自动**应用：现在列表出来后需用户点一下（符合「写操作要显式确认」的约定）；
- 合辑/精选集的兜底策略（按曲名反查专辑会给出不一致的封面，暂不采用）；
- Discogs 详情里的 `images[]` 作为第三个来源（`cover_url` 已解析，未接）；
- 批量 `embed`（现在批量只存本地，写音频逐首做）。


## 9. 已落地：本地 NFO / `.mt.json` 文件源接入 SourceRegistry（迭代 9，2027-01-02）

`album.nfo` / `.mt.json` 是**文件源**：数据在曲目同目录的磁盘上，不契合
`search(query)` 的「按标题/歌手检索」语义。迭代 9 不改文本源语义，而是给派发 seam
增加宿主注入的路径上下文，把侧车作为独立文件源接入统一多源派发与融合。

### 9.1 派发接口（`crates/mt-sources/src/provider.rs`）

- `SourceContext { track_file: Option<PathBuf> }`：宿主按 `library.base_dir + track.rel_path`
  构造后注入；辅助方法 `track_dir()` / `track_stem()`。只存路径、不持 DB 句柄。
- `MetadataSource::search_with_context(&self, q, ctx: Option<&SourceContext>)`：默认委托给
  `search(q)` 并忽略上下文（文本源行为零改动）。文件源覆盖它：无上下文返回 `Ok(vec![])`
  （安全跳过、不报错、不熔断），有上下文只读 `track_file` 同目录的侧车，不做任意遍历。
- `SourceRegistry::search_all_with_context(q, only, ctx)`：与 `search_all` 相同的确定性
  顺序 / enabled / 熔断 / 健康记录规则，只多透传 `ctx`。既有 `search_all(q, only)` 保持
  签名不变（等价 `ctx = None`），所有既有文本源调用方与测试无需修改。

### 9.2 文件源实现（`crates/mt-sources/src/nfo.rs`）

- `NfoSource`（注册 id `nfo`，清单显示「本地 NFO / mt.json」）：`search()` 恒返回空；
  `search_with_context()` 在拿到上下文后按既有优先级读取同目录侧车：
  `<stem>.mt.json` → `.mt.json` → `album.nfo`。
- 产出 `SourceCandidate`：
  - `.mt.json` → `source_id = "mt.json"`，`title/artist/album/year` 取 `TagSet`，`track_no` 放 `raw`；
  - `album.nfo` → `source_id = "nfo"`，`title = None`（NFO 无曲目标题）、`album = nfo.title`。
- 共享信任表 `mt_sources::trust::source_trust` 已有 `mt.json = 1.0` / `nfo = 0.95`（≥ 0.85 下限）；
  写入闸门/识别引擎沿用的 `nfo::TRUST_NFO = 0.9` 不变（两表用途不同，见 §7 迭代 8 记录）。
- 读取/解析失败按「没命中」跳过（`Ok(vec![])`），不让坏文件把源熔断。

### 9.3 生产接线

- `crates/mt-server/src/source_registry.rs`：
  - `registry()` 注册 `NfoSource`（共 4 源：`musicbrainz`、`qq`、`netease`、`nfo`）；
  - 派发前仍按 `config::source_enabled(conn, id)` 同步开关；`nfo` 走 `/api/sources` 的 sources JSON
    （默认开启、用户关闭后不派发，fail-closed）；
  - 新增 `search_all_with_context(conn, q, only, ctx)` 与 `context_for_track(conn, track_id)`；
    `search_all(conn, q, only)` 保留为无上下文兼容 seam。
- `/api/match`（`routes/misc.rs` → `matcher::registry_text_candidates`）：兜底分支派发
  `["netease", "qq", "nfo"]` 并注入 `context_for_track`；本地候选映射成 `MatchCand`
  （`album.nfo` 无标题时用本地现值标题占位、`TrackMeta.title = None` 保持该维度未知），
  再走 `fuse_candidates` + 信任校准（`nfo` 0.95 / `mt.json` 1.0）。仍只展示，不改 `pick`/安全阈值。
- 后台刮削：`nfosource::maybe` 对外签名/行为不变（`Disabled`/`NoHit`/`Hit` 及提案规则逐字保留），
  内部改为经 `search_all_with_context` 只派发 `nfo` 读取侧车，再由宿主把 `SourceCandidate`
  还原成 `UnifiedHit`（提案差量、歌手矛盾守卫、专辑规则、`TRUST_NFO`/`TRUST_MT_JSON` 不变）。
  `qqsource::maybe` / `maybe_netease` 的派发也携带同一路径上下文（文本源忽略）。
- 自动采纳条件零放宽：后台自动采纳仍要求既有安全阈值 ∧ 融合信任校准 `auto`
  （`conservative_fusion_decision`）；本地侧车单源仍为 `review`（support < 2）。

### 9.4 测试（虚构占位数据）

- `mt-sources::nfo`：无上下文不命中/不报错/不熔断；有上下文读 `<stem>.mt.json` 优先、专辑级
  `.mt.json` 回退、`album.nfo` 回退与空目录；`mt.json`/`nfo` 与假文本源同值时融合 confidence=1.0、
  信任 1.0/0.95 → `auto`；`album.nfo` 缺标题时标题单票仍 `review`；关闭态不派发。
- `mt-server::source_registry`：4 源注册；有上下文派发侧车、无上下文安全跳过、配置关闭不派发。
- `mt-server::matcher`：本地侧车候选映射与 `/api/match` 融合视图（`nfo` 0.95 + `qq` 0.55 同值 → auto；
  `mt.json` 单源信任 1.0 仍 review）。
- `mt-server::nfosource`：既有 5 个侧车召回/开关/可信度用例经新派发路径全部保持通过。
