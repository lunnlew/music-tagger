# 候选级 golden v1（#8 切片A / 切片B / 批次2 / 批次3）

> 状态：2026-12-02 共 36 张（首批 10 + 批次2 14 + 批次3 12）。父 issue #8「候选级 golden + replay + CI 门禁」
> 的窄切片 A；切片 B（本目录 README 的「人读报告 + 门禁入口」「字段级 F1」两节）补上门禁 CLI 入口、
> 人读报告与字段级 F1；批次 2 把每个硬例补到 2–3 张真正不同的专辑（并加交叉类：多碟+合辑、
> 现场+合作歌手、空标签+缺时长/缺轨号、罗马字 vs 汉字）；批次 3 把规模推到 36 张——8 类必检硬例
> 各 4 张、两个扩展类各 2 张（新增形态见「批次 3」表，每条都在 `note` 里写明测哪种真实差异）。
> 与 `tests/golden/v1/` 的分工：v1 测「答案候选自己的分够不够」；本目录测**真实候选
> 列表**——候选来自多源，差异是真实世界的（艺人写法、Live/Remaster、错年份、部分曲目），
> **禁止从答案合成候选**。

## 为什么单独一套

`mt-eval::eval::candidates_for(album)` 用 `expected.release` 反推候选（decoy 也是答案变换）。
这能测打分尺度，但测不到「候选生成/取舍」本身错了：真实链路里正确 release 可能输给
同名的 Live/Remaster 版、错年份版或部分曲目源。本目录把候选**手写死**，replay 只跑
`mt_core::score_album` + `mt_core::decide` 这条真实识别路径。

## 文件与字段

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
| `b-script-fable.jsonl` | `script_variant` | 1 | train | auto | 简体/繁体 + 台版 2 首 bonus + 只回 3 首 + 同歌手精选 |
| `b-script-lokjyu.jsonl` | `script_variant` | 1 | train | auto | 粤语碟简繁 + 港版 bonus + 演唱会版时长整体拉长 |
| `b-short-changyou.jsonl` | `short_cjk` | 1 | train | auto | 两字碟名 + 单字曲名（脸/飞/你/童）+ 近名演唱会 |
| `b-short-wenbie.jsonl` | `short_cjk` | 1 | train | auto | 两字碟名 + 近名精选/KTV + 同歌手相邻年份专辑 |
| `b-live-nevermind.jsonl` | `live_remaster` | 1 | train | auto | 原版 vs Remastered vs 现场 vs Deluxe |
| `b-live-unplugged.jsonl` | `live_remaster` | 1 | train | auto | 本地曲名已剥 Live 标记；候选一侧带 (Live) / Deluxe |
| `b-feat-yuanfen.jsonl` | `feat_collab` | 1 | train | auto | 顿号连接的合唱 + feat. 写法 + 独唱版 + 现场版 |
| `b-feat-jintian.jsonl` | `feat_collab` | 1 | holdout | auto | 录音室对唱 vs 演唱会现场 vs 丢合作歌手（现场+feat 交叉） |
| `b-va-awesome-mix.jsonl` | `va_compilation` | 1 | train | auto | 电影歌集：**同曲目逐曲 credit vs 只给专辑级 Various Artists（拍平）** + 同系列 Vol.2 + 配乐版 |
| `b-multi-disc-phantom.jsonl` | `multi_disc` | 1 | train | auto | 双碟音乐剧（群星逐曲歌手）：拍平 1-18 vs 单碟 Highlights vs 2004 电影版（换演员/换曲目表的另一份录音）（多碟+合辑交叉） |
| `b-japanese-yukinohana.jsonl` | `japanese` | 1 | train | auto | 「華」vs 近形「花」+ 罗马字源 + 现场版；本地缺专辑年 |
| `b-japanese-lemon.jsonl` | `japanese` | 1 | train | review | 本地整体罗马字、候选汉字/片假名（罗马字 vs 汉字交叉）→ 应复核 |
| `b-empty-shengruxiahua.jsonl` | `empty_tags` | 1 | train | auto | 4 首空标签 + 1 首缺时长；台版 bonus/Remastered/部分源干扰（空标签+缺时长交叉） |
| `b-empty-pengyou.jsonl` | `empty_tags` | 1 | train | review | 5 首空标签且缺轨号；两个源完全相同且可信度相同（margin=0）→ 应复核 |

批次 2 之后各类张数：`script_variant` 3、`short_cjk` 3、`live_remaster` 3、`feat_collab` 3、
`va_compilation` 2、`multi_disc` 2、`japanese` 3、`empty_tags` 3；
扩展类 `wrong_year_duplicate` 1、`no_plausible_candidate` 1。

