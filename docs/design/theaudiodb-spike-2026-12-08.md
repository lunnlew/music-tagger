# TheAudioDB 只读 spike（#785 / 父单 #51）

状态：done（2026-12-08，只读试跑，未改任何生产刮削链路、未写 NAS）

## 一句话

**建议「暂不接入」。** 50 首固定样本上，TheAudioDB 只带来 **1 条**新增正确候选 —— 而那一条是 MusicBrainz 当场返回 503 造成的噪声
（同一首再跑一次 MusicBrainz 就命中了），不是它的能力。真正关键的是**华语**：它的 top1 正确率只有 **5/25（20%）**，
恰好是现有源缺的那块它补不上；国际曲目现有两源已经 25/25 覆盖，它零增量。
它连「封面源」这个退路也基本不成立：命中的 29 条里只有 **12 条**带封面，华语 5 条里 **0 条**有封面。

## 样本怎么挑（口径可复现）

50 首**人工选定**的固定样本，落在 `docs/design/theaudiodb-spike/sample.json`，两轴分层：

| 层 | 首数 | 轴 1（语言） | 轴 2（知名度） |
|---|---|---|---|
| `intl/common` | 12 | 国际 | 常见（榜上有名） |
| `intl/obscure` | 13 | 国际 | 冷门（独立 / 世界音乐 / 冷门年代） |
| `zh/common` | 13 | 华语 | 常见（周杰伦 / 陈奕迅 / 张学友…） |
| `zh/obscure` | 12 | 华语 | 冷门（陈粒 / 万能青年旅店 / 落日飞车…） |

第三个维度（**有 / 无专辑结构**）不单独抽样，而是作为每首的**属性**记录：46 首有专辑、4 首只有单曲发行
（`Despacito`、`消愁`、`光年之外`、`云烟成雨`）。理由：TheAudioDB 是**专辑中心**的数据源；
「单曲」样本只有 4 首是本口径的已知偏差，写进下面「局限」。

真值 = 每首曲目的公认元数据（artist / title / album），人工给定、随样本文件一起入库，
别人照着文件就能重跑出同样的判定。

## 量了什么、怎么判的

对每首曲目**只用 artist + title 文本检索**，三个源各取**第 1 条结果**（top1）：

| 源 | 端点 | 与产品的关系 |
|---|---|---|
| TheAudioDB | `searchtrack.php?s=<artist>&t=<title>`（官方免费 test key） | 待评估的新源 |
| MusicBrainz | `recording?query=recording:"…" AND artist:"…"` | 产品**已接入** |
| iTunes | `search?term=<artist title>&entity=song` | 产品**已接入**（产品侧走 album 检索，见「局限」） |

- top1「正确」= 标题相似 ≥0.6 **且** 艺术家对得上（繁→简归一后比较；繁简映射从仓库自带
  `web/src/i18n/dict.zh-hant.ts` 反推，不引第三方依赖）。
- **不比较各源的原始分数**（#51 硬要求）：只用「对 / 错」布尔值。
- 三类数量（#51 验收 2）：新增正确候选 = TheAudioDB top1 正确而现行两源都拿不出正确 top1；
  新增错误候选 = TheAudioDB 有结果但 top1 错、而现行源本来是对的；无变化 = 其余。

## 结果 1：三类数量（验收 2）

| 类别 | 条数 | 说明 |
|---|---|---|
| 新增正确候选 | **1** | 毛不易《消愁》：该次 MusicBrainz 返回 HTTP 503（见「结果 4」），属**噪声**而非能力缺口 |
| 新增错误候选 | **0** | TheAudioDB 有返回时 top1 从没错过（29/29 全对） |
| 无变化 | **49** | 见下面四类互斥分解 |

「无变化」的分解（互斥，合计 49）：

| 细分 | 条数 |
|---|---|
| 两源至少一个 top1 对，TheAudioDB 也对（只是"再对一遍"） | 28 |
| TheAudioDB 没结果，基线至少一个对 | 17 |
| 两源都错，TheAudioDB 也没结果 | 4 |

## 结果 2：分源 top1 正确率（分层）

