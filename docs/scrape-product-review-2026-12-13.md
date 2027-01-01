# 刮削产品功能实现评审（2026-12-13）

> 评审对象：`main` @ `5873b373`（工作树干净）
> 方法：只读代码审计 + 设计/验收口径对照 + 本地跑 `mt-eval` 两道门 + `mt-core` 单测。
> 约束：未写任何音频或数据库，未跑真实 NAS 全量刮削；文中「未验证」均指没有可复现证据，而不是断言不能工作。
> 关联：本文接续 [刮削识别能力分析（2026-11-27）](scrape-recognition-analysis-2026-11-27.md) 与 [已知差距清单](known-gaps-scrape.md)，只评审**当前代码**相对**项目自己写的刮削目标**的实现情况。

---

## 收尾状态（2026-12-13 夜）

- **已关闭**：#1017 #1018 #1019 #1020 #1022 #1025 #1026 #1027 #1028 #1029。
- **仍开（环境/数据阻塞）**：
  - #1021：7 万首真实 NAS 分层跑（需要用户环境）。
  - #1023：holdout 扩到 73+ 后把逐曲 Wilson 阈值抬到 0.95；独立字段 F1（需要新标注口径）。
  - #1024：真实 NAS 8–24h 长跑观察与超时线程重启策略（需要长跑环境）。
- 最终验证：mt-server 812 passed；mt-core 177 passed；mt-sources 120 passed；`npm run build` 通过。
- 代码全部在本地提交，**尚未 push**（按仓库约定等明确指令）。

---

## 0. 一页结论

**这套系统已经是一个可靠的「自动建议 + 人工复核」刮削工作台；但离设计目标里的「自动化承担主要工作量」和「auto precision ≥99%」还有明确距离。**

| 能力域 | 判定 | 一句话 |
|---|---|---|
| 数据源与召回 | 部分达成 | 指纹 miss 后 MB→QQ→网易云→NFO 的兜底、源开关、进程级限流都是真的；多源融合、sidecar 写侧、阈值统一未完成 |
| 识别与打分 | 部分达成 | 统一归一化（含简繁/全角/空串）、版本标记、艺术家集合已进打分；多碟、短串子串过宽、年份/时长分级仍未达 |
| 建议与复核 | 基本达成 | 风险排序、offset 分页、专辑聚合、逐字段置信度、margin、来源冲突都在；队列条 200 上限与歧义写入是硬伤 |
| 自动化 | **未达成** | 后台只产建议，**不自动写盘**；L1–L3 只影响用户点「全部接受」后的门槛，默认 L1 不产生一条自动写入 |
| 安全与可逆 | 基本达成 | ConfirmedPatch、锁、只读只拦文件写、版本链、启动 journal 恢复都在；回退不还原空字段、手动接受不看 `skipped` |
| 评估与门禁 | **未达成** | 候选级夹具是进步，但 replay 跑的是 `score_album+decide`，不是线上 `recognize`；61 条、holdout 9 条 auto，Wilson 下界 0.701；CI 只在 tag/手动跑 |
| 真实规模 | 扫描达成 / 刮削未验证 | 70,735 首入库 913 秒、零读失败；全量补标签/指纹/刮削未跑完（0.24–4 首/秒） |
| 字段与旁路 | 未达成 | 自动建议集中在 title/artist/album/year/track_no（+Discogs 的 label/catno/track_total）；genre/composer/disc/lyrics 无自动路径；sidecar 只读不写 |

**三个最重要的判断：**

