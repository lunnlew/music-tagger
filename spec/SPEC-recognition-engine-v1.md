# SPEC-recognition-engine-v1 · 刮削识别引擎 v1

Status: proposed · 2026-11-27
Type: feature / correctness + measurement
Tracker: #1（`ready-for-agent`）

## Problem Statement

用户把几万首本地音乐接进来，期望系统替他把「这首到底是什么歌」认准。现在的问题是：

- **中文/繁体库会认错或认不出**。同一首歌的简体与繁体写法在主打分链路被当成两个不同的字符串；两三个汉字的短标题错一个字就归零；「feat.」「Live」「Remaster」「Deluxe」没有独立信号，只能靠子串碰运气。
- **指纹没命中就永远没有第二次机会**。AcoustID 查不到时系统直接记「无需改动」，不再尝试 MusicBrainz 文本、QQ、网易云，也不再看本地 NFO；而 AcoustID 的覆盖只有约一半。
- **同一首歌在不同入口得到不同结论**。自动刮削、手动「匹配」、专辑级评估各有一套打分和阈值；手动匹配能看到的 margin，自动写入看不到。
- **置信度不可解释、不可校准**。一个 0.93 可能来自指纹、可能来自文本相似度、也可能是固定的 0.5；同一条分数套在标题、艺术家、专辑、年份上，用户不知道哪个字段可信。
- **自动化分级名不副实**。界面提供 L0–L3，但应用自身的入口从不请求 L2/L3；熔断后「确认恢复」接口不存在；抽检精度只算全局一个数，无法定位是哪个数据源、哪一档置信度在失准。
- **复核队列在大库上不可用**。超过 `review.queue_max`（默认 200）的待确认在界面上处理不到；排序只在取出的窗口内正确；风险分里的「歧义」权重恒为 0。
- **准确率数字不可信**。评估集只有 21 张，候选由答案自身合成，holdout 从不评估，CI 只在发版时跑；这些数字不能支撑「自动写入 precision ≥ 99%」的产品承诺。

结果：用户要么不敢用自动写入，要么得逐首人工核对；「自动化承担主要工作量」这个设计目标没有兑现。

## Solution

把「识别」收敛成**一个纯函数式的识别引擎**，自动刮削、手动匹配、离线评估三条路径共用同一套归一化、相似度、字段打分、候选融合与决策规则。

引擎的输出不再是一个裸分数，而是：

- 排序后的候选；
- 每个候选的逐字段分数 + **已知/未知标记**；
- 总分、top1−top2 的 margin；
- 逐字段置信度；
- 来源一致性（哪些数据源支持这个值、有哪些冲突值）；
- `Auto / Review / NoMatch` 三态决策与可读理由。

在此基础上：

- 指纹没命中时进入文本召回，不再直接终态；
- 本地 NFO / `.mt.json` 作为高可信候选参与，而不是闲置；
- 自动写入按**字段**置信度 + margin 判定，L1/L2/L3 语义与界面承诺一致；
- 抽检精度按「数据源 × 置信度档 × 文件类型」统计，熔断可按档触发；
- 复核队列全局按风险排序、可真正分页、可按专辑聚合；
- 评估改成「候选级 golden + 固定夹具 replay」，holdout 必评，precision/F1/Wilson 进门禁，PR/主干都跑。

写入闸门、`ConfirmedPatch`、只读挂载 403、版本链 append-only、回退语义**保持不变**。

## User Stories

