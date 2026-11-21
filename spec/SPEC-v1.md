# Spec: 音橱 Music Shelf — V1

> 状态：proposed · 2026-11-21 · 待人工批准
> 能力分解见 [capability-map.md](capability-map.md)；实现细节以 `docs/` 为准（章节号全局唯一）。

## Objective

给本地音乐库补全元数据与歌词：扫描 → 匹配 → 复核 → 安全写回 → 按模板归档 → 可回退。
面向 1–10 万首的本地/NAS 曲库，交付**三种形态共用一套核心与一套前端**：桌面（Tauri）、浏览器（mt-server）、容器（无人值守）。

三个不可妥协的结果：

1. **不写错**：自动写入的字段精度 ≥ 99%，写错的代价高于不写（§1.1、§25.2）。
2. **不丢文件**：任何失败都不损坏音频，删除只进回收区（§20.4、§29）。
3. **可解释可回退**：每次改动有版本、有决策快照、能一键回退（§21、§10.3）。

成功的样子：用户把 5 万首的库接进来，跑完一轮后**只需要核对 1% 的条目**，且任何改动都能追溯到「谁、何时、为什么」。

## Tech Stack

| 层 | 选型 | 版本约束 |
|---|---|---|
| 后端 | Rust（edition 2024，MSRV 1.85+） | workspace 统一 |
| 桌面壳 | Tauri 2 | 系统 WebView |
| 服务端 | axum 0.8 + tower-http + rust-embed | 单二进制 |
| 前端 | React 19 + Vite 6 + TypeScript 5.7 | TanStack Virtual |
| 存储 | SQLite（rusqlite，bundled） | WAL |
| 异步/并行 | tokio + rayon | — |
| 标签 | lofty 0.24 | — |
| 编码 | encoding_rs + chardetng | — |

## Commands

```bash
# 依赖
cargo fetch
cd web && npm install                 # 前端（实测用 npm；pnpm 11 会拦截 esbuild 构建脚本）

# 开发
cargo run -p mt-server -- --bind 127.0.0.1:8080 --data ./data --music ./fixtures/music
cd web && npm run dev                 # Vite dev server，/api 代理到 8080

# 构建
cargo build --workspace --release
cd web && npm run build               # 产物被 mt-server rust-embed 内嵌

# 测试
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check

# 准确率回归（改打分/阈值/源适配必跑）
cargo run -p mt-eval -- --set golden-v1 --out target/eval

# 容器
docker build -t music-tagger:dev .
docker compose up --build
```

## Project Structure

```
crates/
  mt-core/       领域模型、打分、版本语义（无 IO、无 UI）
  mt-db/         schema、仓储、版本链
  mt-scan/       遍历、增量、脏检查
  mt-tagger/     读写、编码、原子写、journal
  mt-sidecar/    nfo/cover/lrc/.mt.json
  mt-sources/    源 trait、限流缓存、插件宿主
  mt-api/        DTO + ts-rs 导出
  mt-server/     axum、SSE、鉴权、静态资源
  mt-app/        Tauri 壳
  mt-cli/        headless
  mt-eval/       golden set 评估
web/             React 前端（唯一 UI）
docs/            设计文档（12 个文件，29 章）
design/          21 屏设计稿（HTML/CSS，含 tokens.css 与 4 个样式表）+ handoff/HANDOFF.md
spec/            本规格与能力图
tests/fixtures/  音频语料（LFS 或下载脚本，不提交版权内容）
```

## Code Style

Rust：错误用 `thiserror`，边界处 `anyhow`；领域类型不用 `String` 传语义（`TrackId`、`VersionId` 是 newtype）；每个写操作只接受 `ConfirmedPatch`。

```rust
pub fn apply(&self, patch: &ConfirmedPatch) -> Result<CommitOutcome, TagError> {
    let before = self.read_tags(&patch.track)?;
    let after = diff::apply(&before, patch)?;
    if before == after {
        return Ok(CommitOutcome::noop(patch.track)); // 无变化不写盘（§21.2）
    }
    self.write_atomic(patch.track, &before, &after)
}
```

TypeScript：函数式组件 + hooks；组件不直接 fetch，统一走 `web/src/api/`；类型从 `mt-api` 生成，不手写。

```ts
export function useTracks(libraryId: string) {
  return useQuery({
    queryKey: ["tracks", libraryId],
    queryFn: () => api.tracks.list({ libraryId, limit: 500 }),
  });
}
```

命名：Rust `snake_case` / 类型 `CamelCase`；TS 组件 `PascalCase`、hooks `useXxx`；CSS 用 `tokens.css` 变量，禁止魔法色值。

## Testing Strategy

| 层 | 范围 | 门禁 |
|---|---|---|
| 单元 | `mt-core` 纯逻辑（打分、diff、模板、版本可达性） | 全绿，proptest 覆盖不变量 |
| 集成 | `mt-tagger` 语料 roundtrip（各格式 ≥10 个真实文件，含 GBK / ID3v1 / 损坏文件） | 误改率 = 0 |
| 崩溃注入 | `Swap` / `Commit` 前后 SIGKILL | 100 次零损坏 |
| 契约 | `mt-api` 的 DTO 序列化与 ts-rs 生成一致 | 生成物无 diff |
| E2E | Playwright 跑 11 屏关键路径（接线 → 扫描 → 复核 → 应用 → 回退） | 关键路径全通 |
| 准确率 | `mt-eval` golden-v1（300 张分层专辑） | auto precision ≥99%、album exact ≥95%、coverage ≥60% |

覆盖率不设单一数字；**以不变量与验收条件为准**（§14、§25）。

