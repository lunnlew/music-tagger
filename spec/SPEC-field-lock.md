# SPEC-field-lock · 字段级锁

## Objective

让用户可以只锁住**一个字段**，而不是整首曲目。

现状：`LockScope` 只有 `Library` / `Track` 两级。用户想「这首歌的标题是对的，
别让刮削覆盖它，但专辑/年份可以继续自动补」——做不到，只能整首锁死。
设计 §20 要求的五级（库/目录/专辑/曲目/字段）里，字段是最有用的一级。

## Scope

包含：
- `LockScope::Field`：锁定「某首曲目的某个字段」
- 存储编码：`scope='field'`，`target_key='<track_id>:<field_key>'`
  （`field_key` 与 `Field::key()` 一致：`title` / `album_artist` / `extra:MOOD`）
- 写入闸门按字段判定：被锁字段跳过，其余字段照写
- 跳过原因 `locked:field`，进审计
- 界面：曲目页每个字段一个锁开关；锁住时输入框只读并显示 🔒
- **不**进复核队列（用户明确说「不要改它」，再提建议就是噪音）

不包含：
- 库级字段锁（「整个库的标题都锁」）——V1 只做曲目+字段，
  库级需要 `target_key` 编码成 `lib:<id>:<field>`，等真有需求再加
- 目录/专辑级锁（设计 §20 的另外两级，同样等需求）
- 字段级锁的批量操作（「把这 10 首的标题都锁上」）——UI 先做单曲

## Depends on

- `lock` 表（已有；`scope`/`target_key` 是自由文本，**无需迁移**）
- `write-guard`（已完成）：闸门在 `patches::apply_patch` 单点
- `Field::key()`（已有）

## Key decisions

| 决定 | 理由 |
|---|---|
| 编码进 `target_key`，不加列 | 加列要为 `UNIQUE(kind,scope,target_key)` 重建表（SQLite 改不了约束）；编码零迁移、唯一约束天然生效 |
| **字段锁对任何来源都生效**，包括手动写入 | 与曲目锁**故意不同**。曲目锁是「别让机器动这首」，手动编辑是自己的事；字段锁是「这个值是定稿」，语义更强。半自动的批量操作（用户点了接受、值是机器给的）也会改到它——那正是要防的事故 |
| 界面把锁定字段置为只读 | 既然手动也挡，就必须让用户**看得见**为什么改不了，否则像 bug。解锁即可编辑 |
| 字段锁不进复核队列 | 用户说「不要改」就是不要改。曲目锁/精度不足进队列是因为「可能有更好的值」，语义不同 |
| 一首歌可以有多个字段锁 | 每个字段一条 `lock` 行，`UNIQUE` 天然去重 |

## Acceptance

- 锁住 `title` → 自动写回尝试改 `title` 被跳过（`locked:field`），同批的 `album` 照写
- 锁住 `title` → 手动改 `title` 也被跳过；界面该输入框只读
- 解锁后同一操作立即生效
- 同一首的 `title` 与 `album` 各锁一次 → 两行独立记录，互不影响
- 因字段锁跳过写 `op_log`（`op='write_skipped'`，`detail.reason='locked:field'`）
- 字段锁**不会**出现在复核队列里
- 删除曲目时其字段锁随 `ON DELETE CASCADE` 一并清掉（`lock` 表目前没有这个外键，
  改为在删除曲目的路径里显式清理——见下）

## Designs

- `locks.rs`：
  - `LockScope::Field`
  - `field_key(track_id, field) -> String`
  - `field_locks(conn, track_id) -> Vec<(lock_id, field)>`
    （`WHERE scope='field' AND target_key LIKE '<id>:%'`）
- `patches.rs`：
  - 构造变更集后先按字段锁过滤（**不分来源**）
  - 被锁字段记 `locked:field`，写审计，不进复核队列
- API：`POST /api/locks` 接受 `scope="field"`；`target_key="<track_id>:<field>"`
- 界面：`TrackPage` 每个 `.edit-row` 一个锁按钮；锁定时 `input readOnly`
- 清理：曲目删除时 `DELETE FROM lock WHERE scope='field' AND target_key LIKE '<id>:%'`