| 层 | n | TheAudioDB | MusicBrainz | iTunes | 基线（MB 或 iTunes） |
|---|---|---|---|---|---|
| intl/common | 12 | **12** | 12 | 11 | 12 |
| intl/obscure | 13 | **12** | 10 | 13 | 13 |
| zh/common | 13 | **3** | 10 | 0 | 10 |
| zh/obscure | 12 | **2** | 10 | 0 | 10 |
| **合计** | **50** | **29（58%）** | **42（84%）** | **24（48%）** | **45（90%）** |

按语言看：

| 语言 | n | TheAudioDB 对 | TheAudioDB 有结果 | MusicBrainz 对 | iTunes 对 | 基线对 |
|---|---|---|---|---|---|---|
| intl | 25 | 24（96%） | 24 | 22 | 24 | **25（100%）** |
| zh | 25 | **5（20%）** | 5 | 20 | 0 | 20（80%） |

另一条值得记的风险（错误候选源）：**iTunes 在华语 25 首上"有结果但 top1 全错"**（翻唱 / 伴奏 / 同名曲），
它就是"错误候选源"。相比之下 TheAudioDB 是"沉默源"：没结果就干脆没有，**从不产生错误候选（0/29）**。

> 注：MusicBrainz 的 22/25 是因为本次跑动期间它返回了 5 次 HTTP 503（见「结果 4」），
> 那几首被记成 miss。这不是能力差距，而是**跑动噪声**——详见「结果 5：可复现性」。

## 结果 3：字段完整度（top1 正确的条目里）

| 源 | 匹配条数 | 专辑名 | 年份 | 封面 | 时长 |
|---|---|---|---|---|---|
| TheAudioDB | 29 | 29 | **0** | **12** | 29 |
| MusicBrainz | 42 | 42 | 29 | 0（需另查 CAA） | 38 |
| iTunes | 24 | 24 | 24 | 24 | 24 |

- TheAudioDB 的 `searchtrack` **不返回发行年份**（`intYearReleased` 为空）；要年份得再发一次 `lookup.php`，
  等于**请求数翻倍**——这是"字段对齐成本"里最实的一项。
- **封面的真实覆盖很低**：命中 29 条里只有 12 条有图（`strTrackThumb`/`strAlbumThumb` 至少一个非空），
  **华语命中 5 条里 0 条有封面**。所以「退一步只拿它当封面源」在这份样本上也站不住。

## 结果 4：接口现状（延迟 / 限流 / 稳定性）

| 源 | p50 | p95 | max | 错误 | 限流 |
|---|---|---|---|---|---|
| TheAudioDB | 867 ms | 1659 ms | 1933 ms | **0** | 官方免费档 30 次/分钟（本次按 2.1s 间隔） |
| MusicBrainz | 233 ms | 1548 ms | 2823 ms | **5 次 HTTP 503**（重试 3 次仍失败） | 1 次/秒 |
| iTunes | 380 ms | 699 ms | 753 ms | 0 | 约 20 次/分钟 |

延迟是**限流间隔下**测得的，不是裸并发延迟。MusicBrainz 的 5 次 503 是偶发过载，
说明产品侧的重试 + 全局限流不能省。

## 结果 5：可复现性（必读）

同一份样本、同一份脚本**连跑两次**，有 **11 首**的三态变化，全部来自 MusicBrainz 那几次 503：

- 合计碰巧都一样（两次都是 MB 42 对 / TheAudioDB 29 对 / iTunes 24 对），
  但**分层单元格不会一样**（本次 intl/obscure 的 MB 是 10，上一跑是 13）；
- 因此「新增正确候选 1 / 新增错误候选 0」的读法应当是：**在本样本里，TheAudioDB 没有可归因于它自己的能力增量**，
  那 1 条落在 MusicBrainz 503 的那几首里，换一次跑就不出现。

本报告所有数字都来自**提交在仓库里的那一份逐首结果**（`docs/design/theaudiodb-spike/result.json`，
就是 `spike.mjs` 的原始输出：每首带 `status/ms/cand/class`），可以逐行复算；
不是"某一次跑完凭印象抄下来的表"。

## 结论与建议

**结论：暂不接入**（对应 #51 三个选项里的「暂不接入」，维持 `docs/design/multi-source-integration.md` 的 M3 可选口径）。

