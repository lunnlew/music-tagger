# 自动化契约（music-tagger）

> 本文件是**唯一权威来源**，已入版本控制。`D:\workspace\.dsh-automation\music-tagger-contract.md`
> 只剩一行指向这里的说明，不要再在那里改规则。
>
> 每个自动化任务启动后先读本文件，再读它点名的子文件。**子文件里写过的细节这里不重复。**

## 1. 授权

仓库 `lunnlew/music-tagger`，本地 `D:\workspace\music-tagger`，主分支 `main`。

已授权：改代码、commit、push、开 PR、过门禁后 squash merge、建/关 `auto-detected` issue、
建 `needs-decision` issue。

未授权：部署、触碰写入闸门、任何不可回退或可能丢数据的操作。

**不使用 GitHub CI**（私有库无 Actions 额度）。合并门禁全部在本机，见 `gates.md`。

## 2. 禁区（不读不写不提交）

`docs/matching-rules-survey.md`、`docs/scrape-recognition-analysis-2026-11-27.md`、
`scripts/build-installer.cmd`、`scripts/tauri-build.ps1`、`spec/SPEC-recognition-engine-v1.md`。

`commit` 只能用 `git add <明确路径>`，禁止 `git add -A` / `git add .`。
与禁区冲突就停下，写 `artifacts/blocked/` 并开 `needs-decision`。

## 3. 任务与节奏

只有三个定时任务。**只读任务不建代码 issue；唯一的写任务是迭代。**

| 任务 | 频率 | 锁 | 能否改代码 | 能否建 issue |
|---|---|---|---|---|
| **迭代** | 每 20 分钟（:05/:25/:45） | 按任务领取（`claim.ps1`，无全局大锁，见 §11） | 是（唯一） | 仅"必须停下"类 |
| **巡检** | 每 2 小时（:55） | `.locks/test.lock`（60 min） | 否 | 仅真实测试失败 |
| **复盘** | 每周二 10:00 | `.locks/retro.lock`（120 min） | 否 | 否 |

**20 分钟的 tick 是"轮询"，不是「保证一轮」。** 单轮含验证约 30–40 分钟。
旧设计用一把 `iterations/.lock` 把整轮串起来，于是后 1–2 次 tick 必然撞锁空转——
2026-12-05 实测：**60 个 tick 里 7 done / 53 skip（空转 88%）**。
现在改为**按任务领取 + 双槽位**（§11），写码可并行，只有合并串行。

> 空转不是"正常轮询"，是设计的浪费。**判定口径**：若某天 `done` 占比 < 40%，
> 复盘（§15）必须点名原因（槽位被长任务占满 / 队列真空 / 都在等合并闸），不许写成"正常"。

TTL 现在是**两层**，不要混：

| 层 | TTL | 判据 |
|---|---|---|
| 任务槽位 `claim.ps1 -Kind task` | **45 min** | 覆盖「写码 + 门禁 + 验证」实测 30–40 min，留余量 |
| 合并闸 `claim.ps1 -Kind merge` | 10 min | 只覆盖 push / 开 PR / merge / 清理，几分钟量级 |

**不要再用 `iterations/.lock` 串整轮**——它已被 §11 的领取机制取代。
旧的 `lock.ps1 -Role iterations` 仅保留给人工排障，自动化不再调用。

- 不同角色可并行（迭代 / 巡检 / 复盘各用各的锁）。
- **不要再新增第四个定时任务。** 需要新的检查就并进巡检。

## 4. 队列：产品优先，内部工作有配额

**两个词，先定义清楚：**

- **产品工作**：用户能感到的变化——新功能、修好的 bug、性能、界面。
- **内部工作**：用户看不到的改动——只动测试、守卫、文档、机械重构。

（早先文档里把「内部工作」叫过 "meta-work"，把「内部工作占比超标」叫过「反跑步机」，
两个词都已废弃，统一用上面的说法。）

迭代每轮从下面的顺序取，**上一类取完才看下一类**：

1. **open 的 `bug` issue**（真实用户影响）
2. **frontier issue 的窄切片**（产品能力；`#1 #7–#15 #18 #97–#106`）
3. **巡检报出的真实测试失败**
4. **`needs-decision` 已被人工答复、且答复明确可执行的**
5. **内部工作**（守卫加固、文档同步、机械重构）——**每轮最多 1 个，且不超过本轮任务的 1/3**

