# 自动化契约（music-tagger）

> 本文件是**唯一权威来源**。`D:\workspace\.dsh-automation\music-tagger-contract.md`
> 只剩一行指向这里，不要再在那里改规则。
>
> 启动后先读本文件，再读它点名的子文件。**子文件里写过的细节这里不重复。**

## 1. 授权

仓库 `lunnlew/music-tagger`，本地 `D:\workspace\music-tagger`，主分支 `main`。

**已授权**：改代码、commit、push、开 PR、过门禁后 squash merge、建/关 `auto-detected` issue、
建 `needs-decision` issue、按 §8 关闭验收已满足的 issue。

**未授权**：部署、触碰写入闸门、任何不可回退或可能丢数据的操作。

**使用 GitHub CI**（公有库，Actions 额度不受限）。CI 在 PR 和 push to main 时自动跑快门禁
（`gate-fast` + `gate-full`，见 `.github/workflows/ci.yml`），是主要验证源；本机只跑 CI 覆盖不到的
e2e 本机验证与变异证明，见 `gates.md`。

## 2. 禁区（不读不写不提交）

`docs/matching-rules-survey.md`、`docs/scrape-recognition-analysis-2026-11-27.md`、
`scripts/build-installer.cmd`、`scripts/tauri-build.ps1`、`spec/SPEC-recognition-engine-v1.md`。

`commit` 只能用 `git add <明确路径>`，禁止 `git add -A` / `git add .`。
与禁区冲突就停下，写 `artifacts/blocked/` 并开 `needs-decision`。

## 3. 定时任务

只有三个。**唯一的写任务是迭代**；只读任务不建代码 issue。

| 任务 | 频率 | 能否改代码 | 能否建 issue |
|---|---|---|---|
| **迭代** | 每 20 分钟（:05/:25/:45） | 是（唯一） | 仅"必须停下"类 |
| **巡检** | 每 2 小时（:55） | 否 | 仅真实测试失败 |
| **复盘** | 每周二 10:00 | 否 | 否 |

**20 分钟的 tick 是轮询，不是「保证一轮」。** 单轮通常超过 20 分钟，
所以后一个 tick 撞上在途任务是**正常**的——这就是为什么要按任务领取而不是一把大锁。

**两层 TTL，不要混：**

| 层 | TTL | 覆盖 |
|---|---|---|
| 任务槽位 `claim.ps1 -Kind task` | **45 min** | 写码 + 门禁 + 验证 |
| 合并闸 `claim.ps1 -Kind merge` | 10 min | push / 开 PR / merge / 复验 |

**不要再新增第四个定时任务。** 需要新的检查就并进巡检。

## 4. 队列：产品优先

**产品工作**：用户能感到的变化——新功能、修好的 bug、性能、界面、行为。
**内部工作**：用户看不到的改动——只动测试、守卫、文档、契约、自动化脚本。

> ⚠️ **「把队列改得更好看」也算内部工作。** 这一条被反复误当成产品活：
> 2026-12-08 连续多轮把 45 分钟花在补测试 / 改契约 / 登记残余上，产品零推进。

迭代每轮按顺序取，**上一类取完才看下一类**：

1. open 的 `bug` issue（真实用户影响）
2. 产品能力 issue（`ready-for-agent` 的**窄切片** / frontier 切片 / `enhancement`）
3. 巡检报出的真实测试失败
4. `needs-decision` 已被人工答复、且答复明确可执行的
5. 内部工作（守卫加固、文档同步、机械重构）——**每轮最多 1 个**

同类内按 `created_at` **升序**（先老后新）。

**硬配额**：连续 3 轮没有任何产品提交，下一轮**禁止领第 5 类**。只能二选一：
①落一个产品切片；②写 `artifacts/blocked/` 并注明**具体卡在哪张 `needs-decision` 单**上。

### 4.0 三个回路必须打断（2026-12-08 实测，不是推测）

1. **`pick` 反复返 45 分钟装不完的前沿父单** → 一轮做不完 → 退化去做残余
   （那一整天没有一轮真正做完 #9 / #13 / #15）。
