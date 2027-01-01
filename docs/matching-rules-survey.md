# 音乐标签刮削「匹配与识别规则」主流做法调研

> 调研范围：MusicBrainz Picard、beets、SongKong、Lidarr，以及通用实体匹配/评估方法。
> 标注约定：**【文档】**= 官方文档明确写的；**【源码】**= 从源码读出的实现（文档未写或写得含糊）；**【推断】**= 我的解读，需自行验证。
> 所有结论附一手 URL（官方文档站/仓库源文件），未使用二手转述。

## 0. 一条主线：三种「匹配」不是一回事

领域里被混称为「匹配」的其实是三件事，规则完全不同：

1. **聚类（clustering / grouping）**：把散文件按「同一张专辑」分组。
2. **识别（identification / lookup / scan）**：给一个组或一个文件找候选 release / recording。
3. **对齐（track assignment）**：候选 release 的 tracklist ↔ 本地文件，一对一。

Picard 把三者拆成不同命令（Cluster / Lookup / Scan / 拖拽），SongKong 把三者压进一个「Fix Songs」流程但对「组」做全一致约束，beets 把 1 交给目录结构、2+3 交给 autotag。这个拆分方式直接决定了阈值该放在哪一层。

---

## 1. MusicBrainz Picard

### 1.1 流程：聚类 → （元数据 lookup 或 AcoustID scan）→ 选 release → 文件对轨

- **聚类**【源码】：`Cluster.cluster()` 按 `album` 标签做 key，key 先经 `tokenize()`（小写 + 去掉所有非字母数字字符，全空时才退化为去空格），即「The Wall」「the wall!」归为同一簇；albumartist 缺失时退到 `artist`；标签为空时用 `album_artist_from_path()` 从目录结构猜（只用于分组与簇标题，不写回标签）。<https://github.com/metabrainz/picard/blob/master/picard/cluster.py>
- **簇级元数据投票**【源码】：聚类后 `_aggregate_metadata()` 会把 `barcode/catalognumber/date/label` 提升到簇级，规则是「**超过半数文件有值**」且「单值标签全部一致 / 多值标签取交集」，不满足就删掉该字段，避免上一轮的脏值被复用。这条对「组级证据」很有参考价值。<https://github.com/metabrainz/picard/blob/master/picard/cluster.py>
- **两条识别路径**【文档】：`Lookup` 用现有标签查（可带 barcode/catno/date/label/tracks 一起查）；`Scan` 先算 AcoustID 指纹再查，官方文档明说「返回的专辑基于 best match，使用 Metadata options 里的 Preferred Releases 设置」。<https://github.com/metabrainz/picard-docs/blob/main/usage/retrieve_scan.rst>
- **文件对轨**【源码】：`Album._match_files()` 先走 MBID 快路径（recordingid / trackid，可按 recordingid+tracknumber+discnumber 逐级降级匹配），若 recordingid 与 trackid 指向不同 track，用 `length_score` 比时长决胜；MBID 都不中才走相似度路径，且必须 `similarity >= track_matching_threshold`（默认 0.4），否则丢进该 release 的 "Unmatched Files"。<https://github.com/metabrainz/picard/blob/master/picard/album.py>
- **颜色分级**【文档】：文件对轨结果按 green > yellow > orange > red 排序显示，green 最好；官方建议「一片红/橙说明可能猜错了，或原标签信息太少」。<https://github.com/metabrainz/picard-docs/blob/main/usage/match.rst>

### 1.2 候选打分：三层权重 + 分档合成（这是它最值得抄的部分）

**【源码】** `picard/matching.py` 把 release 匹配拆成三层：

```
identifiers : barcode 28, catno 22
similarity  : album 17, albumartist 6, totalalbumtracks 5, date 4
preferences : releasetype 10, format 2, releasecountry 2
```
（权重定义在 `cluster.py` 的 `CLUSTER_COMPARISON_WEIGHTS`，合成逻辑在 `matching.py` 的 `ReleaseMatchParts.combine_tiers()`）

合成不是「加权平均」，而是按标识符强弱分档：

| 条件 | 公式 |
|---|---|
| 无标识符 | `sim*0.9 + pref*0.1` |
| 标识符分 ≥0.9（强命中） | `0.85 + base*0.1 + pref*0.05`（identifiers 直接锁定） |
| 标识符分 ≤0.1（强冲突） | `min(0.3, base*0.3)`（封顶，相似度再高也不许翻盘） |
| 部分命中 | `id*0.4 + base*0.5 + pref*0.1` |