取件顺序：同类内按 `created_at` **升序**（先老后新）。

**硬配额**：连续 3 轮没有任何产品工作，下一轮必须从第 1 或第 2 类取件。

### 4.1 取件必须机械判定，不许靠"印象里没活了"

**2026-12-05 的 8 个 PR 有 3 个整天几乎停摆**，账本里连续多轮写
「第 1–4 类无实活，只剩内部残余」。核对后发现**这是误判**：

| 当时账本的说法 | 实测 |
|---|---|
| frontier 窄切片基本收口 | `#11` / `#12` / `#13` / `#14` / `#15` 每张都还有 **4 条未勾验收**；`#13` 的 `mt-core/src/align.rs`（186 行）**存在但 `align::` 从未被接线**；`#15` 影子模式 `legacy/shadow/v2` **代码里没有** |
| 6 张 open bug 验收项均已实现 | 只有部分切片实现；残余单与父单长期并存（如 `#495` 与其 3 张残余单同时 open） |

于是"没活"变成自我实现的预言：不取件 → 不产出 → 下一轮更确信没活。

**改**：取件一律走 `claim.ps1 -Action pick`。它机械地：
类内按 `created_at` 升序，跳过已被领走的，输出 `{task, class, title}`。
**`pick` 退出码 7（队列真空）才可以写 skip**；凭印象报"没活"不算。

`pick` 认的标签（对应 §4 的五类）：

| 标签 / 形态 | 归入 |
|---|---|
| `needs-decision` | **不参与 pick**（停下类，人工未答；答复后改标签才会回到队列） |
| `bug` | 第 1 类 |
| frontier 单号（`#1 #7–#15 #18 #97–#106`） | 第 2 类 |
| **`ready-for-agent`** | **第 2 类**（人工已答复的裁决单会被改成这个标签） |
| **`enhancement` / `feature` / `improvement`** | **第 2 类**（产品能力，与 frontier 同级） |
| `auto-detected` 且标题不是 `[test]`/`[残余]` | 第 3 类 |
| 标题以 `[test]` / `[残余]` 开头 | 第 5 类（内部工作，最后） |
| **其余任何还开着的单（含无标签）** | **第 5 类**（兜底，最后） |

> `ready-for-agent` 这一条是 2026-12-06 补的：旧实现只认 bug / frontier / auto-detected，
> 于是 13 张 `ready-for-agent`（含 P1 的 `#494 #491 #485 #216`）**永远不可选**，
> 而 `pick` 还报「队列真空」。这正是 §4.1 说的那种自我实现的预言。

> **兜底两条是 2026-12-06 晚补的，原因是上面那次修复只做对了一半**：
> 它只让 `ready-for-agent` 可选中，可 `#216 #485 #491 #494` 的标签其实是 `enhancement`
> （不是 `ready-for-agent`），仍然落到 `else { continue }` 被**静默丢弃**。
> 实测后果双向：真产品活取不到（`#494` P1，验收 2 至今未落地），做完的单也没人复核关闭
> （`#491` 早已由 PR #570 落地却一直 open）。现在 **任何** open 单都必然有归属类，
> `pick` 再也不可能「看不见」一张单。
>
> 分类逻辑已抽成纯函数 `Get-IssueClass`，并由 `scripts/claim.test.ps1` 的
> `-IssuesFile` 离线夹具逐类钉住。**这之前 pick 的分类零测试覆盖**——
> 套件 57 条全绿也挡不住上面那个 bug，因为一次都没跑到 pick。

> **父单保护（2026-12-06 晚补）**：修好「静默丢弃」后，class 2 里最老的是 `#1 #7 #8`
> （2026-11-27 的顶层 spec 单）。它们没有可验收边界，领了 45 分钟必然做不完 →
> TTL 到期被回收 → 任务**无声丢失**。`pick` 现在会挡住「frontier 编号 **且** 标题以
> `Spec:`/`spec:` 开头 **且** 正文无任何 `#N` 子单引用」的单（三条同时成立才挡），
> 让它们回队列等切片。**分不清的一律不挡**：宁可多推荐一张，也不让活消失。