1. As a 中文曲库用户, I want 简体与繁体标题/艺术家在比较时视为同一写法, so that 正确候选不会因为用字不同被直接淘汰.
2. As a 中文曲库用户, I want 全角/半角、标点、空白、大小写统一处理, so that 从不同下载工具带进来的标签差异不会影响识别.
3. As a 中文曲库用户, I want 两三个汉字的短标题也有编辑距离容忍, so that 错一个字不会被判成完全不同的歌.
4. As a 收藏多个录音版本的用户, I want Live / Remaster / Deluxe / Acoustic / Demo / Instrumental 等标记参与比对, so that 我不会把现场版匹配成录音室版.
5. As a 听合作曲/对唱的用户, I want 艺术家按集合比较、主歌手优先, so that 合作信息不会被抹掉、对唱也不会被误杀.
6. As a 合辑/群星用户, I want Various Artists / 群星与单人艺术家被识别为不同语义, so that 合辑不会被硬配到某位歌手.
7. As a 多碟专辑用户, I want 碟号进入对齐与打分, so that CD1 第 1 首不会与 CD2 第 1 首等价.
8. As a 标签稀疏用户, I want 缺失维度从分母剔除而不是用 0.5 假装有值, so that 只有标题时不会出现「标题相等就 0.968」的假高分.
9. As a 同名不同歌的用户, I want 歌手/专辑/时长/版本形成硬约束, so that 同名但不同人的候选不会因为标题相同被采纳.
10. As a 日文/罗马字曲库用户, I want 假名与罗马字作为额外候选通道, so that 标题写法不同仍有机会命中, 但不会替代原名.
11. As a 指纹没命中的用户, I want 系统继续尝试 MusicBrainz 文本、QQ、网易云和本地 NFO, so that AcoustID 覆盖不到的那一半曲目仍有识别机会.
12. As a 文件名信息丰富的用户, I want 文件名假设（歌名-歌手-专辑、歌手-歌名等）进入自动召回, so that 整串标题查不到时还能拆开再查.
13. As a 有本地 NFO/.mt.json 的用户, I want 本地 sidecar 作为最高可信候选参与, so that 我自己维护的元数据不会被在线源覆盖或无视.
14. As a 有专辑目录结构的用户, I want 整张专辑做全局对齐, so that 轨号整体错位、缺轨、多文件时仍能对上.
15. As a 平铺曲库用户, I want 没有专辑结构时继续走逐曲识别, so that 不会被强行拼成假专辑.
16. As a 用户, I want 每个候选显示哪些字段是「已知」、哪些是「中性缺值」, so that 我能理解 0.5 不是「一半像」.
17. As a 用户, I want 看到第一名与第二名的分差, so that 两个都很像时我知道该人工确认而不是盲选.
18. As a 用户, I want 标题、艺术家、专辑、年份分别有置信度, so that 我不会因为标题很准就相信专辑也对.
19. As a 用户, I want 看到多个数据源的一致与冲突, so that 我能判断这个值是「大家都这么说」还是「只有一家这么说」.
20. As a 自动化用户, I want L1 只补空、L2/L3 才覆盖, so that 自动化级别与界面文案一致.
21. As a 自动化用户, I want L2/L3 在证据足够时真的可达, so that 我调高级别不是调了个寂寞.
22. As a 自动化用户, I want 覆盖已有值时要求更大的 margin, so that 「只赢一点点」的建议不会被自动写掉.
23. As a 自动化用户, I want 抽检精度按数据源与置信度档统计, so that 失准的源或档位能被降权/熔断.
24. As a 自动化用户, I want 熔断后能从界面确认恢复, so that 我不会被永久卡在「只能建议」状态.
25. As a 复核者, I want 待确认队列全局按风险排序, so that 最可能改错的条目排在最前面, 而不是先淌过几千条安全项.
26. As a 复核者, I want 队列能翻到第 201 条以后, so that 大库不会出现「看得到总数、处理不到」.
27. As a 复核者, I want 同一张专辑的建议聚合展示, so that 一次决策能处理 12 首而不是点 12 次.
28. As a 复核者, I want 看到每条为什么被拦下/为什么风险高, so that 我能判断是规则太吵还是确实有问题.
29. As a 维护者, I want golden set 是候选级而不是答案级, so that 评估测的是召回 + 排序, 不是「把答案喂进去确认管道能跑」.
30. As a 维护者, I want holdout 真正参与评估, so that 调权重时不会只在训练集上自嗨.
31. As a 维护者, I want precision、字段 F1、Wilson 下界进门禁, so that 「recall 1.000」不再被当成准确率.
32. As a 维护者, I want 评估在 PR/主干触发, so that 打分/源适配的回归在合并前就被拦住.
33. As a 维护者, I want 新规则先影子运行, so that 我能看到「会改变多少条、其中多少条现行是错的」再决定是否启用.
34. As a 维护者, I want 决策快照记录 margin、信号、逐字段置信度、生效阈值, so that 半年后还能回答「当时为什么自动写了」.
35. As a 维护者, I want 识别引擎是纯函数、可注入候选, so that 我不需要联网就能覆盖所有边界场景.
36. As a 用户, I want 写入仍然经过 ConfirmedPatch/锁/版本链, so that 识别变聪明不会牺牲数据安全.
37. As a 新用户, I want 数据源开关真的控制自动刮削用了哪些源, so that 我关掉某个源时它不会偷偷继续被调用.

## Implementation Decisions

### 1. 一个识别 seam

在 `mt-core` 新增纯识别模块（不依赖 IO / DB / HTTP / UI），作为**唯一**新增 seam：

