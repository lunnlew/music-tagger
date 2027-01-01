# 刮削识别能力分析：现状、盲区与改进路线

> 日期：2026-11-27 · 范围：`crates/mt-core`、`crates/mt-sources`、`crates/mt-server`、`crates/mt-eval`、`web/src` 与相关设计文档
> 方法：只读代码审计（file:line）+ 本地运行 `mt-core`/`mt-eval` + 同类工具一手资料调研（见 [matching-rules-survey.md](matching-rules-survey.md)）
> 限制：未接真实 7 万首库跑全链路；未联网压测 QQ/网易云/MB；未运行依赖 sqlite 的 `mt-server` 测试（按 AGENTS.md 需容器）。文中「复算」数字是按当前公式复现的示例，不是线上统计。

---

## 0. 一页结论

1. **当前系统是「指纹优先 + 文本兜底 + 人工复核」的保守识别器**，强在防错（写入闸门、字段锁、只补空、版本回退、抽检熔断骨架），弱在找全与自动化。
2. **没有一个统一的识别引擎**：线上实际存在三套分数/两条相似度/三套归一化——
   - 自动刮削：AcoustID 置信度 + `textsearch` 的 0.60/0.25/0.15；
   - 手动匹配：`mt-core` 七维加权 + `normalized_total`；
   - 专辑级：`align` + `score_album` + `decide`，**只被 mt-eval 调用，线上零接入**。
3. **最大正确性缺陷**：主打分链路 `score::similarity` 不做简繁转换，而 `text_similarity` 做。结果「海風與火/海风与火」在 MB/七维链路是 0 分，在文本源链路是 1 分；正确候选可能因简体/繁体差异被直接淘汰。
4. **最大召回缺陷**：AcoustID 返回「没有匹配结果」时直接记 `noop`，**不再走任何文本源**。AcoustID 覆盖约 54%，剩余约 46%（含无指纹/指纹算不出）在自动链路里没有第二次机会。
5. **最大自动化缺陷**：应用自身提供的入口从不请求 L2/L3（交互接受都是 `User`，后台批量固定 `Policy{L1}`），所以设置里的 L2/L3 实际不生效；熔断后的「确认恢复」接口 404，默认配置下一旦熔断无法从界面恢复。
6. **最大度量缺陷**：golden set 只有 21 张（15 known-good + 6 ambiguous），候选由答案自身合成，holdout 从不评估，CI 只在 tag/手动触发；现有 `recall=1.000` 不能证明线上精度，更不能支撑「auto precision ≥ 99%」。
7. **建议顺序**：先修 P0（简繁/空串/归一化统一、AcoustID miss 降级、评估与恢复闭环、分源精度、队列可见性），再做 P1（版本/时长/艺术家集合、字段级置信度、多源融合、专辑级与 NFO 接入），最后做 P2（300 张 golden、replay、影子模式、离线学习、古典/VA/多碟）。

---

## 1. 现在实际怎么识别

### 1.1 自动刮削（后台 worker，主流程）

```
track
  │
  ├─ AcoustID 指纹查询（需 fpcalc 指纹 + key）
  │     ├─ score ≥ scrape.min_score(默认 0.90) + recording_id
  │     │     └─ 有 releasegroup 专辑 → 直接用；没有 → 查一次 MB recording
  │     │           └─ musicbrainz::proposals() → 字段建议
  │     ├─ 没有匹配结果 → ok=true / 无建议 → status=noop（终态，不再文本兜底）
  │     ├─ 未配置/网络失败 → MB 文本搜索兜底（固定 0.5，Review 级）
  │     └─ score < 阈值 → MB 文本 → QQ → 网易云
  │
  └─ 专辑级补字段：MB release（按专辑缓存 30 天）→ Discogs 只补 MB 没给的字段
        └─ album / artist / year（album 仅缺失时）/ track_no（Discogs 唯一命中）
```

关键位置：`crates/mt-server/src/routes/scrape.rs:1071-1199`（单曲提案）、`crates/mt-server/src/routes/scrape.rs:1007-1069`（专辑级）、`crates/mt-server/src/acoustid.rs:406-517`、`crates/mt-server/src/textsource.rs:67-167`、`crates/mt-server/src/qqsource.rs:309-462`。

### 1.2 手动「匹配」（`/api/match`）

- 先算指纹；**≥0.9 直接只返回这一条**，不再查文本源（`crates/mt-server/src/routes/misc.rs:374-385`）。
- 否则 MB release 搜索：最多 4 种查询假设（整串 / `A - B` / 三段两向 / 去翻唱标记），每个候选按命中的假设用七维公式重打分（`crates/mt-server/src/matcher.rs:510-561`）。
- MB 没有像样候选（top < 0.6）或超时 → 网易云、QQ 文本源，用曲目级七维公式打分（`crates/mt-server/src/matcher.rs:405-500`）。
- 合并后按 `score` 降序、截断 20，再 `pick()`：top < 0.6 不采纳；top1−top2 < 0.05 标 `ambiguous`，界面强制人工选（`crates/mt-server/src/matcher.rs:36-80`、`web/src/features/match/MatchPage.tsx:59-63`）。

### 1.3 专辑级 / 封面 / 本地 sidecar

- `align.rs` 是匈牙利全局对齐（时长差 >10s 硬禁配），`score_album()` + `decide()` 有完整实现与单测，但**调用方只有 mt-eval 与 mt-core 单测**（`crates/mt-core/src/align.rs`、`crates/mt-core/src/candidates.rs`）。
- 封面：CAA（跟 MB 发行）→ Discogs 图片 → iTunes（`crates/mt-server/src/coversource.rs:198-247`）。
- 本地 `album.nfo` / `.mt.json`：解析器存在（`crates/mt-sources/src/nfo.rs`），**`read_nfo`/`read_mt_json` 全仓无调用方**，没进刮削链路。
- Discogs：只做专辑级第二意见与封面，中文专辑名覆盖差（设计文档实测 0 条）。

