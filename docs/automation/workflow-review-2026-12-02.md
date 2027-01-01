# 自动工作流复盘与改造（2026-12-02）

> 本文记录**诊断与改造决定**。运行规则看 [`README.md`](./README.md)，
> 门禁看 [`gates.md`](./gates.md)，测试看 [`testing.md`](./testing.md)，
> PR 前验证看 [`verification.md`](./verification.md)。
>
> 结论：这套工作流的执行质量很高（变异自证、口径诚实、锁协议），
> 但**它是自供自给的**——6 天里它把产能从"修产品"搬到了"加固自己写的测试"，
> 最后一天 42 个合并 PR 里 31 个是纯测试、0 个是功能。
> 根因不是 agent 不行，是**回路缺三个东西：验证、优先级的刹车、终止条件**。

---

## 一、近期工作量

| 指标 | 数值 |
|---|---|
| main 提交（11-21 ~ 12-02，12 天） | 825（824 为 squash/单父提交） |
| 合并 PR（11-27 ~ 12-02，6 天） | 232，日均 38.6，峰值 11-30 单日 82 |
| `auto-detected` issue | 136（已关 132 / 在开 4） |
| `needs-decision` 在开 | 7（账龄 0–3 天） |

### 1.1 产出结构：一条下行曲线

232 个合并 PR 按提交前缀逐日：

| 日期 | 合并 | `feat` | `fix` | `test` | `docs` | 其他 |
|---|---|---|---|---|---|---|
| 11-27 | 21 | 2 | 18 | 0 | 0 | 1 |
| 11-28 | 21 | 3 | 11 | 2 | 4 | 1 |
| 11-29 | 13 | 3 | 9 | 0 | 0 | 1 |
| 11-30 | 82 | 0 | 40 | 25 | 13 | 4 |
| 12-01 | 53 | 1 | 15 | 29 | 3 | 5 |
| **12-02** | **42** | **0** | 6 | **31** | 1 | 4 |

`feat` 从 2/3/3 掉到 0/1/0；`test` 从 0/2/0 涨到 25/29/31。
**吞吐翻三倍，用户可见能力零增长。**

### 1.2 守卫测试已经比它守护的代码还大

| 文件 | 大小 | 断言 |
|---|---|---|
| `web/scripts/to-sorted.test.mjs` | **126 KB** | 180 |
| `web/scripts/risk-text.test.mjs` | **120 KB** | 71 |
| `group-proposals-doc` / `review-risk-display` / `job-resume-guard` / `browse-dead-css-guard` | 50 + 46 + 33 + 12 KB | — |
| **合计** | **386 KB** | |

`web/src` 全部源码 970 KB。**守卫占源码的 40%。**

而 `to-sorted` 守的是什么：`[...arr].sort()` 应该写成 `arr.toSorted()` —— 一条样式规则。
它用 126 KB 的 TypeScript AST 遍历实现了本该是**一行 ESLint 配置**的东西。
`risk-text` 守的是"风险文案由同一个变量渲染"，本应是一条组件渲染断言。

---

## 二、持续工作流的缺陷

上一版契约有五个定时任务。缺陷不在某个任务内部，在**它们之间的关系**。

### D1 供给自激：四个任务只造活，一个任务干活

评审、遗留扫描、测试健康三个任务只产出 issue 和 finding；只有迭代消费。
**造活速度恒大于干活速度**，队列永不收敛。136 个 auto-detected 就是产物。

**改**：只读任务不再为"精度还能再收紧"建单。评审任务删除，验证前移到 PR 之前。

### D2 优先级倒置：自动化自己的产出排第一

旧契约任务池顺序是 ①open auto-detected ②frontier 窄切片。
于是"机器上一轮写的守卫还能被绕过"排在"产品缺的能力"前面。

**改**：产品优先（bug → frontier → 失败测试 → 已答复裁决 → 内部工作），
内部工作每轮 ≤1 个且 ≤1/3。连续 3 轮没有产品工作则强制取产品项。

### D3 验证在合并之后，永远无法拦住任何东西

旧流程：worker 自测 → 评审任务异步审 **open PR** → 满足条件才 merge。
但评审是**独立定时任务**，和合并抢时序；2026-12-01 出现过 #332/#333/#334
**先合并后补评审**。更糟的是审的是 PR body 里的证据表，
于是 #414/#415 两条 issue 的评审对象是**散文**，不是代码。