- 输入：本地曲目查询（标题、艺术家、专辑、专辑艺术家、轨号、碟号、时长、年份、录音版本标记、字段来源与可信度）+ 来自各数据源的统一候选 + 版本化的打分配置。
- 输出：排序候选、逐字段分数、已知/未知掩码、总分、margin、逐字段置信度、来源一致性、`Auto/Review/NoMatch` 决策与理由。

自动刮削、手动匹配、`mt-eval` 都调用同一个识别函数；任何一条路径都不得再自己写一套「标题 + 艺术家」的简化打分。

### 2. 归一化只有一份

- 统一做 Unicode 兼容折叠（全角/半角、兼容字符）、小写、去标点空白、OpenCC t2s。
- 简繁转换只用于**比较视图**，绝不用转换后的字符串覆盖原标签值；这是有损转换（「发」→「發/髮」不可逆）。
- `score`、文本源、候选去重、`fuse`、`same_artist`、`script_only` 全部调用同一份归一化；删除各自的私有实现。
- 空串按「缺失」处理，不再返回 0 分；空串与缺值在 `known` 掩码里都标为 unknown。

### 3. 相似度

- 主算法：归一化 Levenshtein（`1 - dist/maxlen`）与 token 集合重叠的混合；短串（≤3 字符）必须走编辑距离容忍，不能只靠 bigram。
- 子串命中只在「较短串足够长、且长度比在范围内」时给高分；避免 `Love` / `Love Story`、`专` / `另一专` 这类过宽匹配。
- 英文按词、CJK 按字/词分别处理；不引入 Jaro-Winkler 作为主算法（对中文无前缀语义）。

### 4. 字段与信号

打分维度至少包括：

- 标题；
- 艺术家集合（token 化后 Jaccard + 主歌手命中）；
- 专辑；
- 时长（分级 + 超差软否决）；
- 轨号；
- 碟号；
- 年份（可接受值集合，而不是「差 1 年以内否则 0」）；
- 录音版本标记集合；
- 数据源可信度。

权重放在**版本化的打分配置**里，不在调用点硬编码；配置变更必须走 golden gate + 影子模式。

### 5. 录音版本与合辑/多碟

- 从括号、后缀、分隔符中提取录音版本标记（live / remaster / deluxe / expanded / acoustic / demo / instrumental / karaoke / cover / mono / stereo / edit / extended / session 等），两侧集合比较：一致 1.0、一侧为空 0.5、不等 0.1。
- 艺术家按集合比较；`Various Artists` / `群星` / `合辑` 与单人艺术家不按同一语义比较。
- 碟号进入曲目对齐与打分；多碟候选不能跨碟随意配对。
- 本地有专辑结构时启用专辑级全局对齐；平铺库继续逐曲，不强行聚类。

### 6. 候选召回与融合

- 每个数据源适配器输出统一候选：字段、时长、轨号、碟号、录音版本标记、源自评分、数据源可信度、外部 id。
- 指纹候选、MusicBrainz 文本、QQ、网易云、本地 NFO / `.mt.json` 走同一套候选结构；本地 sidecar 可信度最高。
- 指纹「没有匹配结果」不再是终态：进入文本召回；结果标记 `fingerprint_miss`，允许一次性重排，避免每轮重复打第三方。
- 自动链路接入文件名假设（整串 / 歌手-标题 / 歌名-歌手-专辑 / 去翻唱标记），命中即停，限制查询次数。
- 多源融合：同值被 ≥2 个数据源支持时加成（有上限），存在冲突值时强制 `Review`；保留 alternatives，不静默丢弃。
- 数据源顺序不再决定字段归属；同一字段的冲突由融合规则与 margin 决定。

### 7. 决策与置信度

- 决策使用「总分 + 相对 margin」：`margin < max(绝对下限, top × 比例)` 时判 `Review`；单候选也不能无条件 `Auto`。
- 覆盖已有字段的自动写入要求更严格的 margin（建议 ≥0.10；补空可以放宽）。
- 每个字段输出独立置信度；字段置信度来自该字段对应的证据（标题/艺术家来自 recording 级，专辑/年份来自 releasegroup/专辑级，曲序来自 tracklist/碟号，流派来自流派源）。
- 置信度必须可校准：按「数据源 × 字段 × 置信度档」统计实际正确率，原始分不再跨源直接比较。

### 8. 自动化分级

