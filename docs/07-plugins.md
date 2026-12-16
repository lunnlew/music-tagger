# 07 · 数据源、插件与生态

> **V1 范围核销（2026-12-16 人工裁决）**：第三方插件运行时（声明式 YAML / WASM 沙箱）**推迟至 V2**。
> V1 仅交付内置数据源与「数据源设置」，不含第三方插件导入入口、沙箱运行时或 `/plugins/:id` 说明页；
> 旧 `/plugins/:id` 深链保留为到「数据源设置」的重定向。下文 §22/§23 保留为 V2 设计参考，不代表 V1 已实现。

> 本文包含 §8 / §22 / §23：源接口、插件沙箱、分发与治理。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 8. 数据源层

```rust
#[async_trait]
pub trait MetadataSource: Send + Sync {
    fn id(&self) -> SourceId;
    fn capabilities(&self) -> Capabilities;   // release / artwork / lyrics / fingerprint
    fn rate_limit(&self) -> RateLimit;

    async fn search(&self, q: &Query, cx: &Cancel) -> Result<Vec<Candidate>>;
    async fn fetch_release(&self, id: &SourceItemId, cx: &Cancel) -> Result<ReleaseDetail>;
    async fn fetch_artwork(&self, url: &ArtworkUrl, cx: &Cancel) -> Result<Vec<u8>>;
}
```

- **限流**：每源一个令牌桶，全局单例；MusicBrainz 强制 1 req/s 且 `User-Agent` 必须含应用名与联系方式（否则会被封）。
- **重试**：仅对 5xx / 超时重试，指数退避最多 3 次；429 读 `Retry-After`。
- **缓存**：`http_cache` 表，尊重 `ETag` / `Cache-Control`；离线模式直接用缓存。
- **取消**：所有请求携带 `CancellationToken`，用户切换专辑或关窗口时立即中止（这是 GPUI 下避免"任务泄漏"的关键）。
- **健康检查**：启动后每源做一次轻量探测（如 MB `/ws/2/artist?query=...&limit=1`），失败则在源下拉里标灰并说明原因，避免"点了没反应"。
- **内置源**：MusicBrainz + AcoustID + Discogs（需用户自填 token）+ 本地 `.nfo` / `.mt.json`。
- **国内源**：以"用户自建插件"方式提供，不内置。原因是非官方接口有加密与风控，且条款风险由使用者承担。接口层预留 `SourceId::Custom(String)`，插件机制见 **§22**。

---

## 22. 数据源插件机制

> 目标：让"加一个源"不需要发版，同时**不把安全和准确率的控制权交给插件作者**。

### 22.1 三条硬约束

1. **插件不能联网**：所有 HTTP 由宿主代理，插件只能提交"请求描述"。否则限流、缓存、审计、凭据保护全部失效，一个 bug 就能把 MusicBrainz 的 IP 封掉。
2. **插件不参与打分**：插件只返回原始字段与它自己声明的时长/轨号，归一化、匹配、置信度由 `mt-core` 统一计算。否则每个源都能"把自己刷到第一"。
3. **插件不能碰文件系统**：不读路径、不写盘、不读环境变量，拿不到用户的其他数据。

### 22.2 三层模型

| 层 | 形态 | 作者门槛 | 能力上限 | 计划 |
|---|---|---|---|---|
| **内置源** | Rust，实现 `MetadataSource`，编译进二进制 | 仅核心团队 | 无限制 | v1 |
| **声明式插件** | YAML/JSON 配置（URL + JSONPath + 字段映射） | 会看文档即可 | 纯 REST、无需签名 | **v1** |
| **沙箱插件** | WASM 组件（wasmtime）+ JSON 边界 | 会写 Rust/JS | 签名、加密、分页、登录 | v1.1 |

三层共用同一个宿主侧接口与同一个「源」概念（不再用 L1/L2/L3 编号——那组编号留给**自动化级别**），UI 上无差别。

### 22.3 为什么不用 cdylib / 子进程

