# 第 3b-2 片设计：`/api/match` 接 SourceRegistry + fuse_candidates（2026-12-31）

> 依据：`docs/design/multi-source-integration.md` §3.3/§3.5、`docs/iteration-roadmap-2026-12-31.md`。
> 目标：把生产 `/api/match` 与后台刮削从「直接调各源独立函数」收口到
> `source_registry::search_all` + `fuse_candidates`，保留 `MatchCand` 映射与安全阈值。

## 1. 现状（已确认）

- `api_match`（`routes/misc.rs:647`）：MB 主链路（`mb_search_leg_with` 独立连接/超时/busy）
  + 文本源兜底（`matcher::search_text_against`：网易云/QQ 手写逻辑）+ 指纹优先。
- `source_registry`（3a 片，`source_registry.rs`）：`OnceLock<Mutex<SourceRegistry>>`，
  默认注册 MB（enabled）+ QQ/网易云（disabled，ToS 风险底线）。
- `search_text_against`（`matcher.rs:479`）：网易云/QQ → `push_hit` → `rank_by_engine`（七维评分）
  → 去重 → 截断 12。
- `fuse_candidates`（`fuse.rs:73`）：票数+优先级融合 → `FusedProposal`（title/artist/album/year）。
- `SourceCandidate`（3b-1 片）：已加 `duration_sec`。
- `config::source_enabled(conn, id)`：从 preference 读源开关（#102 AC1 唯一真值）。

## 2. 设计目标

1. `api_match` 文本源兜底改走 `source_registry::search_all`（替代手写网易云/QQ）。
2. registry 的源 enabled 状态**每次派发前从配置同步**（`config::source_enabled`）。
3. 候选经 `rank_by_engine` 评分 + `fuse_candidates` 融合（多源同值投票加成）。
4. 保留 `MatchCand` 映射 + 安全阈值（0.85 / MIN_MARGIN），不改前端契约。

## 3. 关键改造点

### 3.1 `MetadataSource` trait 加运行时开关
```rust
fn set_enabled(&mut self, enabled: bool) { /* 默认 no-op */ }
```
- 实现：`MusicBrainzSource` / `QQSource` / `NetEaseSource` 更新 `self.enabled`。
- 目的：`registry.search_all` 每次派发前按配置同步各源开关（而不是构造时固定）。

### 3.2 `source_registry::search_all` 接配置
```rust
pub fn search_all(conn: &Connection, q: &SearchQuery) -> Vec<(String, Result<Vec<SourceCandidate>, SourceError>)> {
    let mut guard = registry().lock()...;
    // 按配置同步各源开关（config::source_enabled；None=用默认）
    for src in &mut guard.sources { /* 需暴露源列表或加 sync 方法 */ }
    guard.search_all(q)
}
```
- 需在 `SourceRegistry` 加 `set_enabled(id, bool)`（遍历 sources 更新）。
- `config::source_enabled` 的 `None` 语义（unconfigured/default_off）→ 保持默认（MB 开、QQ/网易云关）。

### 3.3 `api_match` 兜底分支接线
```rust
// 原：let text = title.map(|t| search_text_against(conn, &local, t, artist));
// 新：source_registry::search_all(conn, &SearchQuery{title, artist, album, year, duration_ms})
//     → 过滤 enabled 文本源（网易云/QQ）候选 → SourceCandidate→MatchCand 映射 → rank_by_engine
```
- 复用 `push_hit` 模式（`matcher.rs` 的 `MatchCand` 构造）。
- 保留去重 + 截断 12。

### 3.4 `fuse_candidates` 接入
- 对 registry 候选跑 `fuse_candidates(cands, &Current{title,artist,album,year})`。
- 输出 `FusedProposal` → 附到候选的 `evidence` / 新字段（前端可展示多源投票）。
- **暂不改变采纳判定**（保留 0.85 / MIN_MARGIN），置信度仅作展示（对齐 LenoMusic `tier`）。

## 4. 风险与不变量

- **不改线上行为**（3b-2 接线前 registry 源默认 disabled，api_match 仍走老链路）。
- **MB 主链路保留**：`mb_search_leg_with` 独立连接/超时/busy 不动（改动只影响文本源兜底）。
- **安全阈值不动**：0.85 / MIN_MARGIN 保留；fuse_candidates 置信度仅附加展示。
- **QQ/网易云 ToS 底线**：默认 disabled，仅用户经 `/api/sources` 显式启用才出网。

## 5. 验收

1. CI：test-linux + fmt + clippy 全绿（除既有 deny 技术债）。
2. 单测：registry 配置同步（`set_enabled` 生效）、api_match 兜底走 registry（假客户端注入）。
3. 行为：启用网易云后 `/api/match` 返回多源候选含 `evidence`/`score_breakdown`；不启用时行为不变。
