# 锁与分级自动化：为什么「加了锁却没被锁住」

> 2026-11-24 逐处核对后的结论。设计文档 `docs/06-automation.md` §20 已经把这一整套
> 写清楚了（业务锁/工程锁/自保锁、继承规则、可见性、审计、跳过率），
> **缺的是实现，不是设计**。
> 这份文档记录「现在到底有什么、缺什么、要接在哪」，供实现时对照。

## 1. 现象

用户给某首曲子加了锁，期望「自动流程别碰它」。
实际：**自动刮削照样覆盖**。锁形同虚设。

## 2. 逐处核对结果

### 2.1 已有的部分（都是好的，别重写）

| 组件 | 位置 | 说明 |
|---|---|---|
| `lock` 表 | `mt-db/src/schema.rs` | `kind`(business/engine/selfprotect) / `scope`(library/track) / `target_key` / `owner` / `acquired_at` / `expires_at`，`UNIQUE(kind, scope, target_key)` |
| `locks::acquire` | `mt-server/src/locks.rs:57` | 冲突返回 false，不报错 |
| `locks::release` | `:75` | owner 不匹配拒绝；子级不能解父级 |
| `locks::purge_expired` | `:84` | TTL 过期清理 |
| `locks::effective_locks` | `:92` | 含库级继承 |
| `locks::is_locked` | `:119` | 任意一类锁 |
| `locks::can_release` | `:124` | 库级锁存在时拒绝曲目级解锁 |
| HTTP 接口 | `mt-server/src/lib.rs:4838-4839` | `GET/POST /api/locks`、`POST /api/locks/{id}/release` |
| 继承规则 | `locks.rs` 单测 | 库级锁必须覆盖曲目；别的库不受影响 |
| 前端 API 封装 | `web/src/api/client.ts` | `locksApi.list/acquire/release` |

### 2.2 断开的地方（问题所在）

| # | 断点 | 证据 |
|---|---|---|
| **B1** | **写入路径不查锁** | `patches.rs` 全文 **0 次**出现 `lock`；`apply_patch` 是唯一写标签的入口（被 `/api/patches`、`/api/scrape/mark-applied`、整理、导出等共用） |
| **B2** | **前端没有任何锁界面** | `locksApi` 在 `client.ts` 里定义，但 `web/src/**/*.tsx` **0 处调用** |
| **B3** | **锁的 scope 只有两级** | 设计要求 库/目录/专辑/曲目/字段 五级；实现只有 `library`/`track` |
| **B4** | **因锁跳过没有留痕** | 没有 `skip_reason = locked:<scope>`（设计 §20.6 要求） |
| **B5** | **锁的增删没有审计** | `locks.rs`/`lib.rs` 里 **0 处** `op_log` |
| **B6** | **没有「因锁跳过率」统计** | 设计 §20.6 要求，用来判断「用户是否不信任自动化」 |
| **B7** | **界面看不到锁定态** | counts 里有 `locked` 这个计数桶，但没有入口看是哪些、也没地方解锁 |

### 2.3 顺带查出的同类问题：分级自动化也未接线

| 组件 | 状态 |
|---|---|
| `policy.rs` 决策引擎 | ✅ 完整：`Level`(L0–L3) / `Action`(Write/Suggest/Blocked) / `PolicyInput{level, confidence, field_empty, circuit, locked, source_trust}`，`locked: true → Blocked`（`:44`），单测齐全 |
| `policy::decide` 的调用点 | ❌ **只在自己的单测里**（`policy.rs:88-128`）。全仓库没有任何 handler 调它 |
| `automation_level` 偏好 | 能设置（`lib.rs:4177`）、能显示（`lib.rs:4155`），但**写入前从不读** |
| `api_scrape_apply_all` | 直接把 `status='pending'` 的建议全写下去，**不查 level、不查锁** |

也就是说：**设成 L0（只读不写）也照样写。**

> 结论：「锁」和「分级自动化」是同一类问题——**引擎写好了且有测试，但没接到写入路径上**。
> 两者都应该在 `apply_patch` 这一个入口解决。

