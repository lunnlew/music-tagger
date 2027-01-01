# 刮削系统：已知差距清单

> 来源：2026-11-24 两个只读探查 agent 的代码审读结果（后端流水线 / 前端与文档一致性）。
> 每条都带代码位置，可直接开工。**P0 已修**，其余按顺序做。

## P0（会导致丢数据或状态错）— 已修

| 问题 | 位置 | 修法 |
|---|---|---|
| 批量接受把「一个字节没写」的曲目记成 `applied` | `lib.rs` apply-all | 只认 `outcome == "written"`；被分级拦下 → 留在 `pending` 回复核队列；`noop` 不再误记 `failed` |
| 被分级拦下的建议在 `applying` 状态下被静默丢弃 | `patches.rs` `queue_for_review` | upsert 允许 `status IN ('pending','applying')` |
| 手动查出的 Review 级兜底建议被标成 `failed`，界面「点了没反应」 | `lib.rs` `api_scrape_propose` | 改用统一的 `proposal_status()`（与 worker 同一套判定） |
| 手动查询写死 0.85 阈值，用户调设置无效 | `lib.rs` `api_scrape_propose` | 缺省改用 `scrape_min_score()`；兜底值 0.95 → 0.90 与配置默认一致 |
| 三处「忽略」按钮调 `mark-applied`（语义是「已刮削成功」） | `QueueBar.tsx` / `DetailPanel.tsx` | 改调 `dismiss`；`TrackPage.tsx` 接受后改调 `mark-applied` |
| 单曲页逐条接受不过滤 `script_only` → 一键把简体标签改成繁体 | `TrackPage.tsx` | 跳过仅简繁差异的建议（与队列条/详情面板/后台批量一致） |

## P1（用户能用，但会绕）

1. **「不确定」被丢掉** ~~已修~~：`/api/match` 的 `pick{ambiguous,margin}` 现在接到界面上了——类型（`client.ts`）、页面（`MatchPage.tsx`）都读它；两个候选分数接近时**不再默认勾选第一个**，必须手动选一个才让写入，顶部还会给出「差多少分」的说明。
2. ~~**接受与「全部接受」语义不同**~~ — **已修（迭代 11）**：交互式接受（复核页逐条/批量/整专辑、队列条、详情面板、单曲页接受 / 只接受高置信度字段、批量刮削）与「全部接受」/后台自动写入现在走**同一道写入门控**（`patches::write_admission_for` + 字段锁 + `filter_by_policy` + 按档降级 + 逐字段置信度）。`source=User` 只标记发起者（审计），不再有豁免权；提案派生写入（`origin` ∈ `review` / `scrape-batch` / `scrape`）从 `scrape_proposal` 行取 score / margin / 来源名 / 冲突 / 逐字段置信度 / 歧义，置信度由后端以库里提案分为准（防客户端自报高分），请求自报级别也被「每库优先于全局」的生效级别封顶。被门控拦下的字段不标 accepted、留在复核队列并给出原因（部分写入时已生效字段从待确认提案剔除）；显式用户接受仍必须过闸门——要覆盖就调整生效级别 / 置信度 / 解锁，或到单曲页手动改字段（Q14 动作形状，见 §19.2）。口径与取舍见 `docs/06-automation.md` §19.2；后端用例在 `crates/mt-server/src/patches_write_guard_tests.rs`（`interactive_accept_matches_policy_*`、`request_declared_level_is_capped_by_effective_library_level`、`interactive_accept_cannot_forge_confidence`、`interactive_and_policy_accept_agree_when_writable_and_audit_stays_distinguishable`），前端守卫在 `web/scripts/accept-outcome.test.mjs` / `reason-label.test.mjs` / `scrape-batch-plan.test.mjs`。
3. ~~**队列硬上限 200 且无分页**~~ — **已修**：接口支持 `limit`/`offset`/`track_id`，并返回**真实总数**（原来 `total` 是本页条数，和侧栏数字对不上）；队列条按页加载、显示「已加载 N / 总数」；详情面板与单曲页改用按曲目过滤，不再拉全量再本地 find。
4. ~~**重查无入口**~~ — **已修**：曲库页「未匹配」旁加了「强制重查」按钮，调用一直存在但没人用的 `/api/scrape/recheck`（最多 200 首，进度在任务中心）。
5. ~~**任务中心看不到刮削进度**~~ — **已修**：概览加了「刮削 done/total」胶囊。
6. ~~**「失败」chip 出现两次**~~ — **已修（迭代 10）**：曲库页移除常驻「失败 N · 重试」按钮和筛选菜单里的「只看失败」，合并为视图 tab 组的单个「失败」chip（`web/src/features/library/LibraryPage.tsx` 的 `viewtab-failed`，负责筛选）；「重试失败项」只在失败筛选激活且确有失败项时出现（`retry-failed`）。守卫测试 `web/scripts/scrape-failure-entry.test.mjs` 钉住旧入口不得回归。
7. ~~**`/api/sources/providers` 是占位**~~ — **已修**：路由改用适配器真实状态——`crates/mt-server/src/routes/config.rs` 走 `provider_statuses()`，直接回 `s.enabled` / `s.unavailable_reason` / `s.state`（四态：`unconfigured` / `disabled` / `default_off` / `enabled`，issue #338 选项 A；「用户从没动过开关」不再被说成「已在设置中关闭」）。MusicBrainz 的开关也已接入该清单（issue #338 附带发现）。测试：`discogs_explicitly_disabled_is_reported_unavailable`、`providers_route_distinguishes_all_four_source_states`、`providers_route_distinguishes_three_states_and_matches_unified_judgment`（注释点名 issue #103）。
8. ~~**`acoustid.enabled` 两套存储**~~ — **已修**：根因是配置值存在两个命名空间（`config.acoustid.enabled` 与 `acoustid.enabled`）。现在配置项统一用**裸键**存 `preference` 表，旧键在启动时一次性迁移（`config::migrate_legacy_keys`）。
9. ~~**进度口径错位**~~ — **已修（迭代 10）**：`scrape_progress`（`crates/mt-server/src/routes/scrape.rs`）统一按「带 chromaprint 指纹的曲目」统计：`total` 是 chromaprint 指纹行数，`processed` 是这些曲目里已有 `scrape_proposal` 行的数量（`processed <= total`），近 10 分钟速率 `recent` 同样 join 该集合；`/api/scrape/state` 与 worker 写进 `job` 表的进度共用这一口径。无指纹的文本召回建议不再混入分子/分母/ETA。测试 `scrape_state_progress_and_eta_share_fingerprint_scope`（`crates/mt-server/src/tests.rs`）。

