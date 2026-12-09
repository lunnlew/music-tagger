# 合并门禁（全本机，无 CI）

> 私有库没有 Actions 额度，门禁全部在本机跑。**门禁必须快、必须可靠、必须有机械判定。**

## 0. 一条原则：同一份代码，同一项检查只验一次

这是本文件的第一原则，其余规则都在它之下。

**为什么**（2026-12-06 实测，39 个 done 轮的账本统计）：

| 检查 | 平均/轮 | 最高/轮 | 单次耗时 |
|---|---|---|---|
| `gate.sh` | 1.2 | **3** | ~51s |
| `ctest` | 0.4 | 2 | 2–5 min |
| `npm test` | 0.7 | 3 | ~40s |
| Playwright e2e | 1.8 | **16** | 1–3 min |

一个任务会把同一套检查跑 5 遍：写码后、每个变异各一遍、rebase 后、PR 前验证、合并后复验。
而 **squash merge 与 rebase 都不改自己 diff 的内容** —— 重复跑的信息增量为零。

**机制**：所有门禁命令一律包一层 `scripts\gate-cache.ps1`。它以
`(commit sha, 检查名, 工作树是否干净, target 卷)` 为键缓存结果；命中就直接返回，
不重跑。工作树有未提交改动时**拒绝缓存**（sha 相同但内容不同，缓存会骗人）。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name gate -Volume mt-target-<slug> -Command "<docker run 形式，见 §2①>"
```

要绕开缓存重跑（怀疑缓存骗人时）：`-Action clear` 清掉，或先 `git commit` 换 sha。

## 1. 预检：先确认 Docker 能用

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\preflight-docker.ps1
```

脚本三档处理：应用没跑 → 拉起并轮询 90s；后台进程是陈的 → 杀掉用户态 Docker 再启动；
发行版起不来（`wsl -d docker-desktop` 报 `E_FAIL`）→ 退出报告，**不自行 unregister**
（会销毁 `mt-cargo-reg` 与全部 `mt-target-*` 卷，要重新下载全部依赖，属 README §9 第 8 条）。

预检只在**开轮**做一次，不要每个命令前都做。

## 2. 四道门禁

### ① 编译与静态检查

`gate.sh` **必须在 rust 容器里跑** —— 本机没有 `sh`/`bash`（只有 WSL 的 `bash`，里面没装 cargo），
所以 `sh scripts/gate.sh` 这条老写法从来就跑不通（2026-12-07 实测：`sh` 不存在 → 报错）。
正确形式：

```powershell
# 长命令写进文件再用 -CommandFile，避开命令行引号解析
# （未闭合引号在命令行层会被吃掉、变成合法命令；走文件则原样保留）
Set-Content -LiteralPath .gate-cmd.txt -Encoding utf8 -Value @"
docker run --rm -v `"$PWD:/app`" -v mt-cargo-reg:/usr/local/cargo/registry -v mt-rustup:/usr/local/rustup -v mt-target-<slug>:/target -e CARGO_TARGET_DIR=/target -w /app rust:1.96 sh scripts/gate.sh
"@
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name gate -Volume mt-target-<slug> -CommandFile .gate-cmd.txt
```

必须输出 `FMT_APPLIED`（或 `FMT_SKIPPED`）+ `CLIPPY_OK` + `WORKSPACE_CLIPPY_OK`。
`gate.sh` 要求挂 `-v mt-rustup:/usr/local/rustup`，否则会假红。

> **卷名必须与实际用的卷一致**。`-Volume` 与命令里的 `-v ...:/target` 是同一个卷，
> 换卷要同时改两处，否则缓存会把 A 卷的结论复用到 B 卷（暖卷假红是已知坑）。

### ② 测试

```powershell
# 只跑受影响的 crate，不是全量。全量留给巡检。
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name ctest-<crate> -Volume mt-target-<slug> `
  -Command "powershell -File scripts/ctest.ps1 <crate> -TargetVolume mt-target-<slug>"

# web
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name lint -Command "cd web; npm run lint"
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name npm-test -Command "cd web; npm test"
```

- **受影响的 crate 怎么定**：看 `git diff --name-only` 落在哪些 `crates/*`。
  改动只碰 `crates/mt-core` 就只跑 `mt-core`；`mt-server` 依赖 `mt-core`，改了前者就跑后者。
- `ctest.ps1 -Proj <worktree> -TargetVolume mt-target-<slug>`，每棵 worktree 独立卷。
  **卷名必须进缓存键**（脚本已带 `-Volume`），暖卷与冷卷的结果不可互换。
- **暖卷会假红**：同一卷直跑曾出现 `453/3/1`，clean 后 `456/0/1`。
  先 `cargo clean -p <crate>` 再跑；仍异常就换新卷重跑，别硬改代码。
