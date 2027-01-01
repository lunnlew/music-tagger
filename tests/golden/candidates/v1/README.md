# 候选级 golden v1（#8 切片A / 切片B / 批次2 / 批次3 / 批次4 / 批次5）

> 状态：2026-12-02 共 61 张（首批 10 + 批次2 14 + 批次3 13 + 批次4 9 + 批次5 15）。父 issue #8「候选级 golden + replay + CI 门禁」
> 的窄切片 A；切片 B（本目录 README 的「人读报告 + 门禁入口」「字段级 F1」两节）补上门禁 CLI 入口、
> 人读报告与字段级 F1；批次 2 把每个硬例补到 2–3 张真正不同的专辑（并加交叉类：多碟+合辑、
> 现场+合作歌手、空标签+缺时长/缺轨号、罗马字 vs 汉字）；批次 3 把规模推到 37 张；批次 4 再补
> 9 张「此前样本薄」的真实形态；批次 5 把规模推到 **61 张**（≥60 的验收线），15 张新夹具每张只
> 钉一个具体打分分支（见「批次 5」表），现在分布是
> **`script_variant` 5 / `short_cjk` 5 / `live_remaster` 10 / `feat_collab` 8 / `va_compilation` 5 /
> `multi_disc` 8 / `japanese` 6 / `empty_tags` 5；扩展类 `wrong_year_duplicate` 5 /
> `no_plausible_candidate` 4**（每条都在 `note` 里写明测哪种真实差异；批次 3 的 13 张里有 1 张是
> 评审 round 2 的 F-3 对照夹具，round 3 又删掉 1 张重复覆盖的 0.7 分支夹具）。
> 与 `tests/golden/v1/` 的分工：v1 测「答案候选自己的分够不够」；本目录测**真实候选
> 列表**——候选来自多源，差异是真实世界的（艺人写法、Live/Remaster、错年份、部分曲目），
> **禁止从答案合成候选**。

## 为什么单独一套

`mt-eval::eval::candidates_for(album)` 用 `expected.release` 反推候选（decoy 也是答案变换）。
这能测打分尺度，但测不到「候选生成/取舍」本身错了：真实链路里正确 release 可能输给
同名的 Live/Remaster 版、错年份版或部分曲目源。本目录把候选**手写死**，replay 只跑
`mt_core::score_album` + `mt_core::decide` 这条真实识别路径。

## 文件与字段

> **引用约定（评审 L1 订正，H-1/M-1 再订正）**：夹具 `id` 统一用 `cand-*`（同时是 holdout 哈希
> 输入）；候选 `release_id` 用 `mb-*` / `netease-*` / `discogs-*` / `kkbox-*` / `kugou-*` 等源前缀。
> 本文提到夹具时**首次出现写文件名（含 `.jsonl`）**，后续可用 stem（basename 去掉 `.jsonl`；`ls`/`grep -l` 按首次出现的
> 文件名即可定位）。批次 4 及以前的表只有「文件」列，批次 5 的表同时给「文件 + 夹具 id」，两者一一对应。

一行 = 一张本地专辑 + 该专辑的真实候选列表：

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 稳定 id；同时是 holdout 哈希输入（见下） |
| `hard_case` | 是 | 硬例类别，小写 `a-z0-9_`；首批要求覆盖 8 类（见下表） |
| `note` | 建议 | 人读说明：这条在测哪种真实差异 |
| `artist` / `album` / `year` | 是 | 本地专辑标签（缺 artist/album 会被校验拒绝） |
| `tracks[]` | 是 | 本地曲目；`title` 可缺省（空标签），`duration_sec` 缺省按 0（缺时长） |
| `tracks[].artist/album/year` | 否 | 逐曲覆盖；合辑用逐曲 artist，缺省回落到专辑值 |
| `candidates[]` | 是 | 真实候选；顶层字段与 `mt_core::ReleaseCandidate` 对齐 |
| `candidates[].tracks[]` | 否 | 逐曲字段可省，artist/album/year/source_trust 从候选层继承 |
| `expected.decision` | 是 | `auto` / `review` / `none` |
| `expected.release_id` | auto 必填 | 必须是 `candidates[].release_id` 之一；review 可选（优先核对项） |
| `expected.fields` | 否 | 独立字段真值（#1053）：`title` / `artist` / `album` / `track_no` / `year` 各给一个可接受值数组（字符串或整数；数组不能为空，不支持 null，缺省键等同未列该字段）。提供时字段级 F1 逐字段改用这里的真值，未列出的字段回落 `expected.release_id` 对应候选的字段值 |

`mt-eval::replay::validate_album` 会逐条检查：id/hard_case 非空且合法、本地曲目非空、
候选非空、同专辑 release_id 唯一、decision 合法、auto 必须有 release_id、expected
release 必须存在。`load_dir` 另外检查 id 全局唯一与 8 类硬例齐全。

## 覆盖（train / holdout 是稳定哈希划分，不是手工指定）

**一个 `.jsonl` 文件 = 一条夹具**：`fixture_file_order_differs_from_id_order` 断言
`夹具文件数 == 条目数`，把多条写进一个文件会让那条（以及「报告按 id 升序」的鉴别力）失效。

首批 10 张（2026-12-01）：

| 文件 | hard_case | 张数 | 当前 split | 期望 |
|---|---|---|---|---|
| `script-variant.jsonl` | `script_variant` | 1 | train | auto |
| `short-cjk.jsonl` | `short_cjk` | 1 | train | auto |
| `live-remaster.jsonl` | `live_remaster` | 1 | holdout | auto |
| `feat-collab.jsonl` | `feat_collab` | 1 | holdout | auto |
| `va-compilation.jsonl` | `va_compilation` | 1 | train | auto |
| `multi-disc.jsonl` | `multi_disc` | 1 | train | auto |
| `japanese.jsonl` | `japanese` | 1 | train | auto |
| `empty-tags.jsonl` | `empty_tags` | 1 | train | review |
| `a-wrong-year-duplicate.jsonl` | `wrong_year_duplicate`（扩展类） | 1 | holdout | review |
| `no-match.jsonl` | `no_plausible_candidate`（扩展类） | 1 | holdout | none |

批次 2 新增 14 张（2026-12-02，文件名前缀 `b-`；下表 split 由 id 哈希落在哪边决定，不是挑的）：

| 文件 | hard_case | 张数 | split | 期望 | 这一张在测什么 |
|---|---|---|---|---|---|
| `b-script-wesoc.jsonl` | `script_variant` | 1 | train | auto | 简体/繁体 + 台版 2 首 bonus + 只回 3 首 + 同歌手精选 |
| `b-script-okurzf.jsonl` | `script_variant` | 1 | train | auto | 粤语碟简繁 + 港版 bonus + 演唱会版时长整体拉长 |
| `b-short-dyeqhzkf.jsonl` | `short_cjk` | 1 | train | auto | 两字碟名 + 单字曲名（脸/飞/你/童）+ 近名演唱会 |
| `b-short-pcqsac.jsonl` | `short_cjk` | 1 | train | auto | 两字碟名 + 近名精选/KTV + 同歌手相邻年份专辑 |
| `b-live-qcjcgiaqn.jsonl` | `live_remaster` | 1 | train | auto | 原版 vs Remastered vs 现场 vs Deluxe |
| `b-live-fqxofhhcn.jsonl` | `live_remaster` | 1 | train | auto | 本地曲名已剥 Live 标记；候选一侧带 (Live) / Deluxe |
| `b-feat-zfeqwcq.jsonl` | `feat_collab` | 1 | train | auto | 顿号连接的合唱 + feat. 写法 + 独唱版 + 现场版 |
| `b-feat-raqbaeq.jsonl` | `feat_collab` | 1 | holdout | auto | 录音室对唱 vs 演唱会现场 vs 丢合作歌手（现场+feat 交叉） |
| `b-va-epcvkic-iam.jsonl` | `va_compilation` | 1 | train | auto | 电影歌集：**同曲目逐曲 credit vs 只给专辑级 Various Artists（拍平）** + 同系列 Vol.2 + 配乐版 |
| `b-multi-disc-xyeqbki.jsonl` | `multi_disc` | 1 | train | auto | 双碟音乐剧（群星逐曲歌手）：拍平 1-18 vs 单碟 Highlights vs 2004 电影版（换演员/换曲目表的另一份录音）（多碟+合辑交叉） |
| `b-japanese-zfuaqkyeqe.jsonl` | `japanese` | 1 | train | auto | 「華」vs 近形「花」+ 罗马字源 + 现场版；本地缺专辑年 |
| `b-japanese-ocikq.jsonl` | `japanese` | 1 | train | review | 本地整体罗马字、候选汉字/片假名（罗马字 vs 汉字交叉）→ 应复核 |
| `b-empty-vycqhgfmaeyfe.jsonl` | `empty_tags` | 1 | train | auto | 4 首空标签 + 1 首缺时长；台版 bonus/Remastered/部分源干扰（空标签+缺时长交叉） |
| `b-empty-xcqhzkf.jsonl` | `empty_tags` | 1 | train | review | 5 首空标签且缺轨号；两个源完全相同且可信度相同（margin=0）→ 应复核 |

批次 2 之后各类张数：`script_variant` 3、`short_cjk` 3、`live_remaster` 3、`feat_collab` 3、
`va_compilation` 2、`multi_disc` 2、`japanese` 3、`empty_tags` 3；
扩展类 `wrong_year_duplicate` 1、`no_plausible_candidate` 1。