**切片 id**：`#15/align.rs` 与父单 `#15` 是两个不同的 claim，互不覆盖；
`pick` 在父单被切片领走时不再推荐父单。

frontier 单的"已实现"必须用**代码证据**判定，不是看 issue 勾选：
`grep` 到符号存在 ≠ 接线存在（`align.rs` 就是反例）。**判定口径：调用点存在才算实现。**


## 5. 一轮迭代的流程

```
阶段0 清理残留分支/worktree（三条件，见 README 末尾）
     → 阶段0.5 老单稽核（§8.1，≤8 分钟，不需任务槽位）
     → 阶段1 合并已通过验证的 PR        ← 持「合并闸」，短持有
     → 阶段2 取件：claim.ps1 pick → acquire 任务槽位（带 scope）
              写码 → 本机门禁 → 变异证明
              → 【PR 前】全新会话验证（verification.md）
              → 通过 →【持合并闸】push → 开 PR → squash merge → 合并后复验
              → 释放任务槽位 + 合并闸
```

**任务数：并行 2 个**（`claim.ps1 -Slots 2`），不是串行 1–3 个。

- **写码可以并行**（不同 worktree、不同 Docker 卷，互不干扰）。
- **合并必须串行**（同一分支 `main`，两个进程同时 squash 会打架）。
- 所以拆成两层锁：任务槽位（可并行）+ 合并闸（全局唯一）。
- 验证**不因并行而放宽**：每个任务各自跑一遍 `subagent` 全新会话验证，
  各看各的 diff（`verification.md` §3 的输入契约不变）。并行只是让两个验证会话同时跑，
  **不是让一个会话验两个任务**——那才是"验证越糊"的来源。
- 槽位数默认 **2**：本机 16C/32T，但 Docker 常驻占用大（实测空闲内存仅 4.5 GB），
  2 是安全上限；**磁盘也不够支撑更多**（`docker system df` 实测本地卷 152.5 GB，其中 122.1 GB 可回收）。

**scope 互斥**：领任务时用 `-Scope` 声明会改哪些文件。
两个在途任务的 scope 重叠 ⇒ 拒绝领取（退出码 5）。
这是 §12「同一文件的多个任务必须合并成一个任务」的**机械执行**，
不再靠人记——过去正是在这里撞车导致双写。

## 6. 门禁（四道，全本机）

见 [`gates.md`](./gates.md)。摘要：

1. **编译与静态检查**：`gate.sh`
2. **测试**：`ctest.ps1 <crate>`（Rust，Docker）+ `npm test`（web）
3. **变异证明**：改动行上的变异必须被杀（`scripts/verify-change.ps1`）
4. **独立验证**：PR 前由全新会话给 PASS 判决（[`verification.md`](./verification.md)）

缺一不合并。**门禁不绿时不许用"PR body 里写清楚"代替。**

## 7. 测试怎么写

见 [`testing.md`](./testing.md)。一句话版本：

> **测试里禁止断言源码文本或 AST 形状。** 结构约束交给 ESLint / clippy / dependency-cruiser；
> 行为约束交给单元 / 集成 / E2E 测试。

已知但决定不修的，登记在 [`accepted-residuals.md`](./accepted-residuals.md)。
**守卫或评审发现的问题若已在该表内，直接引用，不新建 issue。**

## 8. issue 约定

- 标签：`auto-detected`、`needs-decision`、`bug`、`legacy`。
- Fingerprint：`bug:<file>:<症状>` / `test:<crate>:<test>` / `review:<file>:<类别>`。
- 建单前按 fingerprint 查重：`gh issue list --state all --label auto-detected --json number,title,state,body`。
- **何时关**：见 §8.1。**不要只在报告里写"契约要求不 close"——契约没有这条。**
- **残余单正文第一段必须写「父单 #N」**，否则父单会永远关不掉（见 §8.1）。
- **状态写两处**：标签 + 正文首行 `状态：<值>`。任何一处被改都不该让门禁失效。

### 8.1 何时关（含老单稽核）

**关单条件：验收全部满足 + 残余已转成新单（新单正文第一段写着父单号）。**

不要求"残余清零"——那会让父单永远关不掉，残余由它自己的单跟踪。

每轮开轮做一次**老单稽核**（≤8 分钟，不需任务槽位）：