`base` 是 similarity 层的加权和，且会乘一个 **discriminator_penalty**：当「专辑名 ≥0.8 但 albumartist <0.4」时 ×0.6，若 trackcount 也 <0.4 则 ×0.5；Various Artists 组合豁免（有 MBID 时以 VA 的 MBID 为准，无 MBID 时按一张多语言 VA 名称表判定）。设计意图写在注释里：**同名专辑不能因为标题对上就带走一次错误匹配**。

<https://github.com/metabrainz/picard/blob/master/picard/matching.py>

### 1.3 单字段打分函数（可直接照抄的量表）

**【源码】** 同一文件内：

- 时长：`length_score = 1 - min(|Δ|, 30000)/30000`，即 30s 差归零、等长给 1.0；另有一个独立的 `length_mismatch_penalty`：|Δ|≤60s 不罚，60s→600s 线性降到 0.3 并封底，专门解决「差 1 小时和差 31 秒得分一样」的饱和问题。ISRC 已确认同一 recording 时跳过此惩罚。
- 日期：exact 1.0 / 同年 0.95 / 差≤2 年 0.85 / 一边有一边无 0.65 / release 无日期 0.25 / 差更远 0。
- 曲目数：多了按 `1-3*ratio`、少了按 `1-2*ratio`（偏向「少几首可能是多碟的一碟」）。
- ISRC：文件 ISRC ⊆ track ISRC → 1.0；有交集 0.8；一边为空 0.5（中性）；完全不相交 0。
- catno：精确 1.0（label 也一致）或 0.8（label 不一致）；近似拼写/分隔符差异给 ≤0.75 的部分分；MusicBrainz 的 `[none]` 占位符两侧都忽略。
- 偏好项：国家/格式按用户列表位置给 `(n-i)/n`；release type 首个给 `(0.5,1.0]`，未列出 0.5，被「discouraged」的类型直接给 `(0, 999)` 权重——**用超大权重+0 分实现「除非别无选择否则跳过」**。

### 1.4 有没有公开的匹配算法：有，而且是两套

- **簇→release**：`compare_to_release()` + `combine_tiers()`（上文），入口 `Cluster._match_to_release()`。
- **文件→track**：`compare_to_track()`，同样的三层结构，但 similarity 层换成 title/artist/length/tracknumber，identifiers 层换成 ISRC。
- **`find_best_match_with_margin()` 确实在 Picard 主仓**【源码】：`picard/matching.py`。签名与语义：

```python
find_best_match_with_margin(candidates, no_match, min_similarity=0.0, min_margin=0.0)
# 返回 MatchResult(similarity, result, reason)
# reason: None=confident / 'ambiguous'=best-second < min_margin（仍返回 best）/ 'below_floor'=best < min_similarity（返回 no_match）
```
它遍历候选时同时维护 best 与 second_best（`second_best_sim` 初值 -1.0，只有一个候选时 margin 检查被跳过），因此**「只有一个候选」不会被误判为 ambiguous**。调用方在 `Cluster._lookup_finished()`：`ambiguous` 时仍会自动落到该 release，但状态栏提示 "Best match for cluster … is ambiguous"；`below_floor` 则完全不匹配。<https://github.com/metabrainz/picard/blob/master/picard/cluster.py>

### 1.5 阈值默认值与 release 偏好（文档 + 源码对照）

- **【文档】** 「Minimum similarity」低于阈值的候选不展示；「Minimum margin between best and second-best」小于该 margin 就标记 ambiguous，「此时必须由你确认选哪个」；「Minimal similarity for matching files to tracks」低于则进入该 release 的 unmatched files；并明确写下取舍：「**降低百分比会提高命中率，代价是误报和错误匹配**」。<https://github.com/metabrainz/picard-docs/blob/main/config/options_matching.rst>
- **【源码】** 默认值：`match_min_similarity=0.25`、`match_min_margin=0.02`、`track_matching_threshold=0.4`、`ignore_track_duration_difference_under=2`（秒）。<https://github.com/metabrainz/picard/blob/master/picard/options.py>
- **【文档】** Preferred Release Types / Countries / Medium Formats：列表内按顺序加权，未列出者「中性、排在偏好之后、规避类型之前」，可用来降低匹配到 Compilation / Live 的概率。<https://github.com/metabrainz/picard-docs/blob/main/config/options_releases.rst>

### 1.6 字符串相似度：不是 Jaro-Winkler，是「归一化编辑距离 + 词级贪心」

**【源码】** `picard/util/astrcmp.py` 是归一化 Levenshtein（`1 - dist/max(len)`，可选 C 实现）；`picard/similarity.py`：