三条依据：

1. **国际曲目零增量**（本样本内）：基线 25/25 已经全覆盖，TheAudioDB 只是"再对一遍"；
2. **华语覆盖 20%（5/25）**：缺口就在华语，它补不上——而这正是产品的主要用户群；
3. **封面这条退路也不成立**：命中条目里只有 12/29 有封面、华语 5/5 全无封面；
   而封面已有免 key 的 CAA / Deezer / iTunes 三源（设计文档 M2 口径），再接一个
   "还要为年份多发一次请求"的源不划算。

如果以后仍想评估「只把 TheAudioDB 当封面源」，那需要**另开一单**专门量华语封面覆盖率，
不要拿本报告的数字当那个结论。

## 局限（别把结论用超范围）

1. **样本是人工精选的固定样本**，不是从真实库随机抽的：热门偏多（intl/common 12 首全命中），
   「冷门」按知名度主观分层 ⇒ 真实库里长尾中文曲目的 TheAudioDB 覆盖率只会**更低**，不会更高。
2. 真值是公认元数据，**不含同名不同版**（Live / Remix / 翻唱 / 伴奏）这类歧义。
3. iTunes 这一列用 `entity=song`（产品侧 `crates/mt-sources/src/itunes.rs` 用的是 `entity=album`），
   只为三源做曲目级同口径比较。**「iTunes 华语 top1 全错」不能当成产品缺陷**。
4. 只测**文本检索 top1**，没测 AcoustID 指纹路径，也没测候选多样性（只取第 1 条）。
5. 有/无专辑结构这一轴只有 4 首单曲，**样本不足以支持"单曲场景"的结论**。
6. **跑动噪声**：MusicBrainz 偶发 503 会让个别曲目的三态在两次跑之间翻转（本次 11 首），
   分层单元格因此不可跨跑直接比较；跨跑可比的只有"TheAudioDB 相对基线的方向"。
7. 按 #51 要求**没有比较跨源原始分数**；本报告只给"对 / 错"。

## 复现

```powershell
# 只读，不碰产品数据库 / NAS；TheAudioDB 用官方免费 test key（123）
node docs/design/theaudiodb-spike/spike.mjs target/theaudiodb-spike.out.json
# 报告用的那一份原始逐首结果：docs/design/theaudiodb-spike/result.json
```

## 技术附录（给复核用）

- 样本：`docs/design/theaudiodb-spike/sample.json`（50 条，字段 `lang/pop/artist/title/album`）。
- 脚本：`docs/design/theaudiodb-spike/spike.mjs`（`node --check` 通过；只用 `fetch`，无第三方依赖）。
- 原始结果：`docs/design/theaudiodb-spike/result.json` —— **脚本自身的完整输出**（`verdicts` / `top1Correct` /
  `anyHit` / `byStratum` / `fieldCompletenessOnMatched` / `latencyMs` / `errors` / 逐首 `rows`，
  每行含 `tadb|mb|itunes` 的 `status/ms/err/any/cand/correct` 与 `class`），本报告的每张表都能从它复算。
- 繁简归一：`web/src/i18n/dict.zh-hant.ts` 反推 trad→simp 字符映射（脚本里按 `docs/design/theaudiodb-spike/` 深度找 `../../../web/...`），
  避免「周杰倫 vs 周杰伦」被误判为错。
- 匹配阈值：标题 Dice 相似度 ≥0.6（含子串按长度比），艺术家整体相似 ≥0.5 或拆段（`feat.`/`&`/`、`）包含匹配。
- 封面判定：`strTrackThumb` 或 `strAlbumThumb` 非空才算"有封面"（`false` 与 `null` 一样算缺）。
- 限流实现：TheAudioDB 2.1s / MusicBrainz 1.1s / iTunes 1.5s 间隔；HTTP 5xx 重试 3 次（1.1s / 2.5s 退避）。
- 与产品源码的一致性：iTunes 的 UA 与"不加 `country=CN`"跟 `crates/mt-sources/src/itunes.rs` 第 4–6 行注释一致；
  差异（`entity=song` vs `entity=album`）已在「局限 3」写明。