2. **残余自我增殖**：每张 PR 的验证都产出「测试形状缺口」→ 按 §8.1 开 1 张残余单 →
   下一轮又领它 → 又产出残余。**改测试 → 产生「还缺测试」的单 → 再改测试。**
3. **结果**：open 队列里 **88 张是 `[test]` / `[残余]`**（2026-12-08 11:00 快照，当时 open ≈ 100 张，
   残约占九成），产品候选只剩 4 张父单。**这个比例本身会变**（切片一开就会涨），
   要看的是**趋势**：残余单数只增不减 = 回路 2 没被打断。

治法是**先切后做**：产品候选永远是**切好的窄切片**，不是父单本身（见 §4.1）。


### 4.1 取件必须机械判定

取件一律走 `scripts\claim.ps1 -Action pick`，它按上面的标签表机械排序。
**`pick` 退出码 7（队列真空）才可以写 skip**；凭印象报"没活"不算。

`pick` 归类规则（`Get-IssueClass`，有测试钉住）：

| 标签 / 形态 | 归入 |
|---|---|
| `needs-decision` | **不参与 pick**（人工未答） |
| `bug` | 第 1 类 |
| frontier 编号（`#1 #7–#15 #18 #97–#106`） | 第 2 类 |
| `ready-for-agent` | 第 2 类 |
| `enhancement` / `feature` / `improvement` | 第 2 类 |
| `auto-detected` 且标题不以 `[test]`/`[残余]` 开头 | 第 3 类 |
| 标题以 `[test]` / `[残余]` 开头 | 第 5 类 |
| 其余任何 open 单（含无标签） | 第 5 类（兜底，**不许丢弃**） |

**父单不是可领的活，是切片源（2026-12-08 改；机械执行在 `claim.ps1` 的 `Get-IssueClass`）**

**`tracker` 标签是唯一判据。** 不再用「≥3 条验收」「横跨多个文件」这类启发式 ——
验证会话实测它**不可判**（「主文件 + 必要时备选」这种写法两边都能判），而且会撞上它自己产出的切片
（#792–#795 各 3–4 条验收 ⇒ 被误判成 tracker ⇒ 切片永远取不到）。
带 `tracker` 标签的单，`Get-IssueClass` **返回 `$null`**：留在队列里，但**永远不被 `pick` 推荐**
（与 `needs-decision` 同一机制）。

每轮这样处理：

1. **每轮取件的第一步：先看切片池，而不是先看 `pick`。**
   切片池 = 带 `ready-for-agent` **且不带 `tracker`** 的单。
   - **池非空** ⇒ 领其中**最老的**一张（等同 `pick` 的产品候选；`pick` 已排除 tracker）。
   - **池空** ⇒ **本轮先切，不领 `pick` 给的任何东西** —— 即使 `pick` 给出的是 class 5 残余单。
     理由：队列里永远有 `[test]`/`[残余]` 兜底单，`pick` 几乎永远返 0 而不是 7，
     所以「池空」这个状态只能靠**数池子**判，不能等 `pick` 报真空。
     **切切片算产品工作**（产出可执行的产品活），领一张残余单算内部工作。
2. 切法：挑**最老**的一张 `tracker`，把它剩下的验收项切成 ≤45 分钟的窄切片，用 `ready-for-agent` 新建；
   **给父单打上 `tracker` 标签**（已打过的不要重复切）。切完再 `pick` —— 新切片这时才会被选出来。
3. 每张切片必须写清三样：**一个**文件范围 / **一句**验收 / **一条**能跑的验证命令。
   切出来就要能在 45 分钟内做完 —— 做不到就再切细；**别把「需要人工决策」或「跨 3 处」的活交出去**
   （那会重演 TTL 回收，正是本次要治的病）。
4. **`acquire -Task` 的来源只有两个**：`pick` 的输出，或你自己刚切出来的切片。
   `acquire` 是**本地锁原语、刻意不联网**（gh 挂了不能把锁也拖死），所以它**不校验**标签 ——
   越界领父单这件事由本条约住，而不是由代码拦。

**分类口径**：*切切片* 产出可执行的产品活 ⇒ **算产品工作**；*只改描述 / 重排标签 / 改队列规则* ⇒ **算内部工作**。