| 方案 | 否决理由 |
|---|---|
| Rust `cdylib` | Rust 没有稳定 ABI，rustc 版本一换就崩；且无沙箱，一个 panic 带走整个应用 |
| 子进程 + JSON-RPC | 打包 Python/Node 运行时的成本高；进程生命周期、僵尸、路径、编码在三个平台都要单独处理；沙箱仍靠自己实现 |
| 内嵌 Lua/QuickJS | 简单源够用，但国内源普遍需要 AES/RSA 签名与复杂分页，脚本层会迅速变成"半个语言运行时" |

WASM 是唯一同时满足**跨平台、内存安全、可限资源、可审计**的选项；`wasmtime` 在三端都成熟。

### 22.4 插件包格式

```
my-source/
├─ plugin.toml        # 清单
├─ source.wasm        # L3 才有；L2 可省略
└─ README.md
```

```toml
[plugin]
id          = "netease"
name        = "网易云音乐"
version     = "1.2.0"
api_version = 1                 # 宿主接口版本，不兼容直接拒绝加载
author      = "..."
license     = "MIT"
kind        = "wasm"            # wasm | declarative

[capabilities]
search   = true
detail   = true
artwork  = true
lyrics   = false
fingerprint = false

[permissions]
domains = ["music.163.com", "*.126.net"]   # 白名单，通配仅允许一级子域
max_requests_per_minute = 30
max_response_bytes = 2_000_000

[credentials]
type = "cookie"                 # none | token | cookie | userpass
fields = ["MUSIC_U"]
```

安装位置：`<app_data>/plugins/<id>/`；启用时校验 `api_version`、manifest 哈希、域名白名单。

### 22.5 宿主能力（host functions）

插件只能通过以下导入函数与外界交互：

| 函数 | 说明 |
|---|---|
| `http_request(method, url, headers, body) -> {status, headers, body}` | 宿主执行；仅允许清单里的域名；超时 15s；响应截断到 `max_response_bytes` |
| `now_ms() -> i64` | 时间 |
| `random_bytes(n) -> bytes` | 随机数（签名用） |
| `hash(alg, data) -> bytes` | md5 / sha1 / sha256（签名常用） |
| `crypto(op, ...)` | AES-CBC/ECB、RSA-PKCS1（国内源 eapi/weapi 必需） |
| `base64_encode/decode` | 编码 |
| `json_parse/stringify` | 避免每个插件自带解析器 |
| `log(level, msg)` | 写入统一日志，带 `source_id` 前缀 |

**没有**：文件、环境变量、进程、原始 socket、系统时间以外的时钟、剪贴板。

### 22.6 契约：JSON 进，JSON 出

边界只用 JSON（不共享 Rust 类型），这样 `api_version` 升级可控、插件可用任意语言编译到 wasm。

```rust
// 宿主 → 插件
SearchInput  { query: Query, limit: u32, credentials: Option<Creds> }
FetchInput   { item_id: String, credentials: Option<Creds> }

// 插件 → 宿主（只给原始数据，不给分数）
Candidate {
  item_id: String,
  title: String,
  artists: Vec<String>,
  album: Option<String>,
  duration_ms: Option<u32>,
  track_no: Option<u32>,
  disc_no: Option<u16>,
  year: Option<i32>,
  isrc: Option<String>,
  cover_url: Option<String>,
  extra: BTreeMap<String, String>,   // 源特有字段，仅展示，不参与打分
  confidence_hint: Option<f32>,      // 插件自评，只用作 tie-break，权重 ≤ 0.05
}
```

**`confidence_hint` 的上限是刻意设计的**：允许插件表达"我不确定"，但不允许它主导排序。

### 22.7 生命周期与熔断

```
安装 → 校验（api_version / 哈希 / 域名） → 启用 → 健康检查（一次轻量 search）
  → 正常：参与匹配
  → 超时/崩溃 ≥ 3 次 → 自动禁用 + 提示
  → 人工拒绝率 > 30%（近 100 条，§19 的 precision_stat）→ 降权，连续通过 50 条后恢复
```