**改**：验证成为开 PR 的**前置条件**，由全新会话做，读 diff 不读 body。见第四节。

### D4 同上下文自证

作者写测试、作者跑测试、作者写证据表、作者在 PR body 里宣布"已验证"。
本仓库的直接证据：`to-sorted` / `risk-text` 各迭代 10 轮左右，
**没有一轮问过"这条规则为什么写在测试里"**——直到它长到 126 KB。

**改**：`subagent`（全新上下文，禁用 `subagent_fork`）按 `verification.md` 验证。

### D5 术语与实际不一致，而且是"引用不存在的条款"

迭代报告写"修 auto-detected 一律只 comment、不 close（契约）"，
但契约里**没有这一条**；实际行为是 136 个里关了 132 个。三方矛盾。
同类：契约说评审"每小时 :20"、扫描"每小时 :35"，实际 rrule 是每 2 小时和每 3 小时。

**改**：规则入 git、单一来源；报告引用条款号；节奏写进契约且与 rrule 一致。

### D6 标签语义与契约冲突

7 个在开的 `需裁决` 单全部挂 `ready-for-agent`——按 `triage-labels.md` 的字面定义，
这是"可以放心交给 agent 做"。而契约点名这些**必须停下**。
门禁③查的正是 `needs-decision` 标签，16:05 轮记录写着该标签"已被并发任务改为
`ready-for-agent`"，**改标签那一步就是门禁失效那一步**。

**改（已执行）**：7 个单已改为 `needs-decision`；标签与正文双写；门禁③查并集。
见 [`../agents/triage-labels.md`](../agents/triage-labels.md)。

### D7 门禁只剩单机，且没有第二意见

CI 只在 `tag v*` 和手动 dispatch 触发，PR 完全不跑；最近 12 次 run 全部在 1–2 秒内失败
（`runner` 为空、`steps=0`，YAML 本身合法，是平台层拒绝）。所以"全绿"只等于
"在这台 Windows 机器上编译通过"。

**改**：明确不依赖 GitHub CI（私有库无额度），把门禁做成本机四道 + 全新会话第四道。
**独立验证就是那块原本由 CI 承担的第二意见。** 见 [`gates.md`](./gates.md)。

### D8 记忆不入库

契约正文在仓库外；评审报告、账本（104 KB）、迭代报告都在 `artifacts/`，
而 `.gitignore:45` 就是 `artifacts`。门禁②的机械检查
`grep -l "#<PR号>" artifacts/pr-review/*.md` **完全依赖这些未入库的文件**。

**改（已执行）**：契约迁入 `docs/automation/`；外部文件改为一行指针。
报告与账本仍留在 `artifacts/`（体积大），但账本改为**每轮追加一行**，
并把"关键结论"同步进 issue，避免只存在于本地磁盘。

### D9 锁 TTL 与轮次时长不匹配

旧 TTL 20 分钟、单轮实测约 40 分钟 → 每个耗时步骤前必须同步 `renew`，
**漏一次就是双写窗口**（#303 的根因正是后台续期不可靠）。

**改**：轮次降到 1–3 个任务（含验证实测 30–40 分钟），TTL 调到 30 分钟。
TTL 的判据是「最长单步 × 3」（`ctest.ps1` 单 crate 约 10 分钟），不是「一轮总时长」——
设得比一轮还长会让崩溃后的锁占住 1.5 小时，期间每次 tick 都空转。
节奏保持 20 分钟 tick：它不是「保证一轮」，而是「一轮结束后最多 20 分钟接上」。

### D10 没有终止条件

没有配额、没有"什么时候算够了"、没有"这轮可以什么都不做"。
巡检发现问题 → 建单 → 迭代修 → 评审再发现 → …… 无限。

**改**：每轮 1–3 个任务；内部工作有配额（≤1 个 / ≤1/3）；
复盘看内部工作占比与验证轮次中位数，超阈值就调配额。

### D11 证据是散文，无法机械校验

变异表手抄在 PR body，于是"证据是否还成立"只能靠再评审一遍散文。
这就是第二个自放大回路。