批次 3 新增 13 张（2026-12-02，文件名前缀 `b2-`；下表 split 由 id 哈希落在哪边决定，不是挑的；
其中 1 张是评审 round 2 的 F-3 追加，round 3 又删掉 1 张重复覆盖的 0.7 分支夹具，见「承重信号与变异实证」
与「为什么删掉 0.7 分支对照夹具」）：

| 文件 | hard_case | 张数 | split | 期望 | 这一张在测什么 |
|---|---|---|---|---|---|
| `b2-va-mixed-credit.jsonl` | `va_compilation` | 1 | train | auto | 同一候选内**逐曲 credit 与专辑级 Various Artists 混排**（前 6 首有逐曲、后 2 首拍平）+ 整张拍平但可信度更高（0.90 vs 0.86）的源 → 混排正确候选仍应胜（margin 0.0651） |
| `b2-va-no-trackno.jsonl` | `va_compilation` | 1 | train | auto | 正确合辑**整张缺轨号 + 2 首缺时长**（轨号/时长维按 0.5 中性）vs 轨号时长齐全但整张拍平且少 1 首的源（margin 0.1927） |
| `b2-multi-disc-disc2-missing.jsonl` | `multi_disc` | 1 | train | auto | 拍平的正确双碟（第二碟轨号整体错位、轨号维被罚 0.9×0.10）vs **第二碟只回 4 首**的部分源（13/18）vs 单碟精选（margin 0.4949） |
| `b2-multi-disc-per-disc-split.jsonl` | `multi_disc` | 1 | holdout | auto | **按碟分开发布**的两条 release（碟名只差标点与碟号，归一化后只差 1/2 两个数字；各覆盖 8/16）vs 合为一张的拍平版 vs 2017 Remastered（14/16、年份错）（margin 0.3145） |
| `b2-wrong-year-reissue-bonus.jsonl` | `wrong_year_duplicate` | 1 | train | auto | 可信度更高的 **2004 精选再版**（只回 8 首原曲 + 2 首 bonus、年份错、专辑名不同）不能抢 1992 原版；与 `a-wrong-year-duplicate`（两源完全相同只差 1 年 → review）形成对照。**承重信号如实登记（占比＝各项对 margin 的贡献 / margin，统一口径）：缺 2 首原曲 0.1983（81.3%）、年份 0.032（13.1%）、专辑名 0.0168（6.9%）、可信度 −0.0034（−1.4%），合计 0.2437 ≈ margin 0.2438**；另一分组（缺曲项按诱饵每曲分×2/10、维度项不缩放）写作 **0.187 + 0.040 + 0.021 − 0.0042 = 0.2438**——两种分组精确求和相同，只是把同一总和拆在「2 首未匹配」与「8 对已匹配」之间。年份**不是**主要承重项（`year_sim` 单维只有 0.04 权重 < margin 0.05，单靠年份永远判不下去，见「已知缺口」）。候选 track_count 与本地同为 10 ⇒ **不依赖轨数罚分**（去掉轨数罚分的变异下判定不变） |
| `b2-no-match-skkboch-live.jsonl` | `no_plausible_candidate` | 1 | train | none | 现场 bootleg：源只回同歌手其它发行；精选里 8 首同名曲是**另一个现场版**（时长差 35 秒以上 → 同名曲对全被 10 秒硬约束挡住）；单曲源只覆盖 1/8（top 0.0916） |
| `b2-script-mixed-candidate.jsonl` | `script_variant` | 1 | train | auto | 本地繁体；**同一条候选内部繁简混排**（真实拼装源），靠曲目完整压过多 2 首 bonus 的更高可信度源（margin 0.0988） |
| `b2-short-cjk-no-trackno.jsonl` | `short_cjk` | 1 | train | auto | 单字专辑名《残》+ 单字曲名（残/瓍涣）；正确候选**整张缺轨号**；1997 现场版时长 +60 秒以上（同曲对全被硬约束挡住）；2 首部分源与 KTV 版（margin 0.2390） |
| `b2-live-close-duration.jsonl` | `live_remaster` | 1 | train | auto | 现场版时长只多 **6–9 秒（落在 10 秒硬约束内 → 真的配上 11 对）**，只能靠 (Live) 标记 + 专辑名扣分，它还比原版更可信（0.95 vs 0.90）；2014 Remastered 的专辑名也带版本标记（margin 0.1112） |
| `b2-feat-local-lost-collab.jsonl` | `feat_collab` | 1 | train | auto | **本地丢合作歌手**（本地艺人是候选的子集 → 全 credit 候选艺术家只得 0.9）。**承重信号是年份（2018 vs 2016 差 2 年 ⇒ 0 分，+0.040）/ 时长（6 秒，+0.032）/ 专辑名（(独唱版)，+0.021）**；feat_collab 艺术家维在本条里是**净负项 −0.018**。把 0.9 收紧成 0.7 ⇒ margin 0.0774 → 0.0414 ⇒ auto→review（margin 0.0774） |
| `b2-japanese-fullwidth-latin.jsonl` | `japanese` | 1 | train | auto | 本地**专辑名与 4 首曲名用全角拉丁/全角空格**（ＦＯＢＧＥ　ＳＯＦＣ / Ｂｙａｖ Ａｖ Ｏｋｊｃ / ＤＫＯＫＧＶ / Ｋｑｃ Ｑａｈｙｂ Ｉｅｈａｄ / ＸＥＶＶＡＫＱ），候选侧是半角 ⇒ **匹配必须经全角折叠才成立**（去掉折叠：0.9940 → 0.7260 ⇒ auto→review ⇒ 门禁转红）；罗马字源、现场 +75 秒版、群星精选（margin 0.2868） |
| `b2-empty-missing-album.jsonl` | `empty_tags` | 1 | train | auto | 3 首空标签 + 1 首缺时长；正确候选**缺 title 字段**（候选无 title ⇒ 逐曲 album 无从继承，专辑维整体按 0.5 中性：若按 0 分会从 0.8464 掉到 0.7764，跌破 0.80 auto 线 → 变 review）；对照 2017 Remastered（多 2 首 bonus）与 KTV 版（margin 0.1424）。它的 auto 判定也**贴着 0.80 线**（`source_trust` 权重归零且不补偿权重和 ⇒ 0.7900 ⇒ 变 review） |
| `b2-feat-candidate-extra-collaborator.jsonl` | `feat_collab` | 1 | train | auto | **候选多一位合作歌手**（《嚈皎》= 1999 衲抽蚈 & 廤芩；三人合唱版多一位諐鯋龃 ⇒ 候选艺人集合 ⊃ 本地 ⇒ 艺术家维只给 0.9）做成几乎同分的对照 ⇒ 把 0.9 改成 1.0 ⇒ margin 0.0607 → 0.0427 ⇒ auto→review（margin 0.0607） |

批次 3 之后各类张数（合计 37）：`script_variant` 4、`short_cjk` 4、`live_remaster` 4、
`japanese` 4、`empty_tags` 4、`multi_disc` 4、`va_compilation` 4（7 类各 4 = 28）、
`feat_collab` **5**、扩展类 `wrong_year_duplicate` 2、`no_plausible_candidate` 2。

批次 4 新增 9 张（2026-12-02，文件名前缀 `b3-`；下表 split 由 id 哈希落在哪边决定，不是挑的）：

