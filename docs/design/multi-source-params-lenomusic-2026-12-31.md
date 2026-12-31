# 多源参数支持：LenoMusic 借鉴设计（2026-12-31）

> 来源：学习 `cheng8214/LenoMusic`（音乐下载，Python，多源 kuwo/netease/kugou/qq/yinyueku）。
> 目标：把它的多源参数模式映射到 music-tagger 的 `SourceRegistry` / `SearchQuery` / `fuse_candidates`，
> 服务于 #1031 第 3 片（`/api/match` 与后台刮削统一走 registry + 多源融合）。

## 1. LenoMusic 的多源参数模式（已读源码确认）

### 1.1 音源契约 `SourceProvider`（`lib/core/source_provider.leno`）
主程序**只认这一个 struct**，不 import 任何音源协议实现（音源插件化，★ 2026-12-29）：

| 方法 | 签名 | 说明 |
|---|---|---|
| `listSources()` | `() → Array[SourceInfo]` | 源信息 id/name/avail/note/mode/minClient |
| `headersFor(src)` | `(src) → Array[string]` | 每源 UA/Header（下载分片重置） |
| `search(src, kw, limit, ch, cancel)` | `(src, kw, limit, ch, cancel) → rows` | **两阶段 A**：每源独立搜索 |
| `probe(rows, budget, cancel)` | `(rows, budget, cancel) → rows` | **两阶段 B**：逐行补直链（并行 + 预算） |
| `directUrl(src, songid)` | `(src, id) → string` | 单曲直链 |
| `coverUrl(src, songid)` | `(src, id) → string` | 封面 URL |
| `saveLyric(job, out, src)` | `(job, out, src) → int` | 歌词落盘 |
| `cancelAll()` | `() → void` | 取消所有请求 |

**关键：每个音源独立调用**。`search(src, kw, limit, ch, cancel)` 显式传源 id、关键词、每源条数、
进度 channel、取消 Atomic——各源互不耦合，主程序不关心实现细节。

### 1.2 音源配置参数（`lib/core/dl_settings.leno`）
| 参数 | 类型 | 范围/默认 | 说明 |
|---|---|---|---|
| `limit` | int | 5–50，默认 20 | **每源条数**（搜索 SpinBox，记住上次） |
| `sources` | Array[string] | 空=全不勾 | **勾选的音源 id 数组** |
| `sourcesSet` | bool | false | 区分「从没存过」vs「存了空数组」 |
| `importSrcs` | Array[string] | 空=默认 kuwo/netease/kugou/qq | 导入匹配音源 |
| `importLimit` | int | 默认 10 | 导入每源候选数 |
| `workers` | int | 默认 4 | 多首歌并行下载 worker 上限 |
| `PROBE_THREADS` | const | 12 | 阶段 B 行并行探测线程数 |

钳位函数：`clamp_limit`(5–50)、`clamp_import_limit`（脏值一律回落合法区间）。

### 1.3 两阶段搜索（`lib/core/dl_engine.leno`）
- **阶段 A** `search_source(src, kw, limit, ch)`：每个音源独立官方搜索（1~2 次请求）。
- **阶段 B** `probe_rows_budget(rows, budget)`：一批行**逐首**补第三方聚合直链；按**行轮转切片**
  （`slice_rows`）并行（k=8，**必须轮转不连续片**——各源每行耗时差 3~5 倍，连续片会让线程饿死）；
  带**总时间预算**（ms，到点收手，没探到的行保留官方结果）。
- **收尾** `keep_downloadable(rows)`：没有歌曲大小 / 试听片段的行**不入表**。

### 1.4 匹配打分（`lib/core/match_score.leno`，多源融合的可借鉴评分）
- 满分 100：**歌名 60 / 歌手 30 / 专辑 10**；版本标记与时长加减分。
- 分档：≥85 高置信（自动勾）/ 70–84 建议核对 / 50–69 低分 / <50 未匹配。
- 硬规则：清单没写歌手 ⇒ 最高 69；同分不自动选；绝不默认取第一条。
- 版本标记：`version_keywords()`（live/remix/dj/cover/demo/acoustic…）；`core_title` 去版本括号。
- 归一化 `norm`：小写、去空白与常见标点（保留文字数字）。
- 时长 `parse_duration`：秒或 mm:ss → 整数秒。
- 相似度 `title_sim`：`core_title` 相等→100；否则 Dice 相似度（bigrams）≥60% 长度差才比。

## 2. 映射到 music-tagger（#1031 第 3 片及后续）

### 2.1 已具备（第 1+2 片）
- `SourceRegistry`（`provider.rs`）+ `MetadataSource` trait + `search_all(q) → Vec<(id, Result)>`。
- `SearchQuery`：title/artist/album/year/duration_ms/isrc。
- `SourceCandidate`：source_id/external_id/title/artist/album/year/track_count/isrc/cover_urls/score_hint/raw。
- `QQSource` / `NetEaseSource` 适配器（with_enabled 注入开关）。
- `fuse_candidates(cands, cur) → Vec<FusedProposal>`（票数+优先级，非权重）。

### 2.2 借鉴点（第 3 片落地）
1. **每源独立调用**：`api_match` 从 track 构造 `SearchQuery`（含 title/artist/album/year/duration），
   调 `registry.search_all(&q)`——各源独立，主程序不关心实现。
2. **每源条数 limit**：`SearchQuery` 或注册时给每源上限（LenoMusic 的 limit 5–50，默认 20）。
   当前 QQ/NetEase 每源写死 8 条（第 2 片），可提成 registry 级参数。
3. **源启用数组 + sourcesSet**：mt-server 的 `config::source_enabled`（#102 AC1 唯一真值）已存在，
   对齐 LenoMusic 的 `sources`+`sourcesSet` 语义（区分「全关」vs「没动过」）。
4. **两阶段 + 预算 + 取消**：`search_all` 是阶段 A；阶段 B（逐候选补直链/封面）目前无——
   mt-server 的候选已含字段，可后续加 `probe` 预算参数（对应 LenoMusic `probe_rows_budget`）。
5. **匹配打分（多源融合）**：`fuse_candidates` 现在用「票数+优先级」；LenoMusic 用权重
   （歌名60/歌手30/专辑10 + 版本/时长加减 + 硬上限）。建议第 3 片保留 `fuse_candidates` 现有
   可解释逻辑，但**补置信度档位**（≥0.85 高置信 / 0.7 建议核对 / <0.5 未匹配），对齐 LenoMusic 分档。
6. **试听片段/体积过滤**（`keep_downloadable`/`trial_clip`）：mt-server 侧候选已有 cover_urls，
   暂不需要；若后续加直链下载再借鉴。

## 3. 结论与风险

- **推荐**：第 3 片把 `api_match` 改成 `registry.search_all` + `fuse_candidates`，每源参数（limit/enabled）
  走 registry 配置（对齐 LenoMusic 的 sources+limit+两阶段）；保留现有 `MatchCand`/`proposal` 映射
  与安全阈值（0.85），不改线上行为。
- **风险**：QQ/网易云逆向接口（ToS，设计文档 §5 明确「不接」）。第 3 片接线时**默认关闭**
  （`DefaultOff`），仅用户显式启用才出网，守住风险底线。
- **不做**（本次）：阶段 B probe 预算、直链下载、试听片段过滤——超出 #1031 第 3 片范围，列入后续。