## P2（能力缺口，按收益排序）

1. **匹配引擎没接线** ~~部分已修~~：`mt-core::score`（文档 §7.3 的七维公式，含 breakdown）已经接进 `/api/match`——候选分数不再只有「标题+艺术家」，时长/专辑/年份都参与，且界面能展开看「为什么是它」。`mt-core::align`（专辑级匈牙利联合对齐）**仍未接线**：86% 平铺的库没有专辑结构，用不上；等有专辑的库再谈。
2. ~~**自动化分级语义错位**~~ — **已修**：文档 §19.2 与代码的级别定义对不上，而且**代码本身是反的**（L2 覆盖阈值 0.85 比 L3 的 0.95 更松 → 用户读「L3」以为是「更自动」，实际更保守）。现在按「级别越高、机器做得越多、门槛越松」重排：L0 只建议 / L1 只补空 ≥0.90 / L2 可覆盖 ≥0.90 / L3 可覆盖 ≥0.85；界面文案改成描述实际行为；文档改成与实现一致（原来写的 L3=重命名归档、L4=永不自动都没有对应实现）。仍然缺：L2 的解锁条件（抽检 Wilson 下界）未实现。
3. ~~**熔断从不生效**~~ — **已修**：闭环整条接上了——自动写入（Policy 来源）每 N 次抽一条进 `audit_sample` → 设置页「抽检待办」由用户判「对/错」→ 写 `precision_stat` → Wilson 下界 → 熔断状态机 → `patches.rs` 现在**真的读**熔断状态（以前硬编码 `CircuitState::Auto`），熔断期间任何自动写入都降级为建议。
4. ~~**按库策略是死设置**~~ — **已修**：`lib_level_{id}` 被写入并回显，却从不参与判定（`effective_automation_level` 只读全局值）。现在每库级别**优先于全局**、留空 = 跟随全局；新增测试断言四种组合。`lib_excludes_{id}`（每库排除目录）也已接上：扫描时 `scanim.rs:124` 调 `libraries::excludes_of`（`libraries.rs:168`）传给 `mt_scan::ScanRules.exclude_paths`，守卫测试 `library_excludes_are_applied_while_scanning`（`scanim.rs:709`）断言被排除目录不入库；库列表的回显读取在 `io.rs:174`。**已修**。
5. ~~**复核队列文档与实现是两回事**~~ — **已修**：文档 §19.6 改成与实现一致（队列就是 `scrape_proposal` 的 pending 行；`review_item` 表标注为未使用），并把队列排序从 `score DESC` 改成**按风险排**（低置信 + 覆盖已有值 + 文本源 = 风险高，排最前，附 P0–P3 标签）。原来「最安全的排最前面」——用户要先淌过几千条安全项才碰到可能改错的。仍未实现：精确 expected_loss、跨专辑批量决策、抽样分层。v0.10（2026-11-29）已补上同专辑分组展示（整组接受仍逐首走写入门控）与风险数值 / 逐字段跳过原因的展示。
6. ~~**决策审计未实现**~~ — **已修**：`tag_version` 加 `decision_json` 列（schema v22），每次写入都记下 `{policy_version, level, requested_level, confidence, source, fields, changes, sampled}`；版本接口把它一起返回，历史版本页显示「自动写入 L1 / 置信度 93% / 改了 2 个字段 / 已进抽检」。**仍缺**：`top2_margin`（写盘时拿不到候选分差）与 `batch_id`（请求里没有）。
7. ~~**文档与实现的打分公式严重不一致**~~ — **部分已修**：§7.3 的七项加权公式就是 `crates/mt-core/src/score.rs` 的实现（`Weights::default` 0.32/0.18/0.14/0.16/0.10/0.06/0.04，`:33-45`；七项求和 `:320-341`），`/api/match` 直接调用它（`matcher.rs:119-126`、`:156`），`MatchCand` 已有 `duration_sec` / `track_no` / `album` / `breakdown`（`matcher.rs:11-31`）；测试 `breakdown_sums_to_total`（`score.rs:528`）、`duration_breaks_ties_between_same_title_and_artist`（`matcher.rs:874`）、`version_and_artist_tables_prefer_correct_candidate`（`score.rs:413`）。§7.4 已实现：时长（`score.rs:268`；10s 硬排除只存在于**未接线**的 `mt-core::align`，`mt-server` 无引用，见 P2-1）、录音版本与艺术家集合（`disambiguate.rs:253` / `:319`，文档 §7.4 第 5 条已同步）。**仍缺**：第 2 条「整张专辑匹配时轨号权重上调到 0.25」——`Weights::default` 的 `track` 仍是 0.10（`score.rs:41`），`score_album` 原样传同一套权重（`candidates.rs:69-94`）；第 3 条「合辑：本地若是单人艺术家则扣分」未按文档实现——代码把 VA 维度标成 unknown 并剔除出归一化分母（`score.rs:84-89`、`recognize.rs:70`），行为是中性、没有扣分；第 4 条「多碟 disc 号不匹配降到 0.3 以下」——`TrackMeta` 没有 disc 字段（`score.rs:11-20`）。§7.3 表格另有两处与 `/api/match` 路径对不上：`source_trust` 分档未区分路径（文档 `docs/04-matching.md:58` 写 MusicBrainz 1.0 / 本地 nfo 1.0，`/api/match` 用 0.9：`matcher.rs:154` / `:280`，本地 nfo 也是 `nfo.rs:84` 的 0.9；文本源路径才是 1.0，`textsource.rs:250`）；「指纹命中直接 `score += 0.30` 并置顶」（`docs/04-matching.md:59`）在七维路径不存在。另有一处口径未对齐：§7.3 表格把 `duration_sim` 写成分段（Δ≤2s→1.0 / ≤5s→0.7 / ≤10s→0.3），代码是线性 `1−Δ/30`（`score.rs:268`）。
8. ~~**指标页是硬编码**~~ — **已修**：「当前状态」显示真实熔断状态与真实抽检数，并新增「抽检待办」。该页 9 个控件全部接到 `/api/config`（后端真的会用）：最低置信度→`policy.min_confidence`、抽检比例→`audit.sample_every`、复核队列上限→`review.queue_max`、自动熔断→`circuit.enabled`、恢复需手动确认→`circuit.manual_required`、监听目录→`watch.enabled`、任务时段→`batch.quiet_hours`、单批上限→`batch.max_tracks`。**「要求多信号一致」被撤掉**：写盘路径拿不到逐项信号，这个开关无法实现——留着只会让人以为它生效。
9. ~~**每首重开数据库连接**~~ — **已修（迭代 10）**：后台刮削分片线程启动时各开一条 `worker_conn(&wdb_path)` 长连接并在整个循环复用（`crates/mt-server/src/lib.rs` 后台刮削段），不再每处理一首 `open_migrated`；连接带 30 秒 `busy_timeout` 且关闭自动 checkpoint，与指纹 worker 同一约定。`/api/scrape/batch` 的受控并行工厂 `batch_propose_parallel_with` 仍是每个 worker 线程各开一条连接（`crates/mt-server/src/parallel.rs` `map_bounded`），不是每首一条。测试 `scrape_worker_reuses_one_connection_per_shard_and_shares_progress_scope`（`lib.rs`）、`batch_parallel_opens_one_connection_per_worker_not_per_track`（`crates/mt-server/src/routes/scrape_tests.rs`）。
10. **吞吐被 MB 的 1 rps 卡死**：MB 限流是进程级锁，8 个分片线程共用，等于单线程。

## 已知的「数据侧」天花板（非代码问题）

- 本库 70,772 首音频里 **86% 平铺在根目录**（60,940 首），没有专辑结构 → 专辑级匹配无从谈起。
- AcoustID 覆盖 **54%**；普通歌曲 62%、DJ/串烧 14%、现场 17%、听书≈0。
- 免 key 的其它源实测：iTunes 可用但限流 20 次/分钟（全库 58 小时）且有误配；Deezer 中文查询 0 条；酷狗本机连不通；QQ 接口 500；Discogs 按曲名搜噪声极大。
- 结论：**剩下的缺口不是「缺数据源」**，加源主要带来误配而不是覆盖。