## Boundaries

**Always**
- 写入前 journal 已 fsync，且与 `tag_version` 同事务（I1、I6）。
- 批量操作先 dry-run，出报告再执行（§19.2）。
- 移动/归档前过五项路径校验，移动后回读（§9.3）。
- 提交前跑 `cargo test` + `clippy -D warnings`；改动打分/源适配必须跑 `mt-eval`。
- 删除只进 `.mt-trash/`，保留 30 天（§29）。

**Ask first**
- 改 SQLite schema 或迁移脚本。
- 新增第三方依赖（尤其涉及网络、加密、系统 API）。
- 调整 golden set 或门禁阈值。
- 改动 ADR（技术选型）。

**Never**
- 直接覆盖已有非空标签值而不经确认（L4 永不自动，§19.2）。
- 原地改写标签字节、跳过原子替换（§6.3）。
- 让前端直接读写数据库或文件系统（§3.1）。
- 提交版权音频、凭据、真实用户路径到仓库。
- 删除失败测试来“让 CI 通过”。

## Success Criteria

| # | 条件 | 验证方式 |
|---|---|---|
| SC1 | 5 万首曲库冷启动到可交互 < 800ms，表格滚动 ≥55fps | M0/M1 实测 |
| SC2 | 全量扫描 5 万首 < 90s；增量（无变化）< 5s | 基准测试 |
| SC3 | 100 次随机写入/回退序列后，状态与版本链一致 | 集成测试 |
| SC4 | 崩溃注入 100 次，0 个文件损坏、0 次不可恢复 | CI 任务 |
| SC5 | 编码修复误改率 = 0，歧义样本 100% 进复核 | 语料 + golden |
| SC6 | 移动 500 个文件零丢失，失败可整批反向撤销 | 集成测试 |
| SC7 | golden-v1 上 auto precision ≥99%、album exact ≥95% | `mt-eval` |
| SC8 | 容器镜像可拉起，`healthcheck` 通过，只读挂载时自动降级 | compose 冒烟 |
| SC9 | 桌面三端窗口可启动，托盘/单实例正常 | M0/M8 |
| SC10 | 21 屏设计与实现一致（差异 <3%），路由与 [design/handoff/HANDOFF.md](../design/handoff/HANDOFF.md) 的表一致 | `compare_design` 逐屏 |
| SC11 | 12 个模块均有实现与对应自动化测试；三种形态（桌面/浏览器/容器）均可跑通核心链路 | CI + 冒烟 |

## 交付范围（全量，不可裁）

**12 个模块全部交付**，无「先做一半」：m-core、m-db、m-scan、m-tagger、m-sources、m-match、m-sidecar、m-api、m-server、m-web、m-app、m-tooling。

**21 屏全部实现**（路由以 [design/handoff/HANDOFF.md](../design/handoff/HANDOFF.md) 为准）：

```
/login          /library        /track/:id      /match
/review         /encoding       /organize       /history
/jobs           /import         /import/map     /export
/locks          /duplicates     /trash          /plugins/:id
/settings       /settings-automation             /settings-sources
/settings-library                /onboarding
```

**三种形态全部可用**：Tauri 桌面、`mt-server` 浏览器、Docker 容器 + `mt-cli`。

**能力全量**（按设计文档，不按「最小可用」砍）：

| 能力 | 范围 |
|---|---|
| 多库 | 库→根→曲目、卷指纹、离线降级、跨库操作 |
| 版本 | 版本链 + blame + 任意版本对比 + 回退 + 外部修改记录 |
| 自动化 | L0–L3、抽检、熔断与恢复、评审队列、噪声预算 |
| 安全 | 三类锁、路径五校验、回收区、永不直接删除 |
| 匹配 | 专辑级对齐、时长向量、打分构成、准确性门禁 |
| 源 | 内置源 + 声明式插件（L2）+ WASM 沙箱（L3） |
| 交换 | sidecar 四件套、CSV/JSON/M3U8/.mtlib 导入导出 |
| 运维 | 容器镜像、CLI、评估体系、CI 门禁、三端打包 |

## 产品边界之外（不做，非遗漏）

| 项 | 原因 |
|---|---|
| 音频播放 / 转码 | 定位是元数据工具（§1.2） |
| 移动端原生 App | Web 响应式覆盖手机（§1.2） |
| 云同步（实时多端） | 用 `.mtlib` 手动迁移（§26.5） |
| CUE 整轨分轨 | 涉及音频重编码（§1.2） |
| 多用户 / 权限体系 | 单用户；锁是防手滑（§20.7） |
| 插件托管市场 / 付费 | 静态索引已够（§23.11） |

## Resolved Decisions（2026-11-21，用户裁决）

| # | 问题 | 决策 | 落点 |
|---|---|---|---|
| 1 | 拼音搜索 | **开启**。`track` 增派生列 `*_py`（首字母+全拼），只用于索引/前缀检索 | schema v2 |
| 2 | 简繁归一化 | **归一化为简体**用于索引与比较；**原始字符串必须保留**（`tag`/`tag_version` 存原值，派生列可重建） | `mt_core::search` |
| 3 | 音频指纹 | **后台持续性工作**：`fp_status`/`fp_hash` 队列，逐批补算，不阻塞扫描与交互 | `fp_pending()` |
| 4 | 版本压缩 | **超限直接删除**，不归档冷表（每首保留 20 版） | `prune_versions()` |

## Open Questions（仍未定，不阻塞）

5. 首发国内源由谁维护、如何分发？
6. 插件静态索引托管在 GitHub Pages 还是仓库 raw？
7. 匿名精度上报默认开关？
