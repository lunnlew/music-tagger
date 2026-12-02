# 合并门禁（全本机，无 CI）

> 私有库没有 Actions 额度，GitHub CI 不可用，也不打算用。
> 门禁全部在这台机器上跑。**这意味着门禁必须快、必须可靠、必须有机械判定**。

## 0. 为什么不能靠"PR body 里写清楚"

2026-11-26 ~ 12-02 期间，CI 全部 12 个 job 在 1–2 秒内失败（`runner` 为空、`steps=0`），
这是平台层拒绝，不是代码问题。同期实际使用的门禁是"上一轮在本机跑过 ctest 和 gate"，
结果只证明**在作者这台 Windows 机器上编译通过**。

那天之后所有 PR 的"全绿"都建立在同一台机器上。这不是错，但它是最薄弱的一环，
所以要有下面的预检和双跑。

## 1. 预检：先确认 Docker 能用

`#270` 的教训：门禁失败最常见的根因不是代码，是 Docker Desktop 没跑。
2026-11-30 那轮把它当成"WSL 发行版损坏"，卡了一整天。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\preflight-docker.ps1
```

脚本分三档处理（2026-12-02 实测）：

| 形态 | 症状 | 脚本动作 |
|---|---|---|
| 应用没跑 | `Docker Desktop.exe` 不在进程表 | 拉起应用，轮询 90 秒 |
| 后台进程是陈的 | `backend already running` 但引擎不响应 | **杀掉用户态 Docker 进程再启动**（这一档是真修法） |
| 发行版起不来 | `wsl -d docker-desktop` 报 `E_FAIL` | 退出并报告，**不自行 unregister** |

第三档之所以停下：`wsl --unregister docker-desktop` 会销毁 `mt-cargo-reg` 与全部
`mt-target-*` 卷（要重新下载全部依赖并重编），属 README §9 第 8 条的不可回退操作。

预检只在**开轮**做一次，不要每个命令前都做。

## 2. 四道门禁

### ① 编译与静态检查

```powershell
sh scripts/gate.sh
```

必须输出 `FMT_APPLIED`（或 `FMT_SKIPPED`）+ `CLIPPY_OK` + `WORKSPACE_CLIPPY_OK`。
`gate.sh` 要求挂 `-v mt-rustup:/usr/local/rustup`，否则会假红。

### ② 测试

```powershell
powershell -File scripts/ctest.ps1 <改动涉及的 crate>
cd web; npm run lint; npm test
```

- **只跑受影响的 crate**，不是全量。全量留给巡检。
- `ctest.ps1 -Proj <worktree> -TargetVolume mt-target-<slug>`，每棵 worktree 独立卷。
- **暖卷会假红**：同一卷直跑曾出现 `453/3/1`，clean 后 `456/0/1`。
  先 `cargo clean -p <crate>` 在容器里跑一次；仍异常就换新卷重跑，别硬改代码。
- `npm run lint` 是第一道结构约束（ESLint，见 `testing.md` §2），必须 0 error。
- `npm test` 现在跑的是 `scripts/**/*.test.mjs`。按 `testing.md` 的迁移订单，
  守卫删完后这里应该只剩行为测试。

### ③ 证据：测试真的能红

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\verify-change.ps1 `
  -Base (git merge-base origin/main <branch>) -Head <sha>
```

产出 `artifacts/verify/<sha>.json`，三个字段决定门禁：

| 字段 | 含义 | 门禁 |
|---|---|---|
| `parentRed` | 新测试放到 base 上跑是红的 | 必须 `true` |
| `parentRedKind` | `assertion`（强）/ `structural`（模块缺失等弱证据） | `structural` 不算过 |
| `headGreen` | 同一测试在 head 上绿 | 必须 `true` |

**能力边界**：脚本只对 web 测试做父子对比（web 测试是独立文件，能搬到 base 上跑）。
Rust 测试内联在生产文件里，搬不动；宿主也没装 `cargo-mutants`。
所以 **Rust 侧由验证子代理手工构造 ≥1 个变异并证明测试会红**，
命令与结果写进 `artifacts/verify/<sha>-verdict.md`。

`survivors`（存活变异）不阻塞，但要在 PR body 引用 JSON 的 SHA256。

> 注意：本机只有 PowerShell 5.1，没有 `pwsh`。所有命令用 `powershell`。
> 改完任何 `.ps1` 后要确认它仍是 **UTF-8 with BOM**——
> 编辑工具会悄悄去掉 BOM，PS 5.1 随后按 ANSI 读中文注释会直接解析失败。

### ④ 独立验证

PR 前由 `subagent`（全新上下文）按 [`verification.md`](./verification.md) 给判决。
`PASS` 才开 PR。最多 3 轮。

## 3. 四道缺一不合并

| 门禁 | 判定 | 谁跑 |
|---|---|---|
| ① gate.sh | 三个 OK 标记齐全 | worker / coordinator |
| ② ctest + eslint + npm test | 全部 exit 0 | worker |
| ③ verify-change | `parentRed=true` 且 `parentRedKind=assertion`；Rust 侧手工变异 | coordinator |
| ④ 全新会话验证 | 判决 `PASS` | coordinator 调 subagent |

**缺口处理**：任何一道不绿，就不合并、不开 PR。不许"先合并后补"。
2026-12-01 出现过 #332/#333/#334 先合并后补评审，这条规则就是为了不再重演。

## 4. 合并后复验

squash merge 后立刻：

```powershell
gh pr view <n> --json state,mergedAt,mergeCommit
git fetch; git merge-base --is-ancestor <mergeCommit> origin/main
```

然后在合并后的 `origin/main` 上跑一遍 ① + ②。失败 → 立即开 `bug` issue 并标记 `blocker`。

## 5. 巡检跑什么

巡检（每 2 小时）跑**全量**，用来发现"局部改动带坏了别处"：

```powershell
foreach ($c in @('mt-core','mt-db','mt-scan','mt-tagger','mt-sources','mt-server','mt-eval')) {
  powershell -File scripts/ctest.ps1 $c
}
sh scripts/gate.sh
cd web; npm run lint; npm test; npm run build
```

结果写 `artifacts/state/health.md`（**一份**，覆盖写，不用按日期开新文件）。
只有真实失败才建 issue，flaky / 环境限制 / not-run 一律不建。