**改**：`scripts/verify-change.ps1` 产出机器可读 JSON；PR body 只引用路径与 SHA256。
见 [`testing.md`](./testing.md) §5。

### D12 裁决队列无 SLA、无安全默认

`#270` 标题断言"Docker Desktop **WSL 发行版损坏**"，卡了一天；
三轮实测的真实根因是"**Docker Desktop 应用进程没在跑**"，
拉起应用即可恢复——可逆、不碰写入闸门、不影响数据。
但旧契约的"必须停下"是二元的，自动化只能反复写注释。

**改**：新增"安全默认档"（可逆 + 不碰闸门 + 不影响出货 → 直接做并留痕）；
`needs-decision` 强制三件套（菜单 + 推荐 + 48h 到期）；
到期未答则挂起并移出队列，不再每轮重论证。

---

## 三、行业实践

不是为了引用，是为了确认上面的判断不是拍脑袋。

### 3.1 全新上下文是有效的那一维

- 没有外部反馈的自纠正常常**让结果变差**
  （[Huang et al., ICLR 2024](https://arxiv.org/abs/2310.01798)）。
- 模型对自身输出的偏好随"认得出这是自己写的"线性上升
  （[Panickssery et al., NeurIPS 2024](https://arxiv.org/abs/2404.13076)）。
- 2026 年的对照实验（30 份工件 / 150 个植入错误 / 900 次会话）：
  **"全新上下文"是起作用的那一维**；同模型换新鲜会话与换模型家族差异不显著
  （[arXiv 2610.01471](https://arxiv.org/abs/2610.01471)）。
- 审阅者**能力**比模型差异更重要：强审阅者拉弱作者 +18 分，弱审阅者压强作者 −8.6 分
  （[arXiv 2607.21656](https://arxiv.org/abs/2607.21656)）。

→ 这就是 D4 的修法：**fresh context，且审阅者不要比作者弱**。

### 3.2 审阅必须能"verify"，不能只"find"

Anthropic 的 [Claude Code Review](https://code.claude.com/docs/en/code-review) 是
find → **verify** → rank → post，最后还有一组 agent 投票；
CodeRabbit 用 judge model 过滤无依据的 finding；Cursor BugBot 用 validator model 防误报。
理由一致：**不设过滤的 finding 流会让人把工具关掉**。

Anthropic 还公开过一个反例：某个 CLI PR 跑了 **50+ 轮过夜评审**，
`git blame` 显示反复被点名的问题里 **59% 在第一次评审时就已经存在**——
审阅者不是在发现新问题，是在重复发现老问题。加 3 轮上限后，
"一轮就过"从 65% 升到 78%，"需要 ≥5 轮"从 8.9% 降到 1.5%。

→ 这直接支持 [`verification.md`](./verification.md) §6 的 **3 轮上限**，
也说明本仓库"守卫精度再收紧"的 10 轮链条正是同一个病。

### 3.3 大厂也不是让 AI 单独把关

- **Google [AutoCommenter](https://arxiv.org/abs/2405.13565)**（AIware '24，13 位作者）：
  LLM 在每次评审快照上跑，只提 **style/readability** 建议，**不阻塞**；
  要由人点"Please fix"才变成阻塞。采纳率约 40%。
  A/B 测试（覆盖约一半 Google 开发者）发现评审时长与迭代次数**没有显著变化**。
  换句话说：Google 的 AI 评审是**顾问**，不是门禁。
- **Meta [RADAR](https://arxiv.org/abs/2605.30208)** 是分阶段漏斗：
  分类 → 资格门 → 静态启发 → ML 风险分 → **LLM 评审** → **确定性验证** → 自动落地。
  结果：331k+ diff 落地，事故率是非 RADAR 的 **1/50**。
  关键是最后那步**确定性验证**，不是 LLM 评审本身。
- **Microsoft** 的内部 AI 评审覆盖 90%+ PR，但明确规定
  "**when AI suggests code changes, it does not commit**"。

→ 结论：**AI 评审必须挂在确定性验证之上，且不能单独决定合并。**
本仓库的确定性验证是门禁①②③，AI 验证是④，顺序不能反。

### 3.4 测试：Google 的官方建议就是"把约束推进 linter"

- Google 对"测试质量差"的官方建议是：
  > "invest in your testing infrastructure by developing linters, documentation,
  > or other assistance that makes it more difficult to write bad tests."
  （[SE at Google ch.11](https://abseil.io/resources/swe-book/html/ch11.html)）
- 断言源码形状的测试在文献里叫 **change-detector test** / **brittle test**：
  重构时误红、代码坏时不红
  （[TotT](https://testing.googleblog.com/2015/01/testing-on-toilet-change-detector-tests.html)）。
- 配比参考 70/20/10（Google 明确说是"第一版猜测"），
  要避免**冰激凌筒**和**沙漏**（[TotT E2E](https://testing.googleblog.com/2015/04/just-say-no-to-more-end-to-end-tests.html)）。
- 覆盖率不是充分性：有实测案例 100% 行覆盖的解析器变异得分只有 61%。
- 变异测试的正确用法是**改动行上的诊断**，不是全仓门禁。
  Stryker 默认 `break: null`（不阻断），80/60 只是显示分档
  （[Stryker](https://stryker-mutator.io/docs/stryker-js/configuration/#thresholds-object)）。

→ 这就是 [`testing.md`](./testing.md) 的全部依据：**禁止源码断言，结构约束交给 lint**。

---

## 四、PR 前要不要全新会话验证？

**要。而且这是这次改造里收益最高的一条。**

### 4.1 为什么不能靠"作者多检查一遍"

作者已经认定"这个守卫该存在"，自查只会让它更精确。
本仓库的 10 轮守卫链就是证据：审阅结论永远是"精度还要再收紧"，
没有一轮质疑前提。

### 4.2 怎么落地

用 **`subagent`**，不用 `subagent_fork`。

- `subagent` 从零开始，看不到本轮对话 —— 这是要的。
- `subagent_fork` 继承整段对话，等于作者自己复查 —— **禁止用于验证**。

输入只给三样：**issue 正文 + `git diff` + 仓库路径**。

**禁止**给：PR body、作者的理由、变异表、"我已经验证过了"这类陈述。
（#414/#415 就是让评审读了散文，然后产生了新的散文 issue。）

验证者做四件事：

1. 需求对得上吗
2. 测试在 base 上会不会红（自己 checkout base 跑）
3. 测试是在测行为还是在读源码（有就读了 `testing.md` → `FAIL`）
4. 能不能构造"测试全绿但行为错"的反例

判决写 `artifacts/verify/<sha>-verdict.md`，`PASS` 才开 PR。最多 3 轮。

### 4.3 代价

一轮验证约 10–15 分钟。所以任务数从 4–6 降到 1–3。
节奏保持 20 分钟 tick，但单轮实际要 30–40 分钟——也就是说一轮进行中会有 1–2 次
tick 因锁新鲜而退出，这是设计内的，不要为了「每轮都有产出」去跳过验证。

---

## 五、测试是不是该少一些"代码门禁"，回到单元/集成/E2E？

**是。这是最该改的一条。**

### 5.1 现状错在哪

`to-sorted.test.mjs`（126 KB）守"`[...arr].sort()` 应改成 `toSorted()`"。
按文献口径这是典型的 **change-detector test**：

- **误红**：重构不改变行为也会红
- **漏红**：代码真坏了反而不红（它只断言"调用点长什么样"）

而且它把 ESLint 的活重做了一遍，还做得更差：没有 autofix、没有豁免机制、
失败信息是一个布尔值。

### 5.2 改成什么

| 现在 | 改成 |
|---|---|
| `[...arr].sort()` 守卫（126 KB） | ESLint `no-restricted-syntax` / `unicorn/no-array-sort`（数行配置） |
| `risk-text` 守卫（120 KB） | 组件测试断言**渲染输出** |
| 注释措辞守卫（50 KB+） | **删掉**。措辞不是行为 |
| `job-resume-guard`（33 KB） | 集成测试：起作业 → 暂停 → 断言恢复 |
| 死 CSS 守卫（12 KB） | `knip` 检测，或直接删 |

**根因是仓库里一条 lint 都没有**（`web/package.json` 无 eslint 依赖、无配置文件）。
没有 linter，每条代码规则就都被写成了手写 AST 程序。

### 5.3 测试怎么写

规则一条：**测试跑代码，不读源码。**

按尺寸（Google 口径，按可执行资源约束定义）：

| 尺寸 | 约束 | 本仓库用途 |
|---|---|---|
| small | 单进程、无 I/O、无 sleep | `mt-core` 纯函数、`groupProposals.ts` |
| medium | 只连 localhost | `mt-server` 的 `routes/*`、React 组件 |
| large | 可跨机 | Playwright 关键路径 |

本仓库现在是**沙漏**：20+ 个 web 守卫测试，Playwright 只有少数几条，中间层空。

### 5.4 迁移是五步，每步独立可合并

见 [`testing.md`](./testing.md) §7。**每步必须先让替代规则/测试落地，再删守卫**，
不许先删后补。

---

## 六、这次的改动清单

### 已落地（本仓库内）

| 改动 | 文件 |
|---|---|
| 契约入 git、精简重写 | [`docs/automation/README.md`](./README.md) |
| 外部契约文件改为一行指针 | `<LOCAL_WORK>\.dsh-automation\music-tagger-contract.md` |
| 本机四道门禁 + Docker 预检 | [`docs/automation/gates.md`](./gates.md) |
| 测试策略：禁源码断言、改 lint + 三层测试 | [`docs/automation/testing.md`](./testing.md) |
| PR 前全新会话验证协议（含 3 轮上限） | [`docs/automation/verification.md`](./verification.md) |
| 已知残余清单（让守卫轮次停止） | [`docs/automation/accepted-residuals.md`](./accepted-residuals.md) |
| 验证证据脚本（父子红/绿 + JSON） | `scripts/verify-change.ps1`（#439 实测 `verdict=pass`） |
| Docker 预检脚本（分三档） | `scripts/preflight-docker.ps1`（实测恢复一次） |
| **装 ESLint + `local/no-copy-then-sort`** | `web/eslint.config.mjs` |
| **删 `to-sorted.test.mjs`（-126 KB）** | 测试 187 → 150，lint 0 error |
| 标签语义与互斥规则 | [`docs/agents/triage-labels.md`](../agents/triage-labels.md) |

### 决策队列

| 单 | 处置 |
|---|---|
| #270 Docker | **已关闭**。前提「WSL 损坏」不成立；实测三形态，真修法是杀用户态进程重启，已落进 `preflight-docker.ps1` |
| #329 残留分支 | **已关闭**。两个分支本地与远端都已不存在 |
| #154 全局风险序 | 补决策包，推荐 A（分组优先），到期按 A |
| #313 只读删库 | 补决策包，推荐 A（补 403），到期按 A |
| #338 provider 三态 | 补决策包，推荐 A（枚举），到期挂起 |
| #343 全局排序 | 补决策包，推荐 C（持久化 risk 列），到期挂起 |
| #412 NaN fail-open | 补决策包，推荐 A（fail-closed），到期按 A |

7 个单全部补上「决策菜单 + 推荐项 + 48 小时到期」，标签统一为 `needs-decision`。

### 定时任务：5 → 3

| 任务 | 变化 |
|---|---|
| 自动推进迭代 | 保持 20 分钟 tick；4–6 任务 → 1–3；锁 TTL 20 → 30；加预检与验证前置 |
| 测试健康 → 巡检 | 保留，只读，加 `npm run lint`，只对真实失败建单 |
| 每周复盘 | 保留，改为度量**产品进展 + 内部工作占比** |
| ~~每轮评审 auto PR~~ | **删除**，验证前移到 PR 之前 |
| ~~遗留扫描~~ | **删除**，改为 lint 规则 |

### 待办（按顺序）

1. `risk-text.test.mjs` → 组件测试 → 删守卫（-120 KB）
2. 注释措辞守卫直接删（-50 KB）
3. `job-resume-guard` → 集成测试 → 删守卫（-33 KB）
4. 死 CSS → `knip` → 删守卫（-12 KB）
5. 装 `cargo-mutants`（容器内），把 Rust 变异也变成机械证据
6. 按到期时间执行 5 个裁决单的默认动作

---

## 附：2026-12-06 复盘 —— 领取机制改了（第二次改造）

> 本文以上记录的是 **2026-12-02 的状态**。2026-12-06 又改了一次**任务领取机制**，
> 原因与 D2 / D9 / D10 是同一条线索的延续。**运行规则以 [`README.md`](./README.md) 为准。**

### 症状：吞吐连续 4 天塌到脚踝

| 日期 | 合并 PR | 迭代 tick 里的 `done` 占比 |
|---|---:|---:|
| 11-30 | 82 | — |
| 12-01 | 53 | — |
| 12-02 | 46 | — |
| 12-03 | 24 | 43% |
| 12-04 | 22 | 31% |
| 12-05 | **8** | **12%** |
| 12-06（至 11 时） | 9 | 35% |

12-05 全天 60 个 tick：**7 done / 53 skip**。**88% 的机器时间在空转。**

### 误诊：以为"队列空了"

账本里连续多轮写「第 1–4 类无实活，只剩内部残余」，于是每轮都去捡测试缺口。
核对代码后发现这是**误判**：

| 当时的说法 | 实测 |
|---|---|
| frontier 窄切片基本收口 | `#11`/`#12`/`#13`/`#14`/`#15` 每张都还有 **4 条未勾验收**；`#13` 的 `mt-core/src/align.rs`（186 行）**存在但 `align::` 从未被接线**；`#15` 的 `legacy/shadow/v2` 代码里**根本没有** |
| 6 张 open bug 验收项均已实现 | 只有部分切片实现；父单与残余单长期并存 |

**不取件 → 不产出 → 下一轮更确信没活**，自我实现的预言。
（这就是 D2「优先级倒置」的极端形态：连"判断有没有活"都靠印象了。）

### 根因：锁把"必须串行的"和"完全可以并行的"绑在了一起

D9 当初为 TTL 调参时，锁的粒度是**整轮**。于是：

- 写码（30–40 分钟，在各自的 worktree 和各自的 Docker 卷里，**本来就不冲突**）
- 合并（几秒钟，在同一分支 `main` 上，**必须互斥**）

被同一把锁串成了一条链。锁防的是合并撞车，代价却是写码也不能并行。

### 改动（2026-12-06）

| 项 | 改前 | 改后 |
|---|---|---|
| 取件 | 一把 `iterations/.lock` 串整轮 | **任务槽位 + 合并闸两层**（`scripts/claim.ps1`） |
| 并行度 | 1 | **2**（受磁盘 51 GB 空闲 / 内存 4.5 GB 空闲所限） |
| 同文件冲突 | 靠人记 | **机械检测**（`-Scope` 重叠即拒领，退出码 5） |
| 取件判定 | 靠印象 | **机械判定**（`claim.ps1 -Action pick`，退出码 7 才算队列真空） |
| 崩溃恢复 | 整轮锁过期后空转 | **按任务回收**：TTL 45 min，过期且持有者已死即可接管 |
| 账本 | 每轮一行 | **每任务一行，行内带 holder** |

**并行可行性已实测**：两棵 worktree 各用各的卷，两个 `gate.sh` 真同时跑，
墙钟 50.9s（单个约 51s，完全重叠），两个都绿。

### 验证不因并行而放宽

并行最容易踩的坑是"验证变糊"。改法是**并行的是任务，不是验证**：
每个任务各自跑一个**全新会话**验证，各看各的 diff（`verification.md` §3 的输入契约不变）。
**不许一个会话验两个任务**——那才是"糊"的来源。

### 这次复盘的两条通用教训

1. **「没活」必须机械判定。** 拿"实现存在"当"已实现"会误判 5 张 frontier 单。
   口径统一为：**调用点存在才算实现**（`align.rs` 存在但没接线，就是反例）。
2. **锁的粒度要对齐冲突的粒度。** 互斥的范围应该等于"真的会撞车的资源"，
   而不是"一整个工作流"。范围放大的代价是吞吐，不是安全。

---

## 附：数据来源

- `git log`（main，825 / 263 次提交）；`gh pr list --state merged --limit 300`（232 个）
- `gh issue list --state all --limit 200`（136 auto-detected；标签分布）
- `gh api repos/…/actions/runs/45806414157` + `/jobs`（runner 空 / steps 0 / 4 秒）
- `gh api repos/…/contents/.github/workflows/ci.yml?ref=a910869…` + PyYAML（两版均合法）
- `git check-ignore -v artifacts/…`（`.gitignore:45`）
- `Get-Item web/scripts/*.test.mjs` / `web/src` 尺寸统计
- 行业数据见第三节各条链接