### 1.4 三条链路对照

| | 自动刮削 | 手动 `/api/match` | 专辑级 eval |
|---|---|---|---|
| 主信号 | AcoustID 指纹 | 指纹 → MB release → 文本 | 专辑级候选 + 曲目表 |
| 打分 | AcoustID score；文本 0.60/0.25/0.15 | 七维加权 + 已知维度归一化 | `score_album`（原始加权，未归一化） |
| 阈值 | `scrape.min_score` 0.90；文本硬门槛 0.5/0.35/0.6 | `MIN_SCORE` 0.6 + `MIN_MARGIN` 0.05 | `decide(0.80, 0.50, 0.05)` |
| 是否线上 | 是 | 是（人工触发） | **否**（仅 mt-eval） |
| 输出 | `scrape_proposal` + 字段来源 | 候选列表 + breakdown | PASS/FAIL 报告 |

---

## 2. 识别规则逐层拆解

### 2.1 归一化：至少三套并存

| 函数 | 全角→半角 | 简繁 | 标点/空白 | 用在哪 |
|---|---|---|---|---|
| `score::normalize`（`score.rs:73-91`） | ✅ | ❌ | 丢弃 | 七维打分、`fuse.rs` |
| `search::normalized`（`search.rs:30-39`） | ❌ | ✅ OpenCC t2s | 丢弃 | 文本源（工作区改动）、`script_only`、`same_artist` |
| `textsearch::normalize`（`textsearch.rs:108-110`） | ❌ | ✅（调 `mt_core::normalized`） | 丢弃 | QQ/网易云相似度 |
| `matcher::norm`（`matcher.rs:138-143`） | ❌ | ❌ | 丢弃 | 文本候选去重键 |

后果：

- 「海風與火」/「海风与火」在七维链路 **0.000**，在文本源链路 **1.000**；同一首歌在 MB 分支被杀、在网易云分支通过。
- 全角字母「ＡＢＣ」在七维链路被折成 `abc`，在文本源链路保留全角，无法与 `ABC` 相等。
- `fuse.rs` 用 `score::normalize`，即使接线也做不了简繁融合。

### 2.2 相似度

- 七维链路：相等 1.0；子串 0.85；否则 **bigram Jaccard**（`score.rs:102-132`）。
- 文本源链路：**归一化 Levenshtein**（`1 - dist/maxlen`，`textsearch.rs:112-134`），标题 <0.5 淘汰、艺术家 <0.35 淘汰。
- 文档 §7.3 写的「token Jaccard 0.5 + Levenshtein 0.5」没有实现；两种链路也没有共享相似度。

已知数值行为（按当前公式复算）：

| 输入 | 七维 `similarity` | 说明 |
|---|---|---|
| 海風與火 / 海风与火 | 0.000 | 简繁不统一 |
| 晚风 / 细雨 | 0.000 | 两字标题只有一个 bigram，错一字即 0 |
| 晚风 / 晚 | 0.850 | 子串规则 |
| Love / Love Letter | 0.850 | 子串规则过宽 |
| 晚风 / 晚天 (Live) | 0.850 | 版本标记没有独立维度 |
| Melon / メロン | 0.000 | 跨脚本无解 |

### 2.3 七维打分（`score.rs`）

权重：title 0.32 / artist 0.18 / album 0.14 / duration 0.16 / track 0.10 / trust 0.06 / year 0.04。

实现细节与文档/直觉的差异：

- `duration_sim` 是 `1 - Δ/30` 线性（`score.rs:134-140`），不是文档的 ≤2/≤5/≤10 分级；Δ=10s 得 0.667，Δ=30s 才归零。
- `track_sim` 相等 1.0 / ±1 0.6 / 其它 0.1 / 缺 0.5；**没有 disc_no**，CD1#1 与 CD2#1 等价。
- `year_sim` 差 ≤1 年 1.0，否则 0.0；差 2 年直接归零，过严。
- `opt_sim` 把 `Some("")` 当「有值」→ `similarity("", "晚风")` 返回 0.0，不是中性 0.5（`score.rs:159-164`）。
- **没有版本标记维度**：Live/Remaster/Deluxe/feat. 只靠子串 0.85。
- **没有 album_artist**：VA 规则（文档 §7.4-3）无法实现。
- `ScoreBreakdown` 只有 `f32`，没有 `known` 标记，UI 无法区分「0.5 = 中性缺值」和「0.5 = 真算了 0.5」（`score.rs:45-55`）。

服务侧再归一化：`matcher::normalized_total` 只把「两侧都有值」的维度计入分母，trust 恒计入（`matcher.rs:163-205`）。效果是：

- 发行级（本地只有标题/艺术家，`score_detail` 把 year 置空）分母 0.56 → 实际 title 57%、artist 32%、trust 11%，与旧「标题 0.6 + 艺术家 0.35」几乎同构。
- 本地只有标题时，分母 0.38：**标题相等即 0.968，无论歌手对不对**（复算）。本库 86% 平铺、标签常缺失的常态下，实际只剩标题判断。
- `score_album` 用的是**未归一化**的 `score().total`（`candidates.rs:86-93`），与 `score_track` 的归一化尺度不同；同一阈值 0.80 在「全字段齐全」与「缺时长」下含义不同。

### 2.4 文本源打分（QQ/网易云）

`textsearch::pick_best_with_margin`（`textsearch.rs:30-77`）：

```
score = 0.60 * title_sim + 0.25 * artist_sim + 0.15 * duration_sim
硬门槛：title_sim ≥ 0.5；artist_sim ≥ 0.35（候选无艺术家信息时不限）；总分 ≥ 0.60
margin：top1 - top2 < 0.05 → 判「不确定」，整条不采用
```

