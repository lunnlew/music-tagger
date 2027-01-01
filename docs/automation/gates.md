# 合并门禁（CI 为主，本机只补 CI 覆盖不到的部分）

> 仓库已改为公有库，GitHub Actions 额度不受限。CI 在 PR 和 push to main 时自动跑快门禁
> （`gate-fast` + `gate-full`，见 `.github/workflows/ci.yml`），是**主要验证源**。
> 本机只跑 CI 覆盖不到的两件事：e2e 本机验证、变异证明。**门禁必须快、必须可靠、必须有机械判定。**

## 0. 一条原则：CI 是主要验证源，本机只跑 CI 覆盖不到的

这是本文件的第一原则，其余规则都在它之下。

CI 已经覆盖的检查（fmt / workflow-lint / versions / deny / clippy / test-linux / eval-gate / web），
**本机不再重复跑**。本机只保留：

| 本机要做 | 为什么 CI 不做 |
|---|---|
| e2e 本机验证（真实服务端 + 桌面端） | CI 的 `web-e2e` 只在 tag / 手动 full 时跑，PR 阶段不跑 |
| 变异证明（`verify-change.ps1` / 手工变异） | CI 只验"绿"，不验"测试能不能红" |

**缓存**：本机 e2e 与变异证明仍走 `scripts\gate-cache.ps1`，按
`(commit sha, 检查名, 工作树是否干净, target 卷)` 缓存，命中就直接返回。
工作树有未提交改动时**拒绝缓存**（sha 相同但内容不同，缓存会骗人）。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name <检查名> -Volume mt-target-<slug> -Command "<命令>"
```

要绕开缓存重跑（怀疑缓存骗人时）：`-Action clear` 清掉，或先 `git commit` 换 sha。

**脚本保留备用**：`gate-cache.ps1`、`ctest.ps1`、`verify-change.ps1`、`merge-guard.ps1`
仍然保留，CI 覆盖不到或需要本机复现时直接用。

## 1. 预检：需要本机跑 Docker 时先确认 Docker 能用

只在要跑本机 e2e / 变异证明时才需要：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\preflight-docker.ps1
```

脚本三档处理：应用没跑 → 拉起并轮询 90s；后台进程是陈的 → 杀掉用户态 Docker 再启动；
发行版起不来（`wsl -d docker-desktop` 报 `E_FAIL`）→ 退出报告，**不自行 unregister**
（会销毁 `mt-cargo-reg` 与全部 `mt-target-*` 卷，要重新下载全部依赖，属 README §9 第 8 条）。

预检只在**开轮**做一次，不要每个命令前都做。

## 2. 两道门禁

### a) CI 门禁（自动）

PR 触发，全部由 `.github/workflows/ci.yml` 自动跑：

- **gate-fast**：`fmt`、`workflow-lint`、`versions`、`deny`
- **gate-full**：`clippy`、`test-linux`、`eval-gate`、`web`（`npm test` + `npm run build`）

**CI 全绿即可合并**，本机不再手动重跑这些检查。

### b) 变异证明（本机，仅对有新增测试的改动）

只有改动**新增了测试**时，才需要证明这些测试真的能红。**不再每个 PR 必跑。**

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

### 独立验证子代理（可选）

不再是必经步骤。只有**行为变更类改动**（改了写入闸门、安全阀、评估门禁等）才按需跑，
见 [`verification.md`](./verification.md)。

### 本机 e2e 验证（CI 不覆盖）

桌面端 / e2e 改动按 `docs/verification/installed-app-e2e-nas.md` 在本机走一遍；
需要时用 `ctest.ps1` 跑受影响 crate，命令包 `gate-cache.ps1`。

```powershell
# 只跑受影响的 crate，不是全量。全量留给巡检。
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
  -Action run -Name ctest-<crate> -Volume mt-target-<slug> `
  -Command "powershell -File scripts/ctest.ps1 <crate> -TargetVolume mt-target-<slug>"