- `L0`：只生成建议。
- `L1`：只补空字段；字段置信度达到门槛才写。
- `L2`：可覆盖；字段置信度 ≥0.90 且 margin ≥0.10 才写。
- `L3`：可覆盖；字段置信度 ≥0.85 且 margin ≥0.10 才写；全局地板不得把 L3 变成 L2。
- `Probation` 只允许补空（等价 L1），不再与 `Auto` 行为相同。
- `source_trust` 使用真实数据源可信度，不再硬编码 0.9。
- 自动化级别、字段锁、业务锁、只读模式的现有语义保持不变；识别变聪明不能绕过写入闸门。

### 9. 复核队列

- 风险分使用真实的 `ambiguous`、字段关键度（artist/album 高于 year）、覆盖已有值、数据源可信度；不再把 `ambiguous` 硬编码为 false。
- 队列排序在数据库层或全量键上完成，不只在「取出的前 N 行」内排序；分页支持 `offset`。
- 支持按专辑聚合：一次展示「这张专辑 N 首、M 条建议、最高风险」，接受即逐首走现有 `accept_proposal`。
- 队列条目展示风险数值、跳过原因、来源与逐字段置信度。

### 10. 抽检与熔断

- 抽检统计按「数据源 × 置信度档 × 文件类型」分组；`precision_stat` 不能再把所有样本写成同一行 `audit`。
- 保留现有 Wilson 下界与状态机；`Suspended` 阻断 Policy 写入，`Probation` 只补空。
- 小库/低自动化率下不能永远零样本：按写入条数做概率抽样，批次只作为兜底。
- 恢复闭环：提供人工确认批次与强制熔断的 HTTP 接口；默认 `manual_required` 下能从界面恢复。
- 熔断、降级、恢复都写入决策快照与通知。

### 11. 决策快照

`tag_version.decision_json` 扩展为可审计的快照：

- 生效级别、请求级别、自动化状态；
- 总分、top2_margin、逐字段置信度；
- 数据源、来源一致性、冲突值；
- 生效的 `min_confidence` 与字段门槛；
- 批次 id、是否被抽检、跳过原因。

旧版本没有这些字段时按缺省值读取，不破坏历史。

### 12. 评估

- golden 改为**候选级**：本地曲目 + 候选集合 + 期望 release/recording + 可接受值集合；禁止用答案合成候选。
- 评估集先扩到 ≥60 张，覆盖 8 类硬例（简繁、短中文、Live/Remaster、feat./合作、VA、多碟、日文、空标签/缺时长）；300 张作为 GA 门禁，不阻塞 v1 实现。
- `mt-eval` 增加 replay：用录制的源响应夹具跑真实识别路径，不联网、确定性。
- 指标：auto precision、album exact、coverage、字段 F1、review hit rate、Wilson 下界；holdout 必须参与。
- 门禁进 PR/主干；规则变更必须先影子运行，输出「将改变 X 条、其中 Y 条现行是错的」。

### 13. 兼容与灰度

- 增加识别模式开关：`legacy` / `shadow` / `v2`；默认 `legacy`，影子通过后切 `v2`。
- 旧 `scrape_proposal.payload` 没有 margin/逐字段置信度时，按「单分数、仅 Review」处理，不自动写入。
- 旧 `precision_stat` 行保留为 `legacy-audit`，不参与新分档熔断。
- 现有 ConfirmedPatch、版本链、锁、只读、回退语义不变。

### 14. API 契约

- `POST /api/match` 候选增加：`known` 掩码、逐字段置信度、`margin`、`evidence`（哪些数据源支持、哪些冲突）。
- `GET /api/scrape/proposals` 支持真实 `offset`、全局风险排序、`group_by=album`；返回 `risk` 数值与 `reason`。
- 新增 `POST /api/automation/manual-check` 与 `POST /api/automation/force-suspend`。
- `GET /api/automation/state` 返回按数据源/置信度档的精度明细，而不只是全局 `{state, lb, samples, correct}`。
- `GET /api/sources/providers` 返回真实 `enabled` / `unavailable_reason`；数据源开关必须控制自动刮削实际使用的源。

## Testing Decisions

### 好的测试

只测外部行为：给定本地曲目与候选，得到可预测的排序、分数、决策与建议；不测私有函数、不测内部字段布局、不依赖网络与真实时间。表驱动用例优先，固定夹具保证确定性。

### Seam 1：纯识别 seam（唯一新增 seam）

在 `mt-core` 的识别模块上做表驱动测试：

- 归一化：简繁、全角、标点、空串；
- 短中文：晴天/雨天、晴天/晴；
- 版本：Live/Remaster/Deluxe/feat.；
- 合辑 VA、多碟、年份、缺时长；
- 艺术家集合：单人 vs 合作、主歌手 vs 客串；
- margin：单候选、同分、近分；
- 来源一致性：两源一致、冲突、单源；
- 决策：Auto/Review/NoMatch 的边界。