| 文件 | hard_case | 张数 | split | 期望 | 这一张在测什么 |
|---|---|---|---|---|---|
| `b3-multi-disc-pfzfofqsa-disc2-missing.jsonl` | `multi_disc` | 1 | train | auto | 双碟演唱会完整 18 轨；Discogs 只回 Disc 1（9/18，且可信度更高 0.93）、KKBOX 12 首精选、网易云 2005 再版多 2 首 bonus（轨数罚 0.10，次高 0.8730）→ 正确源 0.9928（margin 0.1198）。测**缺整张碟**不能靠更高可信度翻盘 |
| `b3-multi-disc-ikjaqh-kq-no-trackno.jsonl` | `multi_disc` | 1 | holdout | auto | 整张**缺轨号**（16 轨全无 track_no）+ 3 首**缺时长**；正确源同样缺轨号（0.9266）；Discogs 2CD 多 2 首 bonus 且年份差 2 年（0.7680）、KKBOX 只回 Disc 2（8/16，轨数罚 0.40，0.0676）、酷狗 +35 秒 bootleg（0.2706）→ margin 0.1586。缺轨号+缺时长+缺碟三种缺失叠加 |
| `b3-live-duration-boundary.jsonl` | `live_remaster` | 1 | train | auto | 10 秒硬约束**内外边界各一条现场诱饵**（曲名都不带 (Live)）：KKBOX 每首 +10 秒（12 对全配上，0.8614）、酷狗**冒用同名专辑**每首 +11 秒（同曲对全部配不上，只剩 10 对跨曲目时长巧合错配，0.5178）；2009 Remastered 专辑名/年份扣分（0.8870）→ 0.9874（margin 0.1004）。**M6 承重**：去掉硬约束后酷狗升到 0.9383，与正确源差 0.049 < margin ⇒ auto→review |
| `b3-live-local-marker.jsonl` | `live_remaster` | 1 | holdout | auto | **本地标签自己带 (Live) 标记**（14 首曲名 + 专辑名「演唱会」）；正确源标记/时长全对上（0.9916）；KKBOX 录音室版（标题 0.5、时长 −20 秒，0.3500）、Discogs 现场 Deluxe 多 3 首（轨数罚 0.15，0.7448）、网易云 2016 Remastered 同时带 live+remaster（标记部分重叠 0.3，0.8566）→ margin 0.1350。测「本地有标记时候选标记必须对得上」 |
| `b3-feat-credit-duplicate.jsonl` | `feat_collab` | 1 | train | auto | 同一张对唱专辑被多源返回、**credit 写法不同**：本地「鍐鎤瓗 & 帟鲻陯」；正确源「鍐鎤瓗 feat. 帟鲻陯」（集合相同 ⇒ 1.0）；Discogs 反序「帟鲻陯 / 鍐鎤瓗」+ 2 首 Karaoke bonus（0.8732）、酷狗「宣传版」抹掉合作歌手（0.7 分支，叠加 +8 秒与专辑名扣分，0.9096）、KKBOX 现场版 +70 秒（0.0000）→ 0.9940（margin 0.0844）。覆盖 feat./&/「/」/反序四种命名差异 |
| `b3-va-missing-duration.jsonl` | `va_compilation` | 1 | train | auto | 合辑 10 首里 3 首**缺时长**；正确源逐曲 credit（0.9682）；网易云拍平 VA（艺术家维按 0.5，少 0.09）且可信度更高 0.92（0.8812）；酷狗同系列 Vol.2（0.2632）；KKBOX 整张伴奏版（标题 0.5，0.6810）→ margin 0.0870。测「缺时长 + 拍平 VA 仍不能赢逐曲 credit」 |
| `b3-japanese-limited-bonus.jsonl` | `japanese` | 1 | train | auto | 本地**全角拉丁**专辑名/首曲名（ＳＫＫＢＯＣＨ / ＯＫＶＣＧ），正确源半角（折叠后才相等，0.9928）；Discogs 初回限定盤多 2 首 bonus（0.8742）、utanet 全罗马字（艺人+曲名跨文字，0.5472）、KKBOX +65 秒现场（只剩 1 对巧合配上，0.0487）→ margin 0.1186。全角折叠 + 初回限定盤 bonus |
| `b3-wrong-year-reissue-review.jsonl` | `wrong_year_duplicate` | 1 | holdout | review | 同一张碟的**重复条目**：曲目/时长完全一致，只差专辑名 (再版)、年份差 1 年、可信度差 0.02 ⇒ 0.9940 vs 0.9718，margin **0.0222** < 0.05（年份差 1 年按 `|Δ|≤1 → 1.0` 计 0 贡献；margin 全部来自专辑名 0.021 + 可信度 0.0012） → 应复核（与 `a-wrong-year-duplicate` 的「只差 1 年」同源，但差异落在专辑名与可信度）；另有 4 首部分源与 +60 秒现场版（只剩 3 对巧合配上） |
| `b3-no-match-campus-skkboch.jsonl` | `no_plausible_candidate` | 1 | train | none | 1998 校园现场 bootleg，任何源都没有这张发行：MB 只回 2005 精选 16 首（轨数罚 0.50，top 0.0838）、Discogs 20 首致敬合辑（翻唱艺人完全不同，0.0000）、KKBOX 单曲（1/6 覆盖，0.0000）⇒ top 0.0838 < 0.50 → none |

批次 4 之后各类张数（合计 46）：`script_variant` 4、`short_cjk` 4、`live_remaster` 6、
`feat_collab` 6、`va_compilation` 5、`multi_disc` 6、`japanese` 5、`empty_tags` 4；
扩展类 `wrong_year_duplicate` 3、`no_plausible_candidate` 3。

**批次 4 的存在意义**：把此前样本薄的**真实形态**补齐——多碟缺整盘/缺轨号（2 张）、10 秒时长
硬约束的内外边界（1 张，M6 从此有判定级覆盖）、本地自带 Live 标记（1 张）、同名对唱专辑的
feat./&/「/」/反序 credit（1 张）、VA 缺时长且拍平源可信度更高（1 张）、日文全角 + 初回限定盤
bonus（1 张）、同专辑重复条目只差再版名与可信度（1 张，review）、候选都沾边但都不对的校园
bootleg（1 张，none）。9 张里 7 张 auto、1 张 review、1 张 none，全部通过门禁（没有为了让用例
变绿改判定）。

**提交信息订正**：上一批（PR #411 / `8189afe`）的 squash 提交信息写「24→36 / 12 张」，实际合并
后是 **37 张 / 净增 13**（批次 3 的 13 张里 1 张是评审 round 2 的 F-3 追加，round 3 又删掉 1 张
重复覆盖的 0.7 分支夹具，最终净增 13）。历史不改写（不 force-push），以本目录 README 的计数为
准：37 是批次 3 的终点，46 是批次 4 的终点。

**批次 4 的 split 是哈希结果**：9 张里 6 张落 train、3 张落 holdout
（`b3-multi-disc-ikjaqh-kq-no-trackno` / `b3-live-local-marker` / `b3-wrong-year-reissue-review`）。
46 张合计 train 37 / holdout 9（19.6%，仍低于设计上的 30%，但没有为凑比例改 id）。

批次 5 新增 15 张（2026-12-02，文件名前缀 `b4-`；split 由 id 哈希落在哪边决定，不是挑的；初版 16 张，判别力轴评审后删掉与既有夹具重复的 `b4-wrong-year-pressing.jsonl`，见下）。
「钉住的规则」= 该条唯一承重的打分分支；「判别力」= 实测分数或「改哪一处会让它变」）：

| 文件 | 夹具 id | hard_case | split | 期望 | 钉住的规则 | 判别力（实测 / 变异） |
|---|---|---|---|---|---|---|
| `b4-live-marker-disjoint.jsonl` | `cand-live-remaster-cevkq-nfk-disjoina` | `live_remaster` | train | auto | `similarity` 的版本标记三档因子 0.5 / 0.3 / 0.1 + `现场版→live` 别名 | 同场四档：正确源写 (现场版) 1.0（0.9940）、录音室精选 0.5（0.7170）、现场 Deluxe 0.3（0.6465）、只换 (Remastered) 0.1（0.5710） |
| `b4-live-radio-edit-single.jsonl` | `cand-live-remaster-wezc-ykqhnkf-singld` | `live_remaster` | holdout | auto | `MARKERS` 别名表 `radioedit→edit`、`伴奏→instrumental`、`卡拉ok→karaoke` | 同一张 3 首单曲换写法仍 1.0（0.9928）；(Radio Version) 不是标记 ⇒ 0.5（0.6013）；(Live) 0.1（0.1778） |
| `b4-live-acoustic-alias.jsonl` | `cand-live-remaster-dyccg-acoustic-alias` | `live_remaster` | train | auto | `不插电→acoustic` 别名（中英标记等价） | 0.9940；**M11** 去掉别名 ⇒ 0.8100（kkbox 0.8364 高 0.0264，top 0.8852）⇒ auto→review |
| `b4-live-duration-missing-candidate.jsonl` | `cand-live-remaster-cevkq-oaqcfx-noduratiod` | `live_remaster` | holdout | auto | `align` 的 `remote.duration_sec == 0` 放行 + 时长维 0.5 中性 | 整张 10/10 缺时长仍 10 对全配（0.9152）；去掉放行 ⇒ 0 对。**M9 先打红的是既有 `b2-va-no-trackno.jsonl`**（订正见「已知缺口」） |
| `b4-multi-disc-restart-numbering.jsonl` | `cand-multi-disc-ieznez-restart-numberina` | `multi_disc` | train | auto | `track_sim` 差 ≥2 → 0.1（碟号重启）+ 轨数罚 | 0.9490；**M5** 去掉轨数罚 ⇒ 诱饵 0.8552→0.9552 反超，margin 0.0062 ⇒ **review**（不是 auto 选错） |
| `b4-multi-disc-hidden-pregap.jsonl` | `cand-multi-disc-vknehgccq-pregap` | `multi_disc` | train | auto | `track_sim` 差 1 → 0.6（隐藏 pregap 轨使 Disc 1 编号 +1） | 0.9740；差 1 若按 0.1 算 ⇒ 0.9490（判定不变，未做判定级变异）；冒用同名专辑 +12 秒的 bootleg：同曲对被硬约束挡住，仍有 14/16 对靠跨轨道时长巧合配上（0.5099） |
| `b4-wrong-year-trust-only.jsonl` | `cand-wrong-year-trust-only` | `wrong_year_duplicate` | train | auto | `source_trust` 权重 0.06 + margin | 完全相同的两条重复条目 0.9976 vs 0.9436（差 0.054）⇒ auto；**M7b**（trust 权重归零、权重和不变）⇒ margin 0 ⇒ review，本条转红。trust 0.06 是**人为极值探针**（真实源 0.5–1.0） |
| `b4-wrong-year-no-candidate-year.jsonl` | `cand-wrong-year-no-candidate-year` | `wrong_year_duplicate` | train | auto | 候选缺年份 → `year_sim` 0.5 中性 + `track_count` 缺省不罚；本地/正确源第 6 首《傊耍蘖》`duration_sec=0`（缺时长）⇒ 时长维同样按 0.5 中性计入（0.16×0.5） | 0.9666 vs 2005 复刻版 0.8274；**M5** 下复刻版 0.9274，margin 0.039 ⇒ review（本条也钉轨数罚；现场版 7/10 对靠跨轨道时长巧合，0.3710） |
| `b4-empty-no-local-titles.jsonl` | `cand-empty-no-local-titles` | `empty_tags` | train | auto | 本地整张缺曲名 → 标题维 0.5 中性（不按 0 分罚） | 0.8340 vs KTV 0.7628；若按 0 分罚正确源只剩 0.6740，跌破 auto 线 |
| `b4-short-cjk-partial-rip.jsonl` | `cand-short-cjk-partial-rip` | `short_cjk` | holdout | auto | 轨数罚的「本地样本 ≥3」guard + 部分曲目按本地曲数取平均 | 本地只 2 首、正确源 10 首专辑 0.9940；**M8** 去掉 guard（按 8 首差罚 0.40）⇒ 0.5940（auto→review；holdout，只报告不阻断门禁） |
| `b4-feat-connector-with.jsonl` | `cand-feat-connector-with` | `feat_collab` | train | auto | `artist_set` 把 与/和/with/feat. 统一成 `&` + 0.7 子集 + Jaccard | 本地「与」↔候选「&」集合相同 1.0（0.9940）；0.7 子集（0.9080 / 0.9228）；Jaccard 0.333（0.8740）；**M3** 下 auto→review（与 0.9768 的独唱诱饵差 0.0172） |
| `b4-feat-artist-alias-parens.jsonl` | `cand-feat-artist-alias-parens` | `feat_collab` | train | auto | `artist_set_similarity` 的整串包含支 → 0.9 | 中英别名 0.9760 vs 0.8170 / 0.8076；**M10** 去掉包含支 ⇒ 0.8140 输给 kkbox 0.8170（auto→review；既有 `empty-tags.jsonl` 在该变异下是 review→auto） |
| `b4-script-album-year-suffix.jsonl` | `cand-script-album-year-suffix` | `script_variant` | train | auto | 只剥「紧邻版本标记」的年份 + 0.85 包含支 | 本地「濑莄墆 (2003)」↔干净候选专辑 0.85（0.9742）；2013 Remastered 只 0.5（0.8771） |
| `b4-japanese-bracket-title.jsonl` | `cand-japanese-bracket-title` | `japanese` | train | auto | `is_normalized_char` 丢标点（含「」）+ 跨文字无词表 | 「」包裹与裸标题 1.0（0.9940）；全罗马字 0.3510；+40 秒现场：同曲对被挡，仍有 3/6 对靠跨轨道巧合配上（0.2482） |
| `b4-no-match-same-album-name.jsonl` | `cand-no-match-same-album-name` | `no_plausible_candidate` | train | none | 专辑名是弱证据（album 1.0 不足以 auto）+ 0.50 review 下限 | 同名不同碟 top 0.3979 < 0.50 ⇒ none；**M6** 去掉 10 秒硬约束后伴奏版（−40 秒）配上、top 0.6040 ⇒ review（如实登记：这条 none 依赖硬约束） |