- `npm run lint` 是第一道结构约束（ESLint，见 `testing.md` §2），必须 0 error。

### ③ 证据：测试真的能红

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-change.ps1 `
  -Base (git merge-base origin/main <branch>) -Head <sha>
```

产出 `artifacts/verify/<sha>.json`：

| 字段 | 含义 | 门禁 |
|---|---|---|
| `parentRed` | 新测试放到 base 上跑是红的 | 必须 `true` |
| `parentRedKind` | `assertion`（强）/ `structural`（模块缺失等弱证据） | `structural` 不算过 |
| `headGreen` | 同一测试在 head 上绿 | 必须 `true` |

**能力边界**：脚本只对 web 测试做父子对比（web 测试是独立文件，能搬到 base 上跑）。
Rust 测试内联在生产文件里搬不动，宿主也没装 `cargo-mutants`。所以 Rust 侧由验证子代理
手工构造 **≥1 个、≤2 个**变异并证明测试会红，写进 `artifacts/verify/<sha>-verdict.md`。

**变异只跑相关 target，不跑全量**（这是第 0 条原则的直接推论）：
- Rust：`cargo test -p <crate> <测试名过滤>`，不要 `cargo test --workspace`。
- web：`node --test <单个测试文件>`，不要 `npm test`。
- e2e：只跑该切片那一两个 spec，不要整套。

`survivors`（存活变异）不阻塞，但要在 PR body 引用 JSON 的 SHA256。

> 本机只有 PowerShell 5.1，没有 `pwsh`。改完任何 `.ps1` 必须确认仍是 **UTF-8 with BOM**
> （编辑工具会悄悄去掉 BOM，PS 5.1 按 ANSI 读中文注释会解析失败）。
> 校验：`[void][System.Management.Automation.Language.Parser]::ParseFile($p,[ref]$null,[ref]$err)`

### ④ 独立验证

PR 前由 `subagent`（全新上下文）按 [`verification.md`](./verification.md) 给判决。
`PASS` 或 `PASS_WITH_RESIDUALS` 即可开 PR。最多 3 轮。

## 2.1 按档降级（`policy:band_degraded:*`）的覆盖面

> 来源：#642（人工裁决「选项 A：先补文档 + 加守卫，把按档降级的真实覆盖面钉死」，
> 2026-12-07 维护者答「按照 A 吧」）。**零行为变化**：本节只写清事实 + 指出守卫在哪。

**判据**：来源是 `Policy`、且写入侧拿得到**源名**时，才按
`<源>|<置信度段>|<文件类型>` 这一档查抽检精度（`automation::degraded_lb`）：
样本数 ≥ 30 且 Wilson 95% 下界 < 0.95 ⇒ **该档**的自动写入降级为建议
（跳过原因 `policy:band_degraded:<下界>`）。其余档与全局熔断状态都不动。

**覆盖面（只有一条）**：**批量刮削自动接受** —— `routes/scrape.rs` 把提案的源名
交给写入侧（`accept_proposal_with_conflicts` 的 `source_name` 实参）。

**不覆盖**（都拿不到源名、或来源不是 `Policy`）：

| 写回路径 | 生产调用点 | 来源 | 为何不覆盖 |
|---|---|---|---|
| 批量刮削自动接受 | `routes/scrape.rs` | `Policy` | **覆盖**（唯一一条） |
| 批量文本动作 `/api/batch/run` | `routes/batch.rs:211` | `User` | 来源不是 `Policy` ⇒ 不进分级判定 |
| 名字写标签 `/api/name-to-tag/apply` | `routes/nametag.rs:173` | `User` | 同上 |
| 单首回退 `/api/tracks/{id}/revert/{v}` | `routes/tracks.rs:565` | `User` | 同上（且回退的 `confidence` 是 `None`） |
| CSV 导入 `/api/import/apply` | `io.rs:496`（`apply_import`） | `Import` | `Import` 与 `Policy` 同属自动来源，但写入侧不带源名 ⇒ 查不到档键 |
| `POST /api/patches`（复核页接受建议也走它） | `routes/library.rs:547` | **客户端自报** | 即使自称 `Policy` 也拿不到源名 ⇒ 查不到档键 |

> ⚠️ 最后一行是**已知盲区**（不是 bug 判定）：客户端可以自报 `{"kind":"Policy"}`
> 拿到自动写入准入，而按档降级对它恒不生效。#642 的选项 B 才修它；修之前
> 这条盲区由下面的用例钉住现状。

**守卫**（改动覆盖面时必须一起改，否则它们会假绿）：

- 正向（唯一被覆盖的那条）：`crates/mt-server/src/routes/scrape.rs` 的
  `apply_all_band_degraded_stratum_keeps_proposals_pending`；