**过时的单：只在能证明缺口失效时才关**（2026-12-08 实测：open 的 88 张残余单里 **77 张的父单早就关了**）：
稽核时按两条判，**只在第 ① 条下关单**：

1. **缺口已经不成立** ⇒ 直接 `gh issue close`。判据必须是**可复现的证据**，comment 要带证据串：
   路径已删 / `git grep <符号> origin/main` **0 命中** / 调用点不存在（给 `path:line` 与 sha）。
   凭印象说「大概过时了」**不算**。
2. **缺口仍成立、只是父单关了** ⇒ **不关，也不合并**。8 分钟稽核做不完「判缺口 + 分组 + 建合并单 + 关原单」，
   而且合并单必然是 76 条验收的跨文件大单 ⇒ 按本节它自己又是 tracker，等于新造一张不可领的巨单。
   这一档只做两件事：**加一行 comment**（「父单 #N 已关，缺口仍成立，归 <模块>」）并按模块**打标签**，
   让它能被筛出来（模块取**确定性一级目录**：`crates/<crate>` / `web/<page>` / `scripts/`）。
   **每轮最多处理 10 张或 1 个模块，先做最老的** —— 8 分钟装不下 77 张，做不完就停在处理的最后一张，
   其余原样不动（不要为了「走完」而草率下结论）。
   真要合并时：单张合并单 **≤5 条**，每轮**最多 1 个模块**，合并单同样要有 `## 验收` 段。


**frontier 单的"已实现"必须用代码证据判定**，不是看 issue 勾选：
`grep` 到符号存在 ≠ 接线存在。**判定口径：调用点存在才算实现。**

**切片 id**：`#15/align.rs` 与父单 `#15` 是两个不同的 claim，互不覆盖。

## 5. 一轮迭代的流程

```
预检
 → 阶段 0   清理残留 worktree / 分支（§13）
 → 阶段 0.5 老单稽核（§8.1）—— 不需任务槽位
 → 阶段 1   合并已验证的 open PR（先跑 merge-guard，再拿合并闸，短持有）
 → 阶段 2   取件 → 写码 → 门禁 → 验证 → 合并 → 复验
```

**合并前必须先跑 `scripts\merge-guard.ps1`（#630）**：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.ps1 -Pr <n>
# exit 0 = 放行；exit 1 = 拒绝；exit 2 = 读取/用法错误（同样不得继续合并）
```

它读的是 **`gh pr view <n> --json closingIssuesReferences,commits,headRepository`**，把两条来源合并：

1. `closingIssuesReferences` —— GitHub 自己算出的「这个 PR 合并时**会关闭**哪些单」；
2. **每条 commit message** —— 本仓库一律 squash merge，子提交标题被拼进最终 commit，
   GitHub 对 commit message 同样解析 closing keyword，而 `closingIssuesReferences` 不覆盖它。

再逐个查目标标签：**只要目标带 `needs-decision` 就拒绝合并**。判定按目标号逐个 `gh issue view`，
不走 `gh issue list --limit 200` 的分页窗口（裁决单超过 200 张时窗口外会漏）。
跨仓引用（`Fixes other/repo#N`）不计入本仓判定 —— GitHub 关的是对方仓库的单。

为什么要扫 commit message（#649，**第 3 次误关**）：PR #647 的 body 是干净的
（`gh pr view 647 --json closingIssuesReferences` = `[]`），但 squash 后的 commit message
正文里有一句 `Closes #621`（那是子提交标题里的散文），合并 2 秒后 #621 被关闭，
而守卫当时返回 allow / exit 0 —— **假绿比没有守卫更糟**。

为什么不自己解析 PR body：2026-12-07 两轮验证实测，正则与 GitHub 的真实解析在两个方向都不一致 ——
`the same fix #193437 made for …`（home-assistant/core PR #196773）GitHub 不关、正则当关闭；
`Fixes OWNER/REPO#N`、`Fixes https://github.com/o/r/issues/N` GitHub 会关、正则抽不到；
`- This PR fixes or closes issue: fixes #195415`（列表前缀）GitHub 会关、锚行首会漏。
「会不会关」是 GitHub 的判定，不该由门禁猜。commit message 那条路没有 API 可问，只能解析，
所以对 message 只用**紧邻**语法（关键字后仅允许冒号/空白），
`Closes 无（#621 是 …）` 这种散文不会被误拦。

