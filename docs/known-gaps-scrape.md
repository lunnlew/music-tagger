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
2. **接受与「全部接受」语义不同**：交互式用 `source=User`（绕过分级与锁、写全部字段），后台用 `source=Policy{level:1}`（只补空字段、锁生效）。同一句话两个结果。
3. ~~**队列硬上限 200 且无分页**~~ — **已修**：接口支持 `limit`/`offset`/`track_id`，并返回**真实总数**（原来 `total` 是本页条数，和侧栏数字对不上）；队列条按页加载、显示「已加载 N / 总数」；详情面板与单曲页改用按曲目过滤，不再拉全量再本地 find。
4. ~~**重查无入口**~~ — **已修**：曲库页「未匹配」旁加了「强制重查」按钮，调用一直存在但没人用的 `/api/scrape/recheck`（最多 200 首，进度在任务中心）。
5. ~~**任务中心看不到刮削进度**~~ — **已修**：概览加了「刮削 done/total」胶囊。
6. **「失败」chip 出现两次**（一个带重试、一个带筛选，功能重叠）。
7. **`/api/sources/providers` 是占位**：`enabled` 恒 true、`unavailable_reason` 恒 null。
8. ~~**`acoustid.enabled` 两套存储**~~ — **已修**：根因是配置值存在两个命名空间（`config.acoustid.enabled` 与 `acoustid.enabled`）。现在配置项统一用**裸键**存 `preference` 表，旧键在启动时一次性迁移（`config::migrate_legacy_keys`）。
9. **进度口径错位**：`/api/scrape/state` 的 `total` 是指纹行数、`processed` 是 `scrape_proposal` 行数，后者还混有非指纹来源 → 可能 `processed > total`、ETA 失真。

## P2（能力缺口，按收益排序）

1. **匹配引擎没接线** ~~部分已修~~：`mt-core::score`（文档 §7.3 的七维公式，含 breakdown）已经接进 `/api/match`——候选分数不再只有「标题+艺术家」，时长/专辑/年份都参与，且界面能展开看「为什么是它」。`mt-core::align`（专辑级匈牙利联合对齐）**仍未接线**：86% 平铺的库没有专辑结构，用不上；等有专辑的库再谈。
2. ~~**自动化分级语义错位**~~ — **已修**：文档 §19.2 与代码的级别定义对不上，而且**代码本身是反的**（L2 覆盖阈值 0.85 比 L3 的 0.95 更松 → 用户读「L3」以为是「更自动」，实际更保守）。现在按「级别越高、机器做得越多、门槛越松」重排：L0 只建议 / L1 只补空 ≥0.90 / L2 可覆盖 ≥0.90 / L3 可覆盖 ≥0.85；界面文案改成描述实际行为；文档改成与实现一致（原来写的 L3=重命名归档、L4=永不自动都没有对应实现）。仍然缺：L2 的解锁条件（抽检 Wilson 下界）未实现。
3. ~~**熔断从不生效**~~ — **已修**：闭环整条接上了——自动写入（Policy 来源）每 N 次抽一条进 `audit_sample` → 设置页「抽检待办」由用户判「对/错」→ 写 `precision_stat` → Wilson 下界 → 熔断状态机 → `patches.rs` 现在**真的读**熔断状态（以前硬编码 `CircuitState::Auto`），熔断期间任何自动写入都降级为建议。
4. ~~**按库策略是死设置**~~ — **已修**：`lib_level_{id}` 被写入并回显，却从不参与判定（`effective_automation_level` 只读全局值）。现在每库级别**优先于全局**、留空 = 跟随全局；新增测试断言四种组合。`lib_excludes_{id}`（每库排除目录）仍然全库无读取方——**未修**。
5. ~~**复核队列文档与实现是两回事**~~ — **已修**：文档 §19.6 改成与实现一致（队列就是 `scrape_proposal` 的 pending 行；`review_item` 表标注为未使用），并把队列排序从 `score DESC` 改成**按风险排**（低置信 + 覆盖已有值 + 文本源 = 风险高，排最前，附 P0–P3 标签）。原来「最安全的排最前面」——用户要先淌过几千条安全项才碰到可能改错的。仍未实现：精确 expected_loss、跨专辑批量决策、抽样分层。v0.10（2026-11-29）已补上同专辑分组展示（整组接受仍逐首走写入门控）与风险数值 / 逐字段跳过原因的展示。
6. ~~**决策审计未实现**~~ — **已修**：`tag_version` 加 `decision_json` 列（schema v22），每次写入都记下 `{policy_version, level, requested_level, confidence, source, fields, changes, sampled}`；版本接口把它一起返回，历史版本页显示「自动写入 L1 / 置信度 93% / 改了 2 个字段 / 已进抽检」。**仍缺**：`top2_margin`（写盘时拿不到候选分差）与 `batch_id`（请求里没有）。
7. **文档与实现的打分公式严重不一致**：`docs/04-matching.md` §7.3 的七项加权公式（含时长、专辑、轨号、年份、源信任度）在代码里只有标题(0.6/0.35)+艺术家(0.35/0.15)；`MatchCand` 连 duration 字段都没有；文档 §7.4 的五条消歧规则全部未实现。
8. ~~**指标页是硬编码**~~ — **已修**：「当前状态」显示真实熔断状态与真实抽检数，并新增「抽检待办」。该页 9 个控件全部接到 `/api/config`（后端真的会用）：最低置信度→`policy.min_confidence`、抽检比例→`audit.sample_every`、复核队列上限→`review.queue_max`、自动熔断→`circuit.enabled`、恢复需手动确认→`circuit.manual_required`、监听目录→`watch.enabled`、任务时段→`batch.quiet_hours`、单批上限→`batch.max_tracks`。**「要求多信号一致」被撤掉**：写盘路径拿不到逐项信号，这个开关无法实现——留着只会让人以为它生效。
9. **每首重开数据库连接**：worker 每处理一首就 `mt_db::open_migrated`，连接 churn。
10. **吞吐被 MB 的 1 rps 卡死**：MB 限流是进程级锁，8 个分片线程共用，等于单线程。

## 已知的「数据侧」天花板（非代码问题）

- 本库 70,772 首音频里 **86% 平铺在根目录**（60,940 首），没有专辑结构 → 专辑级匹配无从谈起。
- AcoustID 覆盖 **54%**；普通歌曲 62%、DJ/串烧 14%、现场 17%、听书≈0。
- 免 key 的其它源实测：iTunes 可用但限流 20 次/分钟（全库 58 小时）且有误配；Deezer 中文查询 0 条；酷狗本机连不通；QQ 接口 500；Discogs 按曲名搜噪声极大。
- 结论：**剩下的缺口不是「缺数据源」**，加源主要带来误配而不是覆盖。
