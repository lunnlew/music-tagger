# 持续迭代路线图（2026-12-31）

> 基于 `docs/product-feature-evaluation-2026-12-17.md` 的功能评估结论 + 当前 PR #1100 进度
> + LenoMusic 多源参数借鉴（`docs/design/multi-source-params-lenomusic-2026-12-31.md`）。
> 目的：把「持续迭代」落成可执行、可验证的序列。每条标注「怎么验 / 完成判据」。

## 当前主线（PR #1100，多源融合收口）

### ✅ 已完成（PR #1100 分支，已推）
| 片 | 内容 | 提交 | CI |
|---|---|---|---|
| 第 1 片 | `SourceRegistry::search_all` 真实派发 seam + 4 单测 | `2c18d5d2` | ✅ test-linux PASS |
| 第 2 片 | QQ/网易云 `MetadataSource` 适配器 + 单测 | `0322e32` | ✅ test-linux PASS |
| 产品评估 | 功能×成熟度×差距×优先级 | `622098d3` | — |
| fmt/clippy 修复 | rust-1.101 新 lint（mt-tagger/mt-eval/mt-sources/Cargo.toml） | `442b61a`~`af88b50` | ✅ fmt PASS，clippy 待验 |
| 第 3a 片 | `SourceRegistry` 进程级全局单例（MB 启 + QQ/网易云默认关） | `92ac28e` | 待验 |
| LenoMusic 设计 | 多源参数借鉴映射 | `9244810b` | — |

### ⏳ 下一步（按依赖顺序）
1. **验证第 5 轮 CI**（3a 片 + clippy 修复）——`deny` 是既有技术债（tauri serde yanked），非本 PR。
2. **第 3b 片**：`/api/match` 与后台刮削统一走 `source_registry::search_all` + `fuse_candidates`，
   保留 `MatchCand` 映射与安全阈值（0.85 / MIN_MARGIN）。分两小步：
   - 3b-1：`api_match` 兜底分支（网易云/QQ）改走 registry（保留 `rank_by_engine` 排序）。
   - 3b-2：`fuse_candidates` 接入多源融合 + 置信度分档（≥0.85 高置信 / ≥0.7 建议核对 / <0.5 未匹配，
     对齐 LenoMusic `tier`）。
3. **第 4 片**：mt-eval `replay-gate` 评估/阈值校准 + 集成测试 + 文档（重设多源融合阈值）。
   - ✅ 后半（2027-01-01，`impl/eval-gate`）：融合门禁改为信任校准口径（`replay-gate --engine fusion`），
     新增 `FUSION_MIN_SUPPORT` / `FUSION_MIN_WINNER_TRUST` / `FUSION_MAX_CONFLICT_MISADOPT` /
     `FUSION_MIN_TIER_AGREEMENT`，19 张融合夹具（新增 11 张 `c-calibrated-trust.jsonl`），
     train 15/15 全对、危险误配 0、冲突误采纳率 0.000、高置信档一致率 1.000；集成测试
     `crates/mt-eval/tests/fusion_gate.rs`；CI `eval-gate` 接入。记录见
     `docs/design/slice-4-threshold-calibration-2026-12-31.md` §6。
   - ✅ 迭代 8（2027-01-02，`feat/iter8-trust-calibration-production`）：信任校准接进生产自动采纳——
     共享口径/阈值/来源信任表迁到 `mt-sources::trust`（`mt-eval::thresholds` re-export，评估侧一致）；
     `/api/match` 融合视图带出 `calibrated_decision`（仍不改 `pick`）；后台刮削自动采纳在既有安全阈值
     （`MIN_SCORE`/`MIN_MARGIN`/AcoustID/非歧义）之上要求校准 `auto`，否则降为 review、不自动写。
     记录见 `docs/design/slice-4-threshold-calibration-2026-12-31.md` §7。
4. ✅ **本地 NFO 适配器**（第 2 片剩余，2027-01-02，`feat/iter9-local-nfo-source-registry`）：
   NFO 是文件源、不契合 `search(query)`，改为宿主注入路径上下文。
   - `mt-sources::provider` 新增可选 `SourceContext`（曲目文件路径）与
     `MetadataSource::search_with_context` / `SourceRegistry::search_all_with_context`；
     `search_all(q, only)` 保持原签名（等价 `ctx = None`，本地源安全跳过返回空、不报错）。
   - `mt-sources::nfo::NfoSource` 注册进 `mt-server::source_registry`（注册 id `nfo`，同一开关
     `config::source_enabled(conn, "nfo")` 同步）；有上下文时按同目录 `<stem>.mt.json` →
     `.mt.json` → `album.nfo` 产出 `SourceCandidate`，`source_id` 分别为 `mt.json` / `nfo`
     （对应共享信任表 1.0 / 0.95），进入 `fuse_candidates` 与信任校准。
   - 生产接线：`/api/match` 兜底分支（`matcher::registry_text_candidates`，经 `misc.rs` 传 `track_id`）、
     后台刮削本地侧车（`nfosource::maybe` 改为经 registry 派发，对外行为不变）、
     `qqsource::maybe` / `maybe_netease` 均携带曲目路径上下文。
   - 落点：`crates/mt-sources/src/provider.rs`、`crates/mt-sources/src/nfo.rs`、
     `crates/mt-server/src/source_registry.rs`、`matcher.rs`、`nfosource.rs`、`routes/misc.rs`、
     `qqsource.rs`；记录见 `docs/design/multi-source-integration.md` §9。

## 持续迭代（产品评估 P0–P2）

### P0（当前主线，代码大半就绪）
- **#1031 第 3/4 片**：多源融合收口（上面 2–4）。
- **验收**：CI test-linux + clippy + fmt 全绿（除既有 deny 技术债）；`/api/match` 多源候选含
  `evidence`/`score_breakdown`；手动点「匹配」在启用网易云后能看到多源候选。

### P1（需真实环境/真机）
- **#1024/#1021**：真实 NAS 8–24h 长跑 + 分层 5k–10k 全链验证（Z: 库、只读/副本）。
  `coverage` / `auto_precision` / `album_exact` / 人工抽检。
- **SC9**：托盘鼠标交互、Tauri i18n 真窗验收。

### P2（能力补齐，按收益）
- **匹配引擎**：`mt-core::align` 接线（等有专辑结构的库）；L2 解锁条件（抽检 Wilson 下界）。
- **刮削**：接受语义统一、进度口径对齐、每首重开 DB 连接（连接 churn）、MB 1rps 瓶颈（进程级锁→per-source）。
- **已知限制**：isrc/mbid 列、WMA 处理、golden 扩样、自动更新。

## 数据侧天花板（非代码问题，记录）
- 86% 曲目平铺根目录（无专辑结构）→ 专辑级匹配无从谈起。
- AcoustID 覆盖 54%；普通 62% / DJ 14% / 现场 17% / 听书≈0。
- 免 key 源实测收益有限（iTunes 20 次/分、Deezer 中文 0 条、酷狗不通、QQ 500、Discogs 噪声大）。
- **结论**：缺口不是缺数据源，加源主要带来误配。聚焦已有源精度与融合质量，不盲目加源。

## 验收判据（每条持续迭代的完成标准）
1. 代码：CI（test-linux + fmt + clippy）全绿，除**记录在案的既有 deny 技术债**。
2. 行为：线上行为只在明确标注的切片改变；安全不变量（写入闸门/原子写/回退）不放宽。
3. 证据：每个功能点有 `docs/verification/` 实测报告或 CI 测试锚点。