- `similarity(a,b)`：小写 + 去掉全部非字母数字后比编辑距离；
- `similarity2(a,b)`：按 `\W+` 切词，短的一侧逐词在长的一侧找最佳匹配，**匹配分 >0.6 就把该词从长列表中删掉**（避免一个词被重复使用），最后 `score / (alen + 0.4*len(blist))`——分母给「多出来的词」乘 0.4，等于**对候选侧冗余词打折、对被查询侧缺失词重罚**。

这套「贪心词对齐 + 分母惩罚」是本项目 `title_sim = token Jaccard 0.5 + 归一化 Levenshtein 0.5` 之外的一个现成替代方案。<https://github.com/metabrainz/picard/blob/master/picard/similarity.py>

---

## 2. beets：distance/penalty 体系

### 2.1 模型：带权 penalty 字典 → 归一化到 0..1 的 distance

**【源码】** `beets/autotag/distance.py`：

- `Distance` 持有 `{penalty_key: [float,...]}` 与 `tracks: {TrackInfo: Distance}`；
- `raw_distance = Σ sum(penalties) * weight[key]`，`max_distance = Σ len(penalties) * weight[key]`，`distance = raw/max`；
- 因此「加了几个 penalty 项」会改变分母——同一份元数据，字段多的一方分母更大。这是它和 Picard「固定权重和」最本质的差别，也是「distance 不可跨候选类型直接比较」的根源。
- 提供 `add_string / add_equality / add_priority / add_expr / add_number / add_ratio / add_data_source` 等原语，`add_priority` 就是「按用户偏好列表位置给分」。

**默认权重**【源码，`beets/config_default.yaml`】：
`album_id 5.0, track_id 5.0, artist 3.0, album 3.0, track_title 3.0, data_source 2.0, tracks 2.0, track_artist 2.0, track_length 2.0, media/mediums/year/track_index 1.0, missing_tracks 0.9, unmatched_tracks 0.6, country/label/catalognum/albumdisambig 0.5`。

### 2.2 歌曲级 vs 专辑级

- **歌曲级** `track_distance()`：时长（`track_length_grace` 默认 10s 内不罚，`track_length_max` 30s 归零，用 `add_ratio`）、标题（`add_string`）、艺术家（仅 `incl_artist=True` 且本地不是 VA 名称时）、轨号（允许 per-disc / per-release 两套编号）、`mb_trackid`、`mb_releasetrackid`（区分同一 release 内共用 recording 的 CD/SACD 层）、碟号。
- **专辑级** `distance()`：artist（VA 时跳过）、album、media（有偏好列表用 `add_priority`，否则与本地 media 等值比较）、mediums（`add_number`，多一张碟罚一份）、year（有 `preferred.original_year` 时按「离 original year 多远」算 ratio）、country（偏好列表优先）、label、catalognum、albumdisambig、album_id（等值）、**每首歌的 distance 汇总到 `tracks` 一项**、缺轨 `missing_tracks` 各 1.0、多余文件 `unmatched_tracks` 各 1.0。
<https://github.com/beetbox/beets/blob/master/beets/autotag/distance.py>

### 2.3 推荐等级：strong / medium / low / none，以及 `rec_gap_thresh`

**【源码，`beets/autotag/match.py::_recommendation()`】** 顺序判定（注意它是「分层 + 单候选 + 差距」三重条件）：

```
min_dist < strong_rec_thresh(0.04)            -> strong
min_dist <= medium_rec_thresh(0.25)           -> medium
只有一个候选                                    -> low
results[1].distance - min_dist >= rec_gap_thresh(0.25) -> low
否则                                            -> none
```
之后按 `match.max_rec` 逐 penalty key **降级**（默认 `missing_tracks: medium`、`unmatched_tracks: medium`）——即「缺轨/多文件最多只能拿到 medium」。`rec_gap_thresh` 的作用与 Picard 的 `min_margin` 同构，但语义相反：beets 要求**「第一名领先第二名足够多」才给 low 而不是 none**，Picard 是「领先不够多就标记 ambiguous 并要求人工确认」。

**自动 vs 人工**【源码，config_default.yaml】：`import.timid=no`、`quiet_fallback=skip`、`none_rec_action=ask`；`-q` 静默模式下「需要你判断的一律保守跳过」，`-t` timid 模式对一切都问。`match.ignored`（命中某 penalty 直接丢弃候选）与 `match.required`（缺某字段直接丢弃候选）是两个**结构性硬门槛**，比调权重更可预测。

### 2.4 曲目对齐：全局最优，不是贪心

