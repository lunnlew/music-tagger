# ADR-0004：逐维覆盖闸门只覆盖主标签五维，其余字段按整体置信度放行

Status: accepted · 2026-12-09

## 背景

#9 AC1 要求「L2/L3 的**覆盖**按被覆盖那一维自己的置信度判定」：整首 0.97 不代表「专辑」这一维够像，
拿一个 0.62 的专辑名去覆盖旧值，比不写更糟。实现见 `crates/mt-server/src/patches.rs` 的
`split_by_field_confidence`，逐维分数来自提案 payload 的 `field_confidence`。

但提案的 `field_confidence` 只有**七个识别维度**：
`title / artist / album / duration / track / trust / year`（`routes/scrape.rs`，`Option<[f32; 7]>`）。
其中只有五个是**可写标签字段**；`album_artist / disc_no / genre / composer / lyricist / comment / lyrics`
永远拿不到逐维分数。这条边界此前只写在代码注释与用例名里，文档里没有任何一处能回答
「逐维闸门覆盖哪些字段」——于是 #727 R6 与 #878 反复重开。

**2026-12-09 02:28 维护者对 #878 答复「按推荐」= 选项 B（收口径：写进文档，把边界变成契约）。**
本 ADR 就是那次裁决的落地，**零行为变化**。

## 决策

**逐维覆盖闸门只对五个有分数的可写标签维生效**，映射关系是：

| 可写标签字段（`Field::key`） | 提案维度（`field_confidence` 的键） |
|---|---|
| `title` | `title` |
| `artist` | `artist` |
| `album` | `album` |
| `track_no` | `track`（提案里这一维叫 `track`，字段键叫 `track_no`） |
| `year` | `year` |

**不在表里的可写字段，覆盖时只按整体置信度放行**（与加闸门之前完全一致）：

`album_artist`、`disc_no`、`genre`、`composer`、`lyricist`、`comment`、`lyrics`。

`duration` / `trust` 是提案维度但**不是可写标签字段**，与闸门无关。

### 四条边界（缺一条都会把好路径一起打死）

1. **只拦覆盖**：填空白字段没有可毁的旧值，这一维多不像都值得填。
2. **只拦有分数的字段**：老提案没有 `field_confidence` ⇒ 不加闸 —— **没有信号不等于 0 分**。
3. **冲突字段让位**：`policy:conflict_pending` 比「这一维不够像」更根本，先让人裁决哪个源对。
4. **只处理已经放行的覆盖**（#727 R5）：调用方必须先跑分级 / 总门槛 / 按档降级，再拿它的
   `kept` 进逐维闸。逐维闸是「放行之后再问一句像不像」，不是第一道闸；反过来排，L1 的覆盖
   会被记成「这一维不够像」，用户去调分数，而真正该做的是提级别。

`L0` 不写，理由留给 `policy:L0`，不用逐维理由顶替。

### 门槛与理由码

门槛与总闸同源：`level_floor(level, policy.min_confidence).max(confidence_threshold(level))`
（L1/L2 吃全局地板，L3 只由分级门槛把关）。被拦下的字段带一条理由：

```
policy:field_low_confidence:<这一维的分数><<门槛>
例：policy:field_low_confidence:0.62<0.90
```

界面上由 `web/src/features/review/reasonLabel.ts` 翻成人话（`QueueBar` 也走它），
不把裸码铺给用户。

## 守卫

- **正向**：`crates/mt-server/src/patches.rs` 的 `field_gate_covers_every_proposal_dimension`
  逐维给 0.10、其余给 0.99，五个维度**都必须拦**并留下带该维分数的理由；
  同时对七个无分字段断言「不加新闸」（退回整体置信度）。
- **门槛**：同文件里 `policy:field_low_confidence:0.80<0.85`（L3 的 0.85 下界）与
  `0.62<0.90` / `0.87` 等用例钉住门槛快照。
- **文案**：`web/scripts/reason-label.test.mjs` 钉住该前缀走过 `t()`（不是硬编码中文）。

**改动覆盖面时必须一起改这些用例**，否则它们是假绿。

## 后果

- 用户可见：一个整体高分、但 `album_artist` 只有 0.4 的提案**仍会覆盖**旧值。这是**有意为之**的
  边界，不是缺陷；它保住了「没有逐维证据的字段不被无端降权」。
- 想改变这条边界（给 `album_artist` 等扩维）是**行为变更**：会多拦一类自动写入、要新增相似度计算
  与用例、跨 `mt-server` 多处，按 `gates.md` §2.1 需人拍板，并同时更新本 ADR 与上面列出的守卫。
- 新增可写标签字段时，先问一句「它在提案七维里有分数吗」：没有 ⇒ 本 ADR 的默认档（整体置信度）；
  有 ⇒ 加映射表 + 补逐维用例。

## 替代方案与否决理由

| 方案 | 否决理由 |
|---|---|
| (A) 扩维：给 `album_artist`（必要时 `disc_no`）也算相似度并入闸门 | 行为变更：自动写入会多拦一类覆盖；需新增相似度计算 + 用例、跨 `mt-server` 两处，属安全阀覆盖面调整，需人拍板 |
| (B) 收口径：把「只覆盖主标签五维」写成契约（本 ADR） | 采纳。零行为变化，边界变得可查，之后 #727 R6 可关 |
| (C) 折中：只给最危险的 `album_artist` 扩维 | 仍是行为变更，只是面小；没有证据表明它比 B 更急，留给将来的独立裁决 |

## 相关

- #9 AC1（逐维置信度）· #727（本 ADR 落地后其 R6 可关）· #878（维护者裁决单）· #947（本 ADR 的切片）
- ADR-0001（接受建议只写数据库）· ADR-0002（锁三维）· ADR-0003（只读挂载只拦文件写入）
- `docs/04-matching.md` §7.7（指向本 ADR 的摘要）