批次 5 之后各类张数（合计 61）：`script_variant` 5、`short_cjk` 5、`live_remaster` 10、
`feat_collab` 8、`va_compilation` 5、`multi_disc` 8、`japanese` 6、`empty_tags` 5；
扩展类 `wrong_year_duplicate` 5、`no_plausible_candidate` 4。8 类必检硬例每类都 ≥5 张。

**批次 5 的 split 同样是哈希结果**：15 张里 12 张落 train、3 张落 holdout
（`b4-live-radio-edit-single.jsonl` / `b4-live-duration-missing-candidate.jsonl` /
`b4-short-cjk-partial-rip.jsonl`）。61 张合计 **train 49 / holdout 12（19.7%，仍低于设计上的 30%）**；
没有为凑比例改 id。

**维护提醒（#427）**：增删夹具、任一夹具判定变化（含 auto→review 之类的回退）、
或出现（/消除）trimmed 条目时，必须同步 `crates/mt-eval/src/replay.rs` 里**两处**
「出厂夹具」doc comment——两种句式分别是「`N 张：judged a/b、trimmed t`」与
「`N 张）判了 a/b 条字段级分母`」（a/b = train / holdout 的 `judged_items`，
t = 两侧 `id_trimmed_items` 之和）——以及 `.github/workflows/ci.yml` eval-gate
注释里的张数；`replay::tests::shipped_fixture_counts_in_doc_comments_track_real_fixtures`
会在任何一处漂移时转红（#427）。

**为什么删掉 `b4-wrong-year-pressing.jsonl`（评审 F-A4）**：它与既有
`b3-wrong-year-reissue-review.jsonl` 是同一专辑（鹎簎《锇嶭》2000）、同一期望 release
（`mb-wesoc-2000`）、同一 0.85 包含支、同在 holdout，去 0.85 变异下两条同时翻转 ⇒ **判定级零新增覆盖**，
故删。0.85 包含支的样本仍由 train 侧 `b4-script-album-year-suffix.jsonl` 承担（该条是否在 0.85 变异下
翻转未单独验证，按**分支级**记录）。

批次 5 的变异已在「承重信号与变异实证」表里按 61 张复算/追加（M5 13 条 train、M6 2 条 train、M7b 1 条、M8–M11 各 1 条、M3 1 条）；15 行里有 **8 行**标了 M5–M11 组会翻转判定的变异，另有 **1 行**（`b4-feat-connector-with.jsonl`）在 M3 下会翻转（auto→review），**其余 6 条在批次 5 重跑的 M5–M11 与 M3 下都没有翻转**——这一句只限定在这组变异，不推广为「不翻转」，也不冒充判定级承重。

批次 3 的 13 张全部 `auto` / `none`（没有 `review`），**没有一个是为了让用例变绿改判定的**：
期望先按「正确行为」写死，再跑 `mt-eval replay` 逐条核对。唯一的返工是
`b2-feat-local-lost-collab` 的独唱再录版：初稿年份 2017（与本地 2016 只差 1 年 → `year_sim`
给 1.0、**不是** 0 分）导致正确候选与它只差 0.0374、被判 review；改用 2018（差 2 年 → 年份
0 分）后期望 auto 成立，夹具 `note` 与本节都记了这件事——`year_sim` 把「差 1 年」当同年是既有口径
（`a-wrong-year-duplicate` 的 review 也源于此），不是本批次引入的行为。

### 为什么没采用「保留 2017、把期望写成 review」这个更保守的替代方案（评审 F-4）

评审建议把 `b2-feat-local-lost-collab` 的独唱再录版留在 2017、期望写 `review`。本轮**没有**采用，
理由三条：

1. **证据不足**：2017 与本地 2016 只差 1 年，而 `year_sim` 按既有口径把 ±1 当同年（1.0）
   ⇒ 在这条证据下「2017 的独唱再录版」并不比「2016 的合唱原版」更旧。把它写成 `review`
   等于把「差一年」当成一条**独立证据**，而引擎口径并不这么看；真正能区分两者的证据是
   **录音本身**（年份差 2 年 + `(独唱版)` 专辑名 + 6 秒时长差 + 逐曲 credit 覆盖），
   所以诱饵应该放在证据上确实更远的版本（2018）。
2. **不增加鉴别力**：「两个源几乎相同、只差 1 年 ⇒ 复核」这个形态已有 `a-wrong-year-duplicate`
   覆盖（期望 review）。再放一条同形态只是复制既有覆盖。
3. **不靠夹具凑类别**：本批 13 条都是「正确候选应当赢」或「确实没有候选」的形态；硬塞
   `review` 会变成凑类别。review 覆盖仍由 `a-wrong-year-duplicate` / `b-empty-xcqhzkf` /
   `b-japanese-ocikq` / `empty-tags` 四条承担——**本批没有新增 review 形态**，这一点登记在
   「已知缺口」里（诚实记账，不假装覆盖到了）。

### 为什么删掉 0.7 分支对照夹具（评审 R2-M1，方案 A）

round 2 曾追加 `b2-feat-candidate-drops-collab`（对唱曲「候选丢合作歌手」形态），声称让
`artist_set_similarity` 的 0.7 宽容成为承重信号。round 3 实跑证明那是**重复覆盖**，已删除：

- `0.7 → 1.0` 变异下打红 4 条：新夹具（已删）+ **既有** `b-feat-zfeqwcq`（train）、
  `b-feat-raqbaeq` / `feat-collab.jsonl`（holdout）；删除新夹具后 **train 仍由
  `b-feat-zfeqwcq`（`cand-feat-collab-occyki-beb`）单独打红** ⇒ 0.7 分支本来就有覆盖；
- 原 note 的卖点「几乎同分、宽容度一改就翻」也不成立：新夹具 margin 0.0753，而既有
  `cand-feat-collab-occyki-beb` 0.0695、`cand-feat-collab-bebu-rkoaq` 0.0624 **更薄**；且原 note 的「与既有不同」与本节
  M3 行「既有 `b-feat-zfeqwcq` 也 auto→review」自相矛盾；
- 该夹具（已删）还把对唱曲的 credit 写错（真实 credit 是两位歌手合唱，原写只署其中一位）。