**【源码，`match.py::assign_items()`】** 构造 `costs[i][j] = track_distance(item_i, track_j)`，然后 `lap.lapjv(np.array(costs), extend_cost=True)`——即 **Jonker-Volgenant 线性指派**，`extend_cost` 允许非方阵、未匹配项返回 -1，再据此算出 `extra_items` / `extra_tracks`。这解决了「同名曲目/纯器乐/轨号全错」时贪心会把两首歌对调的问题。相关算法背景见 <https://docs.scipy.org/doc/scipy/reference/generated/scipy.optimize.linear_sum_assignment.html>（scipy 同一族算法，矩形矩阵可解）。

### 2.5 artist/title 变体、feat.、版本、合辑怎么处理

**【源码，`distance.py::string_dist()`】** 三层处理：

1. **结构重排**：`"Something, The"` 归一为 `"The Something"`（`SD_END_WORDS = ["the","a","an"]`）；`&` → `and`。
2. **按模式删除并打折**（`SD_PATTERNS`，权重即「这部分差异最多算多少」）：
   - `^the ` → 0.1
   - `(ep|single)` → **0.0**（完全不计差异）
   - `featuring|feat|ft` 及其后全部内容 → 0.1
   - `(...)` / `[...]` 内容 → 0.3（即「(Remastered 2011)」这类版本标记只按 30% 计差异，而不是丢弃）
   - `(pt.|part) N` → 0.2
3. **基础距离**：`unidecode` 转写 → 小写 → 只留 `[a-z0-9]` → Levenshtein / max(len)。注意 `unidecode` 会把 CJK 转成拼音/近似拉丁串，这是它能「顺带」处理一部分中文的原因，也是它对简繁差异无能为力的原因（见 §4.3）。

**合辑**【源码】：`VA_ARTISTS = ("", "various artists", "various", "va", "unknown")`；专辑级 `album_info.va` 为真时不算 artist 距离，歌曲级 `item.artist.lower() in VA_ARTISTS` 时不算 track_artist 距离。**没有**「本地单人 vs 候选 VA 就扣分」这类反向规则。

### 2.6 musicbrainz 插件做了什么（以及没做什么）

**【文档】** 默认只用 `album` + `artist`（或 VA 的 MBID）去查；要加 track count、barcode、catno、label、country、media、year、alias 必须显式开 `extra_tags`；`search_limit` 默认 5；`data_source_mismatch_penalty` 默认 0.5（候选来自与本地既有来源不同的源时加罚，等价于 `match.distance_weights.data_source` 的软版本）。<https://github.com/beetbox/beets/blob/master/docs/plugins/musicbrainz.rst>、<https://github.com/beetbox/beets/blob/master/docs/plugins/shared_metadata_source_config.rst>

**【推断】** 插件本身**不做**打分/排序，只负责「把查询条件发出去、把结果包成 AlbumInfo/TrackInfo」；所有阈值与权重都在 core 的 `match.py`/`distance.py` 里。也就是说 beets 的「插件」层是**召回层**，不是**排序层**——这点常被误解。

---

## 3. 指纹优先 / 无人值守写入：SongKong、Lidarr、以及 beets 的 chroma

### 3.1 SongKong：组级全一致 + 不向用户暴露置信度阈值

**【文档/一手发言】** 作者在官方论坛明确描述其规则（这段比官网营销页更有信息量）：

- 先**分组**（类似 Picard 的 cluster），再综合「现有标签 + AcoustID 指纹 + 文件/目录结构 + Albunack IDs（类似抓轨时的 discid）」找候选，候选按**用户偏好**（如 prefer Vinyl）打分，选最佳；
- **只有当组内所有歌曲都能落到同一张专辑、且系统认为足够可信时才写入**；否则整组不动；
- **刻意不提供「置信度阈值」滑杆**：作者给的论据是——「有指纹但无标签的专辑」和「无指纹但标签完全正确」的专辑，硬算一个 confidence 分数会让后者被判低分而被拒绝；且「99% 情况下自动匹配是对的，剩下 1% 用 Match To One Album / Undo 处理」，还顺带指出「大量歌曲攒到最后一次性保存会造成 I/O 瓶颈，中途出错就全丢」。
- 流程上是 **Preview（预演，不改文件）→ 付费/确认 → Apply**；并提供 persistent undo 与「不一致项」报告。
<https://community.jthink.net/t/support-colour-coding-confidence/13374/6>

**【文档】** 官网：「SongKong is album focused, it groups songs intelligently into albums and **will only updates the songs in the group if it can match them to the same album**」；数据库为 MusicBrainz + Discogs + Bandcamp + 自建「Acoustid Album」（把 AcoustID 单曲重构成专辑，宣称多出约 100 万张专辑）。<https://www.jthink.net/songkong/en/fixsongs.jsp>

> 这条「组级全一致（all-or-nothing）」是**与 Picard/beets 最大的策略差异**：它把「部分正确」视为不可接受，用覆盖率换精确率。