1. 拉全量：`gh issue list --state open --limit 300 --json number,title,labels,createdAt,body`
2. 逐张读 `## 验收` 段，用 `origin/main` 的**代码证据**判定（调用点存在才算实现，看 issue 勾选不算）
3. 满足关单条件 → `gh issue close <n> --reason completed`，证据评论走 `scripts\gh-write.ps1`
4. 需要产品口径才能动的 → 按 §9 第 1 条开 `needs-decision`（§10 三件套）

**关单是可逆的**（`gh issue reopen`），属"安全默认档"，不必等人工批准。
报告第 4 段记：open 总数 / 关了几张 / 新开几张裁决单。

## 9. 必须停下

遇任一条即退出，写 `artifacts/blocked/<时间>-<主题>.md`，开 `needs-decision` issue，
issue 正文必须含**决策菜单 + 推荐项 + 到期时间**（见第 10 节）。

1. 产品/设计决策、范围变更、Open Questions #1–#4
2. 触碰三条写入闸门（ConfirmedPatch / 只读 403 / 版本链 append-only）
3. 改 `spec/capability-map.md` 的架构决策或新增模块
4. `todo.md` 标注的人工评审节点
5. 同一问题测试或评审失败超 2 轮
6. NAS 真实数据写操作
7. 需要新凭据 / API key / 第三方授权
8. 任何不可回退或可能丢数据的操作
9. 与禁区文件发生写冲突

**例外（安全默认档）**：若某个决策存在**可逆、不碰写入闸门、不影响出货数据**的默认做法，
且与契约意图不冲突，就**直接执行默认做法**并在 issue 上留痕，
写「已按默认做法执行，48 小时内可要求回退」。不要停下来等人。
例：Docker 没起 → 拉起它；残留分支判定不明 → 不动并登记（这条不适用，因为不可逆）。

## 10. needs-decision 单的三件套

每张开着的 `needs-decision` 必须有：

1. **决策菜单**：≥2 个可执行选项，各写影响面
2. **推荐项**：自动化自己的判断 + 置信度
3. **到期时间**：48 小时

到期未答：连续 3 轮账本结论未变 → 标注「已挂起，等待人工」并移出任务池，
**不得每轮重新论证**。

## 11. 锁：按任务领取（不是一把大锁）

### 11.1 为什么换掉旧的大锁

旧设计用一把 `iterations/.lock` 串起整轮（写码 + 门禁 + 验证 + 合并，30–40 分钟）。
tick 每 20 分钟来一次 ⇒ **每个任务平均空转 1–2 次 tick**。
2026-12-05 实测：**60 个 tick 里 7 done / 53 skip（空转 88%）**，全天只出 8 个 PR。

而这把锁防的是什么？**只防合并撞车**。写码发生在各自的 worktree 与各自的 Docker 卷里，
本来就不会撞。所以旧设计把「必须串行的一小段」和「完全可以并行的一大段」绑在了一起。

### 11.2 两层锁

```powershell
# 任务槽位（可并行，最多 -Slots 个，默认 2）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\claim.ps1 `
  -Action acquire -Kind task -Task "#<issue>" -Holder <名字> `
  -Scope "<会改的路径，逗号分隔>" -Slots 2 -TtlMinutes 45

# 合并闸（全局唯一，只在 push / 开 PR / squash merge / 清理期间持有）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\claim.ps1 `
  -Action acquire -Kind merge -Holder <名字> -MergeTtlMinutes 10
