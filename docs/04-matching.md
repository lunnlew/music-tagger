# 04 · 匹配引擎

> 本文包含 §7：归一化、指纹、打分、消歧、文件名兜底、自动刮削召回链。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 7. 匹配引擎

### 7.1 流水线

```
输入：Track（含时长、标签、可选指纹）
 1. 归一化：小写、去标点/空白、全角折半角、简繁统一（OpenCC t2s）；原始标签值不改写，归一化只用于比较
 2. 查询构造：标题+艺术家 → 艺术家+标题 → 标题+专辑 → 文件名解析结果（去重、命中即停）
 3. 候选召回：每源 Top 10
 4. 打分排序：见 7.3
 5. 曲目对齐：候选 release 的 tracklist ↔ 本地文件（轨号优先，时长兜底）
 6. 输出：Top3 + 逐字段 diff + 打分构成
```

### 7.2 指纹

- 使用 `fpcalc`（chromaprint 官方 CLI，随包分发）或 `chromaprint` crate 的 FFI。
- 仅在以下情况计算：标签完全缺失、或用户点"深度匹配"、或候选分低于阈值。
- 指纹结果（AcoustID recording id）缓存进 `tag.mb_recording`，避免重复计算（计算一首约 50–200ms）。
- 批量场景默认关闭指纹，因为 5 万首全算需要数小时。

### 7.3 打分

实现位置：`mt-core/src/score.rs`（`score` + `Weights`）与 `mt-core/src/recognize.rs`
（纯函数 seam：排序 + 已知维度归一化 + margin 判定）。服务侧 `matcher.rs` 通过
`score_pair` / `recognize` 调用，不再自带一套归一化或打分副本。

```rust
score = 0.32 * title_sim
      + 0.18 * artist_sim
      + 0.14 * album_sim
      + 0.16 * duration_sim
      + 0.10 * track_no_sim
      + 0.06 * source_trust
      + 0.04 * year_sim
```

**归一化规则（重要）**：某维度任一侧缺值时按 0.5（中性）计，直接求和会让
「标题+艺术家全对」只有 0.77，全库阈值随之失准。因此单曲路径在求和之后再按**已知维度**
归一化（`recognize::score_pair` / `recognize`）：只把「两边都有值」的维度计入分母
（源可信度恒有值）。`score()` 本身输出的是原始加权和；专辑级 `candidates::score_album`
经 `align` 直接调用原始 `score()`，不重归一化（按本地曲目数平均、再叠加缺轨/未配对惩罚）。

- 「凡是知道的都对上」≈ 1.0（与旧尺度可比，阈值不用重调）；
- 时长/专辑/年份这些新信号**只在双方都有值时才参与**——有证据时更准，没证据时不瞎猜；
- 界面按同一套权重展示逐项贡献（「为什么是它」），半透明表示该项无信息；
  空串/纯空白按「没有值」处理，不当成 0 分，也不进归一化分母。

| 维度 | 算法 |
|---|---|
| `title_sim` | 归一化后：相等 1.0；包含 0.85；否则 `max(编辑距离相似度, 词/字重叠 Jaccard)`——短中文标题靠编辑距离兜底，拉丁词序不影响重叠 |
| `duration_sim` | 任一侧缺时长（0）→ 0.5 中性；否则线性 `(1 - |Δ|/30).clamp(0, 1)`：Δ=2s→0.933、5s→0.833、10s→0.667、15s→0.5、≥30s→0（不是分档阶梯） |
| `source_trust` | 取共享信任表 `mt_sources::trust::source_trust`（与融合信任校准同一份）：`acoustid` 1.0 / `mt.json` 1.0 / `nfo` 0.95 / `musicbrainz` 0.9 / `discogs` 0.9 / `deezer` 0.85 / `itunes` 0.8 / `netease` 0.6 / `qq`·`qqmusic` 0.55 / 未知源 0.0。打分路径统一覆盖 `matcher`（MB 发行/文本兜底/registry 文本与本地 sidecar）、`textsource`、`qqsource`、`nfosource`（常量 `TRUST_MT_JSON` / `TRUST_NFO` 与表同值）、`routes::scrape`（AcoustID）与 `album_shadow`（Discogs 曲目表）。写入闸门 `patches::source_trust_for` 是**另一套独立口径**（服务写盘准入，未知源沿用 0.9、qq/netease 0.45、discogs 0.85、nfo 0.9），不作为打分 `source_trust` |
| 指纹命中 | 七维打分**没有** `score += 0.30` 加成：AcoustID 指纹候选的 `score` 是 AcoustID 置信度（0..1），没有七维 breakdown；`/api/match` 在 `score >= 0.9` 时走快路径直接采用指纹候选（跳过 MB/文本），否则转 MB/文本召回；自动刮削的指纹命中仍须过识别阈值与迭代 8 融合信任校准（`fusion.calibrated_decision == "auto"`）等既有闸门 |