批次 3 新增 12 张（2026-12-02，文件名前缀 `b2-`；下表 split 由 id 哈希落在哪边决定，不是挑的）：

| 文件 | hard_case | 张数 | split | 期望 | 这一张在测什么 |
|---|---|---|---|---|---|
| `b2-va-mixed-credit.jsonl` | `va_compilation` | 1 | train | auto | 同一候选内**逐曲 credit 与专辑级 Various Artists 混排**（前 6 首有逐曲、后 2 首拍平）+ 整张拍平但可信度更高（0.90 vs 0.86）的源 → 混排正确候选仍应胜（margin 0.0651） |
| `b2-va-no-trackno.jsonl` | `va_compilation` | 1 | train | auto | 正确合辑**整张缺轨号 + 2 首缺时长**（轨号/时长维按 0.5 中性）vs 轨号时长齐全但整张拍平且少 1 首的源（margin 0.1927） |
| `b2-multi-disc-disc2-missing.jsonl` | `multi_disc` | 1 | train | auto | 拍平的正确双碟（第二碟轨号整体错位、轨号维被罚 0.9×0.10）vs **第二碟只回 4 首**的部分源（13/18）vs 单碟精选（margin 0.4949） |
| `b2-multi-disc-per-disc-split.jsonl` | `multi_disc` | 1 | holdout | auto | **按碟分开发布**的两条 release（碟名只差标点与碟号，归一化后只差 1/2 两个数字；各覆盖 8/16）vs 合为一张的拍平版 vs 2017 Remastered（14/16、年份错）（margin 0.3145） |
| `b2-wrong-year-reissue-bonus.jsonl` | `wrong_year_duplicate` | 1 | train | auto | 可信度更高的 **2004 数字再版**（多 2 首 bonus、年份错）不能抢 1992 原版；与 `a-wrong-year-duplicate`（两源完全相同只差 1 年 → review）形成对照（margin 0.1568） |
| `b2-no-match-bootleg-live.jsonl` | `no_plausible_candidate` | 1 | train | none | 现场 bootleg：源只回同歌手其它发行；精选里 8 首同名曲是**另一个现场版**（时长差 35 秒以上 → 同名曲对全被 10 秒硬约束挡住）；单曲源只覆盖 1/8（top 0.0916） |
| `b2-script-mixed-candidate.jsonl` | `script_variant` | 1 | train | auto | 本地繁体；**同一条候选内部繁简混排**（真实拼装源），靠曲目完整压过多 2 首 bonus 的更高可信度源（margin 0.0988） |
| `b2-short-cjk-no-trackno.jsonl` | `short_cjk` | 1 | train | auto | 单字专辑名《红》+ 单字曲名（红/以后）；正确候选**整张缺轨号**；1997 现场版时长 +60 秒以上（同曲对全被硬约束挡住）；2 首部分源与 KTV 版（margin 0.2390） |
| `b2-live-close-duration.jsonl` | `live_remaster` | 1 | train | auto | 现场版时长只多 **6–9 秒（落在 10 秒硬约束内 → 真的配上 11 对）**，只能靠 (Live) 标记 + 专辑名扣分，它还比原版更可信（0.95 vs 0.90）；2014 Remastered 的专辑名也带版本标记（margin 0.1112） |
| `b2-feat-local-lost-collab.jsonl` | `feat_collab` | 1 | train | auto | **本地丢合作歌手**（本地艺人是候选的子集 → 全 credit 候选艺术家只得 0.9），仍不能误选只写主艺人的 2018 独唱再录版（年份差 2）与 6 秒时长差（margin 0.0774） |
| `b2-japanese-fullwidth-latin.jsonl` | `japanese` | 1 | train | auto | 曲名**全角拉丁**（ＣＯＬＯＲＳ / ＰＡＳＳＩＯＮ）vs 半角（归一化折 U+FF01–FF5E 后相等）；罗马字源、现场 +75 秒版、群星精选（margin 0.2868） |
| `b2-empty-missing-album.jsonl` | `empty_tags` | 1 | train | auto | 3 首空标签 + 1 首缺时长；正确候选**没有专辑名**（专辑维整体按 0.5 中性：若按 0 分会从 0.8464 掉到 0.7764，跌破 0.80 auto 线 → 变 review）；对照 2017 Remastered（多 2 首 bonus）与 KTV 版（margin 0.1424） |

批次 3 之后各类张数（合计 36）：`script_variant` 4、`short_cjk` 4、`live_remaster` 4、
`feat_collab` 4、`va_compilation` 4、`multi_disc` 4、`japanese` 4、`empty_tags` 4；
扩展类 `wrong_year_duplicate` 2、`no_plausible_candidate` 2。