### 3.2 Lidarr：固定常数阈值 + 距离模型（明说是从 beets 借的）+ 指纹兜底

**【文档，官方 wiki「Import Troubleshooting」页，2026-06，含源码索引】**

- 每个文件过一条 decision pipeline，**任何一条 spec 不通过就拒绝**；「错误的导入很难撤销，所以宁可拒绝也不猜」。
- 阈值（**是源码常数，不是配置项**）：
  - 新下载：专辑相似度 ≥80%（distance ≤0.20），**专辑内最差的一首** ≥60%（≤0.40）——一首烂歌拖垮整张；
  - 导入已有库：专辑仍 80%，但**排除** `missing_tracks`/`unmatched_tracks`；
  - 单曲独立导入：60%。
- 距离模型权重（明说 adapt 自 beets 默认值）：`recording_id 10.0, album_id 5.0, artist/album/track_title 3.0, track_artist/track_length/tracks/source 2.0, media_count/media_format/year/track_index 1.0, unmatched_tracks 0.9, missing_tracks 0.6, country/label/catalog_number/album_disambiguation 0.5`。「MBID 是主导信号，带正确 MBID 的文件几乎必过」。
- **指纹兜底触发条件**：专辑 distance >0.15、存在多余的本地文件、存在 MB 有而本地无的曲目、最差单曲 distance >0.40。开关 `Allow Fingerprinting`：Never / For new imports only（多数安装默认）/ Always。
- **不按 format 偏好挑版次**：`media_format` 权重低且只惩罚 MB 里标为 Unknown 的格式；想指定版次只有三条路——打对 Release MBID、manual import 手选、在专辑页切换 active release。
- **manual import 完全绕过 spec 管线**（只保留文件系统/DB 检查），即「人工复核」不是给自动结果打补丁，而是另一条独立通道。
- import list 只有标题时，由**服务端**返回第一条，客户端不做重排。
<https://wiki.servarr.com/lidarr/import-troubleshooting>（源文件：<https://github.com/Servarr/Wiki/blob/master/lidarr/import-troubleshooting.md>）

### 3.3 beets chroma：指纹是「候选来源」，不是「最终裁决」

**【文档】** chroma 插件把 AcoustID 命中**转换成 autotagger 候选**（需同时启用 musicbrainz 才能拿到专辑/曲目候选），否则只存 `acoustid_id`/`acoustid_fingerprint` 字段；文档直言代价是「CPU/内存显著增加、导入明显变慢」，并建议「先不用指纹，metadata 匹配往往比你想的好」。<https://github.com/beetbox/beets/blob/master/docs/plugins/chroma.rst>

### 3.4 指纹服务的原始语义（AcoustID）

**【文档】** `POST /v2/lookup`，必须带 `duration`（秒）与 `fingerprint`；返回 `results[].score`（0..1 的匹配置信度，来自指纹比对而非标签），`meta=recordings/releases/releasegroups/isrcs/...` 才带 MB 元数据；限速 3 req/s；2027-01-01 起 lookup 也需要 user key。<https://acoustid.org/webservice>

> 注意 score 的语义：它是**「这段音频匹配到该 AcoustID track 的可信度」**，不是「该 AcoustID 对应到你想要的那张 release 的可信度」。指纹只能定到 recording 级，定 release 仍要靠 §1/§2 的专辑级规则——这正是 SongKong 要做「Acoustid Album 重构」的原因。

---

## 4. 通用实体匹配 / 模糊匹配实践

### 4.1 字符串相似度的选型现状

| 方法 | 谁在用 | 特点/坑 |
|---|---|---|
| 归一化 Levenshtein | Picard（astrcmp）、beets（jellyfish）、Lidarr（artist/album/title） | 短串差异敏感；对换位（ab→ba）罚 2；对 CJK 按字符算，语义上等价于「字级」而非「词级」 |
| 词级贪心对齐 | Picard `similarity2` | 见 §1.6，分母对多余词打折 |
| Jaro-Winkler | 通用实体消歧常用（前缀加权，适合人名/短标题） | 对「前缀相同、后缀不同」友好，但 **对中文几乎无意义**（无共同前缀概念），且不做词序处理。<https://en.wikipedia.org/wiki/Jaro%E2%80%93Winkler_distance>、<https://rapidfuzz.github.io/RapidFuzz/Usage/distance/JaroWinkler.html> |
| token set / token sort ratio | 通用（fuzzywuzzy 起源，rapidfuzz 继承） | 先切 token、比集合交并，天然处理词序、「feat.」前后位置；对「子集」给高分（"A" vs "A feat. B" 接近 100），需要额外门槛 |
| 结构化降权（按片段打折） | beets `SD_PATTERNS` | 比换算法更有效：把 feat./版本/括号的差异**按比例**计入，而不是二值丢弃 |