- 反向：`crates/mt-server/src/tests.rs` 的
  `band_degradation_does_not_cover_client_reported_policy_accept`、
  `band_degradation_does_not_cover_batch_text_actions`、
  `band_degradation_does_not_cover_csv_import`（#745）、
  `band_degradation_does_not_cover_version_revert`（#745）。

后两条的写法：先 `seed_degraded_stratum` 造一档失准（`musicbrainz|ge0.99|other`，
30 样本 10 正确 ⇒ 下界 ≈ 0.19），再跑真实写回路径，断言库值**被改了**、跳过原因里
**没有** `policy:band_degraded:`。**只断言「值写进去了」不够** —— 少了档键前置，
用例在覆盖面漂移时仍然绿。

⚠️ 这两条的**承重断言是「写了 / `outcome=written`」**，不是那条 `policy:band_degraded:`
的否定式（它目前恒真）：把来源改成 `Policy` 的变异会先撞上更前面的闸门
（`Import`/`User` 之外 ⇒ L1 只补空；回退的 `confidence` 是 `None` ⇒ `no_confidence`），
根本走不到按档降级那一步。档键断言留着是为了「将来这两条路径真的接上源名」时能出声，
**不要**把它当成当前覆盖面的证明。

**名字写标签**（`routes/nametag.rs:173`）目前**没有**独立的行为守卫：它与单首回退
同属 `User` 来源、共用 `accept_proposal` 的同一条来源分支，把来源改坏的变异会先被
`band_degradation_does_not_cover_version_revert` 打红，故未重复铺一条。

**规矩**：给任何写回路径补上源名、或把降级判据放宽到别的来源，都是**行为变更**
（影响安全阀覆盖面），必须由人拍板，并同时更新本节与上面**列出的全部守卫用例**。

## 2.2 `v2` 评估门禁的数据源（#833 裁决 A）

`v2` 能不能开，由**它自己的**评估结论决定（`recognize_mode::eval_gate`），
不再读 `precision_stat` 里现行引擎的抽检精度（旧口径证明不了「v2 不劣于 legacy」）。三条运维约定：

1. **文件在哪**：`<data_dir>/eval/replay-gate.json` —— `mt-eval replay-gate` 的 `--json`
   产物（形状是 `ReplayReport`，门禁只读 `holdout_stats.auto_precision` 与
   `holdout_stats.auto_precision_wilson_lower_95`）。服务端**只读**，从不写它。
2. **谁刷新**：离线流程显式跑一次
   `cargo run -p mt-eval -- replay-gate --dir <候选夹具> --json <data_dir>/eval/replay-gate.json`。
   没有定时器、也没有服务端触发点 —— **门禁不会自己变绿**。
3. **过期**：结论文件 mtime **满 30 天**（按秒计，无 24h 放行窗口）即视为「没有结论」（关闸，理由里写几天前）；
   缺失 / 不是合法 JSON / 缺 `holdout_stats` 同样关闸，理由原样进 API 文案。

判据与写入闸门同一把尺子（Wilson 95% 下界 ≥ `BreakCfg::lb_threshold`），另加一条
「不劣于 legacy」：现行引擎抽检样本 ≥ 30 条时，v2 的 holdout 自动精度不得低于现行引擎的
抽检精度（`precision_stat` 全表求和口径）。

⚠️ **用仓库自带的候选夹具（`tests/golden/candidates/v1`）跑出的结论不会把门禁刷绿**：
它的 holdout auto 只有 9 条，下界 ≈ 0.70（< 0.95，全对也需 ≥ 73 条 holdout auto）。
这是「没有正向证据就不放行」的结果，不是 bug；真要放行 v2 得先有更大的 holdout 夹具。

## 3. 四道缺一不合并

| 门禁 | 判定 | 谁跑 |
|---|---|---|
| ① gate.sh | 三个 OK 标记齐全 | worker / coordinator |
| ② ctest + eslint + npm test | 全部 exit 0 | worker |
| ③ verify-change | `parentRed=true` 且 `parentRedKind=assertion`；Rust 侧手工变异 | coordinator |
| ④ 全新会话验证 | 判决 `PASS` 或 `PASS_WITH_RESIDUALS` | coordinator 调 subagent |

任何一道不绿，就不合并、不开 PR。**不许"先合并后补"。**

### 3.1 合并前的机械拦截：`merge-guard.ps1`