- 艺术家先按 `; ； / 、 , ， &` 拆 token，取最相似的一个（`textsearch.rs:81-100`）——**打分侧接受任意一位成员**。
- 但产出侧只写 `hit.artists.first()`（`qqsource.rs:423-427`），校验侧只比第一位（`qqsource.rs:395-403`）——**同一份候选三套口径**：打分可被第二位成员救活，校验却可能因第一位不是本地歌手而整条误杀。
- 时长只是软信号（±60s 线性），没有硬门槛；同名不同版可以靠 0.15 权重混过去。

### 2.5 消歧与守卫（现状是「散落的 if」，不是统一规则层）

| 守卫 | 行为 | 位置 |
|---|---|---|
| `same_artist` | 简繁/大小写/标点归一后相等或包含 | `qqsource.rs:543-550` |
| `known_artist` | 库里歌手 → 退到库根目录名推断 | `qqsource.rs:480-503` |
| `loses_artist_info` | 防止用主歌手覆盖合作歌手列表（仅 MB 路径） | `musicbrainz.rs:254-263` |
| `looks_live_or_compilation` | 现场/合辑文件不采用源的录音室专辑 | `qqsource.rs:557-563` |
| `album_needs_source` | 只有「其他/未分类/单曲/CD1」等不可用专辑名才采用源专辑 | `qqsource.rs:521-541` |
| `script_only` | 仅简繁差异，默认跳过 | `musicbrainz.rs:300-304`、`qqsource.rs:565-579` |
| VA / 群星 | **无** | — |
| 多碟 disc_no | **无**（TrackMeta 没有 disc 字段） | — |

这些规则本身大多是对的（尤其「专辑以目录为准」「不用主歌手覆盖合作歌手」），问题是它们是按源/按路径手写的，换个入口就漏，且不可配置、不可评估。

### 2.6 指纹

- 指纹 worker 全量算 `fpcalc`，有真实标签的优先（`crates/mt-server/src/fingerprint.rs`）。
- AcoustID 请求带 `meta=recordings+releasegroups`，取 `results[0]`、`recordings[0]`、`releasegroups[0]`（`acoustid.rs:576-636`）；**没有多结果比较/本地标签一致性校验**。
- `score` 是 AcoustID 的「这段指纹匹配到该 recording 的把握」，不是「这个字段值正确」的把握；但写入侧把它当整条补丁的置信度。
- 指纹命中后**不再走打分**：≥阈值就直接用 MB/AcoustID 字段产出建议（`scrape.rs:1191-1198`）；`/api/match` 里指纹候选的 `score` 就是 AcoustID 置信度、没有 breakdown（`matcher.rs:368-382`）。

### 2.7 专辑级对齐（已实现，未接线）

- 匈牙利 O(n³)，`PAD_COST=100` 与「0 分真实对」同代价 → 2 首本地 vs 1 首完全无关远端仍会强行配对 `[Some(0), None]`（复算 total 0.400）。
- 时长差 >10s 直接 `FORBIDDEN_COST`，跨版次（差 11s）整张归零，硬约束过刚。
- `score_album` 除以本地曲目数，短候选（5 本地 vs 2 远端）天然塌陷到 0.395。
- 结论：算法方向对（全局对齐优于逐曲独立决策），但**参数与接线都还没到能用**；当前 86% 平铺库也确实没有专辑结构可对齐。

### 2.8 设计文档与实现的主要不一致

| 文档说法 | 实际实现 | 影响 |
|---|---|---|
| §7.1 归一化去括号、简繁统一 | `score::normalize` 都不做 | 版本/简繁误判 |
| §7.3 `title_sim` = token Jaccard 0.5 + Levenshtein 0.5 | bigram Jaccard + 子串 | 短标题/词序场景失准 |
| §7.3 时长 ≤2/≤5/≤10 分级 | 线性 `1-Δ/30` | 2–10s 过宽、>10s 不够狠 |
| §7.3 指纹命中 `score += 0.30` | 指纹分 = AcoustID 置信度，不叠加 | 不可解释、量纲不同 |
| §7.4 VA / 多碟 / 版本标记规则 | 全部未实现（TrackMeta 无 album_artist/disc） | 合辑/多碟/版本场景失准 |
| 关键决策 #6：专辑级联合匹配 + 时长向量 | `align` 只被 mt-eval 调用 | 线上仍是逐曲决策 |
| §25：300 张 golden、precision 门禁、漂移/影子 | 21 张、只有 recall、CI tag-only | 准确率无法证明 |

---

## 3. 全面性评估

### 3.1 字段覆盖

`TagSet` 支持 title/artist/album_artist/album/track_no/disc_no/year/genre/composer/lyricist/comment/lyrics/label/catalog_no/barcode/isrc/language/script/media/bpm/initial_key/disc_total/track_total/release_date/release_country 等（`crates/mt-core/src/model.rs:142-182`），但刮削实际只产出：

| 字段 | 自动刮削 | 手动匹配 | 说明 |
|---|---|---|---|
| title | ✅ | ✅ | 指纹/文本 |
| artist | ✅（只写第一位） | ✅ | 合作歌手会丢 |
| album | ✅（谨慎） | ✅ | 目录优先，现场/合辑不覆盖 |
| year | ✅ | ✅ | 仅 MB/AcoustID；网易云无年份 |
| track_no | 仅 Discogs 唯一命中 | ❌ | MB 路径不产出 |
| genre | ❌ | ❌ | TagSet 有，刮削无 |
| composer / lyricist | ❌ | ❌ | 古典场景缺失 |
| label / catalog_no / barcode / isrc | ❌ | ❌ | Discogs 已解析 label/catno，但只用于封面/曲序，不进建议 |
| language / script / media / release_date / country | ❌ | ❌ | — |
| disc_no / disc_total / track_total | ❌ | ❌ | 多碟场景缺失 |
| lyrics | 独立歌词链路 | — | 不在刮削识别范围 |
| cover | CAA/Discogs/iTunes | — | 独立链路 |

**结论：识别面只有 4 个核心字段 + 可选 track_no + 封面，和「元数据补全」的产品目标相比偏窄。** 对古典、OST、电子、多碟、合辑，缺的字段恰好是区分版本/作品的关键。