- 每次调用有 **fuel/epoch 上限**（默认 2s CPU、64MB 内存），超时直接杀实例。
- 实例池：每源常驻 1–2 个实例，避免每次调用重新实例化（WASM 冷启动约 10–50ms）。
- 插件 panic 不会传染宿主（wasm trap 被捕获）。

### 22.8 限流、缓存、凭据（全部在宿主）

| 机制 | 归属 | 说明 |
|---|---|---|
| 令牌桶 | 宿主 | 按源配置，插件无法绕过 |
| 响应缓存 | 宿主 | `http_cache`，尊重 ETag/Cache-Control；插件看不到缓存命中 |
| 凭据 | 宿主 | 存系统钥匙串；调用时注入，插件不持久化、不日志输出 |
| 审计 | 宿主 | 每次请求记 `(source_id, domain, status, bytes, ms)` |
| 域名白名单 | 宿主 | 不在清单里的域名直接拒绝，记一次违规 |

**为什么限流必须在宿主**：MusicBrainz 要求 1 req/s 且带联系方式 UA；让插件自己实现，等于把"会不会被封"交给每个第三方作者。

### 22.9 声明式源（L2）示例

覆盖大多数"GET 一个 JSON 再映射字段"的源：

```yaml
id: example
name: 示例源
api_version: 1
base: https://api.example.com
auth: { type: token, header: "Authorization", prefix: "Bearer " }

search:
  path: /v1/search
  params: { q: "{query}", limit: "{limit}" }
  list:   "$.data.items[*]"
  map:
    item_id:   "$.id"
    title:     "$.name"
    artists:   "$.artists[*].name"
    album:     "$.album.name"
    duration_ms: "$.duration"
    cover_url: "$.cover"

detail:
  path: /v1/track/{item_id}
  map: { title: "$.name", year: "$.year" }

rate_limit: { rps: 2, burst: 5 }
```

- JSONPath 只实现子集：`$.a.b`、`$.a[*].b`、`$[0]`，够用且实现量小。
- 不支持签名/加密 —— 需要这些能力的源必须走 L3。
- 声明式源同样受域名白名单与限流约束。

### 22.10 分发与合规

- 核心只内置 **MusicBrainz / AcoustID / Discogs / 本地 nfo**（均为公开数据源，条款清晰）。
- 国内源由社区以插件形式分发，**不随安装包附带**；首次使用需用户主动导入并确认风险提示。
- 插件仓库只做索引，不做托管；作者自负内容责任。
- 插件不得内置平台密钥；用户凭据永远来自用户自己。

### 22.11 测试

- **契约测试**：每个插件跑固定输入，校验输出 schema 与必填字段。
- **回放测试**：录制的 HTTP cassette（VCR）离线回放，保证 CI 不依赖网络。
- **恶意插件集**：尝试越权域名、超大响应、死循环、内存爆炸，宿主必须全部拦住。
- **兼容性矩阵**：`api_version` 1 的示例插件在三个平台跑通。

### 22.12 不做的事与分期

| 项 | 决定 |
|---|---|
| 托管式插件市场（账号/支付/托管二进制） | 不做；改为**轻量静态索引 + 哈希固定**（§23.3） |
| 插件自定义打分 | 不做，见 §22.1 |
| 插件访问本地文件（如本地 nfo 扫描） | 不做，本地源用内置实现 |
| L3 WASM | **v1.1**，v1 先上 L2；若社区强需求则提前 |

---

## 23. 插件生态：发现、信任与增长

> 机制解决"能不能扩展"，生态解决"别人愿不愿意写、用户敢不敢装"。
> 生态失败的典型死法有两种：**作者写一个源要两天**，以及**用户装了一个坏插件后再也不装第二个**。

### 23.1 三个必须解决的问题

| 问题 | 如果没解决 | 对应设计 |
|---|---|---|
| **发现** | 好插件没人知道 | 静态索引 + 应用内搜索（§23.3） |
| **信任** | 用户不敢装，或装了被坑 | 分级 + 签名 + 沙箱 + 可撤销（§23.4 / §23.8） |
| **维护** | 源一改接口就废 | API 版本化 + 契约测试 + 声明式降级（§23.9） |