```

> ⚠️ **合并闸用 `-MergeTtlMinutes`，不是 `-TtlMinutes`。** 两者必须分开：
> 用 `-TtlMinutes 10` 会让这 10 分钟的 TTL 也去量 45 分钟的任务槽位，
> 把**活着的**任务 claim 当过期删掉，持有者的 scope 随之失去保护。
> （2026-12-06 验证会话实测：两个 20 分钟前的活 claim 被合并闸的 acquire 删掉。）

**并发是原子保护的**：`acquire` 的「读 → 判断 → 写」整个跑在 `.guard` 文件锁的临界区里
（`FileMode::CreateNew`，操作系统保证原子）。不是 check-then-act。
2026-12-06 实测：30 轮并发双进程抢合并闸、20 轮并发抢同一 scope、10 轮 3 进程抢 2 槽位，
**0 次越权**。改之前分别是 14/20、12/12、5/5。

| 动作 | 含义 |
|---|---|
| `pick` | 按 §4 优先级给出下一个**未被领走**的任务（机械判定，见 §4.1） |
| `acquire` | 领任务槽位 / 领合并闸 |
| `renew` | 续心跳（仅持有者） |
| `release` | 释放（仅持有者） |
| `status` | 看在途 claim、槽位占用、合并闸占用 |
| `list` | 纯文本列出在途 claim |
| `reap` | 清掉心跳过期的 claim |

### 11.3 退出码

| 退出码 | 含义 | 动作 |
|---|---|---|
| 0 | 成功 | 继续 |
| **1** | **临界区忙（guard 超时）** | **稍后重试；不要当成"已领取"** |
| 2 | 该任务已被他人持有 | **换下一个任务**，不是失败 |
| 3 | 非持有者 / **参数不足**：`renew`、`release` 缺 `-Task`（且不是 `-Kind merge`），或缺 `-Holder` | 不改 claim；补齐参数再调 |
| 4 | 任务槽位已满 | 看 `status` 谁在占用；**不要空等**，去做合并闸或阶段 0 清理 |
| 5 | scope 与在途任务重叠 | **并进那个任务**（§12），不要并行改同一文件 |
| 6 | 心跳过期但持有进程仍活 | 不得抢占，等它自己 renew 或确认死了再处理 |
| 7 | `pick` 没有可领的任务 | 队列真空 → 写 skip 记录 |
| 8 | claim 文件损坏 | 不动，写 blocked |

### 11.4 纪律

- holder 用 `<会话名>-<轮次>`，如 `lead-1725`。
- **每个耗时步骤前同步 `renew`**：ctest / gate / 变异 / 等子代理 / push / merge。
- **TTL 的权威是心跳，不是 pid 存活**。每次 `powershell` 调用都是新进程，
  `acquire` 记下的 pid 在那条命令结束时就死了（对 `lock.ps1` 同样如此，账本里已有此注记）。
  所以 pid 只作留痕与人工排障，**回收判据是 TTL**（`Remove-DeadClaims`）。
- **合并闸必须短持有**：拿到后立刻 push + merge + 复验 + 释放，不要在持有期间写码。
- 让位轮次只写 `artifacts/iterations/<时间>-skip-lock-held.md`，不写码。
  **但"让位"仅限退出码 2 / 4 / 6**；退出码 7（队列真空）才算真的没活。
- **退出码 4 时不许只写一张 skip 就结束**：本轮至少完成一件——关一张验收已满足的单 /
  开一张裁决单 / 给一张老单写出「还差什么、下一步归谁」的 comment。
  §8.1 的老单稽核恰好不需要任务槽位，槽位满时它就是默认的产出。

### 11.5 旧锁的去向

`D:\workspace\.dsh-automation\lock.ps1` **保留**，但自动化**不再用 `-Role iterations`**：

| 角色 | 归属 | 说明 |
|---|---|---|
| `test` | 巡检 | 仍用（60 min，读为主） |
| `retro` | 复盘 | 仍用（120 min） |
| `review` / `scan` | — | 已废弃，保留只为兼容旧记录 |
| `iterations` | — | **不再调用**；改用 `claim.ps1` |

人工排障时仍可用 `lock.ps1 -Role iterations -Action status` 查历史锁状态。

## 12. 并发与 worktree

- 主仓库工作树只读。每任务一棵 `D:\workspace\music-tagger-wt-<slug>` +
  分支 `auto/YYYYMMDD-<slug>`，从 `origin/main` 建。
- **同一文件的多个任务必须合并成一个任务**。
  **机械执行**：`claim.ps1 -Scope` 声明范围，重叠即拒绝领取（退出码 5）。
  过去这条靠人记，实际撞过车。
- **Docker 卷隔离**：每棵 worktree 一个 `mt-target-<slug>`，禁止共用 `mt-target`（会假红）。
- 等价命令：
  ```
  docker run --rm -v "<worktree>:/app" -v mt-cargo-reg:/usr/local/cargo/registry `
    -v mt-target-<slug>:/target -e CARGO_TARGET_DIR=/target -w /app rust:1.96 cargo test -p <crate>
  ```
  与同样卷的 `sh scripts/gate.sh` 一起写进报告。
