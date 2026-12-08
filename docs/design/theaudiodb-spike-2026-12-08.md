# TheAudioDB 只读 spike（#785 / 父单 #51）

状态：done（2026-12-08，只读试跑，未改任何生产刮削链路、未写 NAS）

## 一句话

**建议「暂不接入」。** 50 首固定样本上，TheAudioDB 只带来 **1 条**新增正确候选（而且那次是 MusicBrainz 偶发 503），
对**华语**曲目的 top1 正确率只有 **20%** —— 恰好是现有源真正缺的那块它补不上；国际曲目现有两源已经 25/25 覆盖，
它没有增量。它的唯一优势是**专辑封面**（29/29 命中条目都有），但华语封面同样只有 5/25。

## 样本怎么挑（口径可复现）

50 首**人工选定**的固定样本，落在 `docs/design/theaudiodb-spike/sample.json`，两轴分层：

| 层 | 首数 | 轴 1（语言） | 轴 2（知名度） |
|---|---|---|---|
| `intl/common` | 12 | 国际 | 常见（榜上有名） |
| `intl/obscure` | 13 | 国际 | 冷门（独立 / 世界音乐 / 冷门年代） |
| `zh/common` | 13 | 华语 | 常见（周杰伦 / 陈奕迅 / 张学友…） |
| `zh/obscure` | 12 | 华语 | 冷门（陈粒 / 万能青年旅店 / 落日飞车…） |

第三个维度（**有 / 无专辑结构**）不单独抽样，而是作为每首的**属性**记录：46 首有专辑、4 首只有单曲发行
（`Despacito`、`消愁`、`光年之外`、`云烟成雨`）。这样做的理由：TheAudioDB 是**专辑中心**的数据源，
「单曲」样本太少是本次口径的已知偏差，写进下面的「局限」。

真值 = 每首曲目的公认元数据（artist / title / album），人工给定，随样本文件一起提交，
别人照着文件就能重跑出同样的数字。

## 量了什么、怎么判的

对每首曲目**只用 artist + title 文本检索**，三个源各取**第 1 条结果**（top1）当该源的结论：

| 源 | 端点 | 与产品的关系 |
|---|---|---|
| TheAudioDB | `searchtrack.php?s=<artist>&t=<title>`（免费 test key） | 待评估的新源 |
| MusicBrainz | `recording?query=recording:"…" AND artist:"…"` | 产品**已接入** |
| iTunes | `search?term=<artist title>&entity=song` | 产品**已接入**（产品侧走 album 检索，见「局限」） |

- top1「正确」= 标题相似 ≥0.6 **且** 艺术家对得上（繁→简归一后比较，繁简映射取自仓库自带
  `web/src/i18n/dict.zh-hant.ts`，不额外引依赖）。
- **不比较各源的原始分数**（#51 硬要求）：只用「对 / 错」布尔值。
- 三类数量（#51 验收 2）：
  - **新增正确候选** = TheAudioDB top1 正确，而现行两源都拿不出正确 top1；
  - **新增错误候选** = TheAudioDB 有结果但 top1 不正确，而现行源本来是对的；
  - **无变化** = 其余（再细分「两源都对」/「两源都错」）。

## 结果 1：三类数量（验收 2）

| 类别 | 条数 | 说明 |
|---|---|---|
| 新增正确候选 | **1** | 郭顶《水星记》：该次 MusicBrainz 返回 HTTP 503，iTunes top1 错 —— 属**偶发**而非能力缺口 |
| 新增错误候选 | **0** | TheAudioDB 有返回时 top1 从没错过（29/29 全对），这条风险为 0 |
| 无变化 | **49** | 其中两源都对 28 首、两源都错 6 首（这 6 首 TheAudioDB 也没有结果） |

## 结果 2：分源 top1 正确率（分层）

| 层 | n | TheAudioDB | MusicBrainz | iTunes | 基线（MB 或 iTunes 对） |
|---|---|---|---|---|---|
| intl/common | 12 | **12** | 12 | 12 | 12 |
| intl/obscure | 13 | **12** | 13 | 12 | 13 |
| zh/common | 13 | **3** | 9 | 0 | 9 |
| zh/obscure | 12 | **2** | 9 | 0 | 9 |
| **合计** | **50** | **29（58%）** | **42（84%）** | **24（48%）** | **43（86%）** |

按语言看更清楚：

- **国际 25 首**：TheAudioDB 24/25（96%）—— 但基线也是 25/25，**没有增量**；
- **华语 25 首**：TheAudioDB **5/25（20%）** —— 缺的正是这块。

另一条值得记的风险：**iTunes 在华语上 25 首全部"有结果但 top1 错"**（翻唱 / 伴奏 / 同名曲），
即它是「错误候选源」。相比之下 TheAudioDB 是「沉默源」（没结果就干脆没有），不产生错误候选。

## 结果 3：字段完整度（top1 正确的条目里）