**已知覆盖：`sb ⊂ sa → 0.7`（候选丢合作歌手）由既有 3 条夹具覆盖——
`feat-collab.jsonl`（`cand-feat-collab-rez-evyaq`）/ `b-feat-zfeqwcq`（`cand-feat-collab-occyki-beb`）/
`b-feat-raqbaeq`（`cand-feat-collab-bequ-rkoaf`）；批次 3 不新增该分支覆盖。**
批次 3 只保留 `0.9` 分支的**诱饵侧**对照（`b2-feat-candidate-extra-collaborator`）——
该分支此前在批次 3 里只落在正确候选一侧（M4 方向），诱饵侧此前无覆盖。

### 承重信号与变异实证（批次 3 建立、批次 4 按 46 张、批次 5 按 61 张复算）

门禁只断言 `(decision, release_id)`、**没有分数下限** ⇒ 纯分数级回归（例如 0.9940 → 0.9300）
不可见。因此每条关键夹具都用「改 mt-core 一处 ⇒ 该条判定必须变」的**变异实证**来证明判别力：

| 变异 | 改动 | 判定变化（`cargo test -p mt-eval` 转红的条目） |
|---|---|---|
| M1 | 去掉全角→半角折叠（`search.rs` 的 `fold_fullwidth`） | `b2-japanese-fullwidth-latin`：auto → review（top 0.9940 → 0.7260）⇒ **转红**（仅此 1 条判定变化）；批次 4 的 `b3-japanese-limited-bonus.jsonl` top 分也从 0.9928 掉到 0.8208，但判定仍 auto（0.8208 > 0.80 且分差仍够） |
| M2 | 0.9 宽容取消（`artist_set_similarity` 的 `sa ⊂ sb → 1.0`） | **仅** `b2-feat-candidate-extra-collaborator`：auto → review（margin 0.0607 → 0.0427）⇒ **转红** |
| M3 | 0.7 宽容取消（`sb ⊂ sa → 1.0`） | 既有 **`b-feat-zfeqwcq`（train）**auto → review ⇒ **转红**；另有既有 `b-feat-raqbaeq` / `feat-collab.jsonl`（holdout）也 auto → review；批次 5 的 `b4-feat-connector-with.jsonl`（train）auto → review（0.9940，与 0.9768 的独唱诱饵差 0.0172 < margin）也**转红** |
| M4 | 0.9 宽容收紧成 0.7 | `b2-feat-local-lost-collab`：auto → review（margin 0.0774 → 0.0414）⇒ **转红** |
| M5 | 去掉轨数罚分（`score_album`） | 61 张口径下 **13 条 train 转红**：批次 1–4 的 11 条（`script-variant.jsonl`、`b-script-wesoc.jsonl`、`b-script-okurzf.jsonl`、`b2-script-mixed-candidate.jsonl`、`b-empty-vycqhgfmaeyfe.jsonl`、`b2-empty-missing-album.jsonl`、`b-short-pcqsac.jsonl`、`b3-multi-disc-pfzfofqsa-disc2-missing.jsonl`、`b3-feat-credit-duplicate.jsonl`、`b3-japanese-limited-bonus.jsonl`、`b3-no-match-campus-skkboch.jsonl`）+ 批次 5 的 2 条（`b4-multi-disc-restart-numbering.jsonl`：诱饵 0.8552→0.9552 反超，margin 0.0062 ⇒ review；`b4-wrong-year-no-candidate-year.jsonl`：复刻版 0.8274→0.9274，margin 0.039 ⇒ review）；另有 holdout 的 `b4-live-duration-missing-candidate.jsonl` 也 auto→review（只报告）。**`b2-wrong-year-reissue-bonus.jsonl` 不受影响**（候选 track_count 与本地同为 10 ⇒ 罚分恒 0） |
| M6 | 去掉 10 秒时长硬约束（`align::MAX_DURATION_DIFF`） | **2 条 train 判定变化**：`b3-live-duration-boundary.jsonl` auto → review（bootleg 每首 +11 秒，0.5178 → 0.9383，与正确源 0.9874 差 0.049 < margin）与批次 5 的 `b4-no-match-same-album-name.jsonl` none → review（伴奏版 −40 秒不再被挡，top 0.1025 → 0.6040）⇒ **转红**；`b2-no-match-skkboch-live` 的 top 分仍 0.0916 → 0.4620 但判 none |
| M7 | `source_trust` 权重归零（**不补偿**，权重和变 0.94） | `b2-empty-missing-album`：auto → review（0.8464 → 0.7900）⇒ 转红——但这是**绝对分整体被压低跌破 0.80**，不是 trust 的判别力；其余条目只掉分（46 张时实测 45 条，跌幅 0.0054–0.0552，中位 0.054；含那 1 条判定变化则为 0.0054–0.0564，见「已知缺口」的实测口径） |
| M7b | `source_trust` 权重归零但**保持权重和 1.0**（把 0.06 摊到其它维） | 61 张口径下 **1 条判定变化**：批次 5 的 `b4-wrong-year-trust-only.jsonl` auto → review（两条完全相同的重复条目 margin 0.054 → 0）⇒ **转红**；`source_trust` 权重从「零判别力覆盖」变成**有 1 条判定级覆盖** |
| M8 | 去掉轨数罚的「本地样本 ≥3」guard（`len >= 3` → `len >= 1`） | 批次 5 的 `b4-short-cjk-partial-rip.jsonl`（holdout）auto → review（0.9940 → 0.5940）⇒ `cargo test` 因 holdout 失败样例转红；`replay-gate` 只跑 train，仍绿 |
| M9 | 去掉 `align` 的 `remote.duration_sec == 0` 放行（候选缺时长不再配对） | **既有** `b2-va-no-trackno.jsonl`（train，正确源 2/7 首缺时长）auto → review（0.918 → 0.672）⇒ **转红**；批次 5 的 `b4-live-duration-missing-candidate.jsonl`（holdout，整张 10/10 缺时长）同样 auto → review。**订正：此前「候选缺时长无专门夹具」的登记不成立** |
| M10 | 去掉 `artist_set_similarity` 的整串包含支（`na.contains(nb) → 0.9`） | 既有 `empty-tags.jsonl` 是 **review → auto（dangerous，方向相反）**；批次 5 的 `b4-feat-artist-alias-parens.jsonl`（train）auto → review（0.9760 → 0.8140，输给 kkbox 0.8170；discogs 0.8076 在第三）⇒ **转红** |
| M11 | 去掉 `MARKERS` 的 `不插电→acoustic` 别名 | 仅批次 5 的 `b4-live-acoustic-alias.jsonl`（train）auto → review（0.9940 → 0.8100；kkbox 录音室诱饵 0.8364 高 0.0264，top 是 0.8852 的 Remastered 诱饵）⇒ **转红** |

M2 也会把 `b2-feat-local-lost-collab` 的 top 分从 0.9772 抬到 0.9952 而**判定不变**——这是
预期的：那条夹具里 0.9 落在**正确候选**一侧，「取消宽容」只会让它更强（所以那一面用 M4
「收紧宽容」来钉）；「取消宽容」能翻盘的那一面由诱饵侧的 `b2-feat-candidate-extra-collaborator` 承担。

变异做法：worktree 内临时改 `crates/mt-core` 一处 → 跑 `cargo test -p mt-eval` + `mt-eval replay`
取证 → `git checkout -- crates/mt-core` 还原；**mt-core 的改动一律不进 commit**。批次 4 时 M1–M7b
已按 46 张逐条复跑；批次 5 并入 15 张（初版 16 张，删 1 条重复）后又重跑了 **M5 / M6 / M7b / M3**，并新增 **M8–M11**。M1–M2 / M4 / M7
没有按 61 张重跑，表里相应数字保留 46 张口径（已注明「46 张时」）。

8 类必检硬例见 `mt_eval::replay::REQUIRED_HARD_CASES`；`wrong_year_duplicate` 与
`no_plausible_candidate` 是额外覆盖（多源年份冲突、无候选可认），不参与「8 类齐全」判定。

### 批次 2 的标注口径（两条 review 的理由 + 每条的实测分差）

- `b-japanese-ocikq`：本地标签是罗马字（`Ucqvya Zkqclf` / `Dgeqscggz bk Xeqdeuc`），候选是
  汉字+片假名（`埖緎猦駑` / `ベズトペアーそガトヌーヨ`）。罗马字与汉字之间没有词表可依
  （与 #8 的 english/romaji 缺口同源），引擎给 0.60（低于 auto 阈值）。标 `auto` 等于要求
  引擎会音译——那不是本轮的识别能力；标 `none` 又等于说「没有候选」——候选明明是对的。
  正确行为是**复核**（人工点一下 0.60 那个候选），因此 `review` + 优先核对 `mb-ocikq-2018`。
  **这是「预期的暂时口径」，不是「正确行为」的终态**：等 #8 的罗马字→汉字归一化落地，同一张碟
  会 review→auto（引擎变好），那时**必须同步把本条 expected 改成 auto 并复核**——否则会记成
  「expected review 却 auto」的危险自动采纳（`is_dangerous`），引擎变好反而让门禁变红。
- `b-empty-xcqhzkf`：两个源返回的曲目、标题、时长、年份、可信度**完全一致**（0.889 vs 0.889），
  margin = 0。这不是引擎的缺陷，是夹具故意的「无法在两者间可靠区分」；`review` 才对。