### 3.2 场景覆盖矩阵

| 场景 | 现状 | 风险 | 证据 |
|---|---|---|---|
| 简体/繁体混用 | 文本源已统一 t2s（工作区改动）；七维/`fuse` 未统一 | **高**：MB 分支把正确候选判 0.476 < 0.6 | `score.rs:102-164`、`textsearch.rs:108-110` |
| 短中文标题（2–3 字） | bigram 无编辑距离容忍 | 高：晚风/细雨 0.0，晚风/晚 0.85 | `score.rs:102-132` |
| 英文大小写/标点 | 小写/去标点 | 中：子串 0.85 过宽（Love/Love Letter） | 同上 |
| feat./合作歌手 | 标题 feat. 只被子串吸收；艺术家只写第一位；MB 有 `loses_artist_info`，文本源没有 | 高：合作信息被抹、对唱被误杀 | `qqsource.rs:395-427`、`musicbrainz.rs:254-263` |
| Live/Remaster/Deluxe | 无版本维度；只靠子串 0.85 | 高：同名不同版差 0.048，恰好低于 margin；发行级又可能 0.085 跨过 | `score.rs:102-132`、`matcher.rs:54-55` |
| 合辑 VA | `TrackMeta` 无 album_artist；`Various Artists` 对单人 artist=0 | 高：VA 候选仍 0.802 > 0.6 | `score.rs:8-17`、复算 |
| 多碟 | 无 disc_no；track_no 只看序号 | 高：CD1#1 与 CD2#1 等价 | `score.rs:142-149` |
| 古典 composer/performer | 只有单 artist 字段；composer 不进 TrackMeta | 高：作曲家/演奏家类多角色无法表达 | `score.rs:8-17` |
| 日文罗马字/假名 | 无 romanization；跨脚本相似度 0 | 高：Melon/メロン = 0，但其余维度全对仍 0.668 | `score.rs:102-132` |
| OST/ACG | 同「版本/合作/罗马字」叠加 | 中高 | 无专门规则 |
| 无标签/平铺文件 | 文件名推断两套解析器；推断值 trust 恒 1.0 | 中：推断标题与人工确认标题等价 | `matcher.rs:272-280`、`infer.rs` vs `nametag.rs` |
| 时长缺失 | 从分母剔除；只剩标题 | 高：标题相等即 0.968，歌手错也高 | `matcher.rs:163-205` |
| 同名片（同名专辑不同艺人） | 单候选时无 margin，0.668 也采纳 | 高 | `matcher.rs:58-80` |
| 翻唱/伴奏 | 文本源有 title/artist 硬门；已知歌手为空时放行 | 中：无标签平铺文件仍可能误收 | `qqsource.rs:395-403` |
| 纯音乐/DJ 串烧/听书 | 指纹覆盖低（DJ 14%、现场 17%、听书≈0）；文本源按标题 | 高：基本无解 | `known-gaps-scrape.md:45` |
| 现场专辑 | 不采用源专辑（好），但标题里的 `(Live)` 会让文本匹配失败 | 中：宁可不出建议 | `qqsource.rs:557-563` |

### 3.3 数据源覆盖

| 源 | 实际角色 | 覆盖/限制 | 是否接入自动刮削 |
|---|---|---|---|
| AcoustID | 指纹→recording | 覆盖 ~54%；普通歌 62%、DJ 14%、现场 17%、听书≈0 | ✅ 主路径 |
| MusicBrainz | release/recording 元数据 | 中文库实测只匹配 ~0.4%；1 rps | ✅ 文本兜底 + 专辑级 |
| QQ 音乐 | 中文文本搜索 | 接口整站 500（2026-11-26）；限流/冷却 | ✅ 兜底 |
| 网易云 | 中文文本搜索 | ~25 次后静默空结果；无年份 | ✅ 兜底 |
| Discogs | 专辑级第二意见 | 需 token；中文专辑名覆盖差 | ✅ 仅专辑级/封面 |
| iTunes | 封面 | 中文覆盖好；~20/min；代码按 2/s 且限流实例级 | ❌ 仅封面 |
| Cover Art Archive | 封面 | 跟 MB 发行 | ❌ 仅封面 |
| 本地 NFO / mt.json | 本地 sidecar | 最高可信（0.9/1.0） | ❌ **解析器无调用方** |
| Deezer | 未实现 | 中文查询实测 0 条 | ❌ |

另外，`/api/sources` 的开关只被 `/api/match` 用来判断 MB 是否启用；QQ/网易云/AcoustID 的实际开关是 `qq.fallback`/`netease.fallback`/`acoustid.enabled`，**数据源页面的开关并不能控制自动刮削的源**（`sources.rs:14-45`、`routes/scrape.rs`）。`/api/sources/providers` 仍是占位（`enabled` 恒 true、`unavailable_reason` 恒 null）。

### 3.4 召回盲区（按影响排序）

1. **AcoustID miss 直接终态**：`scrape.rs:1082-1084` 返回 `ok=true`、无建议 → `noop`；约 46%（含无指纹/指纹算不出）的曲目没有文本兜底机会，强制重查也一样。
2. **自动链路只有「去括号」一个 query 变体**：手动匹配有 4 种假设（实测 18 首里 7 首靠拆分救回），自动链路没有（`qqsource.rs:340-344`）。
3. **文本源只查「标题 + 艺术家」**，不查专辑；不生成简体/繁体/拼音/罗马字变体（归一化只影响比较，不影响 query 串）。
4. **QQ/网易云串行、谁先命中谁算**：没有同时问两源再融合；QQ 500 时冷却 15 分钟，期间只有网易云。
5. **MB 文本兜底直接取 `hits.first()`**，不做标题/时长打分，只做歌手一致性校验；置信度固定 0.5（`textsource.rs:121-166`）。
6. **专辑级查询 `hits.first()`**：MB 发行搜索返回顺序即结果，没有按专辑/艺术家相似度重排；Discogs 有 `pick_best`，MB 没有。
7. **没有负缓存/跨源去重**：MB 404 不缓存；同一「专辑名」在平铺库会反复查；文本源 t2s 后的重复候选去重键仍用旧 `norm`（`matcher.rs:138-143`）。
8. **源限流不一致**：iTunes/Discogs/CAA 的限流/缓存是实例字段，每次新建实例 → 实际 0；MB 有两把互不相识的锁（mt-sources 1 rps + mt-server 1100ms），合计可能 ~1.8 rps，违反 1 rps 条款。iTunes 代码按 2/s，实测 20/min，三处数字不一致。