- worker 只写自己 worktree、只本地 commit，**不 push、不开 PR**。coordinator 统一做。

### 12.1 并行时的纪律（槽位数 = 2）

| 资源 | 共享？ | 规则 |
|---|---|---|
| worktree | 各占一棵 | 分支名带 slug，不重名 |
| Docker 卷 | 各占一个 | `mt-target-<slug>`，禁止共用 |
| `main` 分支 | **共享** | 只有持**合并闸**的那一轮能 push / merge |
| `origin/main` | 共享 | 同上；合并前必须 `git fetch` 确认 base 未被前一个合并推进 |
| 账本 `triage-ledger.md` | 共享 | **每个并行任务各追加一行**，行内带 holder，见 §14 |

**并行下最容易出的两个错**：

1. **两个任务都从同一个 base 建分支，前一个合并后后一个的 diff 就过期了。**
   所以合并闸持有期间必须 `git fetch`，后一个任务合并前要确认 base 已包含前一个的合并
   （`git merge-base --is-ancestor <前一个 merge sha> origin/main`）。
   不包含就**先 rebase 到新 main 再跑一遍门禁**——不能拿过期 base 直接合。
2. **后一个任务验的是旧 base。** `verify-change.ps1` 的 `-Base` 必须是**它自己的** base，
   合并后复验同样要确认包含前一个合并。

> 磁盘：2026-12-06 实测本地卷 152.5 GB（可回收 122.1 GB）、空闲内存仅 4.5 GB。
> **槽位数定 2 就是被这两个数字卡住的**，不是保守。

**并行可行性已实测**（2026-12-06）：两棵 worktree 各用各的 `mt-target-<slug>` 卷，
两个 `gate.sh` **真同时跑**，墙钟 **50.9s**（单个约 51s，即完全重叠），
两个都拿到 `FMT_APPLIED` + `CLIPPY_OK` + `WORKSPACE_CLIPPY_OK`。
⇒ **门禁这一层没有串行瓶颈**，并行是可行的。

> 注意：并行时 `mt-target-<slug>` 卷会各占一份磁盘（每个数 GB）。
> 任务结束必须删自己的卷（§13 收尾），否则几十轮下来磁盘会被吃光——
> 2026-12-06 实测本地卷已累积 152.5 GB（可回收 122.1 GB），就是这么来的。

## 13. 残留清理（每轮开轮做）

三条同时满足才清理：① 对应 PR `MERGED`/`CLOSED`；② **无未合并内容**；③ worktree 干净。

条件②的口径（契约旧字面 `git log origin/main..<branch>` 永远非空，按它会永久不清理）：

- 单提交分支：`git cherry origin/main <branch>` 无 `+` 行
- 多提交被 squash：`git diff <mergeCommit> <branch> -- <PR 触及的文件>` 为 0 行

顺序：`worktree remove --force` → `branch -d`（失败且②成立才 `-D`）→ `push origin --delete`。
任一不满足一律不动，登记到账本。
禁止 `reset --hard`、force-push、删 milestone 分支、删 open PR 分支。

**对象已不存在时直接关单**：若账本上记着「待裁决的残留」，但本轮核验发现
本地与远端都查不到（`git rev-parse --verify --quiet <branch>` 与
`git ls-remote --heads origin 'auto/*'` 皆空），就 comment 说明并关闭，
不要因为「上一轮记的是待裁决」而连续多轮保留（#329 就是这么拖了一天的）。

**没有 PR 的分支（轮次中途死掉留下的）**：条件①「PR 已 MERGED/CLOSED」永远不成立，
不能靠它，否则这些分支会永久堆积。按内容分流：

| 情况 | 判定 | 动作 |
|---|---|---|
| `git diff origin/main...<branch>` 为空 | 什么也没产出 | 直接清理（worktree + 本地分支） |
| 有内容，且内容落在**待删除的守卫**上 | 与当前方向相反 | 写 `artifacts/blocked/` 记录后清理，**不合并** |
| 有内容，且是正常任务 | 未经验证的孤儿工作 | **领养为任务**：重新跑四道门禁 + 验证，通过才开 PR |