GitHub 的关闭关键字在合并瞬间生效、不需要任何人答复，而裁决单（§10）的意义正是「必须由人选一个选项」——
同一张裁决单（#621）已经因此被误关三次（PR #625 / #629 走 body，#647 走 squash commit message），
第二次发生在人工提醒之后，第三次发生在守卫自己的修复 PR 上。

写 PR body **与 commit message** 引用裁决单请用 **`Refs #N`**（不触发关键字关闭），不要用 `Closes`。

**并行 2 个任务**：写码可并行（不同 worktree、不同 Docker 卷），**合并必须串行**。
验证**不因并行而放宽**：每个任务各跑一个全新验证会话。

**scope 互斥**：领取时用 `-Scope` 声明会改哪些文件，两个在途任务的 scope 重叠即拒绝领取（退出码 5）。
这是「同一文件必须合并成一个任务」的机械执行。

**`-Scope` 是必填的（#628）**：`acquire -Kind task` 缺 `-Scope`（或只给分隔符，
解析后为空）⇒ **退出码 3，不落 claim 文件**。原因：`Test-ScopeOverlap` 对空集合恒返回
`false`，而 `Parse-Scope ''` 返回 `@()` —— 两处相乘就是「不声明范围 = 自动跳过全部互斥，
且不留痕迹」。只读 / 纯文档任务请显式传一个不重叠的 scope（如 `docs/`），成本一行。

## 6. 门禁

见 [`gates.md`](./gates.md)。**第一原则：同一份代码，同一项检查只验一次**——
所有门禁命令包一层 `scripts\gate-cache.ps1`，按 `(commit sha, 检查名, 干净度, 卷名)` 缓存。

1. **编译与静态检查**：`gate.sh` 三标记
2. **测试**：`ctest.ps1 <受影响 crate>` + web `lint` / `npm test`
3. **变异证明**：改动行上的变异必须被杀（`verify-change.ps1`；只跑相关 target）
4. **独立验证**：PR 前全新会话给判决（[`verification.md`](./verification.md)）

缺一不合并。**门禁不绿时不许用"PR body 里写清楚"代替。**

## 7. 测试怎么写

见 [`testing.md`](./testing.md)。一句话：

> **测试里禁止断言源码文本或 AST 形状。** 结构约束交给 ESLint / clippy；
> 行为约束交给单元 / 集成 / E2E 测试。

已知但决定不修的，登记在 [`accepted-residuals.md`](./accepted-residuals.md)。
**守卫或评审发现的问题若已在该表内，直接引用，不新建 issue。**

## 8. issue 约定

- 标签：`auto-detected`、`needs-decision`、`bug`、`enhancement`、`legacy`。
- Fingerprint：`bug:<file>:<症状>` / `test:<crate>:<test>` / `review:<file>:<类别>`。
- 建单前按 fingerprint 查重：`gh issue list --state all --label auto-detected --json number,title,state,body`。
- **残余单正文第一段必须写「父单 #N」。**
- **验收段是硬要求（#758）**：残余单 / 跟踪单正文**必须**含 `## 验收` 段，
  且至少一条 `- [ ]` 条目——每条要能对着代码证据判定「满足 / 不满足」。
  缺了视为**建单未完成**：这种单的验收**无法逐条勾选**，稽核时另标「需重写补复选框」。
  （「能不能判定」只由 §8.1 的三条说了算 —— §8 管的是**建单格式**，不对老单的可判定性下结论。）
  （§8 管**新单怎么写**，§8.1 那三条管**老单能不能判**；§8 严一档，理由见 §8.1 末段。）
- **`needs-decision` 单永远不要写进 PR body 或 commit message 的 `Closes` / `Fixes` / `Resolves`**（用 `Refs #N`）。
  这条**不靠自觉**：合并前由 `scripts\merge-guard.ps1` 机械拦截（§5），两条来源都扫。