---

## 4. 准确性评估

### 4.1 现有证据（本机实跑）

| 项 | 结果 | 说明 |
|---|---|---|
| `cargo test -p mt-core` | **87 passed / 0 failed** | 纯 Rust，无 sqlite |
| `cargo test -p mt-eval` | **3 passed / 0 failed** | golden 加载 / 门禁 / 回归可检出 |
| `mt-eval gate` | total=21, train=14, holdout=7, ok=14, **recall=1.000**, exit 0 | 只跑 train |
| `mt-eval report` | failures=0 | 同上 |
| `mt-eval scan` | 0.60–0.90 每档 auto=14/hit=14/wrong=0；0.92–0.98 每档 auto=1 | 阈值几乎无区分度 |

### 4.2 为什么这些数字不能证明准确率

1. **候选由答案生成**：`eval::candidates_for` 直接拿 golden 的 tracks/artist/album/year 造正解候选，只改 `source_trust`；正解与本地元数据逐字段相同。这不是「召回 + 排序」，是把答案喂进去确认管道能跑（`crates/mt-eval/src/eval.rs:41-102`）。
2. **holdout 从不评估**：`evaluate` 遇到 `is_holdout` 直接 `continue`，`report` 也只跑 train；7 张 holdout 只用于计数（`eval.rs:129-138`、`golden.rs:121-130`）。
3. **测的不是线上路径**：`score_album + decide` 在 `mt-server` 零调用；线上跑的是 AcoustID/textsource/qqsource（`grep` 可证）。
4. **没有 precision / 字段 F1 / Wilson**：只算 auto recall；`quality::wilson_lower` 现成但 mt-eval 没用。文档要求的 auto precision ≥99%、album exact ≥95%、coverage ≥60% 都没有测量。
5. **CI 不跑 PR/主干**：`ci.yml` 的 `on:` 只有 `push: tags: v*` 与 `workflow_dispatch`；`eval-gate` 只在发版/手动时执行（`ci.yml:12-21,118-131`）。
6. **规模与分层不足**：15 known-good + 6 ambiguous = 21 张、164 首、仅 1 张有 duration；无古典、OST/ACG、VA、多碟、日文、编码坏例。文档要求 300 张、8 层。
7. **阈值点估计不可信**：21 条样本即使全对，Wilson 下界也只有约 0.85，撑不起 ≥99%。

### 4.3 典型错误模式（按当前公式复算）

| 场景 | 复算结果 | 后果 |
|---|---|---|
| 本地简体、源繁体（标题/歌手都对） | 曲目级 0.476 < 0.6；发行级 0.394 | 正确候选被弃 |
| 本地只有标题，候选歌手完全不同 | 0.968 | 标题相等就高分，歌手错也过 |
| VA 候选（标题/专辑/时长/轨号全对，artist=VA） | 0.802 > 0.6 | 合辑/单人误配 |
| 同名片（标题对、歌手错） | 发行级 0.668 > 0.6，单候选直接采纳 | 同名不同人 |
| Live 版（其余全同） | 曲目级 0.940 vs 正解 0.988，margin 0.048 → Review；发行级 0.904 vs 0.989，margin 0.085 → Auto | 同一场景两条链路结论相反 |
| 日文假名标题、罗马字标题 | 相似度 0.0；曲目级仍 0.668 | 标题错但整体「还行」 |
| 本地缺时长/轨号/年份 | 缺项从分母剔除，剩下维度被放大 | 稀疏标签被系统性高估/低估 |

### 4.4 精度保护（做得好的部分）

- 全局地板 `policy.min_confidence=0.90` 先于分级生效（`patches.rs:413-423`）。
- L1 只补空、绝不覆盖（`policy.rs:218-220`）。
- 字段锁 / 业务锁 / 只读模式逐字段拦截（`locks.rs`、`patches.rs:240-286`）。
- 自动写入必须带 confidence，否则整首拒绝（`patches.rs:280-283`）。
- 熔断期所有 Policy 写入降级为建议（`policy.rs:207-209` + `patches.rs:391-393`）。
- `script_only` 默认跳过，避免整库简转繁。
- 现场/合辑不采用源录音室专辑；专辑名以目录为准；不用主歌手覆盖合作歌手列表。
- 版本链 append-only、接受只写库、写文件可回退。

**准确性结论**：这套系统的「防错」明显强于「找全」；现有数字只能证明「库内回归没坏」，不能证明线上 precision/coverage。要证明 99%，缺的是人工标注的 golden set + 真实链路 replay，不是再调一个阈值。

---

## 5. 自动化与「智能」

### 5.1 L0–L3 的实际语义

| 级别 | 代码语义（`policy.rs:191-226`） | 生产可达性 |
|---|---|---|
| L0 | 只建议，不写 | ✅（全局/库级设 0 封顶） |
| L1 | 只补空，≥0.90 | ✅ **唯一自动写入路径**（后台「全部接受」固定 `Policy{L1}`） |
| L2 | 可覆盖，≥0.90 | ❌ 应用内没有任何入口请求 L2 |
| L3 | 可覆盖，≥0.85 | ❌ 同上；且 `policy.min_confidence=0.90` 先于分级生效，L3 实际等同 L2 |