### 2.4 同类：文件监听也未接线

`mt-server/src/watch.rs` 有 `PollWatcher`（164 行，实现完整），但：

- 只有 `mod watch;`，**没有 `/api/watch` 路由**
- 没有后台线程起它
- 服务端实际靠定时扫描（`automation::auto_scan_due`）+ CLI 的 `watch` 子命令

所以「丢进去就自动处理」在服务端**不成立**。

## 3. 修法（建议顺序）

### S0-1 让写入路径遵守锁与分级（安全修复，最高优先）

**接点**：`patches::apply_patch`，在**构造变更集之前**做准入判断。

```
准入 = policy::decide(PolicyInput {
    level:            读 preference "automation_level"（默认 1）
    confidence:       变更的置信度（没有就 1.0）
    field_empty:      目标字段当前是否为空
    circuit:          CircuitState::Auto
    locked:           !locks::effective_locks(conn, track_id, library_id)?.is_empty()
    source_trust:     0.9
})
```

- `Action::Blocked` → 跳过该字段，回报 `skip_reason = "locked:<scope>"`（补 B4）
- `Action::Suggest` → 不自动写，进复核队列
- `Action::Write` → 才写

**注意**：现有 `apply_patch` 的调用方有的期待「直接写」（如 `/api/patches` 手动编辑）。
所以**准入判断要能区分自动与手动**：
- 手动（`ConfirmSource::User`，**且不是从提案派生**：单曲页手改字段等）→ 绕过自动分级，业务锁按 Q14 动作形状也不挡单个字段；engine/selfprotect 锁仍挡
- 自动（Policy/Import）与**提案派生的交互式接受**（迭代 11 / P1-2 起：`origin` ∈ `review` / `scrape-batch` / `scrape`）→ 走完整准入；`source=User` 只标记发起者，不再豁免分级或锁

**测试**：
- 加业务锁 → 自动写回被跳过，回报含 `locked`
- `automation_level = 0` → 自动写回全部变成 Suggest
- 手动 patch 不受 level 影响
- 库级锁对曲目同样生效

### S0-2 界面让锁看得见、可操作

- **曲目页**：显示锁定态（🔒 + 范围 + 加锁时间），提供解锁按钮
- **列表页**：锁定项有标识，counts 的 `locked` 桶能点进去看清单（补 B7）
- **批量操作前**：展示「将跳过 N 个已锁定项」（设计 §20.6）
- **锁列表**：一个能看到全部锁的小页面（或并入设置），可按库/曲目筛选、可释放
- 前端补 `locksApi` 的实际调用（目前 0 处）

### S0-3 补审计与跳过率（设计 §20.6）

- 锁的增删写 `op_log`（谁在什么时候锁了它）
- 每次因锁跳过写 `skip_reason = locked:<scope>`，出现在任务报告里而不是静默消失
- 自动化统计单列「因锁跳过率」——高说明用户不信任自动化，该降级

### S0-4 字段级锁（可选，Mp3tag 也没有）

`lock` 表加 `field` 列；`tag_field_source` 已经能记字段→源→置信度，
字段级锁与它天然对齐。设计 §20 的五级 scope 里最高级就是字段。

## 4. 为什么这件事排最前

1. **数据丢失类**，不是缺功能：用户以为锁住了，自动化照改。
2. **虚假的安全感比没有更糟**：有接口、有表、有单测，看起来像实现了。
3. **修起来便宜**：引擎都在，缺的是接线（一处准入判断）。
4. **它同时解释了「撤销」为什么该做**：保护手工编辑的正确做法不是锁，
   而是「能撤销 + 能区分来源」——`tag_version` 与 `tag_field_source` 的数据已经在库里了。

## 5. 教训（写给以后的我）

竞品分析里写「我们领先」之前，每一条都要用 `grep` 核过两件事：

1. 有没有**调用点**
2. 调用点在不在**关键路径**上

只有定义和单测、没有调用点的，一律算「未接线」，不能写进「我们已经有」。
本次就是这么把「锁（保护手工编辑）」从领先表里挪出来的。