### 8.1 何时关（含老单稽核）

**关单条件：验收全部满足 + 残余已转成新单（新单写着父单号）。**

不要求"残余清零"——那会让父单永远关不掉。残余由它自己的单跟踪。

**「可判定」只有一套口径（#758，别再各轮各判）**：正文满足任一条即算可判定 ——

| # | 判据 | 例子 |
|---|---|---|
| ① | 有验收类标题 | `## 验收` / `## Acceptance criteria` / `## 复检条件` / `## AC<n>` |
| ② | 至少一条复选框 | `- [ ]` / `* [ ]` / `+ [ ]`（GitHub 的三种 task-list 写法都算） |
| ③ | 至少一个编号小节 | `## N` / `## RN` / `## 残余 N` / `## 一、`（阿拉伯数字、中文数字、`R`+数字都算；**版本号形态不算**：`## 3.5 版本回归` 不是编号小节） |

三条都不满足 = **无验收条目**（`no-acceptance`），该单在 §8.1 下不可判定。
历轮汇报里的 16 / 18 / 29 / 75 / 80 是同一批数据的五种口径 —— 一律按这三条判。

**§8 与这三条不是一回事**（别拿它们互相打）：§8 是**建单时**的门槛（新单：验收段 **+** 复选框）；
这三条是**稽核时**的判定口径（老单：能不能逐条判）。所以一条**老单**只有验收段标题、
条目是散文（没有复选框）时，按本口径算「可判定」（条目仍可逐条核），但它不满足 §8 的建单门槛 ——
这类单将来重写时应补上复选框。

```powershell
# 机械出「无验收条目」名单
# ⚠️ 本机只有 PowerShell 5.1，**不能**把 gh 的输出直接管进 ConvertFrom-Json：
#    实测那样会退化成 1 个对象（整段 JSON 被当成一个字符串），
#    名单恒为空**且不报错** —— 漏写验收段的单会被静默隐藏（2026-12-08 第 1 轮验证实测）。
#    先把多行输出接成**一个**字符串，再整体转对象，最后才过滤。
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$json = (gh issue list --state open --limit 300 --json number,title,body) -join "`n"
$issues = $json | ConvertFrom-Json
$issues |
  Where-Object { $b = [string]$_.body
    -not ( ($b -match '(?m)^#{2,}\s*(验收|Acceptance criteria|复检条件|AC\d)') -or
            ($b -match '(?m)^\s*[-*+]\s*\[[ xX]\]') -or
            ($b -match '(?m)^#{2,}\s*(?![\d]+\s*\.\s*\d)(R\d|残余\s*\d|\d+(?!\d)\s*[\.、：:）\)]|[一二三四五六七八九十]+\s*[、\.：:）\)])') ) } |
  Select-Object number,title
```

> 直接粘到控制台跑即可。若**写成 `.ps1` 文件**，它**必须**是 **UTF-8 with BOM** ——
> PS 5.1 按 ANSI 读脚本，中文正则会变味，判据会悄悄失真（§16 同一个坑）。
> 本机没有 `pwsh`，不要指望换解释器绕过去。

每轮开轮做一次**老单稽核**（≤8 分钟，不需任务槽位）：

1. 拉全量：`gh issue list --state open --limit 300 --json number,title,labels,createdAt,body`
2. 逐张读 `## 验收` 段，用 `origin/main` 的**代码证据**判定（调用点存在才算实现）
3. 满足关单条件 → `gh issue close <n> --reason completed`，证据评论走 `scripts\gh-write.ps1`
4. 需要产品口径才能动的 → 按 §9 第 1 条开 `needs-decision`（§10 三件套）

**关单是可逆的**（`gh issue reopen`），属"安全默认档"，不必等人工批准。

**状态写两处**：标签 + 正文首行 `状态：<值>`。

## 9. 必须停下

遇任一条即退出，写 `artifacts/blocked/<时间>-<主题>.md`，开 `needs-decision` issue，
正文必须含**决策菜单 + 推荐项 + 到期时间**（§10）。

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
例：Docker 没起 → 拉起它；验收已满足的单 → 直接关（可 reopen）。