批次 3 的 12 张全部 `auto` / `none`（没有 `review`），**没有一个是为了让用例变绿改判定的**：
期望先按「正确行为」写死，再跑 `mt-eval replay` 逐条核对；唯一的返工是
`b2-feat-local-lost-collab` 的独唱再录版：初稿年份 2017（与本地 2016 只差 1 年 → `year_sim`
给 1.0）导致正确候选与它只差 0.037、被判 review；改用 2018 后（差 2 年 → 年份 0 分）
期望 auto 成立，夹具 `note` 与本节都记了这件事——`year_sim` 把「差 1 年」当同年是既有口径
（`a-wrong-year-duplicate` 的 review 也源于此），不是本批次引入的行为。

8 类必检硬例见 `mt_eval::replay::REQUIRED_HARD_CASES`；`wrong_year_duplicate` 与
`no_plausible_candidate` 是额外覆盖（多源年份冲突、无候选可认），不参与「8 类齐全」判定。

### 批次 2 的标注口径（两条 review 的理由 + 每条的实测分差）

- `b-japanese-lemon`：本地标签是罗马字（`Kenshi Yonezu` / `Cranberry to Pancake`），候选是
  汉字+片假名（`米津玄師` / `クランベリーとパンケーキ`）。罗马字与汉字之间没有词表可依
  （与 #8 的 english/romaji 缺口同源），引擎给 0.60（低于 auto 阈值）。标 `auto` 等于要求
  引擎会音译——那不是本轮的识别能力；标 `none` 又等于说「没有候选」——候选明明是对的。
  正确行为是**复核**（人工点一下 0.60 那个候选），因此 `review` + 优先核对 `mb-lemon-2018`。
  **这是「预期的暂时口径」，不是「正确行为」的终态**：等 #8 的罗马字→汉字归一化落地，同一张碟
  会 review→auto（引擎变好），那时**必须同步把本条 expected 改成 auto 并复核**——否则会记成
  「expected review 却 auto」的危险自动采纳（`is_dangerous`），引擎变好反而让门禁变红。
- `b-empty-pengyou`：两个源返回的曲目、标题、时长、年份、可信度**完全一致**（0.889 vs 0.889），
  margin = 0。这不是引擎的缺陷，是夹具故意的「无法在两者间可靠区分」；`review` 才对。
- 其余 12 条都是「正确候选应当赢」的形态，`auto` 不是抄答案：候选按真实源的差异手写
  （bonus 轨数罚分、版本标记 0.5 系数、部分曲目按本地曲数取平均、**拍平 VA 的艺术家维只按 0.5 中性计入**
  ——`b-va-awesome-mix` 的 `netease-awesome-mix-flat-2014` 只有专辑级 `Various Artists`、
  实测 0.9004（已过 auto 阈值）但输给逐曲 credit 的 0.9928，margin 0.0924 = 0.09（艺术家 1.0→0.5，
  即 0.18 权重的一半）+ 0.0024（trust 0.88→0.84），不是「少一维权重」；
  它抓的是「拍平源反而追平/反超」这一类回归——反向「VA 被当成 mismatch（0.0）而不是 neutral（0.5）」
  只会让分差更大、这条抓不到，那一面由 `mt-core::disambiguate::tests::artist_set_table` 的
  `("Various Artists","周杰伦",0.5)` / `("群星","张学友",0.5)` 两行钉住；`!va.known[1]` 只钉「维度被标记为
  未知」这一半，不钉相似度分支），
  分差都在 0.06 以上（最小 0.062，`b-feat-jintian`）。
- `b-multi-disc-phantom` 的 2004 电影版诱饵**不是同名换皮**：它按电影场次重排曲目、换了一批
  演员（`Gerard Butler` / `Emmy Rossum` / `Patrick Wilson`）、并多出片尾曲《Learn to Be Lonely》
  （19 首，实测 0.4210：被 album 名 + 演员集合 + 年份各自扣分，而不是只靠 artist 一刀切掉）。

### 文件名序 ≠ id 序（**故意的，别改回去**）