这是最高 seam，也是三条路径共用的唯一入口。

### Seam 2：刮削编排（复用现有可注入 seam）

在 `propose_one` 一层用 fake 数据源测试：

- 指纹命中且高分 → 不再问文本源；
- 指纹无命中 → 文本召回（MB → QQ → 网易云 → NFO）；
- 指纹低分 → 文本召回；
- 某个源 5xx/限流 → 换源，不把整首记 failed；
- 本地 NFO 高可信 → 优先/补空；
- 落库的 `status/score/margin/signals` 正确。

复用现有 `maybe_fallback_with`、`lookup_with`、fake `HttpGet` 的做法，不新造网络层。

### Seam 3：评估 replay（复用现有 golden seam）

- 候选级 golden 夹具 → 识别 → 指标；
- 同一输入两次运行结果完全一致；
- holdout 参与；
- 阈值扫描能显示 precision/coverage 权衡，而不是一条平线。

### Seam 4：API 契约（少量，覆盖用户可见行为）

- `/api/match` 返回 known/margin/field confidence/evidence；
- `/api/scrape/proposals` 风险排序、offset 分页、专辑聚合；
- `manual-check` / `force-suspend` 返回 200 并推进状态；
- 旧 payload 兼容（无 margin 时只 Review）。

### Seam review

新增 seam 只有 `mt-core` 的纯识别函数；刮削编排与 eval 复用已有的可注入 seam。若期望把 seam 放在 HTTP/API 层或数据库层，请在 issue 上指出——这会改变测试成本，但不改变用户可见行为。

### 先例

- `score` 的公式/边界单测；
- `matcher` 的场景评估（同名不同歌手/Live/feat./空候选）；
- `textsearch` 的硬门槛/简繁/margin 表驱动测试；
- `qqsource` 用 fake 搜索闭包测建议生成；
- `albumsource` 的 `lookup_with` 缓存与注入；
- `mt-eval` 的 golden 加载与门禁测试。

### 验收门槛

- 纯识别 seam 的 8 类硬例全部有测试，且简繁用例从 0.476 变为 ≥0.95（按新配置）。
- 指纹 miss 的曲目在编排测试中确实进入文本召回，并有一次性重排标记。
- 21 张旧 golden 不回归；新候选级 golden ≥60 张，8 类硬例全覆盖。
- PR/主干 CI 能跑 eval；holdout 有指标；precision/F1/Wilson 进门禁。
- 默认配置下熔断后能从界面恢复；Probation 只补空有测试。
- `precision_stat` 能按数据源/档位查询；不同源的 0.9 不再直接比较。

## Out of Scope

- L4「完全自动、无人值守」；本 spec 只让 L1–L3 名副其实。
- 在线学习/按用户行为实时改权重；只做离线校准与影子模式。
- 新增中文数据源、Deezer/酷狗等源适配；先修现有源的召回与融合。
- 歌词、封面来源扩展、播放、整理归档、写文件/回退语义变更。
- 古典音乐的 composer/performer 多角色模型；v1 只做版本/VA/多碟，古典留到后续。
- 钥匙串/凭据管理、插件宿主、WASM 沙箱。
- 全库强制重算指纹；保留现有「有真实标签优先」策略。

## Further Notes

- 本 spec 来自本仓的《刮削识别能力分析（2026-11-27）》与《同类工具匹配规则调研》。关键证据：主打分链路不做简繁统一；AcoustID miss 不再走文本源；L2/L3 无生产入口；`manual-check` 路由缺失；`precision_stat` 只写全局 `audit`；golden 21 张且候选由答案合成；CI 只在 tag/手动触发。
- 工作区里已有一个未提交的文本源简繁归一化改动，方向正确；实现时把它折叠进统一归一化，不要保留第二套。
- 简繁转换是有损的，只用于比较；任何写入值都必须是数据源原文或用户确认值。
- 建议实施顺序：先做纯识别 seam + 统一归一化 + 指纹 miss 兜底 + 评估 replay（P0），再做版本/时长/艺术家集合/字段置信度/融合/队列（P1），最后做 300 张 golden、影子模式、离线校准、古典/VA 专项（P2）。
- 本 spec 不替用户做产品决定：若「L2/L3 是否应该真正开放覆盖」需要产品裁决，先按本 spec 的 margin + 字段置信度 + 抽检门禁实现，默认仍可由用户把级别留在 L1。