**在 `gh pr merge` 之前**必须跑一次（#630）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.ps1 -Pr <n>
# exit 0 = 放行；exit 1 = 拒绝（会关闭 needs-decision）；exit 2 = 读取/用法错误
```

它读 `gh pr view <n> --json closingIssuesReferences,commits,headRepository`，把两条来源合并：

1. `closingIssuesReferences` —— GitHub 自己算出的「合并时会关闭哪些单」；
2. **每条 commit message** —— 本仓库一律 squash merge，子提交标题会被拼进最终 commit，
   GitHub 对**commit message** 同样执行 closing keyword 解析，而 `closingIssuesReferences`
   不覆盖这条路（#649：PR #647 的 body 干净，但 squash 后的 message 正文里有 `Closes #621`，
   合并 2 秒后 #621 被关，守卫当时返回 allow/exit 0 —— 假绿）。

再逐个查目标标签：带 `needs-decision` 就拒绝合并。判定按**目标号逐个 `gh issue view`**，
不用 `gh issue list --limit 200` 那种分页窗口（裁决单超过 200 张时会漏）。

跨仓引用（`Fixes other/repo#N` 或带 `repository.nameWithOwner` 的他仓项）**不计入本仓判定**：
GitHub 关的是对方仓库的单，本仓恰好同号也不该拒绝合并。

**不要**改成自己解析 PR body：2026-12-07 两轮验证实测正则与 GitHub 真实解析在两个方向都不一致
（`the same fix #193437 made for …` 不关却被当关闭；`Fixes OWNER/REPO#N` 会关却抽不到；
列表前缀 `- This PR fixes … fixes #N` 会关却漏）。「会不会关」是 GitHub 的判定。

原因：GitHub 的关闭关键字在合并瞬间生效、不需要人答复，而裁决单必须由人选一个选项；
同一张单（#621）已被这样误关两次（PR #625 / #629）。

- 非 0 **一律不得合并**（exit 2 也不许当成"没问题"放过）。
- 引用裁决单用 `Refs #N`。
- 自测：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.test.ps1`
  （离线夹具，不碰真实 issue）。

## 4. rebase 后重验什么（不是全量重跑）

并行任务合并前若 `origin/main` 已推进，必须 rebase（README §12.1）。
**rebase 只换 base，不改自己的 diff**，所以：

| 要不要重跑 | 项 | 理由 |
|---|---|---|
| **不用** | `gate.sh`、`npm run lint` | 只依赖自己的源码；rebase 不改它 |
| **不用** | 全套 `npm test` | 同上 |
| **要** | `ctest` 受影响 crate | 代码要跟新 base 的依赖/接口一起编译 |
| **要** | 该切片的 e2e spec（1–2 条） | 它跑的是真实服务端，base 变了行为可能变 |

重跑仍然走 `gate-cache.ps1`：rebase 产生新 sha，缓存自然失效，只跑该跑的那几项。
**写报告时明确写"rebase 后重跑了 X、Y"，不要写"重跑四道门禁"** —— 后者会诱导下轮也全量重跑。

## 5. 合并后复验：只验「合并有没有打架」

squash merge **不改 diff 内容**，PR 前已经验过。所以合并后**不重跑测试套件**，只做：

```powershell
gh pr view <n> --json state,mergedAt,mergeCommit
git fetch; git merge-base --is-ancestor <mergeCommit> origin/main
```

1. 合并在 `origin/main` 上（`is-ancestor` 返回 0）；
2. 在合并后的 `origin/main` 上跑一次 `gate.sh`（走缓存；新 sha 会真跑一次，约 51s）；
3. 改动涉及 Rust crate 的，跑一次该 crate 的 `ctest`。

**不跑**：全套 `npm test`、整套 e2e、其它无关 crate。
失败 → 立即开 `bug` issue 并标记 blocker。

> 这一档降级的理由：合并后复验的目的是发现「合并动作本身引入的冲突」，
> 而 squash merge 的冲突会直接让 merge 失败，不会静默产生坏代码。
> 反复全量重跑买到的是"今天也很健康"，那个由巡检负责。

## 6. 巡检跑什么

巡检（每 2 小时）跑**全量**，用来发现"局部改动带坏了别处"。这是**唯一**跑全量的地方：

```powershell
foreach ($c in @('mt-core','mt-db','mt-scan','mt-tagger','mt-sources','mt-server','mt-eval')) {
  powershell -File scripts/ctest.ps1 $c
}
docker run --rm -v "${PWD}:/app" -v mt-cargo-reg:/usr/local/cargo/registry -v mt-rustup:/usr/local/rustup -w /app rust:1.96 sh scripts/gate.sh
Set-Location web; npm run lint; npm test; npm run build
```

巡检**不走** `gate-cache.ps1`（它要的正是"现在这一刻的真实结果"）。
结果写 `artifacts/state/health.md`（一份，覆盖写）。
只有真实失败才建 issue，flaky / 环境限制 / not-run 一律不建。