**【文档】** rapidfuzz 的 `process.extract(score_cutoff=...)` 提供「带阈值的 top-k 召回」，`score_hint` 用于提前剪枝；`cdist` 可一次算 N×M 相似度矩阵（正是曲目对齐需要的输入）。<https://rapidfuzz.github.io/RapidFuzz/Usage/process.html>

### 4.2 候选召回（blocking）与对齐（assignment）

- **blocking / 分桶召回**：实体匹配的标准做法是先按强键分桶（如 albumartist 首字母、年份、barcode 前缀）再在桶内打分，避免 N²。Splink（Fellegi-Sunter 风格的记录连接库）把这件事显式建模为「blocking rules + m/u 概率 + EM 估计」，并明确警告「blocking rule 太松=慢，太紧=漏配」。<https://moj-analytical-services.github.io/splink/>、<https://en.wikipedia.org/wiki/Record_linkage>
  本领域的等价物：Picard 把 `artist+release+tracks+barcode+catno+date+label` 直接塞进 MB 查询（服务端就是分桶器）；beets 默认只发 `album+artist`；Lidarr 走自建 metadata server。
- **pairwise margin**：不要只信绝对分，要看「第一名与第二名的差距」。Picard `min_margin`（差太小→ambiguous，交给人）、beets `rec_gap_thresh`（差够大才敢给 low）。**两家独立实现都收敛到同一机制**，说明这不是某个项目的怪癖。
- **Hungarian / Jonker-Volgenant**：曲目对齐是标准的矩形线性指派问题。beets 用 `lap.lapjv(extend_cost=True)` 一次求全局最优（允许未匹配），scipy 的 `linear_sum_assignment` 是同族实现（modified Jonker-Volgenant，支持矩形）。贪心（按分数从高到低逐个占位）在「同名曲目」和「轨号错位」两种情况下会系统性出错。<https://docs.scipy.org/doc/scipy/reference/generated/scipy.optimize.linear_sum_assignment.html>

### 4.3 CJK 归一化与 romanization

这一块**四家主流工具都没有认真做**，属于本项目可以拉开差距的地方。可复用的标准件：

- **全半角 / 兼容字符**：Unicode NFKC 把 `ＡＢＣ１２３`、`㈱`、`½` 等兼容字符折叠为常规形式；NFC/NFD 决定「é」是一个码位还是两个，直接影响编辑距离。规范：UAX #15。<https://unicode.org/reports/tr15/>
- **简繁**：OpenCC 提供 `s2t`/`t2s`/`s2tw`/`t2hk` 等转换配置，并区分「字符级」与「词组级」转换（`邋遢`/`裡`/`著` 这类一对多必须靠词表）。<https://github.com/BYVoid/OpenCC>
  实践上要注意：**简繁统一是有损的**——「发」→「發/髮」不可逆，写回标签时不能用转换后的串覆盖原文，只能用于「比较用的归一化视图」。
- **罗马化（romanization）**：pypinyin 支持多音字、`lazy_pinyin` 非汉字透传、声调/无声调输出；用于「顾云舟」↔「Gu Yunzhou」这类跨语言比对时，只能作为**额外候选通道**（拼音命中给部分分），不能替代原名匹配——因为同音字极多（`张`/`章`、`丽`/`莉`）。<https://github.com/mozillazg/python-pinyin>
- **反例参考**：beets 的 `unidecode` 把 CJK 转成拼音串后与拉丁标题直接比编辑距离，实际效果是「中文标题之间几乎总是低分」，它自己也没打算解决这个问题。

---

## 5. 评估方法：precision/coverage、Wilson 下界、golden set、影子模式、drift

### 5.1 precision / coverage 的权衡在本领域是「明写的产品决策」

**【文档】** Picard 官方选项页原话：降低相似度百分比「may increase the chance of finding a match at the risk of false positives and incorrect matches」。<https://github.com/metabrainz/picard-docs/blob/main/config/options_matching.rst>
**【文档】** Lidarr 的选择相反：「错误的导入很难撤销，所以宁可拒绝也不猜」，并把 0.20/0.40 写死为常数。<https://wiki.servarr.com/lidarr/import-troubleshooting>
**【文档/一手】** SongKong 选择第三条路：不做单点阈值，改用「组级全一致」把「部分正确」整体排除。<https://community.jthink.net/t/support-colour-coding-confidence/13374/6>

→ 对本项目：**这是一个必须显式记录的产品取舍，而不是调参问题**。三种取舍对应三种失败模式（错配 / 覆盖不足 / 整组卡住），应在文档里写清选的是哪一种。

