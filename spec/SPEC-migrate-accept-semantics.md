# Spec Delta: 存量数据一次性转换到「接受建议只写库」新语义

Status: draft · 2026-11-26 · 待批准

关联：[ADR-0001](docs/adr/0001-accept-only-writes-db.md) · [ADR-0002](docs/adr/0002-lock-three-dimensions.md) · [GLOSSARY.md](GLOSSARY.md)

## Objective

把**存量数据与存量代码一次性全部转到新语义**，不留旧尾巴：

- 旧语义：`接受建议` = 写音频文件 + 同步 DB + 落文件级版本（`apply_patch`）
- 新语义：`接受建议` = 只写 DB + 标 `待写盘`；`写入文件` 是独立动作

用户已明确要求**全面转换**（不是「新建议按新语义、旧建议留着」）。

## Current Behavior

- `scrape_proposal.status` 取值：`pending`（待确认）/ `applied`（已写入文件）/ `dismissed`（已忽略）/ `failed`（查询失败）。
  `applied` 的既有含义 = **音频文件已被写入**，这是旧语义的产物。
- 所有写路径（接受、批量、CSV 导入、文件名补全、回退）都收敛到 `patches::apply_patch_with_origin`：
  先 `write_tags_inner` 原子替换文件，成功后才 `upsert_tag` 同步 DB 并 `create_commit` + `save_version`。
- `tag_version.snapshot` 为 NULL 表示「仅标签级」，但代码从未写入过这种版本——历史链里全是文件级。
- `lock` 表：`kind`(business|engine|selfprotect) × `scope`(library|track|field)，无 `effect` 列，无 dir/album 作用域。
- `track` 表无「库领先于文件」的状态位；扫描的脏检查单向：文件与 DB 不一致即以文件为准覆盖 DB。

## New Behavior

### 1. 状态位迁移

| 对象 | 现状 | 转换后 |
|---|---|---|
| `scrape_proposal.status` | pending / applied / dismissed / failed | 增加 **`accepted`**（已接受，写库未写盘）与 **`noop`**（无需改动，既不改库也不改文件）；`applied` 保留原义（文件已写入） |
| `tag` 表 | 无偏差状态位 | 增加 **`pending_write`** INTEGER（0/1，默认 0） |
| `tag_version` | 全是文件级 | 新写入分两类：`snapshot` 非空 = 文件级；NULL = 标签级（沿用既有字段语义） |
| `lock` 表 | kind × scope | **kind × effect × scope**（ADR-0002），`effect` 默认 `readonly` |

### 2. 存量行的转换规则

| 存量 | 转换 | 理由 |
|---|---|---|
| `scrape_proposal.status='pending'` | **不改**。接受路径改语义后，它们自动按新语义被接受（只写库） | 行里没有「旧语义」标记，语义由接受路径决定 |
| `scrape_proposal.status='applied'` | **不改**。对应文件级版本，文件与 DB 一致 | 旧语义下文件已写入，改成 `accepted` 会谎称「未写盘」 |
| `scrape_proposal.status='dismissed'/'failed'` | 不改 | 无文件影响 |
| 全部 `track.pending_write` | 一律 **0** | 旧语义下 DB 与文件恒等（所有写路径都写文件）；无「库领先文件」的历史 |
| 全部 `tag_version` | 不改 | 既有版本全是文件级，`snapshot` 非空即文件级 |
| 全部 `lock` 行 | `effect='readonly'`；kind 保留；scope 保留 | 旧锁语义最接近「禁止自动写入」，`readonly` 是最严映射，不会漏拦 |
| `review_item` 表 | **整表删除**（ADR 无关项，Q9 裁决） | 生产代码无人写入，恒空 |

### 3. 一次性全库对账

存量曲库里，唯一可能存在「文件与 DB 不一致」的情况是**用户在本工具之外改了音频文件**（外部改动）。按既有规则（决策 #2：文件是真源），这类曲目以文件为准：

- 转换脚本**不猜测方向**（不引入 commit 时间戳 vs `mtime_ns` 的自动判定——Q10 已否决该做法）。
- 转换后触发一次全库扫描：脏检查把外部改动方向的差异按文件修正（DB 回退到文件），并记入历史。
- 转换完成后，「库领先文件」只可能由**新语义下的接受**产生，即 `pending_write=1`。

### 4. 代码与文案的全量转换（Q16「一次全改」）

| 现状标识符 | 改为 | 处数 |
|---|---|---|
| `apply_patch` / `apply_patch_with_origin` | 拆为 `accept_proposal`（只写库）与 `write_tags_to_file`（写文件） | 49 |
| `markApplied` / `mark_applied` | `mark_proposal_accepted` | 8 + 5 |
| `review_item`（表）/ `reviewApi`（前端） | 删除 | 7 + 7 |
| `commit_log`（表名） | 与概念「提交」对齐（二选一，见 Open Questions） | 8 |
| `auto_level`（策略键） | 与 `automation_level` 统一 | — |
| 界面「匹配并补标签」 | 「查标签」 | 3 |
| 插件分层 L1/L2/L3 | 内置源 / 声明式插件 / 沙箱插件 | 文档 |