## 10. needs-decision 单的三件套

1. **决策菜单**：≥2 个可执行选项，各写影响面
2. **推荐项**：自动化自己的判断 + 置信度
3. **到期时间**：48 小时

到期未答：连续 3 轮账本结论未变 → 标注「已挂起，等待人工」并移出任务池，
**不得每轮重新论证**。

## 11. 锁：按任务领取

### 11.1 两层锁

```powershell
# 任务槽位（可并行，默认 2 个）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\claim.ps1 `
  -Action acquire -Kind task -Task "#<issue>" -Holder lead-<HHMM> `
  -Scope "<会改的路径，逗号分隔>" -Slots 2 -TtlMinutes 45

# 合并闸（全局唯一，只在 push / 开 PR / merge / 复验期间持有）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\claim.ps1 `
  -Action acquire -Kind merge -Holder lead-<HHMM> -MergeTtlMinutes 10
```

> ⚠️ 合并闸用 `-MergeTtlMinutes`，**不是 `-TtlMinutes`**。用后者会让 10 分钟的 TTL
> 去量 45 分钟的任务槽位，把**活着的** claim 当过期删掉。

`acquire` 的「读 → 判断 → 写」整个跑在 `.guard` 文件锁临界区里（`FileMode::CreateNew`，操作系统保证原子）。

| 动作 | 含义 |
|---|---|
| `pick` | 给出下一个**未被领走**的任务（§4.1） |
| `acquire` | 领任务槽位 / 领合并闸 |
| `renew` | 续心跳（仅持有者） |
| `release` | 释放（仅持有者） |
| `status` / `list` | 看在途 claim |
| `reap` | 清掉心跳过期的 claim |

### 11.2 退出码

| 码 | 含义 | 动作 |
|---|---|---|
| 0 | 成功 | 继续 |
| **1** | **临界区忙（guard 超时）** | 稍后重试；**不要当成"已领取"** |
| 2 | 该任务已被他人持有 | 换下一个任务，不是失败 |
| 3 | 非持有者 / 参数不足（含 `acquire` 缺 `-Task` 或 缺 `-Scope`） | 不改 claim |
| 4 | 任务槽位已满 | 看 `status` 谁在占用；**不要空等**（§11.4） |
| 5 | scope 与在途任务重叠 | **并进那个任务**（§12） |
| 6 | 心跳过期但持有进程仍活 | 不得抢占 |
| 7 | `pick` 没有可领的任务 | 队列真空 → 写 skip |
| 8 | claim 文件损坏 | 不动，写 blocked |

> **exit 8 的口径（#598 R4/R5）**：8 是**写动作或「必须给出答案」的动作**的退出码 ——
> `acquire` / `renew` / `release`（不代删、不猜）、`pick`（不可判定就不推荐，否则会推一个
> 可能已被读不出来的 claim 持有的任务）。
> 只读动作遇损坏文件**不**返回 8：`status` 用 `{"ok":true,"corrupt":true}` 报告；
> `list` / `reap` 的实际输出不带 `corrupt` 字段（`reap` 仍会回收过期项，回收是自愈，
> 不该被一个坏文件挡住）。
> 损坏文件本身一律不删（原因未知，删了就丢线索），交人处理。
> **写 claim 失败必须报错，不能静默成功**（#598 R9）：`Write-Claim` 的 `Move-Item` 连续 5 次失败时会抛出，
> 调用方看到非 0 退出码 + 失败原因，且原有 claim 文件保持原样。有 ACL 拒绝写 / 磁盘满这类情形时，
> 期望看到的是「领不到」，而不是一个乐观的 exit 0。

### 11.3 纪律

- holder 用 `<会话名>-<轮次>`，如 `lead-1725`。
- **task 标识按小写比较**（#598 R6）：`acquire` 会先 `Trim().ToLowerInvariant()`，所以
  `release -Task '#t1'` 能释放用 `#T1` 领的任务。issue 号本身不区分大小写，别依赖原始大小写。