第三档是「领养」而不是「重做」，避免浪费；但没有验证就不许直接开 PR——
轮次死掉恰恰意味着它没过门禁。

## 14. 账本

`artifacts/iterations/triage-ledger.md`。**每个任务追加一行**（并行时两个任务各一行）：

```
| <日期> <时间>（<holder>） | #<n> | <结论：done/blocked/skip> | <本轮核验输入：main sha / 报告 mtime> | <下一步> |
```

- **holder 必填**：并行下光看日期时分不出谁写的，必须带 `lead-HHMM`。
- 输入未变就沿用上次结论，不重新论证。账本超过 400 行时归档到 `triage-ledger-<年月>.md`。
- **追加要原子**：并行轮次可能同时写账本。用「读 → 追加 → 整体覆盖写」，
  写完立刻回读校验行数没丢；或各自写 `ledger-append-<HHMM>.md` 再由合并闸持有者合并。
  **不要两个进程同时 `Out-File -Append` 同一文件**（会互锁丢行，§16 已有同源坑）。

## 15. 报告

写 `artifacts/iterations/<YYYY-MM-DD-HHMM>-iteration.md`，**只写四段**：

1. 本轮任务与结果（任务 / 来源 / PR / merge sha）
2. 门禁结果（四条各一行）
3. 用户可见变化（本轮合并里用户能感到的变化；没有就写"无"）
4. 清理与锁状态

不要粘贴变异表、命令输出、逐条评审结论——那些在 `artifacts/verify/` 和 PR body 里。

**并行时**：报告文件名带 holder 后缀（`<YYYY-MM-DD-HHMM>-<holder>-iteration.md`），
避免两个任务写同一个文件。

## 16. 其他硬约束

- 测试一律 `powershell -File scripts\ctest.ps1 <crate>`，**绝不直接 `cargo test`**（宿主编不了 sqlite3.c）。
- 出包一律 `powershell -File scripts\tauri-build.ps1`，参数照 `docs/RELEASE.md`。
- **本机只有 PowerShell 5.1，没有 `pwsh`。** 所有命令用 `powershell`。
- **改完任何 `.ps1` 必须确认它仍是 UTF-8 with BOM。** 编辑工具会悄悄去掉 BOM，
  PS 5.1 随后按 ANSI 读中文注释会直接解析失败（已踩过）。改完跑一次语法检查：
  ```powershell
  [void][System.Management.Automation.Language.Parser]::ParseFile($p,[ref]$null,[ref]$err)
  ```
- NAS 数据只读；桌面端改动按 `docs/verification/installed-app-e2e-nas.md` 验证。
- `npm run build` 在**后台 job** 里会因 esbuild socket 假红，必须前台跑。
- 一个日志文件只用一种写法（`Tee-Object` 与 `Out-File -Append` 同时写会互锁）。

## 17. 写 GitHub 正文：必须走脚本

**所有 issue / comment 的正文一律用 `scripts/gh-write.ps1`，不要直接 `gh --body "..."`。**

```powershell
# 1) 先按 UTF-8 无 BOM 写正文文件（不要用 Out-File / Set-Content / > / >>）
[System.IO.File]::WriteAllText($path, $text, (New-Object System.Text.UTF8Encoding($false)))

# 2) 交给脚本：它校验乱码、去 BOM、再用 --body-file 提交
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gh-write.ps1 `
  -Action comment -Number 458 -BodyFile $path
# 新建 issue：-Action issue -Title "..." -Label auto-detected
```

为什么要强制：#458 的正文第一行正常、之后整段是 `闃诲锛氶潪鏈夐檺...`——
典型的「UTF-8 字节被当 GBK 读」。根因是 PowerShell 5.1 下
`Out-File` / `Set-Content` / `>` 的默认编码不是 UTF-8，gh 再按 UTF-8 读就打乱了。
脚本会在提交前用 GBK 特征字比例检测，**乱码直接拒绝**（退出码 2），不会贴上去。

读任何 UTF-8 文本也用 `[System.IO.File]::ReadAllText($p, [Text.Encoding]::UTF8)`，
**不要用 `Get-Content`**（PS 5.1 默认按 ANSI 读）。

标题仍走 `--title` 参数（实测参数通道不会乱码）。