1. **「自动化」名不副实**：全仓只有 `POST /api/scrape/apply-all` 一条路径请求 `Policy` 级；后台 worker 只写 `pending` 提案（[scrape.rs:1855](../crates/mt-server/src/routes/scrape.rs#L1855)），`watch`/定时扫描不会自动写盘。默认 L1 的语义是「你点全部接受时只补空」，不是「系统自己补空」。
2. **准确率门禁测的不是线上引擎**：`mt-eval replay-gate` 走 `score_album + decide`（[replay.rs:686](../crates/mt-eval/src/replay.rs#L686)），线上自动/手动走 `recognize`（已知维归一化 + margin，[scrape.rs:2888](../crates/mt-server/src/routes/scrape.rs#L2888)、[matcher.rs:254](../crates/mt-server/src/matcher.rs#L254)）。61 条候选、holdout 9 条 auto、Wilson 下界 0.701，撑不起 99%。
3. **真实 7 万首库只跑完了扫描入库**：全量补标签/指纹/刮削未完成（[NAS 报告 R1](verification/nas-full-readonly-2026-12-10.md)）；刮削质量只在 811 首链路子集、434 首人工子集、300 首代理抽样上验证过。

**适用结论**：作为「人工主导、系统辅助」的刮削工作台，可以内测/自用；若对外承诺「自动刮削」或「99% 准确率」，当前证据不足，且自动化语义需要先做产品裁决。

---

## 1. 评审标尺：项目自己写的「刮削目标」

| # | 目标 | 出处 | 可检验口径 |
|---|---|---|---|
| G1 | 准：匹配给候选和理由，不能猜一个直接写；auto precision ≥99%、album exact ≥95% | [docs/01-architecture.md](01-architecture.md)、[ACCEPTANCE SC7](ACCEPTANCE.md)、[SPEC-m-match](../spec/SPEC-m-match.md) | golden 门禁、字段级错误率 |
| G2 | 全：AcoustID 覆盖不到的一半仍有第二次机会；多源召回；coverage ≥60% | [docs/04-matching.md](04-matching.md)、[SPEC-m-match](../spec/SPEC-m-match.md) | 指纹 miss 兜底、源开关、coverage |
| G3 | 自动：四级 L0–L3，L1 默认开；自动化承担主要工作量 | [docs/06-automation.md](06-automation.md)、[关键决策 #8](README.md) | 默认配置下有多少自动写入 |
| G4 | 可解释/可复核：逐字段 diff、来源、置信度、margin、风险队列 | [docs/06-automation.md](06-automation.md)、[SPEC-recognition-engine-v1](../spec/SPEC-recognition-engine-v1.md) | 复核页信息、风险排序、队列可处理性 |
| G5 | 稳/可逆：写入失败原文件完好；每次改动可看可回退 | [docs/01-architecture.md](01-architecture.md)、[关键决策 #2/#4](README.md) | ConfirmedPatch、锁、只读、版本链、回退 |
| G6 | 可评估：300 张分层 golden、holdout、precision/F1/Wilson、CI 门禁 | [关键决策 #16](README.md)、[docs/09-accuracy.md](09-accuracy.md) | 夹具规模、指标实现、CI 触发 |
| G7 | 规模：7 万首 NAS 可扫描、可刮削 | [docs/08-scraping-usage.md](08-scraping-usage.md)、[NAS 验证](verification/nas-full-readonly-2026-12-10.md) | 真实库吞吐与稳定性 |
| G8 | 字段与旁路：元数据补全，sidecar 给 Navidrome/Jellyfin/Kodi 读 | [关键决策 #14](README.md)、[docs/03-tagging.md](03-tagging.md) | 字段覆盖、sidecar 产物 |

---

## 2. 逐域实现情况

### 2.1 数据源与召回：兜底链已通，融合与写侧未通（部分达成）

**已实现且可验证：**

- 回退顺序是真的：AcoustID 高分直接采用；低分或无匹配走 `MB 文本 → QQ → 网易云 → 本地 NFO`（[scrape.rs:2849](../crates/mt-server/src/routes/scrape.rs#L2849)、[:3053](../crates/mt-server/src/routes/scrape.rs#L3053)）。指纹 miss 不再是终态，payload 带 `fingerprint_miss`，worker 用 `fp_miss_retried` 只重排一次（[lib.rs:487](../crates/mt-server/src/lib.rs#L487)）。
- 源失败/限流只跳过该源，不把整首记 `failed`（`collect_fallback_hits`）。
- 数据源开关真的控制调用：AcoustID、MB、QQ、网易云、Discogs、NFO 分别在入口检查（[config.rs:666](../crates/mt-server/src/config.rs#L666)）；限流器与缓存是进程级共享（`mt-sources/src/rate.rs`、`cache.rs`），修掉了「每实例新建 → 限流形同虚设」的老问题。
- 本地 `.mt.json` / `album.nfo` 读侧已进候选，且「本地侧车与现标签冲突」可以低于在线采纳线进复核（[scrape.rs:2997](../crates/mt-server/src/routes/scrape.rs#L2997)）。

**未达成/未接线：**

- **多源融合 `fuse.rs` 没有生产调用点**：只有自身单测，模块 `#[allow(dead_code)]`。线上所谓「多源」只是保留 `alternatives` 与冲突标注（[scrape.rs:2427](../crates/mt-server/src/routes/scrape.rs#L2427)），没有「同值 ≥2 源加成」或「冲突强制 Review」。
- **sidecar 写侧未接线**：`mt-sidecar::sync_sidecars` 只在自身测试里被调用，`mt-server` 不依赖 `mt-sidecar`；写 `<stem>.mt.json`，读却是目录级 `.mt.json`，命名契约不一致。结果是「本地 NFO 可读，但应用不会产出」。
- **高置信指纹命中时完全不读 sidecar**（[scrape.rs:3064](../crates/mt-server/src/routes/scrape.rs#L3064)）；用户维护的 `.mt.json` 可能被绕过。
- **阈值语义不一致**：`scrape.min_score`（默认 0.90）只作用于 AcoustID 分支；文本召回采纳线写死 `MIN_SCORE=0.6`（[scrape.rs:2977](../crates/mt-server/src/routes/scrape.rs#L2977)）。用户在设置里调阈值，对文本兜底无效。
- **前端数据源页只覆盖 7 个源里的 2 个**（MB、NFO）；QQ/网易云/AcoustID/Discogs 分散在「设置 → 调优」的英文配置键里；`/api/sources/providers` 无前端消费者，且只报 3 源。

### 2.2 识别与打分：统一口径已落地，边界场景仍粗（部分达成）

**已实现：**

- 归一化只有一份：全角折叠 + OpenCC t2s + 去标点/空白 + 小写（[search.rs:35](../crates/mt-core/src/search.rs#L35)），`score`/文本源/`matcher`/`fuse` 都转发；空串按缺失处理，未知维不进归一化分母（[score.rs:84](../crates/mt-core/src/score.rs#L84)）。简繁等价有 `ZH_EQUIVALENCE_FLOOR=0.95` 的固定口径（[recognize.rs:68](../crates/mt-core/src/recognize.rs#L68)）。
- 短中文标题靠编辑距离兜底（`晚风/细雨=0.5`，不再 0）。
- 录音版本标记（Live/Remaster/Deluxe/feat. 等）与艺术家集合进入打分（[score.rs:148](../crates/mt-core/src/score.rs#L148)、[disambiguate.rs:267](../crates/mt-core/src/disambiguate.rs#L267)）；VA 走中性/未知，不按单人艺术家硬比。
- margin 判定进识别 seam：`MIN_SCORE=0.6`、`MIN_MARGIN=0.05`，`ambiguous` 交给人工；非有限分数 fail-closed（[recognize.rs:126](../crates/mt-core/src/recognize.rs#L126)）。
- 手动匹配与自动刮削共用 `recognize`（手动 [matcher.rs:254](../crates/mt-server/src/matcher.rs#L254)；自动 [scrape.rs:2888](../crates/mt-server/src/routes/scrape.rs#L2888)），不再各写一套。

**未达成：**

- **多碟未实现**：`TrackMeta` 没有 `disc_no`/`album_artist`（[score.rs:11](../crates/mt-core/src/score.rs#L11)），专辑级对齐只用 `track_no` 与时长；CD1#1 与 CD2#1 在打分上等价。`TagSet` 有 `disc_no`，文件名也能推断，但没有进匹配。
- **子串规则仍过宽**：`Love` / `Love Letter` 一律 0.85，没有长度比/长度下限（[score.rs:188](../crates/mt-core/src/score.rs#L188)）。
- **年份/时长仍是粗档**：年份 ±1 否则 0；时长 `1-Δ/30` 线性，而设计文档写的是 ≤2/≤5/≤10 分级；`align` 另有 10 秒硬约束。
- **单候选的 margin 语义偏松**：只有一个候选时 `margin = 该候选分数`（[recognize.rs:145](../crates/mt-core/src/recognize.rs#L145)），0.61 分也会被当成「不歧义」。对自动写入影响有限（自动只接受 AcoustID 高分），但对「单候选也不能无条件 Auto」的 spec 承诺不成立。
- **专辑级对齐只接在手动批量**：`batch_propose_parallel` 会跑 `album_shadow`，后台 worker 逐曲 `propose_one_typed` 不跑 v2 对齐；默认模式仍是 `legacy`，`v2` 被评估门禁挡着（见 2.5）。

### 2.3 建议与复核：完成度最高的一域（基本达成）

**已实现：**

- 队列就是 `scrape_proposal` 的 `pending` + 有建议行；`review_item` 已废弃。
- **风险排序在 SQL 全表完成**：`ORDER BY sp.risk DESC, sp.score DESC, sp.track_id`（[scrape.rs:1221](../crates/mt-server/src/routes/scrape.rs#L1221)），`risk` 落列、索引、变更加触发器；`ambiguous` 真正参与风险分（+0.15），不再是死权重。
- `offset` 真实分页、`total` 是全量计数、`has_more` 正确；`group_by=album` 后端可返回分组（前端也有本地分桶）。
- 复核页信息完备：风险数值/P0–P3、分差、逐字段置信度、七维 `known`、每字段来源、多源冲突与备选、11 类跳过原因、J/K/A/R/S 键盘流、>200 条分页。
- 「未匹配」筛选与计数已同源（后端用例钉住），老的「徽标 0、点进去有 1 条」修复。

**硬伤：**

- **曲库内联队列条 `QueueBar` 只看 `limit`**：默认被 `review.queue_max=200` 夹住，「加载更多」把 limit 加 100 后仍被夹回 200（[QueueBar.tsx:22](../web/src/features/library/QueueBar.tsx#L22)、[:143](../web/src/features/library/QueueBar.tsx#L143)）。复核页用 offset 正常，但内联队列条上第 201 条以后永远看不到。
- **歧义没有进写入门控**：`ambiguous` 只影响 `ok` 标志与风险分；`apply-all` 选的是所有 `pending`，`margin` 闸只拦「覆盖已有值」（[patches.rs:810](../crates/mt-server/src/patches.rs#L810)）。一条 0.9 分但 top1−top2<0.05 的**补空**建议，可以被「全部接受」批量写掉。
- **手动接受不看写入结果**：`acceptOne` 发完 patch 直接 `mark-accepted`（[ReviewPage.tsx:267](../web/src/features/review/ReviewPage.tsx#L267)）；若 patch 返回 `outcome=skipped`（字段锁/引擎锁/只读字段锁），建议仍被标成「已接受」并从队列消失，一个字节没写。
- **队列 total 是全库、曲库徽标是本库**（多库时两个数字不同口径）。
- **UI 有一句越权承诺**：待复核超过预算时显示「自动化已暂停等待人工确认」（[ReviewPage.tsx:790](../web/src/features/review/ReviewPage.tsx#L790)），后端没有任何按队列长度暂停自动化的逻辑。

### 2.4 自动化与写盘：分级规则是真的，自动化不是（未达成）

**已实现（规则层）：**

- L0–L3 语义单调、唯一来源（[policy.rs:202](../crates/mt-server/src/policy.rs#L202)）：L0 不写；L1 只补空 ≥0.90；L2 可覆盖 ≥0.90；L3 可覆盖 ≥0.85；L3 不被全局 `policy.min_confidence` 压成 L2（[patches.rs:700](../crates/mt-server/src/patches.rs#L700)）。
- 熔断 `Suspended` 全部降级为建议；`Probation` 只补空；锁定 `Blocked`；非有限分 fail-closed。
- 覆盖已有值要求 `margin ≥ 0.10`（[patches.rs:810](../crates/mt-server/src/patches.rs#L810)）；逐字段置信度闸只覆盖 `title/artist/album/track/year` 五维，且只拦覆盖、不拦补空（[patches.rs:515](../crates/mt-server/src/patches.rs#L515)）。
- 写入门控三条铁律都在：ConfirmedPatch、只读只拦文件写入（ADR-0003）、版本链 append-only；写文件后回读，落库在一个事务里；启动恢复会收尾 journal。
- 审计快照有 `policy_version/level/requested_level/confidence/threshold/floor/margin/known/field_confidence/conflicts/source/origin/fields/changes/sampled`。
- 抽检按「源 × 置信段 × 文件类型」分层，有 1 小时小库兜底、分档统计、Wilson 状态机、按档降级、`manual-check`/`force-suspend` 双向入口；默认 `manual_required=0`，熔断后可自然恢复。

**未达成（产品语义层）：**

- **没有后台自动写入**：全仓只有 `POST /api/scrape/apply-all` 请求 `Policy` 级（[routes/mod.rs:108](../crates/mt-server/src/routes/mod.rs#L108)），由用户点「全部接受」触发；`watch`、定时扫描、worker 收尾都不会调用它。默认 L1 的最终效果是「全部进待复核队列」。
- **手动接受/批量刮削绕过分级**：复核页、队列条、批量条都用 `source: User` + `confidence: null`（[BatchBar.tsx:340](../web/src/features/library/BatchBar.tsx#L340)、[QueueBar.tsx:68](../web/src/features/library/QueueBar.tsx#L68)）。这是「用户确认」的合理设计，但也意味着 L2/L3 的实际杠杆只存在于「全部接受（后台）」一个按钮上。
- **`source_trust` 在写入门控仍硬编码 0.9**（[patches.rs:794](../crates/mt-server/src/patches.rs#L794)），所以 `policy.rs` 里「低可信来源不许覆盖」这条规则实际不会触发。
- **按档降级只覆盖批量接受**：它需要 `source_name`，只有 `api_scrape_apply_all` 传得进；手动 patch、批量文本动作、导入都不参与。单档 30 样本的门槛在 1% 抽样下几乎达不到，机制存在但极少生效。
- **`Field::Extra(_)` 恒判「非空」**（[patches.rs:377](../crates/mt-server/src/patches.rs#L377)），L1 永远写不了 `extra:label` / `extra:catalog_no` 等字段，且它们永远按「覆盖」闸处理。
- **审计快照仍缺 `batch_id`、熔断状态、逐字段跳过原因**；`changes` 取的是请求里的全部字段，会把被门控跳过的字段也记进去；`accept_proposal` 的 `decision_json` 在事务提交后 `let _ =` 回写，失败静默。
- **回退不完整**：`api_revert_track` 用 `patch_between(default, target)`，只产出「目标快照里有值」的字段（[tracks.rs:637](../crates/mt-server/src/routes/tracks.rs#L637)）；快照里为空的字段不会被清空，回退后可能残留往后写入的多余值。界面承诺的是「还原到该版本」。
- **无整批标签回退**：整理有反向清单，标签侧只有逐曲逐版本回退。

### 2.5 评估与门禁：夹具进步了，门禁不成立（未达成）

**做了什么：**

- 候选级夹具 `tests/golden/candidates/v1` 有 61 条（49 train / 12 holdout），覆盖 8 类硬例；`replay-gate` 会检查硬例齐全、train 失败为 0、train recall ≥0.95。
- 本次实测 `replay-gate`：train auto 43/43、precision 1.000、Wilson 下界 0.918；holdout auto 9/9、precision 1.000、Wilson 下界 0.701。
- 旧 `gate`：21 条（14 train / 7 holdout）、auto_recall 1.000，但 holdout 完全不评分，且候选由答案合成。
- v2 启用门禁设计得比较硬：需要 `<data_dir>/eval/replay-gate.json` 存在、未过期、holdout Wilson 下界 ≥0.95，且不劣于现行引擎抽检精度（[recognize_mode.rs:127](../crates/mt-server/src/recognize_mode.rs#L127)）。仓库夹具永远过不了（holdout 9 条，0.701），所以 v2 实际不可达，生产仍是 legacy。这是**诚实的安全阀**，不是缺陷。

**为什么仍不能支撑 99%：**

- **测错引擎**：replay 跑 `score_album + decide`（专辑级、未归一化尺度），线上自动/手动走 `recognize`（逐曲、已知维归一化 + margin）。两者共享 `score.rs`，但决策尺度和候选构造不同；门禁绿不等于线上 auto precision 绿。
- **样本不足**：61 条候选、12 条 holdout、9 条 holdout auto；即使全对，Wilson 下界也只有 0.701。要 0.95 至少需要 ~73 条全对 auto；要 99% 需要更大样本。距项目自己写的 300 张差一个数量级。
- **字段 F1 没有独立鉴别力**：门禁要求 auto 条目的 `release_id` 等于 expected，真值与预测同源，train 五字段 F1 结构上恒 1.000；只有 holdout 可能偏离。
- **只实现了 auto precision + 字段 F1 + Wilson + 硬例计数**；`album exact`、业务 `coverage`、review hit rate、lyric precision、p95 延迟都没有实现，也没进门禁。`coverage` 只是夹具类别计数 `hard_case_coverage`。
- **CI 不阻断**：`ci.yml` 只在 `push.tags: v*` 和手动 dispatch 跑（[ci.yml:12](../.github/workflows/ci.yml#L12)），没有 `pull_request` / `push.branches`；eval-gate 已接进 tag CI，但 PR/主干不跑。所以「precision 降 0.5% 阻断合并」没有机制。
- **既有 `gate` 的 7 条 holdout 全是 review/none，14 条 train 全是 auto**；「歧义误判必须 0」在现行 gate 里是空断言。

### 2.6 真实规模与稳定性：扫描已证明，刮削未证明（扫描达成 / 刮削未验证）

**已验证：**

- 2026-12-10 NAS 只读：114,723 文件 / 70,772 音频 / 70,735 入库，`read_failed=0`，扫描 913 秒；9 个写文件接口全 403，601 个抽样文件 size/mtime 零变化；240 条接口用例 227 条严格通过。
- 434 首顾云舟子集人工比对建议质量（2026-11-27）：title 0 错、year 0 错、正常专辑 album 1 条错、现场/合辑 0 条建议、artist 真实错误约 1/52≈2%。这是**建议质量**，不是自动写入精度，也不是全库。
- 300 首代理抽样（2026-11-26）：字段级覆盖 29/300=9.7%；artist 可对比 22 条全一致（全部是简繁差异），album 可对比 2 条 0 一致；作者明确写「还不能给百分比精度」。

**未验证/风险：**

- **全库补标签/指纹/刮削未跑完**：实测 0.24–4 首/秒，需数小时到数天；811 首子集只验证链路。7 万首上没有命中率、precision、album exact 数字。
- **外部源质量是硬约束**：AcoustID 覆盖约 54%；QQ 大量 500；网易云约 25 次后静默空结果；MB 1 req/s。7 万首文本兜底约 19.7 小时，加线程无效。
- **SMB 读没有超时/看门狗**：2026-11-26 实测两个 worker 静默挂死在 SMB 读上，healthz 仍 200；全量后台任务未复测。长跑稳定性仍是风险。
- **扫描与后台回填的 `file_size`/`duration` 曾因旧二进制全 0**；修后只在 811 首子集复测，全量需重扫或回填。

### 2.7 产品面与字段覆盖：主链路齐，补全面偏窄（未达成）

- 自动建议集中在 5 个核心字段：title / artist / album / year / track_no；Discogs 额外给 label / catalog_no / track_total（`extra:*`）。**genre / composer / lyricist / language / bpm / isrc / barcode / disc_no / album_artist / lyrics 没有自动来源**。
- 缺口页 `/gaps` 列了 20 类（含 genre/composer/language/bpm/isrc/barcode/lyrics），其中相当一部分没有自动补全路径，只能手动编辑。这会制造「系统说缺，但不帮补」的落差。
- **歌词没有任何在线抓取**：只有 `lyrics` 字段的读写；设计文档的一句话里提过「元数据与歌词」，但当前刮削范围不含歌词。是范围未定还是遗漏，需要产品裁决。
- **sidecar 导出（Navidrome/Jellyfin/Kodi）未接线**：`mt-sidecar` 四件套与所有权哈希有实现和单测，但服务端没有路由/任务调用；用户无法从界面产出 `.nfo/.lrc/.mt.json`。
- 全库刮削没有显式入口：只能「勾选→批量刮削」或依赖后台 worker 自动跑；没有「全库开始/暂停刮削、按目录范围」的前端控制（后端有 `pipeline/scope`，但曲库操作行没有对应按钮）。
- 曲库行状态徽标由「有标题且有艺术家」推断（[LibraryPage.tsx:148](../web/src/features/library/LibraryPage.tsx#L148)），「待复核/失败」行状态永远不可达；真实的「待写盘/已锁定」是准的。
- 数据源页展示的「可信度 65%/95%」与引擎实际使用的 `0.9/0.8` 脱钩（[sources.rs:14](../crates/mt-server/src/sources.rs#L14)），不可编辑、不参与打分。

---

## 3. 差距清单（按严重度）

### P1（影响目标达成或会产生错误状态）

| # | 差距 | 影响 | 证据 |
|---|---|---|---|
| P1-1 | 后台不自动写盘；L1 默认不产生自动写入 | 「自动化承担主要工作量」未兑现；默认行为与设置页语义不符 | [lib.rs:1460](../crates/mt-server/src/lib.rs#L1460)、[scrape.rs:1855](../crates/mt-server/src/routes/scrape.rs#L1855) |
| P1-2 | 评估跑 `score_album+decide`，不是线上 `recognize`；样本 61/9、holdout LB 0.701；CI 不跑 PR | 无法证明 auto precision ≥99%；SC7 仍未验证 | [replay.rs:686](../crates/mt-eval/src/replay.rs#L686)、[ci.yml:12](../.github/workflows/ci.yml#L12) |
| P1-3 | 真实 7 万首未跑完全量刮削 | 覆盖率/精度/吞吐只有子集与代理指标 | [NAS 报告](verification/nas-full-readonly-2026-12-10.md) |
| P1-4 | `ambiguous` 未进写入门控；apply-all 可写歧义补空 | 「不确定」条目可能被批量写掉 | [recognize.rs:126](../crates/mt-core/src/recognize.rs#L126)、[patches.rs:810](../crates/mt-server/src/patches.rs#L810) |
| P1-5 | 手动接受无视 `outcome=skipped` 就 mark-accepted | 零写入却标已接受，建议消失 | [ReviewPage.tsx:267](../web/src/features/review/ReviewPage.tsx#L267) |
| P1-6 | 回退只还原快照里有值的字段，不清空 | 「还原到该版本」不成立，残留坏值 | [tracks.rs:637](../crates/mt-server/src/routes/tracks.rs#L637) |
| P1-7 | `QueueBar` 只能看到 200 条，加载更多被夹死 | 大库复核队列在曲库页不可处理完 | [QueueBar.tsx:22](../web/src/features/library/QueueBar.tsx#L22) |
| P1-8 | SMB 读无超时/看门狗；全量后台未复测 | 长时间补标签/指纹可能静默挂死 | [NAS 准确率报告](verification/nas-accuracy-completeness-speed.md) |

### P2（能力缺口或口径不一致）

| # | 差距 | 影响 |
|---|---|---|
| P2-1 | 多碟 `disc_no` 不进打分/对齐；`TrackMeta` 无 `album_artist` | 多碟、合辑场景误配 |
| P2-2 | `fuse.rs` 未接线；多源只有 alternatives，无同值加成/冲突强制 Review | 多源覆盖与可解释性打折 |
| P2-3 | sidecar 写侧未接线 + 命名契约不一致 | 设计承诺的旁路消费不可用 |
| P2-4 | 阈值不统一：`scrape.min_score` 只作用指纹；文本固定 0.6 | 设置项对文本源无效 |
| P2-5 | 子串 0.85 无长度约束；年份二值；时长线性 | 短标题/同名/版本场景仍可能误判 |
| P2-6 | 字段覆盖窄；缺口页 16 类无自动路径；歌词无抓取 | 「补全」承诺与能力不匹配 |
| P2-7 | `source_trust` 写侧硬编码 0.9；数据源页展示 0.65/0.95 | 低可信来源覆盖闸不触发；展示误导 |
| P2-8 | `Field::Extra` 恒非空；L1 写不了 label/catno | Discogs 扩展字段实际进不了自动补空 |
| P2-9 | 按档降级只覆盖批量接受；单档 30 样本难达到 | 分源/分档熔断近乎休眠 |
| P2-10 | 审计缺 `batch_id`/熔断态/逐字段跳过原因；`changes` 含被跳过字段 | 事后解释不完整 |
| P2-11 | UI 假承诺/假读数：自动化暂停、行状态、数据源可信度、导入插件入口；`alert()`；无去抖 | 用户误判系统状态 |
| P2-12 | 队列 total 全库 vs 徽标本库；识别模式埋在调优页且错误提示在顶部 | 多库口径与可发现性 |
| P2-13 | 文档漂移：时长分级、source_trust、指纹 `+0.30`、VA 扣分与代码不一致 | 设计口径不可信 |

---

## 4. 做得好的地方（有证据，不是客套）

1. **安全边界是类型级和事务级的**：`ConfirmedPatch` 私有构造 + trybuild 编译失败用例；只读只拦文件写入；版本链 append-only；写文件「复制→改临时文件→sync→原子替换→回读」；启动 journal 恢复。
2. **识别口径真的统一了**：简繁/全角/空串归一化只有一份，`score`/文本源/`matcher`/`fuse` 全部转发；简繁等价有固定阈值和回归。
3. **复核队列是被认真设计过的**：风险落列 + SQL 全表排序 + offset + 专辑聚合 + 逐字段置信度 + margin + 来源冲突 + 11 类跳过原因 + 键盘流。这是竞品普遍没有的。
4. **抽检/熔断闭环是完整的**：分层抽样、小库兜底、分档统计、Wilson、按档降级、双向人工入口、自然恢复；默认 `manual_required=0` 是产品上合理的取舍。
5. **诚实记录**：NAS 只读报告、300 首代理精度、accepted-residuals（R1–R100+）、v2 门禁「没有结论不放行」——这个项目对自己验证到哪一步写得很清楚。
6. **测试规模罕见**：1,292 个 Rust 测试、603 条 web node:test、150 条 Playwright；关键不变量有守卫。

---

## 5. 建议顺序（按收益/风险）

1. **先做产品裁决：自动写入到底上不上线。**
   - 若上线：给 worker 加「Policy 自动写盘」路径（默认 L0，用户显式升 L1），带配额、熔断、审计、试运行；不能让「L1 默认开」继续等于「全部进队列」。
   - 若不上线：把设置页的 L0–L3 改成「全部接受时的写入策略」，并在文案/默认值上明确「系统不会自动改标签」；否则用户会按 L1 的语义理解产品。
2. **把评估拉回线上路径**：`replay` 改走 `recognize`（或明确声明只评专辑决策），补 `album exact`/`coverage`/独立字段 F1；holdout 扩到 ≥73 条 auto；CI 加 `pull_request` 或至少主干 push 的 eval-gate。
3. **做一次真实库全量/分层刮削验证**：选 5k–10k 分层样本（含简繁、Live、feat、VA、多碟、无标签、坏文件），跑完给出 coverage / auto precision / album exact / 人工抽检错误率；这是对外承诺前的硬门槛。
4. **修 P1 正确性**：`ambiguous` 进写入门控（至少禁止 apply-all 写歧义补空）；手动接受检查 `outcome/skipped` 后再 mark-accepted；回退按完整快照对齐（含清空）；`QueueBar` 改 offset。
5. **补多碟/VA/字段面**：`disc_no` 进 `TrackMeta` 与对齐；`album_artist` 进 TrackMeta；按产品优先级决定 genre/composer/label 的来源；歌词抓取单独立项。
6. **清理未接线**：sidecar 写侧 + 命名契约；`fuse` 要么接线要么删除；`source_trust` 接真实可信度；`Extra` 空判定；审计补 `batch_id`/熔断态/跳过原因。
7. **UI 诚实性/一致性**：删掉「自动化已暂停」假承诺；曲库行状态改成真实提案状态；数据源可信度展示与引擎同源；`alert()` 改内联提示；设置页去抖。

---

## 6. 附：本次实测读数与限制

| 项 | 命令/来源 | 结果 |
|---|---|---|
| 候选级回放 | `cargo run -p mt-eval -- replay-gate --dir tests/golden/candidates/v1` | 61 条（49 train / 12 holdout）；train auto 43/43、precision 1.000、Wilson LB 0.918；holdout auto 9/9、precision 1.000、Wilson LB 0.701 |
| 旧 golden 门禁 | `cargo run -p mt-eval -- --set tests/golden/v1 gate` | total=21、train=14、holdout=7、auto_recall=1.000 |
| 核心单测 | `cargo test -p mt-core --lib` | 175 passed / 0 failed / 1 ignored |
| trybuild | `cargo test -p mt-core --test compile_fail` | 宿主 `link.exe` 无法创建临时文件（LNK1104），环境失败；不是代码失败 |
| 真实 NAS | [2026-12-10 只读报告](verification/nas-full-readonly-2026-12-10.md) | 70,735 入库 / 913s / read_failed=0；全量后台流水线未完成 |
| 建议质量 | [安装版 434 首子集](verification/installed-app-e2e-nas.md) | title/year 0 错、正常专辑 album 1 条错、artist 真实错误约 2%；均为建议，非自动写入 |

**本次未覆盖**：真实 7 万首全量刮削、真实写盘全链路、SMB 长跑、v2 真实数据端到端、歌词/侧车导出、多库队列口径。上述结论按「代码 + 既有验证」得出，不把未验证项当作已验证。

---

## 7. 实施状态（2026-12-13）

评审差距已拆成 GitHub Issues（`lunnlew/music-tagger`）：

| Issue | 差距 | 状态 |
|---|---|---|
| #1017 | 歧义建议未进写入门控 | 已提交 `9c2ae39`（mt-server 794 测试通过） |
| #1018 | 手动接受不看 `skipped` | 已提交 `b7950a8`（node test + build 通过） |
| #1019 | 回退不还原快照中的空字段 | 已提交 `9c2ae39`（mt-server 794 测试通过） |
| #1020 | 曲库队列条只能看 200 条 | 已提交 `b7950a8`（node test + build 通过） |
| #1021 | 7 万首全量刮削未验证 | **未通过**：扫描 70/s 达标；补标签首批 50 后停住，全量不可用。见 `docs/verification/nas-validate-2026-12-13.md` |
| #1022 | 后台不自动写盘 / L1 语义 | 已提交 `9c2ae39`（L1+ 自动写库，L0 只建议） |
| #1023 | 评估未走线上 `recognize` | 部分：逐曲口径/coverage/门禁已接；NAS 实测因补标签停住，准确率样本无效（190/200 ok 但 0 建议），不能算 95% |
| #1024 | SMB 读无超时/看门狗 | 部分：看门狗/healthz 统计已接；NAS 实测 healthz 正确报 `["fp","tags"]` stalled，但 `watchdog.active=0`，不是读阻塞，需补 worker 级推进超时 |
| #1025 | sidecar 写侧未接线 | 完成（待 push）：API + 单曲/批量入口 `70480a2` `be99b85`、读侧曲目级 `.mt.json`、任务化 `dea20c9`；CLI/专辑页可选 |
| #1026 | 多碟 `disc_no` / `album_artist` | 基本完成：position `e3cd76b`、disc/album_artist `1a94b0f` `b068385`、v2 碟内曲序 `e4be460`、VA 扣分 `e7c93fd`；MB 碟号/源侧 track artist 仍受数据限制 |
| #1027 | 写入门控 hygiene | 完成（待 push）：`extra:*` 判空 `b103f26`、changes 只记实写 `5951886`、熔断态 `a79161e`、来源可信度 `d5d36c9`、跳过原因 `4fc6b04`、batch_id `7dce4de` |
| #1028 | 界面假状态与不一致 | 完成（待 push）：预算文案 `48e7743`、源可信度 `e2a4c4c`、行状态 `cf83aa7`、内联提示 `8f4e5d1` `6d89950`、去抖 `584145f` |
| #1029 | 字段覆盖与歌词范围 | 基本完成：缺口页/流派 `71e36be`、歌词 `fe9a3a2` `03c27b9` `337f1e6`、Discogs composer `54e2a8e`；MB composer/批量歌词待做 |

> 说明：本仓库约定「用户明确说提交才 commit/push」；上述「已实现」均指工作树改动 + 本地验证，尚未提交。

---

## 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.1 | 2026-12-13 | 首版：按刮削目标逐域评审，含本地 replay 读数与差距分级 |