### 5.2 Wilson 下界：小样本下比较两个策略的正确工具

点估计 `p̂ = k/n` 在 n 很小时极不稳定（10 首里 9 首对 ≠ 90% 准确率）。Wilson score interval 给出下界：

```
center = (p̂ + z²/2n) / (1 + z²/n)
half   = z/(1+z²/n) * sqrt( p̂(1-p̂)/n + z²/4n² )
lower  = center - half
```
用途：**用下界而不是点估计做准入**（「只有 lower bound ≥ 0.9 的策略才允许无人值守」），以及在 golden set 分层后比较两个阈值/两个打分函数时避免被小样本噪声误导。<https://en.wikipedia.org/wiki/Binomial_proportion_confidence_interval>

### 5.3 golden set 分层

本领域天然的分层维度（从上面的规则里直接长出来，不是凭空设计）：

1. **证据强度**：有 MBID / 有 barcode 或 catno / 仅指纹 / 仅标签 / 仅文件名（对应 Picard 三层权重与 Lidarr「MBID 主导」）；
2. **结构**：单碟 / 多碟 / 合辑(VA) / 现场/精选/重发版（对应 `discount` 与 `releasetype` 偏好）；
3. **语言/字符集**：纯拉丁 / 中日韩 / 混排 / 带变音符号（对应 §4.3）；
4. **脏数据形态**：无标签、全错标签、部分缺轨、多余文件、时长错（对应 `missing_tracks`/`unmatched_tracks` 两个 penalty）。

每层单独报 precision/coverage，**不要报一个全局数字**——因为各层的最优阈值本来就不同（Picard 的 `track_matching_threshold` 与 `match_min_similarity` 是两个独立阈值，就是这个道理）。

### 5.4 影子模式（shadow / preview）

本领域已有的三个「影子模式」实例，可直接借鉴而不必引外部方法论：

- **SongKong Preview**：整库跑一遍、展示将做的修改、**一个字节都不写**，确认后才 Apply（官网把它作为核心卖点）。<https://www.jthink.net/songkong/>
- **beets `import.pretend`** 与 `-W`（只写库不写文件）、`beet -v import` 的 similarity 明细。<https://github.com/beetbox/beets/blob/master/beets/config_default.yaml>
- **Picard 的 Original vs New 双栏 + 颜色分级**：把「差异」直接呈现为可审阅对象。、<https://github.com/metabrainz/picard-docs/blob/main/usage/match.rst>

工程上等价的通用模式是「并行运行、只记录不生效、比对两套结果」。

### 5.5 drift 监控

本领域会漂的东西很具体：① 上游 schema/字段变化（MB 的 `[none]` catno 占位符、release type 新增）；② 指纹库覆盖变化（同一批文件几个月后能扫出更多）；③ 本地库结构变化（用户开始用多碟目录、开始存 DSD）。可监控的代理指标：`ambiguous` 比例、`below_floor` 比例、平均候选数、指纹命中率、人工改判率、`missing_tracks` penalty 出现率。

> 这一节是**实践建议**，没有找到「音乐刮削领域关于 drift 监控」的一手文档；Picard 的 `DebugOpt.MATCHING` 日志（打印 base/score/候选前 5 名）是目前见过最接近「可观测性」的内建实现。<https://github.com/metabrainz/picard/blob/master/picard/cluster.py>

---

## 6. 做法 → 问题 → 代价/风险 → 可借鉴度