- 其余 12 条都是「正确候选应当赢」的形态，`auto` 不是抄答案：候选按真实源的差异手写
  （bonus 轨数罚分、版本标记 0.5 系数、部分曲目按本地曲数取平均、**拍平 VA 的艺术家维只按 0.5 中性计入**
  ——`b-va-epcvkic-iam` 的 `netease-epcvkic-iam-flat-2014` 只有专辑级 `Various Artists`、
  实测 0.9004（已过 auto 阈值）但输给逐曲 credit 的 0.9928，margin 0.0924 = 0.09（艺术家 1.0→0.5，
  即 0.18 权重的一半）+ 0.0024（trust 0.88→0.84），不是「少一维权重」；
  它抓的是「拍平源反而追平/反超」这一类回归——反向「VA 被当成 mismatch（0.0）而不是 neutral（0.5）」
  只会让分差更大、这条抓不到，那一面由 `mt-core::disambiguate::tests::artist_set_table` 的
  `("Various Artists","諐鯋龃",0.5)` / `("群星","帟鲻陯",0.5)` 两行钉住；`!va.known[1]` 只钉「维度被标记为
  未知」这一半，不钉相似度分支），
  分差都在 0.06 以上（最小 0.062，`b-feat-raqbaeq`）。
- `b-multi-disc-xyeqbki` 的 2004 电影版诱饵**不是同名换皮**：它按电影场次重排曲目、换了一批
  演员（`Hcgegn Sfbocg` / `Ciiz Gkvvfi` / `Xebgadu Paovkq`）、并多出片尾曲《Ocegq bk Sc Okqcoz》
  （19 首，实测 0.4210：被 album 名 + 演员集合 + 年份各自扣分，而不是只靠 artist 一刀切掉）。

### 文件名序 ≠ id 序（**故意的，别改回去**）

`a-wrong-year-duplicate.jsonl` 的文件名排在它的 id（`cand-wrong-year-duplicate-f87a`）
之前，因此**目录枚举序与 id 序是错开的**。

原因（#351 评审 H-351-1）：首批 10 张夹具的文件名序恰好 == id 序，于是「报告按 id 升序」
那条断言是**恒真**的——把 `replay()` 里的 `items.sort_by(...)` 删掉，测试照样全绿
（实测变异：lib 19 passed / 0 failed，exit 0）。文件名序与 id 序错开后，「报告顺序与文件
枚举顺序解耦」才有鉴别力。

- 改名 = 动到这个性质：`replay::tests::fixture_file_order_differs_from_id_order` 会变红
  （它断言「文件名序 ≠ id 序」且「至少一张夹具的文件名排在它的 id 之前」）；
- 真正的守护是 `replay::tests::replay_output_is_independent_of_input_order`：
  倒序 / 轮转输入 ⇒ 报告**逐字节**相同。

## holdout 与门禁

- holdout：沿用 golden v1 的 `is_holdout_id`（`stable_fnv1a(id)` 前 8 位 mod 100 < 30）。
  **只报告，不阻断**；门禁只用 train。
- 候选级门禁（`mt_eval::replay::run_replay_gate`）：
  1. 夹具集合非空且 8 类齐；
  2. train 没有任何失败（expected review/none 却 auto、auto 选错 release、漏 auto 都算）；
  3. train auto recall ≥ 0.95（沿用既有 golden 门禁阈值，不改旧阈值）。
- 决策阈值（0.80 / 0.50 / 0.05）与 auto recall 下限（0.95）**只有一份**，在
  `mt_eval::thresholds`：旧 golden 门禁（`eval`）与候选级门禁（`replay`）都引用它，
  不再各写一份字面量（`tests::golden_gate_and_candidate_gate_share_thresholds` 钉住）。
- 当前基线（2026-12-02，61 张）：
  - train 49：expected_auto 43，auto 43/43 正确，auto precision 1.000，Wilson 95% 下界 0.918，
    auto recall 1.000，dangerous 0，失败 0；字段级 F1 分母 43，五个字段 F1 全 1.000；
  - holdout 12：expected_auto 9，auto 9/9 正确，auto precision 1.000，Wilson 95% 下界 0.701，
    dangerous 0，失败 0；字段级 F1 分母 9。
  - 复现：`cargo run -p mt-eval -- replay-gate --dir tests/golden/candidates/v1`（exit 0）。
- 历史基线（2026-12-02，批次5 初版 62 张）：train 49（auto 43/43，Wilson 0.918）、holdout 13（auto 9/9，Wilson 0.701）。
- 历史基线（2026-12-02，46 张）：train 37（auto 32/32，Wilson 0.893）、holdout 9（auto 6/6，Wilson 0.610）。
- 历史基线（2026-12-02，37 张）：train 31（auto 27/27，Wilson 0.875）、holdout 6（auto 4/4，Wilson 0.510）。
- 历史基线（2026-12-02，38 张）：train 32（auto 28/28，Wilson 0.879）、holdout 6（auto 4/4，Wilson 0.510）。
- 历史基线（2026-12-02，36 张）：train 30（auto 26/26，Wilson 0.871）、holdout 6（auto 4/4，Wilson 0.510）。
- 历史基线（2026-12-02，24 张）：train 19（auto 16/16，Wilson 0.806）、holdout 5（auto 3/3，Wilson 0.438）。
- 历史基线（2026-12-01，10 张）：train 6（auto 5/5，Wilson 0.566）、holdout 4（auto 2/2，Wilson 0.342）。

## 报告（`mt-eval replay --json <path>`）

确定性 JSON（`schema=mt-eval/candidate-replay/v1`）：
- `total` / `train` / `holdout`；
- `hard_case_coverage`（BTreeMap，键序稳定）与 `missing_hard_cases`；
- `train_stats` / `holdout_stats`：expected/got 计数、3×3 `confusion`（auto/review/none）、
  `auto_precision`、`auto_precision_wilson_lower_95`（公式手写，z=1.96）、`auto_recall`、
  `decision_accuracy`、`dangerous`、`failures`（失败样例带 id、expected/got、`diff` 字段、
  expected/got release id 与全部候选分数对照）；
- `items`：全部条目按 id 升序，逐条含决策与候选分数；候选分数按
  （score 降序，同分 release_id 升序）排序。确定性由三条测试钉住：
  `replay::tests::replay_output_is_independent_of_input_order`（倒序 / 轮转输入 ⇒ 报告逐字节
  相同）、`replay::tests::fixture_file_order_differs_from_id_order`（保证上一条有鉴别力）、
  `tests/replay_cli.rs`（真正入口连续两次跑出的 JSON 文件逐字节一致）。
- `dangerous`（危险自动采纳：不该 auto 却 auto，或 auto 选错 release）的判定见
  `replay::tests::is_dangerous_branches`（两条语义分支）与
  `replay::tests::dangerous_*_on_real_report`（在真实报告上验证计数）。

### 人读报告 + 门禁入口（`mt-eval replay-gate`，切片B）

`mt-eval replay-gate --dir <夹具目录> [--json <path>] [--report <path>]`：

- 先写机器可读 JSON（默认 `<out>/replay-gate.json`）与**人读 Markdown**
  （默认 `artifacts/mt-eval/replay-gate.md`，相对当前目录；`artifacts/` 已在 `.gitignore`），
  再按 `mt_eval::replay::gate_verdict` 决定退出码（通过 0 / 失败 1）。
  **门禁失败时报告照样写出**——这就是「人读报告能定位失败样例」的落点。
- 人读报告含：总计/通过/失败、train/holdout 概览（auto precision + Wilson 95% 下界）、
  字段级 F1 表、每个失败样例（id、hard_case、失败字段、期望 vs 实际、候选 release id、
  判据与候选分数）、硬例覆盖。
- 既有 `mt-eval replay` 的行为与退出码**不变**（只写报告、恒 exit 0），由
  `tests/replay_report.rs::plain_replay_exit_code_semantics_unchanged` 钉住；
  人读报告不含时间戳/输出路径，`human_report_is_byte_identical_across_runs` 钉住逐字节确定性。
- 失败路径的端到端覆盖：`tests/replay_report.rs::replay_gate_failure_writes_human_report_that_locates_samples`
  在临时目录构造「8 类硬例 + 1 条选错 release」的夹具集，断言门禁 exit 1、报告点名失败 id /
  失败字段 / 期望 vs 实际 / Wilson 与阈值。

### 字段级 F1（`train_stats.field_f1` / `holdout_stats.field_f1`，切片B）

- 字段：`title`（曲名）、`artist`、`album`、`track_no`、`year`；每字段给 TP/FP/FN +
  precision/recall/F1；**train / holdout 分别统计**（不是只给总体）。
- **口径**：默认 ground truth = expected release 的字段值、预测 = 引擎**自动采纳**
  的那个 release 的字段值（从既有 per-fixture 结果推导）。夹具也可写 `expected.fields`
  （#1053，`docs/09-accuracy.md` §25.3 的逐字段 accept 集合）：写出的字段改用独立真值，
  未写出的字段仍回落 expected release。示例：
  `"expected":{"decision":"auto","release_id":"mb-…","fields":{"title":["One","Two"],"artist":["Artist"],"album":["Album"],"track_no":[1,2],"year":[2000]}}`。
  只有「自动采纳且 expected 给了 release_id」的条目进分母；review / none 是决策问题，
  不算字段错误（否则「正确拒判」会被记成字段错）。文本字段按 `mt_core::normalize`
  归一（简繁/全半角/大小写/标点统一）后做 multiset 比对。