关键代码：`routes/scrape.rs:388` 固定 `Policy { level: 1 }`；`patches.rs:162-192` 的 `effective = min(requested, base)`——请求永远封顶，所以 base 设 L3 只是抬上限，没人用。UI 的所有接受都是 `User`（绕过策略），后台批量才是 `Policy L1`。

### 5.2 复核队列

- 承载：`scrape_proposal` 的 `pending` 行（`review_item` 已废弃）。
- 排序：`review_risk = 0.6×(1−score) + 0.25×覆盖已有值 + 0.10×文本源 + 0.15×ambiguous`，P0–P3（`matcher.rs:95-119`）。
- 但服务端调用 `review_risk(score, &props, false)`——**`ambiguous` 恒 false**，那 0.15 是死权重（`routes/scrape.rs:574`）。
- 可见性：`limit` 被夹到 `review.queue_max`（默认 200，上限 500）；SQL 无 `ORDER BY`，只在取出的窗口内排序；前端只增大 `limit`、不使用 `offset`，所以**超过 200 条的待确认在界面上处理不到**，而 `total` 仍报真实数（`routes/scrape.rs:506-513,531-601`、`QueueBar.tsx:28-31,148`）。
- 无按专辑聚合、无 expected_loss、无同因合并、无积压降级。

### 5.3 抽检与熔断

- 抽检按「攒满 `audit.sample_every`（默认 1000）条」触发；小库/低自动化率可能**永远抽不到样本**，熔断器恒 Auto。
- 分层键是「源 × 置信段 × 文件类型」，但 `precision_stat` 只写一行 `source_name='audit'`，`state_after` 全表求和 → **分源/分档精度算不出来**（`automation.rs:171-189`）。
- 熔断确实阻断 Policy 写入，但 **Probation 与 Auto 行为完全相同**（`quality.rs:80-86` 立即回 Auto；`policy.rs` 对 Probation 无分支）。
- 默认 `circuit.manual_required=1`，恢复需要 `manual_batches≥2`；前端按钮打 `/api/automation/manual-check`，**该路由不存在（404）**，`force_suspend` 也无路由（`routes/mod.rs:127-133`、`client.ts:700-705`、`SettingsAutomationPage.tsx:169-191`）。默认配置下一旦熔断，界面无法恢复。
- 无 drift 检测、无影子模式、无全局 dry-run。

### 5.4 审计与可解释

- `decision_json` 记了 `policy_version/level/requested_level/confidence/source/origin/fields/changes/sampled`（`patches.rs:359-375`）。
- 缺 `top2_margin`、`batch_id`、`signals`、当次生效的 `min_confidence`、逐字段置信度（代码注释自认，`patches.rs:322`）。
- 写文件路径的 decision 是 `changes=[]`、`confidence=null`（`patches.rs:1390-1398`）。
- 界面能看到字段来源/置信度/版本历史，但看不到 `payload.reason`、看不到 risk 数值。

### 5.5 「智能」判断

当前是**手工规则专家系统**：指纹优先、阈值、若干硬守卫、固定回退顺序。优点是安全、可解释、可回退；缺点是：

- 没有概率校准（不同源的 0.9 不是同一个 0.9）；
- 没有多源一致性/投票（`fuse.rs` 写好但零调用，且 `norm` 不做 t2s）；
- 没有按字段置信度（一条 score 套整条补丁）；
- 没有按专辑聚合决策；
- 没有从复核结果学习（复核/抽检结果没有形成可用的分源训练信号）；
- 没有影子模式/漂移监控，规则改动无法评估。

所以「自动智能」目前应表述为「自动建议 + 人工确认」，而不是「无人值守自动刮削」。

---

## 6. 与同类工具对比

| 能力 | Picard | beets | Lidarr | SongKong | 本项目 |
|---|---|---|---|---|---|
| 聚类（散文件分组） | ✅ Cluster | 靠目录结构 | ✅ | ✅ | ❌ |
| 识别信号 | 标签 + AcoustID + MB | 标签 + MB（chroma 可选） | 标签 + MB + 指纹兜底 | 标签 + AcoustID + 目录 + Albunack | AcoustID + MB + 中文文本源 |
| 候选打分 | 三层权重 + 分档合成（identifiers 锁定/冲突封顶） | 带权 penalty / 归一化 distance | 固定常数 distance（借 beets） | 用户偏好 + 组级一致性 | 单层加权和 / 3 特征 |
| margin | ✅ `find_best_match_with_margin` | ✅ `rec_gap_thresh` | 固定阈值 | 不暴露阈值 | ✅ 手动匹配 + 文本源兜底；写入门控没有 |
| 曲目对齐 | MBID 快路径 + 相似度阈值 | Jonker-Volgenant 全局最优 | 全局 spec | 组级全一致 | 匈牙利已实现但**未接线** |
| 版本/feat. 降权 | 结构化相似度 | `SD_PATTERNS` 比例降权 | distance 权重 | 组级一致 | ❌ |
| VA/多碟 | 有专门规则 | VA 跳过 artist；多碟 mediums | 有 | 有 | ❌ |
| 指纹策略 | Scan 可选 | chroma 插件（候选来源） | 条件触发 | 核心 | 全量先算，命中即用 |
| 无人值守 | 否 | `-q` 保守跳过 | 严格 spec 后导入 | 组级全一致才写 | 实际 L1 补空 + 人工 |
| 预览/回退 | 双栏 + 颜色 | `pretend` / `-W` | manual import 旁路 | Preview → Apply + undo | 版本链 + 回退（强） |
| 评估 | 场景 + 颜色 | 单测/集成 | 固定 spec | 报告 | 21 张自证，CI tag-only |

**最值得借鉴的 5 件事**：