| 字段 | TheAudioDB（29 条） | MusicBrainz（42 条） | iTunes（24 条） |
|---|---|---|---|
| 专辑名 | 29 | 40 | 24 |
| 年份 | **0** | 29 | 24 |
| 封面 | 29 | 0（需另查 CAA） | 24 |
| 时长 | 29 | 39 | 24 |

TheAudioDB 的 `searchtrack` **不返回发行年份**（`intYearReleased` 为空）；要年份得再发一次 `lookup.php`，
等于**请求数翻倍**。这是「字段对齐成本」里最实的一项。

## 结果 4：接口现状（延迟 / 限流 / 稳定性）

| 源 | p50 | p95 | 错误 | 限流 |
|---|---|---|---|---|
| TheAudioDB | 853 ms | 2047 ms | 0 | 官方免费档 30 次/分钟（本 spike 按 2.1s 间隔） |
| MusicBrainz | 280 ms | 1245 ms | **5 次 HTTP 503**（重试 3 次仍失败） | 1 次/秒 |
| iTunes | 461 ms | 700 ms | 0 | 约 20 次/分钟 |

注：延迟是**限流间隔下**测得的，不是裸并发延迟。MusicBrainz 的 5 次 503 是**偶发过载**，
说明产品侧的重试 + 全局限流不能省。

## 结论与建议

**结论：暂不接入**（对应 #51 的三个选项里的「暂不接入」，维持设计文档 M3 可选的口径）。

三条依据：

1. **国际曲目零增量**：基线已经 25/25，TheAudioDB 只是"再对一遍"；
2. **华语覆盖 20%**：缺口就在华语，它补不上——而这正是产品的主要用户群；
3. **唯一真增量是封面**（29/29 命中都有图），但**华语封面只有 5/25**，且封面已有免 key 的
   CAA / Deezer / iTunes 三源（设计文档 M2 口径），再接一个需要另配 key + 双倍请求取年份的源不划算。

如果以后还想评估「只把 TheAudioDB 当封面源」，那需要**另开一单**，专门量华语封面覆盖率，
不要拿本报告的数字当那个结论。

## 局限（必读，别把结论用超范围）

1. **样本是人工精选的**，不是从真实库抽的：热门偏多（intl/common 12 首全命中），
   「冷门」是按知名度主观分层的。真实库里长尾中文曲目的 TheAudioDB 覆盖率只会**更低**，不会更高。
2. 真值是公认元数据，**不含同名不同版**（Live / Remix / 翻唱 / 伴奏）这类歧义；这类曲目上
   三源的 top1 都可能"看着对、其实错"。
3. iTunes 这一列用的是 `entity=song`（产品侧 `crates/mt-sources/src/itunes.rs` 用的是 `entity=album`），
   只是为了三源做曲目级同口径比较。**「iTunes 华语 top1 全错」不能当成产品缺陷**。
4. 只测了**文本检索 top1**，没测 AcoustID 指纹路径，也没测候选多样性（只取第 1 条）。
5. 有/无专辑结构这一轴只有 4 首单曲，**样本不足以支持"单曲场景"的结论**。
6. 按 #51 要求**没有比较跨源原始分数**；本报告只给"对 / 错"。

## 复现

```powershell
# 只读，不碰产品数据库 / NAS；TheAudioDB 用官方免费 test key
node docs/design/theaudiodb-spike/spike.mjs target/theaudiodb-spike.out.json
# 原始逐首结果（本报告用的那一份）：
#   docs/design/theaudiodb-spike/result.json
```

## 技术附录（给复核用）

- 样本：`docs/design/theaudiodb-spike/sample.json`（50 条，字段 `lang/pop/artist/title/album`）。
- 脚本：`docs/design/theaudiodb-spike/spike.mjs`（`node --check` 通过；只用 `fetch`，无第三方依赖）。
- 原始结果：`docs/design/theaudiodb-spike/result.json`（每首一行：`lang,pop,artist,title,album,tadb,mb,itunes,class`，
  `ok/wrong/miss` 三态；与上面的汇总表同源）。
- 繁简归一：`web/src/i18n/dict.zh-hant.ts` 反推字符映射（trad→simp），避免「周杰倫 vs 周杰伦」被误判为错。
- 匹配阈值：标题 Dice 相似度 ≥0.6（含子串按长度比），艺术家整体相似 ≥0.5 或拆段（`feat.`/`&`/`、`）包含匹配。
- 限流实现：TheAudioDB 2.1s / MusicBrainz 1.1s / iTunes 1.5s 间隔；HTTP 5xx 重试 3 次（1.1s / 2.5s 退避）。
- 与产品源码的一致性：iTunes 的 UA 与"不加 `country=CN`"跟 `crates/mt-sources/src/itunes.rs` 的第 4–6 行注释一致；
  差异（`entity=song` vs `entity=album`）已在「局限 3」写明。
