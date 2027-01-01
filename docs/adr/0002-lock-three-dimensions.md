# ADR-0002：锁模型拆成三个正交维度（kind × effect × scope）

Status: accepted · 2026-11-26

## 背景

锁的设计注释与代码实现一直对不上，而且两边说的不是同一件事：

- `docs/02-data.md` 的 schema 注释：`kind = readonly | nomove | nooverwrite | nosidecar`，`scope = library | dir | album | track | field`（五档）
- 代码 `crates/mt-server/src/locks.rs`：`kind = business | engine | selfprotect`，`scope = library | track | field`（三档）

两套 `kind` 是**正交的两个维度被塞进了同一列**：

1. **谁持有**（business 业务 / engine 工程 / selfprotect 自保）
2. **禁止什么**（readonly 只读 / nooverwrite 禁覆盖 / nomove 禁移动 / nosidecar 禁侧车）

后果是表达不了真实需求：「用户禁止移动某张专辑」——加一个 `kind` 值就得把「谁持有」和「禁止什么」继续混在一起；不加就只能放弃「效果」这个维度。

另有两处已定的前置结论：

- **业务锁不挡用户手动改单个字段**（用户手动动作放行；Q14）。**分界线是动作的形状，不是谁点的**：
  改一个字段 = 用户的意图，放行；**批量动作**（写入文件批量刷盘、批量接受、整理归档）与任何自动流程 = 机器驱动，锁生效，曲目被跳过并给出原因。工程锁与自保锁拦一切来源（含手动）。
- **作用域补齐五档**（库 / 目录 / 专辑 / 曲目 / 字段），继承规则「子级只能加严，不能解除父级的锁」。

## 决策

锁表拆成三个正交维度：

```sql
CREATE TABLE lock (
  id           INTEGER PRIMARY KEY,
  kind         TEXT NOT NULL,   -- business | engine | selfprotect   谁持有
  effect       TEXT NOT NULL,   -- readonly | nooverwrite | nomove | nosidecar   禁止什么
  scope        TEXT NOT NULL,   -- library | dir | album | track | field   作用范围
  target_key   TEXT NOT NULL,   -- 库 id / 目录路径 / album_key / track:id / "track:id#field"
  owner        TEXT,
  acquired_at  INTEGER NOT NULL,
  expires_at   INTEGER,
  UNIQUE(kind, effect, scope, target_key)
);
```

- 「用户禁止移动某专辑」= `business + nomove + album`
- 「磁盘不足停手」= `selfprotect + readonly + library`
- 「这个字段别让机器覆盖」= `business + nooverwrite + field`

继承规则落在 **effect** 上：父级有 `readonly` 时子级的一切写入都被拒；子级可以加更严的 effect，不能减。

## 为什么

- 两个维度本来正交，混列让一半的真实需求表达不出来。
- `kind` 保留业务/工程/自保三分，是 `docs/06-automation.md` §20 已经讲清楚的分类，不动。
- 效果四值取自设计文档的 `kind` 注释，不新增概念，只是把它放到正确的列。
- scope 五档是继承链的自然层级（库 → 目录 → 专辑 → 曲目 → 字段），也是「子级只能加严」的实现基础。

## 后果

- schema 需要迁移（新增 `effect` 列、把旧 `kind` 值迁移到 `effect`），旧数据按「business + readonly」这类组合映射。
- 写入准入（`patches::write_admission` / `write_admission_for`）要按「谁持有」与「禁止什么」分别判定：engine/selfprotect 的锁直接拦；business 的锁拦自动流程与批量动作，不拦用户手动改单个字段。**迭代 11（P1-2）澄清**：从提案接受的交互式写入（复核页/单曲页/队列条/详情面板/批量刮削的「接受」，`origin` ∈ `review` / `scrape-batch`）与批量接受同属「机器驱动的批量动作」形状，业务锁生效；`source=User` 只是发起者标记，不是豁免票。真正的手动单字段编辑（`origin=null`，如曲目页保存）仍按 Q14 放行。
- 扫描与整理归档的准入同样要查 scope 链（库 → 目录 → 专辑 → 曲目 → 字段）。
- 界面只暴露业务锁（用户主动加的）；工程锁与自保锁是内部概念，不与用户沟通。
- 锁抽屉/锁列表要显示「谁持有 + 禁止什么 + 作用在哪」三列信息。

## 替代方案与否决理由

| 方案 | 否决理由 |
|---|---|
| 维持代码现状（kind 三类 × scope 三档） | 表达不了「禁移动/禁覆盖」等效果，且 scope 达不到继承链的粒度 |
| 以设计注释为准（kind = 效果值） | 丢掉「谁持有」这一维；工程锁与自保锁无处安放 |
| 只拆两列（effect 并入 scope 取值） | 组合值爆炸（album_nomove、album_readonly…），无法用 UNIQUE 约束表达继承 |