1. **分档合成而不是加权平均**（Picard）：强标识符（barcode/catno/ISRC/MBID）命中就锁定，强冲突就封顶，别让标题相似度翻盘。本项目连 barcode/catno/ISRC 都没进打分。
2. **结构化版本/feat. 降权**（beets `SD_PATTERNS`）：`(Remastered)` 按 30% 计、`feat.` 按 10% 计，而不是二值丢弃或只给子串 0.85。比换相似度算法便宜得多。
3. **margin 进写入判定**（Picard/beets）：现在 margin 只活在手动匹配；写入门控应要求「分数够 + 分差够」，覆盖场景比补空更严。
4. **最差一首独立阈值 + 全局对齐**（Lidarr/beets）：整张平均分掩盖单首错配；对齐必须全局最优，不能贪心。
5. **组级全一致才写 + Preview**（SongKong）：对无人值守档，宁可整组不动，也不要半对半错；这与本项目的「可回退」天然契合。

**不要照抄的**：Picard 的权重数值、beets 的 distance 绝对值（分母随 penalty 项数变化，不可跨候选比较）、Lidarr 的固定 spec 常数——量纲不同，必须用自己的 golden set 重标定。

---

## 7. 改进路线

### P0（1 周内，修正确性与度量；不改产品语义）

| # | 动作 | 位置 | 验收 |
|---|---|---|---|
| 1 | 主打分链路接 t2s：`similarity` 先走 `search::normalized`，或 `opt_sim` 调 `text_similarity`；`Some("")` 视为缺值 | `score.rs:102-164` | 新增 `score()` 级测试：海風與火/海风与火 = 1.0；空串走中性 0.5；87+ 测试全绿 |
| 2 | 统一归一化：`score::normalize` / `search::normalized` / `textsearch::normalize` / `fuse::norm` / `same_artist` 共用一份（含全角 + t2s） | `mt-core::search` | 同一字符串在四条链路结果一致；补表驱动测试 |
| 3 | AcoustID miss 也走文本兜底：把 `noop` 拆成 `noop_fp_miss`，复用现有 MB 文本→QQ→网易云链；对无标签/低标签曲目限量+冷却 | `routes/scrape.rs:1082-1136`、`lib.rs:1277-1284` | 指纹 miss 的曲目能产出文本建议；文本源不被打爆（限速/冷却测试） |
| 4 | 评估门禁进 PR/主干：`ci.yml` 加 `pull_request` / `push branches`；gate 增加 precision、字段 F1、Wilson；holdout 必须评估 | `ci.yml:12-21`、`mt-eval/src/eval.rs` | PR 能看到 eval 结果；holdout 有指标；不再只有「21 条全绿」 |
| 5 | 修恢复闭环：补 `POST /api/automation/manual-check`、`force-suspend` 路由；Probation 只允许补空（或明确限流） | `routes/mod.rs:127-133`、`automation.rs:246-260`、`policy.rs:202-226` | 默认配置下熔断后能从界面恢复；Probation ≠ Auto 有测试 |
| 6 | 分源/分档精度：`precision_stat` 增 `source`/`band`/`file_kind`（或从 `audit_sample.origin` 解析），`state_after` 按 band 算 Wilson | `automation.rs:171-243` | 能回答「网易云 0.90–0.95 档精度多少」；熔断可按档触发 |
| 7 | 队列全局排序 + 真实分页：SQL 按 risk/score 排或先取全量键再排序；前端用 offset；`ambiguous` 真正传入 `review_risk` | `routes/scrape.rs:506-601`、`QueueBar.tsx` | 待确认 1000 条时，风险最高的 100 条一定可见；P0–P3 与 risk 数值一致 |
| 8 | 把 `top2_margin` 写进 payload/decision_json；文本源候选保留 top2；写入侧对覆盖场景要求 margin ≥0.10 | `routes/scrape.rs`、`patches.rs:359-375` | 决策审计能回答「当时只赢多少」；覆盖写入不会被 0.01 分差蒙混 |

### P1（1–2 周，提升覆盖与字段级精度）

1. **版本标记维度**：提取 `{live, remaster, deluxe, acoustic, demo, instrumental, karaoke, cover, mono/stereo, edit, extended}`，两侧集合比较（一致 1.0 / 一侧空 0.5 / 不等 0.1），权重 0.06，从 title 扣。改 `score.rs`、`Weights`、UI breakdown，加 30 条回归。
2. **时长分级 + 软否决**：≤2s 1.0 / ≤5s 0.95 / ≤10s 0.8 / ≤20s 0.5 / ≤30s 0.2 / >30s 0；两侧都已知且 Δ>45s 时总分 ×0.5；`align` 的硬约束放宽到 20s。
3. **艺术家集合匹配**：拆 `; / 、 , & feat. with vs.` token，Jaccard + 主 token 相等取 max；VA/群星降到 0.3；`same_artist` 改为「任一成员匹配」，产出侧保留合作歌手列表或至少不覆盖。
4. **按字段置信度**：proposal 增加 `field_confidence`；写入侧逐字段比门槛（title/artist ≥0.92、album/year ≥0.88、track_no ≥0.85、genre ≥0.75、lyrics ≥0.98，可配）。
5. **多源融合接线**：把 `fuse.rs` 用到 `propose_one_core` 的合并处；同值 ≥2 源 +0.05（封顶 0.95）；冲突强制 Review；`decision_json.signals` 记录 `source_agree:2/3`。注意先把 `fuse::norm` 换成统一归一化。
6. **专辑级接入（有条件）**：只对「有专辑目录结构 / 多首同 album / 有 track_no」的库启用 `align + score_album + decide`；平铺库继续逐曲。先影子运行，不直接写。
7. **本地 NFO / mt.json 进召回**：最高可信源，先补空字段；与源建议冲突时以 NFO 为准（或至少进 alternatives）。
8. **源健康与限流**：iTunes/Discogs/CAA 改进程级共享 rate/cache；iTunes 按 20/min；MB 两把锁合并；`/api/sources/providers` 返回真实 `enabled`/`unavailable_reason`；源开关真正控制自动刮削。
9. **query 变体进自动链路**：`infer::hypotheses` 接到 `qqsource::maybe_with`（最多 2–4 个，命中即停）；标题/艺术家/专辑三路查询；拼音/罗马字作为额外候选通道，不替代原名。
10. **复核队列按专辑聚合**：用 `locks::album_key` 聚合，一次展示「这张专辑 12 首、9 条建议、最高 P1」；接受即批量逐首 `accept_proposal`。