| 做法 | 解决什么问题 | 代价 / 风险 | 对本项目可借鉴度 |
|---|---|---|---|
| 三层权重（identifiers / similarity / preferences）+ 分档合成 | 强标识符与弱偏好混在一个加权平均里会互相稀释 | 档位边界（0.9/0.1）是手调的；`sim` 与 `id` 量纲不同，跨域迁移要重标定 | **高**。本项目现在是单层加权和，缺「barcode/catno 一票定音」与「强冲突封顶」 |
| `min_similarity` floor + `min_margin` 双阈值 | 只卡绝对分，会在两个相近候选间瞎选 | 单候选时 margin 必须跳过，否则永远 ambiguous；`ambiguous` 仍要给出 best，否则可用性崩 | **高**。Picard 的实现（含 second_best 维护方式）可直接照搬 |
| 硬判别器惩罚（标题对上但 artist 冲突 → ×0.6/×0.5） | 同名专辑（Greatest Hits / Live / 同名首专）被标题单独带走 | 阈值敏感；必须给 VA 合辑开豁免，否则合辑全被罚 | **高**。成本极低（一个乘法），收益集中在这类高发错配 |
| 时长线性分 + 饱和区外二次惩罚 | 线性分在 30s 外饱和，「差 1 小时」与「差 31 秒」同分 | 多一个常数（60s/600s/0.3）；对现场版长尾可能过罚 | **高**。本项目 `duration_sim` 也是线性 `1-Δ/30`（Δ≥30s 归零），同样有饱和问题 |
| 时长/轨号作主消歧信号、且「最差一首」单独设阈值 | 整张平均分会掩盖一首错配 | 严格阈值会拒掉「只缺一首」的合法导入（Lidarr 因此对已有库排除 missing/unmatched） | **中高**。建议学「worst-track 独立阈值」，但按场景分档 |
| 全局最优一对一分配（lapjv / Hungarian）替代贪心 | 同名曲、纯器乐、轨号整体错位时贪心会成对调换 | 需 N×M 代价矩阵；N 大时有 O(n³)；代价函数设计错了会「整体偏移」 | **高**。本项目现在是「轨号优先、时长兜底」，属于贪心 |
| 结构化降权（feat./括号/EP/`, The`） | 版本标记与客串艺人造成假差异 | 规则是语言相关的（中文「（现场版）」需另写）；`unidecode` 对 CJK 有害 | **高**。比换相似度算法性价比高得多，且可解释 |
| 指纹优先 / 指纹兜底（而非全量） | 无标签文件无法靠文本匹配 | 5 万首全算数小时（本项目文档已算过）；指纹只能定到 recording，定不了 release | **高**。Lidarr 的四条触发条件是可抄的判据 |
| 组级全一致才写（all-or-nothing） | 半对半错的专辑比不改更糟 | 覆盖率下降；一张错就整组卡住，需要「组内豁免/手动拆组」出口 | **中**。可作为「无人值守」档位的默认，但必须配 `Match to One Album` 式出口 |
| 人工复核队列 + manual import 旁路 | 自动管线再严也有边界情况 | 复核成本高；旁路会绕过所有 spec，需单独审计 | **高**。本项目已有 ConfirmedPatch 闸门，天然是这条路的载体 |
| 阈值写死为常数 vs 可配置 | 可配置=用户背锅，写死=维护者背锅 | 写死难以适配长尾库；可配置会被调坏 | **中**。建议：默认常数 + 高级可调 + 改动留痕 |
| 颜色/置信度分级展示（green/yellow/orange/red） | 单一分数不可读，用户不知道该信谁 | 分级边界需与阈值一致，否则「绿色但没被采用」 | **高**。本项目已有 breakdown，补一个分级映射即可 |
| 「Preview 先行 + 持久 undo」 | 自动写入不可逆 | 存储与状态机复杂度上升 | **高**。与现有版本链 append-only 天然契合 |
| Wilson 下界做准入 | 小样本上点估计骗人（10 首 9 对） | 需要标注样本；下界偏保守会压低覆盖 | **中高**。适合放在「策略上线评审」而非在线决策 |
| golden set 分层（证据强度/结构/字符集/脏数据形态） | 单一全局指标掩盖分层退化 | 标注成本；分层后每层样本更少（需 Wilson 配合） | **高**。分层维度可直接从本文规则里取 |
| drift 监控（ambiguous 率、指纹命中率、人工改判率） | 上游数据与本地库结构都在变 | 需要长期埋点与基线 | **中**。先埋 3 个指标即可 |

---

## 7. 需要谨慎的地方（本文的边界）

1. **Picard 的权重与分档逻辑是 2026 年 master 的实现**，随版本变过（`combine_tiers` 的注释显示是较新重构）；引用具体数字时要连同 commit/日期一起引用。
2. **beets 的 `distance` 不可跨候选直接比较**（分母随 penalty 项数变化），文档没强调这点，是从 `max_distance` 公式推断的**【推断】**。
3. **Lidarr 的权重表来自官方 wiki 的整理**，wiki 自称 adapt 自 beets 默认值，并给了源码路径；我没有逐行核对 `Distance.cs`，若要写进正式报告建议再核一次。
4. **SongKong 的「不设置信度阈值」是作者在论坛的解释**，不是产品文档；官网只承诺「只在能匹配到同一张专辑时更新」。
5. **Jaro-Winkler 在本领域的实际使用**：Picard 与 beets 都**没有**用它（都用 Levenshtein 变体）；它更多出现在通用实体消歧/姓名匹配。不要写成「音乐刮削主流用 Jaro-Winkler」。
6. **没有找到**任何一家公开「margin 的具体数值是怎么调出来的」的实验记录；`0.02`（Picard）与 `0.25`（beets）差一个数量级，因为两者分数量纲不同（一个是 0..1 相似度，一个是 0..1 距离），**数值不可直接互相参照**。