### 23.2 六个扩展点（生态的宽度）

只做"又一个音乐网站"的插件，生态会很窄。真正的宽度来自多种能力：

| 类型 | 输入 → 输出 | 典型用途 | 编写难度 |
|---|---|---|---|
| `MetadataSource` | 查询 → 候选/详情 | 网易云、QQ、Discogs | 中 |
| `ArtworkProvider` | 专辑/曲目 → 图片 + 类型 | 高清封面、封底、艺人照 | 低 |
| `LyricsProvider` | 艺术家+标题+时长 → LRC | 歌词站、逐字歌词 | 中 |
| `FingerprintProvider` | 音频 → 指纹 → recording id | AcoustID 类 | 高 |
| `ImportProvider` | 文件 → TagSet | `.nfo` / `.cue` / CSV 导入 | 低 |
| `FieldEnricher` | TagSet → TagSet（纯函数） | 流派归一、简繁转换、命名修正 | **最低** |

`FieldEnricher` 是生态的"入门台阶"：不联网、不碰凭据、纯函数，写一个只要几十行，但能解决大量实际问题（比如"把 `Rock/Pop` 拆成 `Rock` + `Pop`"）。**先让作者赚到第一个star，再谈复杂源。**

### 23.3 分发：静态索引，不做托管市场

```
https://plugins.music-tagger.dev/index.json   ← 静态文件，GitHub Pages 即可
```

```json
{
  "schema": 1,
  "generated_at": "2026-11-21T10:00:00Z",
  "plugins": [
    {
      "id": "netease",
      "name": "网易云音乐",
      "version": "1.3.0",
      "api_version": 1,
      "kind": "wasm",
      "tier": "community",
      "repo": "https://github.com/someone/mt-netease",
      "download": "https://github.com/someone/mt-netease/releases/download/v1.3.0/netease.mtpkg",
      "sha256": "9f2c…",
      "capabilities": ["search", "detail", "artwork"],
      "domains": ["music.163.com", "*.126.net"],
      "min_app": "1.1.0",
      "license": "MIT"
    }
  ],
  "revoked": [{ "id": "bad-plugin", "reason": "exfiltrates credentials", "at": "2026-10-01" }]
}
```

要点：

- **不托管二进制**：只放链接与哈希；作者自己发 Release。省带宽，也避免责任。
- **哈希固定**：安装时校验 `sha256`；索引被篡改也换不掉包。
- **可离线**：索引可缓存；用户也能直接丢一个 `.mtpkg` 进目录安装。
- **撤销列表**：`revoked` 优先级最高，客户端收到即禁用并提示。

**更新策略**：默认"提示但不自动装"；用户可选择自动更新（仅限 `official` / `verified` 层）。更新后可一键回滚到上一版本。

### 23.4 信任分级

| 层 | 怎么来的 | 用户看到 | 默认行为 |
|---|---|---|---|
| **official** | 项目签名，随包发布 | 蓝色徽章 | 可直接启用 |
| **verified** | 作者签名 + 索引人工审核 + 沙箱测试通过 | 绿色徽章 + 审核日期 | 一次性确认后启用 |
| **community** | 索引收录，自动检查通过 | 灰色 + "未审核" | 安装时强提示权限 |
| **local** | 用户手动导入 | 黄色 + "本地" | 每次启用都提示 |

**签名**：Ed25519（`minisign` 格式）。签名覆盖 `manifest + wasm 哈希`；索引里同时记录作者公钥指纹。没有签名的包只能落在 `local` 层。

**权限提示必须具体**，不能只写"需要网络"：

> 此插件将访问 `music.163.com`、`*.126.net`，并读取你填写的 Cookie。它无法访问你的其他文件。

### 23.5 插件配置由宿主渲染

插件不写 UI，只声明字段，宿主生成设置表单——这是降低作者成本的关键。

```toml
[[config.fields]]
key      = "cookie"
label    = "网易云 Cookie（MUSIC_U）"
type     = "secret"          # text | secret | number | bool | select | path
required = true
help     = "登录网页版后，从开发者工具 → Application → Cookies 复制"
```