```

- **受影响的 crate 怎么定**：看 `git diff --name-only` 落在哪些 `crates/*`。
- `ctest.ps1 -Proj <worktree> -TargetVolume mt-target-<slug>`，每棵 worktree 独立卷。
  **卷名必须进缓存键**（脚本已带 `-Volume`），暖卷与冷卷的结果不可互换。
- **暖卷会假红**：同一卷直跑曾出现 `453/3/1`，clean 后 `456/0/1`。
  先 `cargo clean -p <crate>` 再跑；仍异常就换新卷重跑，别硬改代码。

## 2.1 按档降级（`policy:band_degraded:*`）的覆盖面

> 来源：#642（人工裁决「选项 A：先补文档 + 加守卫，把按档降级的真实覆盖面钉死」，
> 2026-12-07 维护者答「按照 A 吧」）。**零行为变化**：本节只写清事实 + 指出守卫在哪。

**判据**：来源是 `Policy`，或写入是**提案派生**（`origin` ∈ `scrape` /
`review` / `scrape-batch`，即 `patches::EVIDENCE_ORIGINS`），且写入侧拿得到**源名**
时，才按 `<源>|<置信度段>|<文件类型>` 这一档查抽检精度
（`automation::degraded_lb`）：样本数 ≥ 30 且 Wilson 95% 下界 < 0.95 ⇒ **该档**的
写入降级为建议（跳过原因 `policy:band_degraded:<下界>`）。其余档与全局熔断状态都不动。

**覆盖面（迭代 11 / P1-2 起）**：

| 写回路径 | 生产调用点 | 来源 | 为何覆盖 |
|---|---|---|---|
| 批量刮削自动接受 | `routes/scrape.rs` | `Policy` + 服务端传入源名 | 覆盖 |
| 提案派生的交互式接受（复核页/队列条/详情面板/单曲页/批量刮削） | `POST /api/patches`，`origin` = `review` / `scrape-batch` | `User` 仅发起者，`origin` 进 `EVIDENCE_ORIGINS` | 覆盖：从 `scrape_proposal.payload` 的 `proposals[].source` 取源名（与队列/自动写同一字符串），score / margin / 冲突 / 逐字段置信度同源 |

**不覆盖**（拿不到源名、或不是提案派生写入）：

| 写回路径 | 生产调用点 | 来源 | 为何不覆盖 |
|---|---|---|---|
| 批量文本动作 `/api/batch/run` | `routes/batch.rs` | `User`（`origin=batch`） | 非提案写入（Q14 手动动作形状）⇒ 不进分级/置信度/按档降级 |
| 名字写标签 `/api/name-to-tag/apply` | `routes/nametag.rs` | `User` | 同上 |
| 单首回退 `/api/tracks/{id}/revert/{v}` | `routes/tracks.rs` | `User`（`origin=revert:<id>`） | 同上（回退是显式还原历史版本，不该被提案闸门拦） |
| CSV 导入 `/api/import/apply` | `io.rs`（`apply_import`） | `Import` | `Import` 与 `Policy` 同属自动来源，但写入侧不带源名 ⇒ 查不到档键 |
| 手改字段（单曲页保存） / 匹配页采纳候选 | `POST /api/patches`，`origin=null` / `match` | `User` | 不是从提案接受；不挂提案证据（Q14 手动动作形状） |
| `POST /api/patches` 自称 `Policy` 且**非**提案派生 | `routes/library.rs` | **客户端自报** | 仍然拿不到源名 ⇒ 查不到档键（#642 留下的已知盲区；级别自报已受生效级别封顶） |

> ⚠️ 最后一行是**已知盲区**（不是 bug 判定）：客户端自报 `{"kind":"Policy"}` 且
> `origin` 不带提案派生时，按档降级仍恒不生效；#642 的选项 B 才修它。修之前
> 这条盲区由下面的用例钉住现状。

**守卫**（改动覆盖面时必须一起改，否则它们会假绿）：

- 正向：`crates/mt-server/src/routes/scrape.rs` 的
  `apply_all_band_degraded_stratum_keeps_proposals_pending`；
  `crates/mt-server/src/patches_write_guard_tests.rs` 的
  `interactive_accept_matches_policy_across_level_and_confidence_gates`
  （`band-degraded` 用例断言交互式与 Policy 都回报 `policy:band_degraded:*`）；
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

## 3. CI 全绿 + merge-guard 通过即可合并

| 门禁 | 判定 | 谁跑 |
|---|---|---|
| ① CI（gate-fast + gate-full） | 全部 job 绿 | GitHub Actions 自动 |
| ② 变异证明（有新增测试时） | `parentRed=true` 且 `parentRedKind=assertion`；Rust 侧手工变异 | worker / coordinator |
| ③ merge-guard | exit 0 | coordinator |

**CI 全绿 + `merge-guard.ps1` 通过即可合并。** 有新增测试的改动必须补上 ②。
**不许"先合并后补"。**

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

## 4. rebase 后重验：CI 会自动重跑

并行任务合并前若 `origin/main` 已推进，必须 rebase（README §12.1）。
rebase 后 push 到 PR 分支，**CI 会自动重新跑全套门禁**，本机不再手动重跑。

本机只在需要时补跑 CI 不覆盖的那部分（e2e spec / 变异证明）。

## 5. 合并后复验：CI 在 push to main 时已自动跑

squash merge 后，**push to main 会自动触发 CI（gate-fast + gate-full）**，本机不再手动复验。
只需确认合并落到了 main：

```powershell
gh pr view <n> --json state,mergedAt,mergeCommit
git fetch; git merge-base --is-ancestor <mergeCommit> origin/main
```

CI 在 main 上红 → 立即开 `bug` issue 并标记 blocker。

## 6. 巡检跑什么

CI 已覆盖日常验证（PR 与 push to main 都自动跑）。巡检改为**低频（如每天一次）全量**，
用来发现"局部改动带坏了别处"：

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