### P2（1–2 个月，评估体系与高级能力）

1. **golden set 到 300 张**，按证据强度/结构/字符集/脏数据四维分层；每层 ≥20 条 review/none；把本报告的 8 类硬例（简繁、Live、feat、VA、多碟、假名、空标签、缺时长）固化成用例。
2. **候选级 golden + replay**：`tests/golden/v0.1/*.json` 是正确形态（local_tracks + candidates + expected_release_id），让 mt-eval 消费它，禁止从答案合成候选；录制真实 scrape 响应为夹具，跑 `propose_one_core` 的决策。
3. **影子模式**：新规则先对已入库 N 千条重算，只记录分歧，输出「将改变 X 条、其中 Y 条现行是错的」，人工抽看后再启用。
4. **概率校准**：按源/字段/置信段统计实际正确率，把原始分映射到校准后的 precision；不同源的 0.9 不再直接比较。
5. **漂移监控**：7 日滚动 Wilson、ambiguous 率、指纹命中率、人工改判率、源错误率；跌 5pp 只报警，不自动降级（避免与熔断叠加抖动）。
6. **离线主动学习**：导出 `audit_sample + judge + decision_json` 作为标注集；只允许改离线常量（`Weights`、`review_risk` 系数），改完必须过 golden gate；不做在线学习。
7. **古典/VA/多碟专项**：composer/performer 多角色、album_artist、disc_no、track_total；这些是当前字段模型的结构性缺口，不是调阈值能解决的。

### 不建议做

- **L4 无人值守全覆盖**：与「每个自动动作可解释、可复核、可回退」的设计目标冲突；现有 L1 补空 + 人工确认是合理的。
- **在线学习/按用户行为实时改阈值**：不可解释、易被污染；只做离线。
- **为了覆盖率继续加中文源**：QQ/网易云已接入且不稳定；Deezer 中文实测 0 条；优先把现有源的 miss 兜底和融合做好。
- **全库强制指纹**：7 万首约 9 小时；现有「有真实标签优先」策略合理，指纹应作为候选来源而非唯一裁决。

---

## 8. 建议的验收指标

| 指标 | 口径 | 目标 | 门禁 |
|---|---|---|---|
| Auto precision | 自动写入（Policy）字段级正确率，按字段加权 | ≥99% | Wilson 下界，降 0.5% 阻断 |
| Coverage | 有建议且被接受/可匹配文件 | ≥60% | 降 3% 需说明 |
| Album exact | 整张 release + 曲目对齐完全正确 | ≥95% | 降 1% 阻断 |
| Field F1 | title/artist/album/track 各自 F1 | 监控 | 报告列出 |
| Review hit rate | 复核中确有错误比例 | 40–90% | 越界告警 |
| Match latency p95 | 单张/单曲匹配 | <800ms（在线）/ 可接受队列吞吐 | +20% 告警 |
| Shadow disagreement | 新规则将改变条数 / 其中现行错误数 | 人工抽看 | 上线前必须 |

分层维度：证据强度（MBID/barcode/指纹/仅标签/仅文件名）× 结构（单碟/多碟/VA/现场/精选）× 字符集（拉丁/CJK/混排）× 脏数据（无标签/错标签/缺轨/多文件/时长错）。**不要只报一个全局数字。**

---

## 附录 A：复现命令

```powershell
cargo test -p mt-core --locked
cargo test -p mt-eval --locked
cargo run -p mt-eval -- --set tests/golden/v1 --out target/eval gate
cargo run -p mt-eval -- --set tests/golden/v1 --out target/eval report
cargo run -p mt-eval -- --set tests/golden/v1 --out target/eval scan
```

说明：`mt-eval` 不依赖 sqlite；`mt-server`/`mt-db` 的测试按 AGENTS.md 走 `scripts/ctest.ps1`（本次未跑）。外部调研见 [matching-rules-survey.md](matching-rules-survey.md)。

## 附录 B：关键文件索引

| 主题 | 文件 |
|---|---|
| 七维打分 / 归一化 / 相似度 | `crates/mt-core/src/score.rs` |
| 搜索键 / 简繁 / 拼音 | `crates/mt-core/src/search.rs` |
| 文件名推断 | `crates/mt-core/src/infer.rs`、`crates/mt-core/src/nametag.rs` |
| 专辑级候选 / 决策 | `crates/mt-core/src/candidates.rs` |
| 匈牙利对齐 | `crates/mt-core/src/align.rs` |
| 手动匹配 / margin / 风险分 | `crates/mt-server/src/matcher.rs` |
| 自动刮削编排 | `crates/mt-server/src/routes/scrape.rs` |
| AcoustID | `crates/mt-server/src/acoustid.rs` |
| MB 录音 / 建议生成 | `crates/mt-server/src/musicbrainz.rs` |
| MB 文本兜底 | `crates/mt-server/src/textsource.rs` |
| QQ/网易云兜底 | `crates/mt-server/src/qqsource.rs` |
| 文本源打分 | `crates/mt-sources/src/textsearch.rs` |
| 专辑级第二意见 / 封面 | `crates/mt-server/src/albumsource.rs`、`discogssource.rs`、`coversource.rs` |
| 自动化策略 / 分级 | `crates/mt-server/src/policy.rs`、`patches.rs` |
| 抽检 / 熔断 | `crates/mt-server/src/automation.rs`、`crates/mt-core/src/quality.rs` |
| 评估 | `crates/mt-eval/src/eval.rs`、`tests/golden/v1/` |
| 多源融合（未接线） | `crates/mt-server/src/fuse.rs` |
| 本地 sidecar | `crates/mt-sources/src/nfo.rs` |

---

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.1 | 2026-11-27 | 首版：代码审计 + 本机评估 + 同类工具调研 |