`a-wrong-year-duplicate.jsonl` 的文件名排在它的 id（`cand-wrong-year-duplicate-u87`）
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
- 当前基线（2026-12-02，36 张）：
  - train 30：expected_auto 26，auto 26/26 正确，auto precision 1.000，Wilson 95% 下界 0.871，
    auto recall 1.000，dangerous 0，失败 0；字段级 F1 分母 26，五个字段 F1 全 1.000；
  - holdout 6：expected_auto 4，auto 4/4 正确，auto precision 1.000，Wilson 95% 下界 0.510，
    dangerous 0，失败 0；字段级 F1 分母 4。
  - 复现：`cargo run -p mt-eval -- replay-gate --dir tests/golden/candidates/v1`（exit 0）。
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
- **口径与缺口**：夹具只有 `expected.release_id`，没有 `docs/09-accuracy.md` §25.3 的
  逐字段 accept 集合。因此 ground truth = expected release 的字段值、预测 = 引擎**自动采纳**
  的那个 release 的字段值（都从既有 per-fixture 结果推导，不新增夹具字段）。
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
  分母 N 条」同理**只在 N > 0 时输出**（#396 / R396-F5：随仓 36 张夹具的 `release_id` 都不带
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
- [ ] fixtures ≥ 60 张（**当前 36 张**：首批 10 + 批次2 14 + 批次3 12；8 类各 4 张、
  两个扩展类各 2 张已达标，缺口仍是「规模」——还差 24 张）；
- [ ] CI 接线（`mt-eval replay-gate` 进 CI；当前仓库 PR/push 不跑 CI，需随 tag/dispatch 方案落地）。

## 已知缺口（#351 评审登记 + 切片B / 批次3 更新）

- **失败路径**：切片B 用**合成夹具**端到端跑通「门禁失败 → 人读报告定位失败样例」
  （`tests/replay_report.rs` 在临时目录生成 8 类 + 1 条失败），但**出厂 36 张夹具仍全过**
  （批次2/3 也全是「正确行为 = 引擎现在的行为」），真实的失败夹具样本仍缺。
- **`mt-eval replay` 仍不做门禁判定**（保持 exit 0，语义不变）；门禁判定在新增的
  `mt-eval replay-gate` 上，`run_replay_gate` 与它共用 `gate_verdict` 的同一份口径。
- **字段级 F1 的鉴别力有限**：决策正确时字段必然全对（ground truth 与预测是同一候选），
  F1 主要在「auto 选错 release」时体现哪些字段还幸存；这是现有夹具结构（无逐字段
  accept 集合）的必然结果，已在报告口径里写明。
- **8 类必检硬例的 train 侧覆盖**（批次2 已补）：首批里 `live_remaster` / `feat_collab` 整类只在
  holdout，train 侧门禁实际只覆盖 6/8 类；批次2 给这两类各补了落在 train 的样本
  （`b-live-nevermind` / `b-live-unplugged` / `b-feat-yuanfen`），现在 8 类都有 train 侧样本。
- **批次2 的 split 是哈希结果，不是挑选**：14 张新夹具里 13 张落 train、1 张落 holdout
  （`b-feat-jintian`）。概率上偏低（约 4.7%），但 `stable_fnv1a` 就是这个结果——为凑比例去改
  id 等于手工指定划分，反而破坏「split 与 id 解耦」。holdout 仍有 5 张参与报告。
- **批次3 的 split 同样是哈希结果**：12 张里 11 张落 train、1 张落 holdout
  （`b2-multi-disc-per-disc-split`）。36 张合计 train 30 / holdout 6（16.7%，低于设计上的 30%），
  这是 `stable_fnv1a` 的实际输出；没有为凑比例改 id。
- **`year_sim` 把「差 1 年」当同年**（`|Δ| ≤ 1 → 1.0`）：只在本地/候选年份都存在时生效。
  批次3 的 `b2-feat-local-lost-collab` 初稿用「2017 独唱再录版 vs 本地 2016」时，
  独唱版年份维拿满分，正确候选只领先 0.037（< margin 0.05）→ 被正确判成 review；
  改成 2018 后才是「年份维真的 0 分」。这是既有口径（`a-wrong-year-duplicate` 的 review
  也源于此），**不是本批次引入的行为**，登记在这里免得下次误以为「差一年」会被罚。
- **半角片假名不在归一化的折半角范围**：`search::normalized` 只折 U+FF01–U+FF5E（全角 ASCII）
  与全角空格，半角片假名（U+FF66–FF9D）与全角片假名（U+30A0–U+30FF）是不同字符。
  `b2-japanese-fullwidth-latin` **刻意只用全角拉丁/数字**（会折半角）做差异形态，没有用半角カナ
  ——那是已知缺口，写成期望会把缺口固化成「正确行为」。
- **`b-*` / `b2-*` 夹具用的是「真实专辑 + 近似时长」**：曲目/标题/年份/版次按真实发行形态手写，
  时长取到秒级但不保证与某个具体版次逐秒一致（夹具只要求本地与候选**同源一致**，
  以及诱饵与本地有可解释的差异：bonus 曲数、版本标记、时长差 > 10 秒导致正确对配不上）。
  不要拿它当 discography 数据源。
