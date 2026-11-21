# SPEC-m-sources · 数据源与插件宿主

Status: draft · 2026-11-21

## Objective

提供元数据：`MetadataSource` trait、限流与缓存、凭据管理与健康检查；插件宿主（声明式 + WASM 沙箱），并在「插件不联网、不碰文件、不参与打分」三条硬约束下工作（§22.1）。

## Scope

- 包含：内置源（MusicBrainz / AcoustID / Discogs / 本地 .nfo、.mt.json）；令牌桶限流与 `http_cache`；每源健康检查与降权；声明式插件（YAML DSL）；WASM 沙箱（wasmtime + JSON 边界）；凭据走系统钥匙串。
- 不包含：匹配打分（宿主算，插件只给原始字段）；UI 插件。

## Depends on

m-core。

## Key decisions

| 决策 | 出处 |
|---|---|
| 所有 HTTP 由宿主代理，插件只能提交请求描述 | §22.1 |
| 插件 `confidence_hint` 权重 ≤ 0.05，不主导排序 | §22.6 |
| 限流、缓存、凭据、审计全部在宿主侧 | §22.8 |
| L2 声明式进 v1；L3 WASM 沙箱按全量交付纳入（不再延期） | §22.12 |
| 源可信度来自抽检数据，连续低阈值自动标黄/降权 | §23.7 / §19.7 |

## Acceptance

- **限流**：MusicBrainz 强制 1 req/s，超速请求被排队而非放行。
- **缓存**：同一查询二次命中不产生网络请求；离线模式直接用缓存。
- **插件边界**：声明的域名白名单之外一律拒绝并记违规；插件无法读取文件或环境变量；插件 panic 不传染宿主。
- **凭据**：明文不出现在日志与 UI 之外；钥匙串获取失败时功能降级可用。
- **健康**：源连续失败 ≥5 次被标记，接口返回可读原因。

## Designs

`settings-sources` 屏；`plugin-detail` 屏。