- 失败样例的逐字段差异在 `items[].field_diffs`（`field` + `expected[]` + `got[]`），
  人读报告把它们渲染成「期望 X / 实际 Y」。
- **分母可观测性（#366 / #376）**：`field_f1` 里除 `fields` 外还有四个计数，机器可读报告里
  都能读到（`train_stats.field_f1` / `holdout_stats.field_f1` 各一份）：
  - `judged_items`：进入字段级分母的条目数（自动采纳且 expected 给了 release_id）；
  - `unjudged_items`：自动采纳但 expected 没给 release_id（无从判定字段）；
  - `id_trimmed_items`：`judged_items` 的**子集**——id 带首尾空白、`trim()` 之后才对上的
    条目数（#366 新增；>0 即证明夹具里有带空白的 `release_id`）；
  - `independent_items`：`judged_items` 的**子集**——使用了 `expected.fields` 独立真值
    （至少一个字段）的条目数（#1053 新增；随仓 61 张夹具当前为 0）；
  - `id_unaligned_items`：有 `expected.release_id` 却定位不到候选、进不了分母的条目数
    （#366 新增）。**正常加载路径恒为 0**：`load_dir` → `validate_set` → `validate_album`
    已保证 `expected.release_id` 必是某候选 `trim()` 后的值，`got_release_id` 必来自候选，
    `by_id` 键与 `item.id` 都 `trim()` ⇒ 三个查找都不会落空；只有公共 `replay()` 被喂
    **未校验**的专辑时才可能非 0。
  - 三分账恒等：`judged_items + unjudged_items + id_unaligned_items == 自动采纳条数`
    （否则有条目静默掉出分母）。
- **additive，不升版**：`id_unaligned_items` / `id_trimmed_items` 是 #366 新增的 JSON 键，
  schema 仍是 `mt-eval/candidate-replay/v1`——**additive 键，不升版**（旧消费者不受影响；
  全仓当前没有读 `replay.json` 的消费方）。
- 人读报告里「因 id 无法对齐而跳过 N 条」**只在 N > 0 时输出**（#376 / R370-01：该计数在
  正常加载路径恒 0，恒 0 的告警行没有观测面）；兄弟行「id 带首尾空白、trim 后才对齐并计入
  分母 N 条」同理**只在 N > 0 时输出**（#396 / R396-F5：随仓 61 张夹具的 `release_id` 都不带
  空白 ⇒ 该行恒为「0 条」，同样没有观测面；>0 时仍必须看得见，#366 的可观测性不因此丢失）。
  两条都由 `report::tests::warning_lines_are_rendered_only_when_greater_than_zero` 双向钉住
  （0 ⇒ 不输出、>0 ⇒ 输出）。
- 手算锚点：`replay::tests::field_f1_hand_computed_on_wrong_release`（5 个字段的
  TP/FP/FN 与 F1 全部手算，不反推）；「未自动采纳不计入」由
  `field_f1_excludes_items_not_auto_written` 钉住；「同一 split 两条带空白 ⇒ 计 2」与
  「空白在 expected 指向的候选一侧 ⇒ 也计 1」由
  `field_f1_counts_every_trimmed_item_in_the_same_split` /
  `field_f1_counts_trimmed_when_truth_side_release_id_has_whitespace` 钉住（#376）。

## 标注原则

1. 候选必须是多源真实形态：同一张碟的不同版次/写法、部分曲目、错年份、VA 拍平、
   bonus track、KTV 伴奏等，不得从 `expected.release` 反推生成。
2. `expected` 标的是**正确行为**，不是「引擎现在的输出」：无法在近似候选间可靠区分时
   标 `review`；候选全不沾边时标 `none`；只有确定该自动采纳时才标 `auto`。
3. 改候选或 expected 必须重跑 `cargo test -p mt-eval` 与候选级门禁，并在 PR 说明原因。

## 剩余 AC（父 issue #8）

- [x] 字段级 F1（切片B：train / holdout 分别给，机器可读 + 人读；口径缺口见上）；
- [x] CLI 门禁入口（切片B：`mt-eval replay-gate`，失败 exit 1）；
- [x] fixtures ≥ 60 张（**当前 61 张**：首批 10 + 批次2 14 + 批次3 13 + 批次4 9 + 批次5 15；
  8 类必检硬例每类 ≥5 张（`live_remaster` 10 / `feat_collab` 8 / `multi_disc` 8），
  扩展类 `wrong_year_duplicate` 5 / `no_plausible_candidate` 4）；
- [ ] CI 接线（`mt-eval replay-gate` 进 CI；当前仓库 PR/push 不跑 CI，需随 tag/dispatch 方案落地）。

## 已知缺口（#351 评审登记 + 切片B / 批次3 / 批次4 / 批次5 更新）

- **失败路径**：切片B 用**合成夹具**端到端跑通「门禁失败 → 人读报告定位失败样例」
  （`tests/replay_report.rs` 在临时目录生成 8 类 + 1 条失败），但**出厂 61 张夹具仍全过**
  （批次2/3 也全是「正确行为 = 引擎现在的行为」），真实的失败夹具样本仍缺。
- **`mt-eval replay` 仍不做门禁判定**（保持 exit 0，语义不变）；门禁判定在新增的
  `mt-eval replay-gate` 上，`run_replay_gate` 与它共用 `gate_verdict` 的同一份口径。
- **字段级 F1 的鉴别力有限**：未写 `expected.fields` 时，决策正确则字段必然全对
  （ground truth 与预测是同一候选），F1 只在「auto 选错 release」时体现哪些字段幸存。
  #1053 已支持逐字段独立真值；随仓 61 张夹具尚未标注 `expected.fields`，仍是 0 条独立真值。
- **8 类必检硬例的 train 侧覆盖**（批次2 已补）：首批里 `live_remaster` / `feat_collab` 整类只在
  holdout，train 侧门禁实际只覆盖 6/8 类；批次2 给这两类各补了落在 train 的样本
  （`b-live-qcjcgiaqn` / `b-live-fqxofhhcn` / `b-feat-zfeqwcq`），现在 8 类都有 train 侧样本。
- **批次2 的 split 是哈希结果，不是挑选**：14 张新夹具里 13 张落 train、1 张落 holdout
  （`b-feat-raqbaeq`）。概率上偏低（约 4.7%），但 `stable_fnv1a` 就是这个结果——为凑比例去改
  id 等于手工指定划分，反而破坏「split 与 id 解耦」。holdout 仍有 5 张参与报告。
- **批次3 的 split 同样是哈希结果**：13 张里 12 张落 train、1 张落 holdout
  （`b2-multi-disc-per-disc-split`；F-3 追加的 `b2-feat-candidate-extra-collaborator` 按 id
  哈希也落在 train）。37 张合计 train 31 / holdout 6（16.2%，低于设计上的 30%），这是
  `stable_fnv1a` 的实际输出；没有为凑比例改 id。
- **批次4 的 split 同样是哈希结果**：9 张里 6 张落 train、3 张落 holdout
  （`b3-multi-disc-ikjaqh-kq-no-trackno` / `b3-live-local-marker` / `b3-wrong-year-reissue-review`）。
  46 张合计 train 37 / holdout 9（19.6%）。holdout 的 9 张里 6 张 auto、2 张 review、1 张 none，
  全部通过（holdout 只报告、不阻断门禁）。
- **批次5 的 split 同样是哈希结果**：15 张里 12 张落 train、3 张落 holdout
  （`b4-live-radio-edit-single` / `b4-live-duration-missing-candidate` / `b4-short-cjk-partial-rip`）。
  61 张合计 train 49 / holdout 12（19.7%）。holdout 的 12 张里 9 张 auto、2 张 review、1 张 none，
  全部通过（只报告、不阻断门禁）；没有为凑比例改 id。删掉的 `b4-wrong-year-pressing` 是重复覆盖
  （见「为什么删掉」），不是为凑 split。
- **门禁只断言 `(decision, release_id)`、没有分数下限**：纯分数级回归（例如
  `b2-japanese-fullwidth-latin` 的正确候选 0.9940 → 0.9300）在 `cargo test -p mt-eval` 与
  `replay-gate` 里**完全不可见**——判定仍是 auto、release_id 也没变。本目录用
  「承重信号与变异实证」那节的 M1–M11 变异来补这一层（改 mt-core 一处必须让某条判定变化），
  但那是人工跑的取证，**不是 CI 门禁**；门禁本身仍只看决策与 release_id。
- **10 秒时长硬约束**：判定级承重样本从 1 条增至 2 条 —— `b3-live-duration-boundary.jsonl`
  （酷狗 bootleg 冒用同名专辑、每首 +11 秒：M6 下 0.5178 → 0.9383，与正确源 0.9874 差 0.049 <
  margin ⇒ auto → review）与批次 5 的 `b4-no-match-same-album-name.jsonl`（伴奏版 −40 秒：M6 下
  top 0.1025 → 0.6040 ⇒ none → review）。这两条仍是**人工变异取证、不是 CI 门禁**（门禁只跑决策）。
  另一侧「候选缺时长（`duration_sec == 0`）走放行」：**订正**——此前本节写「仍无专门夹具」是错的；
  M9 去掉 `align` 的 `remote.duration_sec == 0` 放行后**既有 `b2-va-no-trackno.jsonl` 当场转红**
  （正确源 2/7 首缺时长，0.918 → 0.672）。批次 5 的 `b4-live-duration-missing-candidate.jsonl`
  把同一分支扩到整张 10/10 缺时长（0.9152，10 对全靠放行配上）。