其余标识符（`write_tags_inner` / `revert_to` / `Level::L1` / `tag_version` / `scrape_proposal` …）本就自洽，**不改**（依据：`docs/verification/terminology-audit.md`）。

### 补记（2026-11-26 评审后）

- **`cover.auto_after_match`**：匹配批量接受收尾后自动给本批曲目补封面。
  这是 backlog 里既有的「cover auto-start after match」，本轮落地并登记在此：
  - 开关 `cover.auto_after_match`（默认开，settings 的「封面」分组）；
  - 只补**真缺封面**的曲目（有内嵌封面或已缓存的不重复下载）；
  - 已有补封面任务在跑时跳过，避免同一专辑下载两遍；
  - **不写音频文件**（`embed=false`）：只落数据目录的封面缓存并更新 `cover_at`，
    因此不触碰「没有任何级别会不经确认就改文件」的红线。
- **回退语义**：回退走**接受建议**同一条路径（只写库 + 置待写盘），
  音频文件在随后的**写入文件**动作里被改回；回退仍产生新**历史版本**，不删历史（I8）。

## Success Criteria

1. 转换脚本在真实库上跑通，幂等（跑两次结果相同），不丢数据。
2. 转换后：`pending_write=1` 的曲目只可能来自新语义下的接受；`status='accepted'` 的建议**没有**文件级版本。
3. 转换后全库扫描不产生「文件与 DB 不一致」的残留（除用户转换期间又改的文件）。
4. 旧语义路径全部消失：`apply_patch*` 零命中（除迁移脚本内的兼容引用）。
5. `cargo test -p mt-server -p mt-db` 全绿；新增转换测试覆盖幂等与方向判定。
6. 界面：复核页读 `scrape_proposal`（有建议即显示，不再空）；接受后明确显示「已接受，尚未写入文件」；「写入文件」阶段可单独执行。
7. 全库中文/英文文案按 GLOSSARY 统一；i18n 守卫（`check:i18n`）全绿。

## Boundaries

- Always：转换前先备份 DB；迁移脚本幂等；每一步转换都有对应测试。
- Ask first：删除任何表/列；改变历史版本的数据。
- Never：静默丢弃 `scrape_proposal` 行；用时间戳自动判定偏差方向（Q10 已否决）。

## Out of Scope

- 指纹查重（Q21：V1 不做）
- 匿名上报（Q22：不做）
- 目录/专辑级锁的**界面入口**（ADR-0002 的数据层与准入本次做，入口 V2）

## Open Questions

1. **`commit_log` 表名**：概念叫「提交」= commit，表叫 `commit_log`。改名（迁移）还是文档改口叫「操作日志」？
2. **旧 `applied` 建议的展示**：历史/复核页要不要显式区分「已写入文件（旧语义）」与「已接受未写盘（新语义）」？还是统一显示为「已生效」？

---

## 实现状态（2026-11-26）

全部落地，提交 `cc823b9`（核心）、`23fcd18`（Q27 回填）、`d98c696`（锁三维收尾）：

- **迁移 M23**：`tag.pending_write`、`tag_version.snapshot`（存量回填 'file'，Q27）、`lock.effect`（默认 readonly）、DROP `review_item`；幂等（user_version 指针守卫）。
- **迁移 M24**：lock 表重建，唯一约束扩到 (kind,effect,scope,target_key)，存量行保留。
- **写路径**：`accept_proposal`（只写库）/ `write_tags_to_file`（写文件）两条路径，闸门共用；`apply_patch*` 零残留。
- **接口**：`/api/write-file/preview|apply`（预演→执行）、`/api/scrape/mark-accepted`、`smart=pending_write` 筛选、`TrackDto.pending_write`。
- **扫描**：待写盘曲目脏检查不覆盖库值，差异记 op_log（scan_conflict）。
- **前端**：待写盘徽标（单曲页/详情/表格）、曲库「待写盘」智能视图、批量条「写入文件」、复核页「已接受，尚未写入文件」文案、LocksDrawer 三列（谁持有/禁止什么/作用在哪）。
- **验证**：Rust 246 项全绿（基线 232 → 净增 14）；前端 build + 双守卫全绿；shell-regression 29/29；ego 真机 10/10（docs/verification/ego-verify-adr1-round7.md）+ 端到端「接受后文件 SHA256 前后一致」。
- **遗留**：目录/专辑级锁的界面入口 V2；snapshot 只存标记 'file' 不存快照路径（回退吃 tags_json 不受影响；要按快照文件回滚需让 WriteOutcome 带出路径，留待需要时做）。