- **`-Slots` 是调用方参数，不是共享事实**（#598 R8）：两个会话可以各传不同的值来判定
  「槽位满没满」，而 `status` 只能显示**你这次调用**传的值。**所有会话一律用 2**（文档里的
  命令都写 `-Slots 2`）；要改上限就一起改，别一边 1 一边 3。
- **`acquire -Task` 的来源只有两个**：`pick` 的输出，或本轮刚切出来的切片（§4.1 第 4 条）。
  `acquire` 是本地锁原语、**刻意不联网**，所以它不校验标签 —— 别把「它没拦」当成「可以领」。
- **每个耗时步骤前 renew**：ctest / gate / 变异 / 等子代理 / push / merge。
- **TTL 的权威是心跳，不是 pid 存活**。每次 `powershell` 调用都是新进程，
  `acquire` 记下的 pid 在那条命令结束时就死了。所以 pid 只作留痕，
  **回收判据是 TTL**。
- **合并闸必须短持有**：拿到后立刻 push + merge + 复验 + 释放，持有期间不写码。

### 11.4 让位轮不算产出

退出码 2 / 4 / 6 时**不空等**，转做阶段 0 清理或阶段 0.5 老单稽核。
但：

- `exit 4` 时**不许只写一张 skip 就结束**。本轮必须至少完成一件：
  关一张验收已满足的单 / 开一张裁决单 / 给一张老单写出「还差什么、下一步归谁」的 comment。
- **让位轮不是 done。** 账本里写成 skip，不许写成 done。

## 12. 并发与 worktree

- 主仓库工作树只读。每任务一棵 `D:\workspace\music-tagger-wt-<slug>` +
  分支 `auto/YYYYMMDD-<slug>`，从 `origin/main` 建。
- **同一文件的多个任务必须合并成一个任务**。机械执行：`claim.ps1 -Scope` 重叠即 exit 5。
- **Docker 卷隔离**：每棵 worktree 一个 `mt-target-<slug>`，禁止共用 `mt-target`（会假红）。
- worker 只写自己 worktree、只本地 commit，**不 push、不开 PR**。

### 12.1 并行时合并前的 base 检查

后一个任务合并前必须：

```powershell
git fetch
git merge-base --is-ancestor <前一个 merge sha> origin/main   # 返回 0 才算
```

不含就 rebase 到新 main。**rebase 后按 `gates.md` §4 只重跑"受影响"的那几项，不重跑四道门禁。**

**并行可行性已实测**：两棵 worktree 各用各的 `mt-target-<slug>` 卷，两个 `gate.sh`
真同时跑，墙钟 50.9s（单个约 51s，完全重叠）⇒ 门禁这一层没有串行瓶颈。

**任务结束必须删自己的卷**（§13 收尾），否则磁盘会被吃光。

## 13. 残留清理（每轮开轮做）

三条同时满足才清理：① 对应 PR `MERGED`/`CLOSED`；② **无未合并内容**；③ worktree 干净。

条件②的口径：

- 单提交分支：`git cherry origin/main <branch>` 无 `+` 行
- 多提交被 squash：`git diff <mergeCommit> <branch> -- <PR 触及的文件>` 为 0 行

顺序：`worktree remove --force` → `branch -d`（失败且②成立才 `-D`）→ `push origin --delete`。
任一不满足一律不动，登记到账本。
禁止 `reset --hard`、force-push、删 milestone 分支、删 open PR 分支。

**对象已不存在时直接关单**：若账本记着「待裁决残留」，但本轮核验发现本地与远端都查不到，
就 comment 说明并关闭，不要连续多轮保留。

**没有 PR 的分支**（轮次中途死掉留下的）：条件①永远不成立，按内容分流：

| 情况 | 动作 |
|---|---|
| `git diff origin/main...<branch>` 为空 | 什么也没产出 → 直接清理 |
| 有内容，落在**待删除的守卫**上 | 与当前方向相反 → 写 `artifacts/blocked/` 后清理，不合并 |
| 有内容，是正常任务 | 未验证的孤儿工作 → **领养为任务**，重跑门禁 + 验证，通过才开 PR |

## 14. 账本