阈值：

- `≥ 0.85` → 默认勾选（仍需用户点"应用"）
- `0.60–0.85` → 展示但默认不勾
- `< 0.60` → 仅在"显示低分候选"时出现

**可解释性是硬要求**：UI 必须展示 `breakdown` 的每一项（标题 0.32、艺术家 0.18、专辑 0.14、
时长 0.16、轨号 0.10、可信度 0.06、年份 0.04，合计 1.0；未知项按已知维度权重归一化并半透明显示；
前端 `MatchPage` 展示的权重与后端 `Weights::default()` 同值），而不是只给一个总分。竞品（beets #1593、music-tag-web #626）的抱怨都指向"不知道它为什么选这个"。

### 7.4 消歧规则

按优先级：

1. **时长**：`duration_sim` 线性 `1 - |Δ|/30`（Δ≥30s 归零；任一侧缺时长给中性 0.5，见 §7.3）。
   运行时单曲匹配只按权重 0.16 扣分、不硬排除；专辑级对齐 `mt-core::align` 另对两侧时长都已知
   且差 >10s 的配对加硬约束（`MAX_DURATION_DIFF`）。
2. **整张专辑匹配时轨号权重上调到 0.25** — **未实现（原因：eval 门禁回退）**。
   当前 `score_album`（`mt-core::candidates`）与单曲路径共用 `Weights::default()`（track 0.10），
   没有单独的专辑权重。迭代 12 曾实现「track 0.25 + 其余六维按比例缩到合计 0.75」：
   `answer` / `track` / `fusion` 门禁不变，但候选专辑 `replay-gate`
   （`tests/golden/candidates/v1`）train 出现 2 条退化（auto recall 1.0 → 0.9535）：
   - `cand-multi-disc-ieznez-restart-numberina`（hard case `multi_disc`）：top1 0.9490、
     top2 0.8584（差 0.091）→ 0.8825 / 0.8820（差 0.0005），由 auto 降为 review；
   - `cand-wrong-year-trust-only`（hard case `wrong_year_duplicate`）：top1 0.9976、
     top2 0.9436（差 0.054）→ 0.9980 / 0.9530（差 0.045 < `MARGIN` 0.05），由 auto 降为 review。

   需同步重校准候选专辑门禁/夹具口径后才能启用；本轮不强行改权重，保留原行为。
3. **合辑（Various Artists）**：`album_artist` 判定是否 VA（`mt-core::disambiguate::is_variety_artist`，
   覆盖 `Various Artists` / `群星` 等写法）：
   - 一侧 `album_artist` 为 VA、另一侧不是 ⇒ artist 维度给 **0.2 且计入已知**（明确扣分，不再中性放过）；
   - 两侧 `album_artist` 都为 VA ⇒ 比较 track artist 集合；任一侧缺 track artist ⇒ 该维未知
     （中性 0.5、不进归一化分母）；
   - 其它情况沿用 track artist（缺失回退 `album_artist`）的集合相似度；artist 本身是 VA/群星时按未知处理。

   实现：`score.rs::artist_dimension`；测试 `album_artist_fills_missing_track_artist`、
   `variety_artist_both_sides_compare_track_artists`。
4. **多碟**：两侧 `disc_no` 都已知且不同 ⇒ 曲序维度（`track_sim`）直接返回 **0.1**（不是把整条总分
   压到 0.3 以下；总分仍由其余维度加权决定）。任一侧碟号未知时退回只看 `track_no`（未知不等于不匹配）。
   `TrackMeta.disc_no` 已接入本地 `matcher::local_meta`（读 `tag.disc_no`）与 `album_shadow::remote_metas`
   （从 Discogs position 解析碟号/曲序）；当前文本/MB 单曲候选多数不带碟号，因此该规则主要作用于
   专辑级对齐/影子与带碟号的候选。测试 `disc_number_disambiguates_same_track_number`。