- **`none` 期望的分辨率不足**：M6 下 `b2-no-match-skkboch-live` 的 top 分从 0.0916
  升到 **0.4620**（离 review 阈值 0.50 只差 0.038）却仍判 `none` ⇒ `none` 这条期望几乎分不出
  「明显没有候选」与「候选有点沾边」（批次 4 的 `b3-no-match-campus-skkboch` 同理：top 0.0838
  靠轨数罚分压住，不是靠语义距离）。批次 5 的 `b4-no-match-same-album-name.jsonl` 是第一批
  **不靠轨数罚**的 none（同名不同碟，top 0.3979 来自弱证据），但 M6 下伴奏版配上后 top 0.6040
  ⇒ review ⇒ **这条 none 仍依赖时长硬约束**，一并如实登记。提高分辨率需要更细的 `none` 口径
  （例如给 none 记一个分数上限），本轮没做。
- **`source_trust` 权重：批次 5 起有 1 条判定级覆盖；不补偿变体 1 条（非判别力）**：
  - **M7b（补偿）**：`trust` 权重归零但把 0.06 摊到其它维、**权重和保持 1.0** ⇒ 61 张口径下
    **1 条判定变化**：`b4-wrong-year-trust-only.jsonl`（两条完全相同的重复条目只差 trust
    0.96/0.06，margin 0.054）auto → review。**trust 权重因此第一次有判定级承重样本**
    （此前登记为「零判别力覆盖」，已订正）；注意 0.06 是**人为极值探针**，真实源可信度在 0.5–1.0，
    这条只证明权重有承重能力，不代表真实源分布；
  - **M7（不补偿）**：`trust` 权重直接置 0、权重和变 0.94 ⇒ 所有条目总分整体被压低，
    `b2-empty-missing-album` 从 0.8464 掉到 0.7900 ⇒ auto 变 review。这 1 条**靠绝对分跌破
    0.80**，不是 trust 的判别力；其余条目只掉分，**跌幅随该条 top 候选的 `source_trust`
    与配对数而变（46 张时实测 45 条：0.0054–0.0552；把唯一判定变化的 `b2-empty-missing-album`
    计入则为 0.0054–0.0564；中位 0.054）**（R411-4 订正后的实测口径，
    取代此前「普遍 −0.054」的笼统说法；批次 5 未按 61 张重跑 M7）。**实测方法**：worktree 内把
    `Weights::default()` 的 `trust` 从 0.06 改成 0（不补偿、权重和 0.94），
    `cargo run -p mt-eval -- replay` 产生的 46 条 top 分与基线逐条相减，46 条全部为正；跌幅 = `0.06 × top 候选 trust × (top 候选配对数 / 本地曲目数)`
    （trust 只乘进已配对的曲目，再按本地曲数取平均）。端点：0.0054 = 0.06 × 0.72 × 1/8
    （`cand-no-match-dyccg-skkboch`，8 首只配上 1 对）、0.0564 = 0.06 × 0.94（
    `b2-empty-missing-album`，10/10 全配上）；中位 0.054 = 0.06 × 0.90（全配对的常见情形）。
- **`year_sim` 单维只有 0.04 权重 < margin 0.05**：所以「年份错」**单独**永远无法把
  「更可信的错年再版」判下去——两源除此之外完全相同时只会落 review（那正是
  `a-wrong-year-duplicate` 的形态）。`b2-wrong-year-reissue-bonus` 的 auto 期望因此必须叠加
  第二个信号（缺 2 首原曲），承重信号占比已在该夹具 note 与本表如实登记（统一口径：
  缺曲 81.3% / 年份 13.1% / 专辑名 6.9% / 可信度 −1.4%；另一分组
  0.187 + 0.040 + 0.021 − 0.0042 = 0.2438，两种分组精确求和相同）；这不是夹具写错，
  而是口径的必然结果。
- **review 覆盖：批次4 补 1 条、批次5 再补 1 条**：批次3 的 13 条都是 auto/none（理由见
  「为什么没采用『保留 2017、把期望写成 review』」一节）。批次4 的
  `b3-wrong-year-reissue-review` 新增一条 review（同专辑重复条目只差再版名/年份/可信度，
  margin 0.0222 < 0.05）、`b3-no-match-campus-skkboch` 新增一条 none。批次5 初版的
  `b4-wrong-year-pressing.jsonl`（同碟不同压片 review）与 `b3-wrong-year-reissue-review` 重复
  （同专辑/同期望/同 0.85 支/同 holdout），已删除 ⇒ review 覆盖仍为 **5 条（train 3 + holdout 2）**，
  train 侧由 `b-empty-xcqhzkf` / `b-japanese-ocikq` / `empty-tags` 承担。
- **`year_sim` 把「差 1 年」当同年**（`|Δ| ≤ 1 → 1.0`）：只在本地/候选年份都存在时生效。
  批次3 的 `b2-feat-local-lost-collab` 初稿用「2017 独唱再录版 vs 本地 2016」时，
  独唱版年份维拿满分，正确候选只领先 0.037（< margin 0.05）→ 被正确判成 review；
  改成 2018 后才是「年份维真的 0 分」。这是既有口径（`a-wrong-year-duplicate` 的 review
  也源于此），**不是本批次引入的行为**，登记在这里免得下次误以为「差一年」会被罚。
- **半角片假名不在归一化的折半角范围**：`search::normalized` 只折 U+FF01–U+FF5E（全角 ASCII）
  与全角空格，半角片假名（U+FF66–FF9D）与全角片假名（U+30A0–U+30FF）是不同字符。
  `b2-japanese-fullwidth-latin` **刻意只用全角拉丁/数字**（会折半角）做差异形态，没有用半角カナ
  ——那是已知缺口，写成期望会把缺口固化成「正确行为」。批次4 的 `b3-japanese-limited-bonus.jsonl`
  同样只用全角拉丁（ＳＫＫＢＯＣＨ / ＯＫＶＣＧ），批次5 的 `b4-japanese-bracket-title.jsonl`
  只用「」标点差异，都没有引入半角カナ。两条的折叠覆盖都是
  **承重的**：M1 去掉 `fold_fullwidth` 后 `b2-japanese-fullwidth-latin` auto → review
  （0.9940 → 0.7260），`b3-japanese-limited-bonus.jsonl` 的 top 分 0.9928 → 0.8208（判定仍 auto，
  只比 0.80 高 0.0208——这正说明「分数级回归门禁看不见」的缺口）。
- **`b-*` / `b2-*` / `b3-*` / `b4-*` 夹具用的是「真实专辑 + 近似时长」**：曲目/标题/年份/版次按真实发行
  形态手写，时长取到秒级但不保证与某个具体版次逐秒一致（夹具只要求本地与候选**同源一致**，
  以及诱饵与本地有可解释的差异：bonus 曲数、版本标记、时长差 > 10 秒导致正确对配不上）。
  批次4 的 `b3-feat-credit-duplicate` 按对唱专辑的真实 credit 形态手写（鍐鎤瓗 & 帟鲻陯 /
  feat. / 反序），批次5 的 `b4-*` 同样按真实发行形态手写（NFK 演唱会、残嚗单曲、双碟编号、
  压片差异等），但逐曲 tracklist 与时长是近似值。不要拿它们当 discography 数据源。
- **批次 5 的订正与发现（评审 L1/L2 + 变异实测）**：
  - **L1**：夹具 `id` 统一 `cand-*`、候选 `release_id` 用源前缀；本文夹具引用改为**首次出现写
    文件名（含 `.jsonl`）**，批次 5 的表同时给夹具 id（此前个别地方用 id 或类名指代夹具，
    `ls`/`grep -l` 定位不到）；
  - **L2**：`b3-no-match-campus-skkboch.jsonl` 的 note 原写「同名曲是录音室版」，但 3 首同名曲
    时长与本地**逐秒相同**；`none` 实际由轨数罚 0.50（16 vs 6）把 0.5838 压到 0.0838 承担。
    note 已按真实判据重写，**expected 不变**（0.0838 < 0.50，判定仍 none）；
  - **M9 打红既有 `b2-va-no-trackno.jsonl`** ⇒ 此前「候选缺时长无专门夹具」的登记错误（已订正）；
  - **M10 下既有 `empty-tags.jsonl` 是 review→auto（dangerous，方向相反）** ⇒ 0.9 包含支此前已有覆盖，批次 5 只补「中英别名」形态；
  - **M6 下新 none 夹具会变 review** ⇒ 新 none 的「不靠轨数罚」成立，但仍依赖时长硬约束；
  - **判别力轴评审修订**：删掉与 `b3-wrong-year-reissue-review` 重复的 `b4-wrong-year-pressing`；
    M10（0.8140 vs kkbox 0.8170）、M11（0.8100，差 0.0264）、M5（restart-numbering 实为 review、
    no-candidate-year 0.9274/margin 0.039）按实跑订正；6 处「硬约束全挡住/0 对」改为
    「同曲对被挡 + N 对靠跨轨道巧合配上」并给出 `pairs_matched`；`b4-feat-connector-with` 删除文件里
    不存在的 `with` 诱饵说法；trust 0.06 标注为人为极值探针。