`artifacts/iterations/triage-ledger.md`。**每个任务追加一行**（并行时两个任务各一行）：

```
| <日期> <时间>（<holder>） | #<n> | <done/blocked/skip> | 产品提交:<有/无> 开残余单:<N> | <本轮核验输入：main sha / 报告 mtime> | <下一步> |
```

> **`产品提交:<有/无>` 与 `开残余单:<N>` 是必填**（2026-12-08 加）。它们是下面两条规则的
> **唯一机械载体** —— 不写这两栏，两条规则就都无法判定，等于不存在：
> - §4 的「连续 3 轮无产品提交 ⇒ 下轮禁止领第 5 类」；
> - `verification.md` §7 的「不得连续两轮都开残余单」。
>
> `产品提交:有` = 本轮有**用户能感到的变化**合入 main。只改测试/守卫/文档/契约 ⇒ 记 `无`。
>
> **旧行不回填**：本栏自 **2026-12-08 11:30** 起计，此前的 334 行是旧 5 栏格式、**不要回头补**。
> 判「连续 3 轮 / 连续两轮」时只数**带这两栏的**行（旧行视为「不计入连续」）。
>
> 这两栏是**固定短值**：`产品提交:有` / `产品提交:无` 二选一；`开残余单:<整数>`。
> 不要把解释塞进这两栏（解释写到「下一步」或报告里），否则无法机械解析。

- **holder 必填**，否则并行时分不出谁写的。
- 输入未变就沿用上次结论，不重新论证。
- **追加要原子**：读 → 追加 → 整体覆盖写，写完回读校验行数没丢。
  **不要两个进程同时 `Out-File -Append` 同一文件**（会互锁丢行）。
- 账本超过 400 行时归档到 `triage-ledger-<年月>.md`。

## 15. 报告

写 `artifacts/iterations/<YYYY-MM-DD-HHMM>-<holder>-iteration.md`，**只写四段**：

1. **本轮任务与结果**（任务 / 来源 / PR / merge sha）
2. **门禁结果**（四条各一行）
3. **用户可见变化**（没有就写"无"）
4. **清理与锁状态**（含老单稽核的数字：open 总数 / 关了几张 / 新开几张裁决单）

不要粘贴变异表、命令输出、逐条评审结论——那些在 `artifacts/verify/` 和 PR body 里。

## 16. 环境硬约束

- 测试一律 `powershell -File scripts\ctest.ps1 <crate>`，**绝不直接 `cargo test`**（宿主编不了 sqlite3.c）。
- 出包一律 `powershell -File scripts\tauri-build.ps1`，参数照 `docs/RELEASE.md`。
- **本机只有 PowerShell 5.1，没有 `pwsh`。** 所有命令用 `powershell`。
- **改完任何 `.ps1` 必须确认它仍是 UTF-8 with BOM。** 编辑工具会悄悄去掉 BOM，
  PS 5.1 随后按 ANSI 读中文注释会直接解析失败：
  ```powershell
  [void][System.Management.Automation.Language.Parser]::ParseFile($p,[ref]$null,[ref]$err)
  ```
- NAS 数据只读；桌面端改动按 `docs/verification/installed-app-e2e-nas.md` 验证。
- `npm run build` 在**后台 job** 里会因 esbuild socket 假红，必须前台跑。
- 一个日志文件只用一种写法（`Tee-Object` 与 `Out-File -Append` 同时写会互锁）。
- `git diff > file` 在 PS 5.1 下写 UTF-16，取补丁要用 `cmd /c "git diff > file"`。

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

为什么强制：PS 5.1 下 `Out-File` / `Set-Content` / `>` 的默认编码不是 UTF-8，
gh 再按 UTF-8 读就是「UTF-8 字节被当 GBK 读」。脚本会在提交前用 GBK 特征字比例检测，
**乱码直接拒绝**（退出码 2）。

读任何 UTF-8 文本用 `[System.IO.File]::ReadAllText($p, [Text.Encoding]::UTF8)`，
**不要用 `Get-Content`**（PS 5.1 默认按 ANSI 读）。

标题仍走 `--title` 参数（参数通道不会乱码）。