5. **录音版本与艺术家集合**：`(Remastered 2011)`、`(Live)`、`(Deluxe)` 与
   ` feat. `、合作、VA/群星由 `mt-core::disambiguate` 提取成集合参与比对；
   原标题/艺术家字符串不改写。同标记不扣分，错误录音版本明显扣分；
   VA/群星按规则 3 处理，不按普通单人艺术家强行比较。
   **紧贴标题开头（整串第 0 位）的别名不参与版本标记提取，这是有意口径**
   （issue #287）：整串起点的别名一律不算标记 —— `Cover` 是标题本身，
   `Live at Wembley` 的 Live 是标题词而不是版本标记；括号/后缀段内的标记不受影响
   （`Live at Wembley (Live)` 仍产出 `{live}`）；唯一例外是该括号段本身位于整串
   第 0 位——`(Live)` 单独出现时不产出任何标记（其中的 `live` 按标题文本处理），
   但后续段落里的别名仍照常提取（`(Live) Live at Wembley` 的 `{live}` 来自尾段）。
   放开整串起点会让 `Cover` vs
   `Cover Me` 塌成 0.0（#275 的红线）。代价是 `Live at Wembley` 与
   `Wembley (Live)` 的标记集合从「两侧相同」退化为「一侧为空」，标题相似度落到 0.425
   （0.85 基准 × 0.5 系数；标题相似度这一项已低于 0.60，而
   `recognize::MIN_SCORE` 的 0.60 采纳阈值是**总分**口径，两者不可直接比较）；
   该数值由
   `crates/mt-core/src/disambiguate.rs` 的回归测试钉死，**不要当回归改回去**。

   **降级路径（长度前提不成立时）**：上面的版本标记判定依赖一个长度前提——
   「逐词归一化长度之和 == 整段归一化长度」。该前提成立需要两条：t2s 规则等长且
   不跨词边界（当前词典成立），以及切词规则与归一化的「保留字符」规则是同一套。
   前提一旦被破坏（如 t2s 词典升级引入跨词/变长短语），代码**不在运行时断言**
   （库代码绝不在用户数据上 panic），只记一条不含用户标签内容的 `warn` 并**显式
   降级**：该片段的逐词坐标全部作废，别名判定只剩「左右相邻字符不是 ASCII 字母」
   这条兜底规则。后果链是：片段第 0 位的标记（`Remastered 2011`、`現場版` 这类最
   常见的位置）不再被识别 → `segment_has_marker` 由 true 翻 false → 版本年份不再
   剥离 → 基准标题保留年份 → 相似度下降；代码把这条降级的方向定为**保守**（宁可
   漏配不错配）。当前该前提由 `ferrous-opencc 0.4.0` 的词典快照
   （`crates/mt-core/testdata/opencc_tsphrases.tsv`）与 BMP 单字符扫描钉在
   `crates/mt-core/src/disambiguate.rs` 的回归测试里，故降级路径在当前依赖版本下
   不可达；升级 `ferrous-opencc` 或改动归一化/切词规则时必须重新生成该快照并重跑
   测试，否则前提可能失效并触发降级。

### 7.5 兜底：文件名解析

标签全空时，按常见命名模式解析：

```
01 - 艺术家 - 标题.mp3
01. 标题.flac
艺术家 - 专辑 - 01 - 标题.mp3
```

用一组正则 + 置信度，解析结果作为弱候选参与打分（`source_trust = 0.4`）。解析结果同时用于"无标签文件"的初始展示，避免表格里一片空白。

### 7.6 自动刮削的召回链

自动刮削与手动匹配共用 `mt-core::recognize` 排序：AcoustID、MB 文本、QQ、网易云、本地
`album.nfo` / `.mt.json` 都先归一成同一候选形状，分数由同一套七维公式给出。
查询假设也共用 `query_variants`：标题+艺术家 → 艺术家+标题 → 标题+专辑 → 文件名假设，
最多 4 条、命中即停；节奏控制按**数据源**做一次，不按假设条数放大。

AcoustID 没命中/不可用时不再直接 noop：继续走 MB 文本 → QQ → 网易云 → 本地 sidecar，
结果 payload 带 `fingerprint_miss` 标记；若仍无候选，记 noop（不是 failed），
并允许 worker 一次性重排，等指纹覆盖或数据源恢复后再看一次。
源失败/限流只跳过该源，不把整首歌记 failed。

### 7.7 覆盖闸门：逐维置信度只覆盖主标签五维

「自动写入覆盖旧值」除了看整体分，还要看**被覆盖那一维自己的分数**（`patches.rs` 的
`split_by_field_confidence`）。但提案的 `field_confidence` 只有七个识别维度，其中**可写标签字段
只有五个**：`title / artist / album / track_no（提案维名 track）/ year`。
`album_artist / disc_no / genre / composer / lyricist / comment / lyrics` 拿不到逐维分数，
覆盖时**只按整体置信度放行**。

这是**有意为之的边界**，不是缺陷；完整口径（四条边界、门槛、理由码 `policy:field_low_confidence:<分><<门槛>`、
守卫用例）见 [ADR-0004](adr/0004-field-gate-covers-five-writable-dims.md)。给无分字段扩维属行为变更，
需人拍板并同时更新该 ADR 与守卫。

---
