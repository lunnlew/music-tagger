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
| **迭代** | 每 20 分钟（:05/:25/:45） | `iterations/.lock`（TTL 30 min） | 是（唯一） | 仅"必须停下"类 |
| **巡检** | 每 2 小时（:55） | `.locks/test.lock`（60 min） | 否 | 仅真实测试失败 |
| **复盘** | 每周二 10:00 | `.locks/retro.lock`（120 min） | 否 | 否 |

**20 分钟的 tick 是"轮询"，不是"保证一轮"。** 单轮含验证约 30–40 分钟，
所以一轮进行中，后面 1–2 次 tick 会因锁新鲜而直接退出（`lock.ps1` 退出码 2）——
**这是正常行为，不是失败**，不要为了"每轮都有产出"去缩短任务或跳过验证。
round 结束后下一次 tick 自然接上。

TTL 取 **30 分钟**，不是 90：TTL 的判据是「最长单步 × 3」（`ctest.ps1` 单 crate 约 10 分钟），
不是「一轮总时长」。设得比一轮还长，会让崩溃后的锁占住 1.5 小时，期间每次 tick 都空转。
`lock.ps1` 里的 `iterations.ttl` 必须与这一行一致——**改这里就要改那里**。

- 同一角色的不同轮次靠自己的锁互斥；不同角色可并行。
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

## 5. 一轮迭代的流程

```
取锁 → 阶段0 清理残留分支/worktree（三条件，见 README 末尾）
     → 阶段1 合并已通过验证的 PR
     → 阶段2 取 1–3 个任务，每任务一棵 worktree
              写码 → 本机门禁 → 变异证明
              → 【PR 前】全新会话验证（verification.md）
              → 通过 → push → 开 PR → squash merge → 合并后复验
     → 收尾 清理 + 释放锁
```

**任务数从 4–6 降到 1–3。** 理由：验证成本比生成成本高，并行越多、验证越糊。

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
- **何时关**：修复已合并 **且** 无残余 → comment + close。有残余 → comment 保持 open，
  并在正文追加 `## 残余` 段。**不要只在报告里写"契约要求不 close"——契约没有这条。**
- **状态写两处**：标签 + 正文首行 `状态：<值>`。任何一处被改都不该让门禁失效。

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

## 11. 锁

统一用 `D:\workspace\.dsh-automation\lock.ps1`，不要手写锁文件。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File D:\workspace\.dsh-automation\lock.ps1 `
  -Role iterations -Action status|acquire|renew|release -Holder <名字>
```

| 退出码 | 含义 | 动作 |
|---|---|---|
| 0 | 成功 / 空闲 | 继续 |
| 2 | 心跳新鲜 | **本轮退出**，不取不删不写 |
| 3 | 非持有者 | 不改锁 |
| 4 | 心跳过期但进程仍活 | 先查活体证据，确认死了才 `-Force` |
| 5 | 不可判定 | 不动，写 blocked |

- holder 用 `<会话名>-<轮次>`，如 `lead-1725`。
- **每个耗时步骤前同步 `renew`**：ctest / gate / 变异 / 等子代理 / push / merge。
- 让位轮次只写 `artifacts/iterations/<时间>-skip-lock-held.md`，不写码。
- 锁 TTL 已按"轮次实际时长 × 2"设定；若单轮确实超时，先缩短任务再续。

## 12. 并发与 worktree

- 主仓库工作树只读。每任务一棵 `D:\workspace\music-tagger-wt-<slug>` +
  分支 `auto/YYYYMMDD-<slug>`，从 `origin/main` 建。
- **同一文件的多个任务必须合并成一个任务**。
- **Docker 卷隔离**：每棵 worktree 一个 `mt-target-<slug>`，禁止共用 `mt-target`（会假红）。
- 等价命令：
  ```
  docker run --rm -v "<worktree>:/app" -v mt-cargo-reg:/usr/local/cargo/registry `
    -v mt-target-<slug>:/target -e CARGO_TARGET_DIR=/target -w /app rust:1.96 cargo test -p <crate>
  ```
  与同样卷的 `sh scripts/gate.sh` 一起写进报告。
- worker 只写自己 worktree、只本地 commit，**不 push、不开 PR**。coordinator 统一做。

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

`artifacts/iterations/triage-ledger.md`。**每轮只追加一行**：

```
| <日期> | #<n> | <结论：done/blocked/skip> | <本轮核验输入：main sha / 报告 mtime> | <下一步> |
```

输入未变就沿用上次结论，不重新论证。账本超过 400 行时归档到 `triage-ledger-<年月>.md`。

## 15. 报告

写 `artifacts/iterations/<YYYY-MM-DD-HHMM>-iteration.md`，**只写四段**：

1. 本轮任务与结果（任务 / 来源 / PR / merge sha）
2. 门禁结果（四条各一行）
3. 用户可见变化（本轮合并里用户能感到的变化；没有就写"无"）
4. 清理与锁状态

不要粘贴变异表、命令输出、逐条评审结论——那些在 `artifacts/verify/` 和 PR body 里。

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
