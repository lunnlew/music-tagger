# 测试策略

> 写给写测试的 agent。规则只有一条核心：**测试跑代码，不读源码。**

## 1. 禁止：源码文本 / AST 断言

**不得**在测试里做这些事：

- `readFileSync(...)` 读源文件后 `assert(content.includes("..."))`
- 用 `typescript` 的 AST 遍历源码，断言"某个调用点长什么样"
- 断言注释文字、JSDoc 措辞、文件行数、导入顺序

这类测试在文献里叫 **change-detector test** / **brittle test**：重构时误红，代码坏时又不红
（[Google TotT: Change-Detector Tests Considered Harmful](https://testing.googleblog.com/2015/01/testing-on-toilet-change-detector-tests.html)、
[Test Behavior, Not Implementation](https://testing.googleblog.com/2013/08/testing-on-toilet-test-behavior-not.html)、
[SE at Google ch.11](https://abseil.io/resources/swe-book/html/ch11.html)）。

代价可以量化。仓库现状：

| 文件 | 大小 | 断言数 | 它守护什么 |
|---|---|---|---|
| `web/scripts/to-sorted.test.mjs` | **126 KB** | 180 | `[...arr].sort()` 该改用 `toSorted()` —— 一条样式规则 |
| `web/scripts/risk-text.test.mjs` | **120 KB** | 71 | "风险文案由同一个变量渲染" —— 一条渲染行为 |
| `web/scripts/group-proposals-doc.test.mjs` | 50 KB | — | 注释措辞 |
| `web/scripts/review-risk-display.test.mjs` | 46 KB | — | 同上 |
| `web/scripts/job-resume-guard.test.mjs` | 33 KB | — | 作业恢复行为 |
| `web/scripts/browse-dead-css-guard.test.mjs` | 12 KB | — | 死 CSS |
| **合计** | **386 KB** | | |

`web/src` 全部源码是 970 KB。**守卫测试占了源码的 40%，其中最大的两个文件比任何单个源文件都大。**

## 2. 结构约束交给工具，不要手写测试

| 现在的守卫 | 应该换成 |
|---|---|
| `[...arr].sort()` → `toSorted()`（126 KB） | ESLint `no-restricted-syntax` 或 `unicorn/no-array-sort` / `no-array-reverse`（数行配置） |
| 模块边界 / 循环依赖 | `dependency-cruiser` 规则 |
| 禁用的 API / 危险模式 | ESLint `no-restricted-imports` / `no-restricted-syntax`，Rust 侧 `clippy` + `deny.toml` |
| 注释 / 文档措辞 | **不测**。措辞不是行为 |
| 死 CSS | `knip` / `purgecss` 检测，或直接删 |

理由不是"省事"，是**工具承担了匹配语义、报错格式、豁免机制、审阅面**；
手写 `assert` 把这四件事都重做了一遍，而且失败信息只有一个布尔值
（[ArchUnit](https://www.archunit.org/userguide/html/000_Index.html)、
[Semgrep rules](https://docs.semgrep.dev/writing-rules/overview)）。

**新规则必须带冻结基线**：落地时把存量违规记进基线文件，
规则只对**新增**违例报错。否则规则要靠一次大清理才能落地，落地即被回滚。

## 3. 该写的三种测试

按**尺寸**（Google 的口径，按可执行的资源约束定义，不按"单元/集成"标签）：

| 尺寸 | 约束 | 用途 |
|---|---|---|
| **small** | 单进程、无 I/O、无 sleep、无网络 | 纯函数：打分、分组、格式化、解析 |
| **medium** | 可多进程、只连 localhost | HTTP handler + 临时 DB、组件渲染 |
| **large** | 可跨机 | Playwright 关键路径 |

配比参考 Google 的 70/20/10（明确是"第一版猜测"，不是标准）：
[Just Say No to More End-to-End Tests](https://testing.googleblog.com/2015/04/just-say-no-to-more-end-to-end-tests.html)。

要避免的形状是**冰激凌筒**（大量 E2E + 少量单元）和**沙漏**（大量单元 + 大量 E2E、中间空）。
本仓库当前是**沙漏**：web 侧 20+ 个 `scripts/*.test.mjs` 守卫，Playwright 只有少数几条。

落到本仓库：

- **Rust**：`crates/mt-core` 纯函数走 small（现有 `#[cfg(test)]`）；`mt-server` 的
  `routes/*` 走 medium（已有 `tests.rs` 夹具，继续用）。
- **web**：`features/review/groupProposals.ts` 这类纯逻辑走 small（node:test 直接 import 函数）；
  React 组件用组件测试断言**渲染输出**；关键用户路径（登录→接线→扫描→复核→应用→回退）
  走 Playwright。

## 4. 断言来源（oracle provenance）

每条新测试必须能回答：**期望值是从哪来的？**

- ✅ 规格 / 文档 / 手算的期望值
- ✅ 独立参考实现（如 `mt-eval` 对同一函数的另一份实现）
- ❌ 从被测实现里读出来的值（"跑一遍看它输出什么，就断言什么"）

第三类是文献里的 **misguided test**：把当前行为（可能是 bug）固化成契约
（[PACMSWE 2026](https://doi.org/10.1145/3832204)、
[GEM CIbSE 2026](https://doi.org/10.5753/cibse.2026.42441)）。

变异测试能机械地检出这类测试——见下节。

## 5. 变异证明：可执行，不写散文

**不再在 PR body 里手抄变异表。** 用脚本产出机器可读证据：

```powershell
pwsh -File scripts/verify-change.ps1 -Base <merge-base> -Head <sha> -Crates <受影响 crate>
```

它做三件事并写 `artifacts/verify/<sha>.json`：

1. **父提交红 / HEAD 绿**：把新增或改动的测试在 base 上跑一遍，**必须失败**；
   在 head 上跑，**必须通过**。这是"这条测试真的能红"的唯一机械证明。
2. **改动行变异**：只对 diff 覆盖的行做变异（`cargo-mutants --in-diff`；
   web 侧用手工变异清单，量小）。
3. **存活变异清单**：列出幸存者，供人判断是等价变异还是测试不足。

PR body 只引用 JSON 路径和它的 SHA256。

成本控制：全仓变异不可行（大型 Java 项目 47 KLOC 要 256k 变异 / 109 分钟）。
**只变异改动行，且不作为阻塞门禁**，先当诊断用
（[Stryker thresholds](https://stryker-mutator.io/docs/stryker-js/configuration/#thresholds-object) 默认 80/60 只是显示分档，
`break` 默认为 `null`；[cargo-mutants](https://mutants.rs/) 自己定位也是诊断工具）。

⚠️ 变异驱动的补测试有个已知陷阱：agent 可能把**错误行为**固化进测试
（[Trail of Bits: Mutation Testing for the Agentic Era](https://blog.trailofbits.com/2026/04/01/mutation-testing-for-the-agentic-era/)）。
所以变异只用来**发现缺口**，不自动生成断言；断言仍要过人（或独立验证会话）这一关。

## 6. 覆盖率

不作为合并门禁。覆盖率只说明行被执行过，不说明结果对不对——
有实测案例：100% 行覆盖的 SSE 解析器，变异得分只有 61%
（[SE at Google ch.11](https://abseil.io/resources/swe-book/html/ch11.html)）。

## 7. 迁移订单（把 386 KB 守卫拆掉）

按收益排序，每步独立可合并。**每步必须先让替代规则/测试落地并通过，再删守卫**，不许先删后补。

| # | 内容 | 状态 |
|---|---|---|
| 1 | 装 ESLint，用 `local/no-copy-then-sort` 替代 → 删 `to-sorted.test.mjs`（-126 KB） | ✅ **已完成（2026-12-02）** |
| 2 | 「风险文案由同一变量渲染」改组件测试断言渲染输出 → 删 `risk-text.test.mjs`（-120 KB） | ✅ **已完成（2026-12-11）** |
| 3 | `group-proposals-doc` / `scrape-cachekey-doc` / `t42-doc-sync` 等**注释措辞守卫直接删**（-50 KB） | ✅ **已完成（2026-12-11）** |
| 4 | `job-resume-guard` 改 medium 集成测试（起作业 → 暂停 → 断言恢复）→ 删守卫（-33 KB） | ✅ **已完成（2026-12-11）** |
| 5 | 死 CSS 用 `knip` 检测 → 删 `browse-dead-css-guard.test.mjs`（-12 KB） | ✅ **已完成（2026-12-11）** |

### 迁移做了什么（第 1–5 步）

- **第 1 步**：装 ESLint，用 `local/no-copy-then-sort` 替代 → 删 `to-sorted.test.mjs`（-126 KB）。
  - 自定义规则命中 `[...数组].sort()` / `.reverse()`，排除迭代器（`map.values()`、`matchAll()`、
    `new Set()`）——那些 `[...it]` 是必要转换。基线全仓 0 error（零容忍）。
  - `npm run lint` 接进门禁②。
- **第 2 步**：`risk-text.test.mjs`（-120 KB）→ `scripts/risk-badge-render.test.mjs`：
  React Testing Library 渲染真实 `QueueBar` / `ReviewRow`，断言徽标 DOM 出现
  `riskText(risk)` 的文本。渲染行为，代码坏（退回内联 Math.round / String(risk) / 常量）
  时立即变红。`ReviewRow` 加 `export`（行为中性）。
- **第 3 步**：`group-proposals-doc` / `scrape-cachekey-doc` 等**注释措辞守卫直接删**（-51 KB）。
  它们只断言源码注释与文档文本，是 change-detector test，无运行时行为价值。
- **第 4 步**：`job-resume-guard.test.mjs`（-33 KB）→ 真实行为两层覆盖：
  后端 `mt-server/src/jobs.rs` 的 medium 集成测试 `pause_stops_progress_and_resume_continues`
  （起作业 → 暂停 → 断言进度停 → 恢复 → 断言继续，已存在）；
  前端 `scripts/job-resume-behavior.test.mjs`：渲染真实 `JobDrawer`，断言 cancelled scrape
  作业出现「继续」按钮、点击后确实 POST `/api/jobs/:id/resume`，加 `canResumeJob` /
  `shouldShowJobProgress` 真值表与恢复按钮 i18n。
- **第 5 步**：`browse-dead-css-guard.test.mjs`（-12 KB）→ 两层覆盖：
  `scripts/browse-view-skin.test.mjs` 渲染真实 `BrowseView`，断言 bv-* 卡片皮肤在、
  旧 `.artist-list` 等类名不回潮（渲染行为）；`knip` 接门禁（`npm run knip`，
  `knip.json` entry/project 配好）负责文件 / 导出 / 依赖级死代码检测。
  knip 实测发现并删除两个真死组件：`src/components/Appbar.tsx`（路线 A 前顶栏，
  被 `AppShell`/`Topbar` 取代，无任何 importer）与 `WorkbenchNav.tsx`（仅 Appbar 引用）。

**组件测试基础**：`.test.mjs` 里用 `tsx` 加载器 + `jsdom` + React Testing Library 渲染真实
组件。注意 react-query 的 `useQuery` / `useInfiniteQuery` 会留下 GC / 重试定时器，
不清理会让 `node --test` 进程永不退出——`gcTime/staleTime=0` + 每次测试后
`client.clear()`/`client.unmount()` 是清除定时器的标准做法（见 `risk-badge-render.test.mjs`）。
`jsdom` 不要开 `pretendToBeVisual`（连续 rAF 循环同样挂住事件循环）。

## 8. `npm test` 与 zhconv 的 WASM 导入（#710，不要去掉 `--experimental-wasm-modules`）

`web/package.json` 的 `test` 脚本带 `--experimental-wasm-modules`，**不是笔误，也不要"顺手优化"掉**。

病根与并发无关，是 **node 版本 + WASM ESM 导入**：

- `zhconv` 的入口 `node_modules/zhconv/zhconv.js` 第一行是 `import * as wasm from "./zhconv_bg.wasm"`。
  Node 24.15 能直接导入 `.wasm`；**24.3 不能**，抛 `ERR_UNKNOWN_FILE_EXTENSION: .wasm`，
  子进程在加载阶段就死，`node --test` 只能报一行 `'test failed'`：`pass + fail ≠ 用例数`、
  没有栈（这就是 #710 里那条"不可诊断"的红）。
- 本机 PATH 上同时有 **两个 node**：`C:\Program Files\nodejs\node.exe` = **24.15.0**，
  以及 fnm 的 per-shell shim（`...\fnm_multishells\<id>\node.exe`）= **24.3.0**。
  同一个 `npm test`，由 PowerShell 起（`npm.ps1` → 24.15）**绿**，
  由 `cmd` 起（PATH 先命中 fnm shim → 24.3）**必红**，`gate-cache.ps1` 走的正是
  `cmd /c "powershell ... > 日志 2>&1"` 这条路，所以门禁② 会稳定撞上它。
- 2026-12-07 17:00 那轮实测（反证「并发/内存」说）：同一份代码

  | 启动方式 | node | 默认并发 | `--test-concurrency=2/4` | 结果 |
  |---|---|---|---|---|
  | PowerShell `npm test` | 24.15 | 3/3 绿 | 8/8 绿 | 绿 |
  | `cmd /c node --test ...` | 24.3 | 红 | 红 | **必红**（单文件也红） |
  | `cmd /c ... --experimental-wasm-modules` | 24.3 | — | — | **绿（单文件 16/16，全量 474）** |

  ⇒ 32 并发 4/5 次红、4 并发 2/8 次红、2 并发 0/3 次红，都是"这次启动恰好命中哪个 node"的巧合，
  **不是** OOM。降并发只减慢套件，不修这条红。
- 这是 `--experimental-wasm-modules` 的用途：24.3 需要它才能导入 `.wasm`；24.15 上它是无害的
  （两版都验证过全量绿：rebase 前 468/468、含 #711 后 474/474）。等本机只剩一个 node、且 `npm test` 也走同一个 24.15 时，
  这个 flag 才可以考虑删；在那之前删掉它 = 门禁② 在 cmd 路径上必红。
- **`npm run build` / `check:i18n` 也需要它**：`scripts/check-i18n.mjs` 在模块顶层
  `import { zhconv }`，node 24.3 下不带 flag 会直接 `ERR_UNKNOWN_FILE_EXTENSION: .wasm`
  （表现为 check-desktop-nav / check-color-scheme / check-ime-enter 通过后 build 突然死掉）。
  `package.json` 的 `build` 与 `check:i18n` 已给 `check-i18n.mjs` 加上该 flag，两个 node 都能跑。
- 若这条红再次出现：先看 `pass + fail` 是否等于当前全量条数（2026-12-07 为 474，会随用例增加）—— 小于它就是子进程在加载阶段死了，
  不是用例失败。此时先 `node --version`（注意 **cmd 与 PowerShell 可能给出不同版本**）
  和 `node -e "import('zhconv')"`，不要改业务代码。