宿主负责：存储（钥匙串）、校验、脱敏显示、修改时要求重新测试连接。插件永远拿不到明文持久化能力。

### 23.6 作者体验：30 分钟做出第一个源

生态的门槛就是作者的**首次成功时间**。目标：**30 分钟内跑通一个声明式源**。

```bash
mt-plugin new netease --kind wasm      # 生成骨架 + 清单 + 示例
mt-plugin record --url "..."           # 抓真实响应，生成 cassette 夹具
mt-plugin test                         # 契约测试 + 沙箱测试 + 回放
mt-plugin pack                         # 产出 .mtpkg（含哈希）
mt-plugin publish --index ../index     # 生成索引条目 PR
```

配套：

- **文档站**：一份"从零写一个源"的教程 + DSL 参考 + 常见签名算法示例（AES/RSA/哈希）。
- **示例库**：3 个官方声明式示例（REST / 需要 token / 需要分页）+ 1 个 WASM 示例（含加密）。
- **本地热重载**：改 `source.wasm` 自动重载实例，不用重启应用。
- **失败可诊断**：插件日志按 `source_id` 归档，UI 里可一键导出"这个源的最近 20 次调用"。

### 23.7 质量与声誉

生态最怕"装了就错"。用 §19 的数据反过来治理插件：

- 每个插件在本地统计：抽检精度、人工拒绝率、平均响应时间、失败率。
- 索引页展示"近 30 天社区抽检精度 97.2%"，数据由用户**自愿匿名上报**聚合（默认关闭）。
- 连续低于阈值（< 90%）→ 索引标黄；再低 → 降权；持续 → 移出索引。
- 插件按精度排序，而不是按下载量——**让准确的源获得曝光**，这比任何评分都有效。

### 23.8 治理

| 环节 | 规则 |
|---|---|
| 索引准入 | CI 自动检查：manifest schema、可构建、沙箱逃逸测试、域名策略、无内置密钥、许可证白名单 |
| 分级升级 | `community → verified` 需人工复核（代码可读性、权限最小化、是否有可疑上报） |
| 紧急下架 | 侵权/恶意/违法 → 进 `revoked`，客户端立即禁用；索引保留记录与原因 |
| 免责 | 插件为用户自行安装的第三方组件；应用只提供运行时与索引 |
| 争议 | 作者可申诉；下架需给出理由与证据 |

### 23.9 版本与兼容

- `api_version` 是整数；宿主同时支持 **N 与 N-1**，弃用提前 6 个月公告。
- 插件自身用 semver；`min_app` 声明最低应用版本，低版本客户端直接不展示。
- **声明式优先**：能用 L2 表达的源，官方文档不推荐写 WASM（维护成本差一个量级）。
- 每次宿主升级跑"全量插件兼容矩阵"（用索引里所有插件的夹具离线跑），不通过不发版。

### 23.10 冷启动路线

| 阶段 | 交付 | 成功标准 |
|---|---|---|
| **v1** | 声明式插件 + `mt-plugin` CLI + 3 个官方示例 + 文档站 | 有人照着文档在 30 分钟内加了一个源 |
| **v1.1** | WASM 运行时 + 静态索引 + 签名 + 5 个社区源 | 索引里有 10 个可用源，1 个非官方源被真实使用 |
| **v2** | 分级体系 + 精度榜单 + `FieldEnricher` 模板库 | 出现第一个"非作者本人维护"的插件 |

**关键指标不是插件数量，而是"插件作者留存"**：写完第一个源的人，一个月内会不会写第二个。

### 23.11 明确不做

| 项 | 原因 |
|---|---|
| 付费插件 / 分成 | 涉及支付、税务、退款，且与"音乐数据版权"高度纠缠 |
| 托管二进制与 CDN | 成本与责任都不该由客户端项目承担 |
| 插件带自定义 UI | 会把 GPUI 的界面一致性撕碎，也让沙箱失效 |
| 评分/评论系统 | 刷分成本低、治理成本高；用精度数据替代 |
| 强制自动更新 | 断了源可能让用户的库直接不可用，必须可回滚 |

---
