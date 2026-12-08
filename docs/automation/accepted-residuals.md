# 已知残余（决定不修）

> 目的：把「知道有问题、但决定现在不修」的事集中记在这里，让守卫轮次**停止**。
> 没有这份清单时，同一批残余会被每轮评审重新发现、重新建单、重新论证——
> 这正是 2026-11-30 ~ 12-02 期间 136 个 auto-detected 单里相当一部分的来源。
>
> 登记进这里**不等于**遗忘：每条都要写清「为什么现在不修」和「什么条件下应该回来修」。

## 规则

1. 登记前先确认它**不是**用户可感知的缺陷。可感知的一律修，不进这里。
2. 每条必须有：位置、症状、判为残余的理由、复检条件。
3. 复检条件被触发时（例如相关文件被大改、依赖升级、真实数据规模变化），必须重新评估。
4. 守卫/评审发现的问题若已在此表内，**直接引用本表，不新建 issue**。

## 清单

| # | 位置 | 症状 | 为什么现在不修 | 复检条件 |
|---|---|---|---|---|
| R1 | `web/scripts/risk-text.test.mjs` | 120 KB 的 AST 守卫，守的是「徽标文案由 `riskText(...)` 渲染」这一条渲染行为 | 迁移到组件测试属独立任务（`testing.md` §7 第 2 步），需要先确认两处徽标的真实 DOM 结构 | 做第 2 步迁移时 |
| R2 | `web/scripts/group-proposals-doc.test.mjs` | 50 KB，断言注释措辞 | 措辞不是行为；整个文件按 `testing.md` §7 第 3 步直接删 | 做第 3 步迁移时 |
| R3 | `web/scripts/job-resume-guard.test.mjs` | 33 KB，守卫作业恢复行为 | 应先有 medium 集成测试（起作业 → 暂停 → 断言恢复）再删 | 做第 4 步迁移时 |
| R4 | `crates/mt-server/src/routes/scrape.rs` `after_tick` | worker `match` 臂的手改（如 `Continue => break`）仍不在纯函数真值表覆盖内 | #441 已把「决策→控制转移」抽成纯函数并加全真值表；剩余的是 `ctx.tick()` 暂停阻塞语义，改动它属于结构性调整 | 真要动 `ctx.tick()` 时 |
| R5 | `web/scripts/lib/i18n-coverage.mjs` `HANS_CHARS_MISSED_BY_ZHCONV` | 繁体守卫**不报** `占用`→`佔用`、`松`→`鬆` 这类异体回退（zhconv 的词级规则放过 `占`/`松`，逐字表也没收） | #638 的验收允许「明确登记为接受异体、不报」这一支；`占`/`松` 是**语境相关**字（`占卜`/`占星`/`占位`/`松树` 的写法繁简同形），按字判会**教人把对的字改错**。繁体词典已统一为 `佔用`/`鬆`（用户可见的那一半已修），剩下的是守卫对将来写法的沉默 | 团队定「`鬆`/`佔` 是唯一正确写法」的口径时（须同时补词级例外表），或 zhconv 升级后重测 |
| R6 | `crates/mt-server/src/policy.rs:222`、`crates/mt-server/src/patches.rs:730`、`crates/mt-core/src/recognize.rs:180` | **界面上到不了「坏数字」**（NaN / 无穷大）。不是用户可见的坏行为 —— 缺的只是「界面上碰到坏数字」这条路的端到端测试。真正兜底的是判定入口 `policy.rs:222`：它对 `confidence` 与 `source_trust` 任一非有限就先返回「只给建议」。注意 `confidence` **可能**来自客户端请求（`crates/mt-api/src/lib.rs:88` 的 `PatchRequest.confidence`），所以「界面到不了」靠的是这道显式检查，**不是**那句字面常量 `0.9`。 | 要测它，得先**故意开一道口**让坏数字能走到界面 —— 即改 `source_trust`/`confidence` 的取值来源，或撤掉判定入口的这道检查。两者都是**改产品行为**（动的是 #412 选定的「看到坏数字就不写」这条安全规矩），代价远大于收益。理由见 #786 选项 A（2026-12-08 裁决：按「界面不可达」销项）。 | 真有上游或客户端能把坏数字送到判定入口（新增数据源直接拿原始浮点当信任度；或 `PatchRequest.confidence` 不再经 `policy.rs:222`）时；或有人明确要求界面覆盖这条路径时 |
| R7 | `crates/mt-server/src/automation.rs` 的熔断通知分支 | #798（#741 / #9 AC2 默认自然恢复）落地后，熔断通知的两条文案（自然恢复 / 需人工确认）没有任何断言：改成「恒用人端口径」或「自然恢复下干脆不发」都全绿（验证会话两个反例均存活）。 | 测试形状缺口，行为当下是对的；要钉它得断言 `notification` 表的 `body` 文案，属文案断言（`testing.md` 不鼓励断言措辞）。更稳的做法是等通知面板换成结构化字段（kind/code）再钉。 | 通知正文改成结构化 code、或有人改动熔断通知的发送条件时 |
| R8 | `web/src/features/library/DuplicatesPage.tsx` 的「恢复这一组」/「恢复全部」接线 | 把逐组按钮的 `onClick={() => void restoreIgnored([key])}` 改成 `restoreIgnored()`（点一行=恢复全部，用户可见）后，`node --test scripts/duplicates-console.test.mjs` 仍 14/14 绿 —— 「弹确认框 / 发请求」这一层零断言（#573 判决残余 1） | 仓库没有组件测试框架；要钉它得先把「确认框 + 请求」抽成注入 `confirm`/`restore` 的纯函数（照 `components/Dialog.tsx` 的 `runConfirmedAction` 先例），那属独立任务（`testing.md` §7 第 2 步） | 引入组件测试框架，或把这段接线抽成注入式纯函数时 |
| R9 | `crates/mt-server/src/album_shadow.rs` 的 `summarize_payloads`（#802 判决残余 1、2） | 汇总的「求和」语义只有一条非零值用例：把 `out.unmatched += count("unmatched")` 改成 `.max(count("unmatched"))` 后，`album_shadow::tests::summary*`、新路由用例、整 crate `ctest mt-server`（691/0）全绿。零分歧组（`changed=0`）也没有用例：在 `out.groups += 1` 前加 `if count("changed") == 0 { continue; }` 会把「只参与、无分歧的专辑」从组数里抹掉，同样全绿。 | 行为当下是对的（两组的未匹配各 1 ⇒ 汇总 2）；这是**断言强度**缺口，不是用户可见错误。按 `README` §4.0 / `verification.md` §7 的限流，纯测试形状缺口记清单、不开单。 | 有人再动 `summarize_payloads` 的累加口径时，或汇总将来被 `v2` 采纳 / 评估门禁读取时（那时必须有「≥2 组 + 含零分歧组」的用例） |
| R10 | `crates/mt-server/src/routes/scrape.rs` 的 `batch_response_body` 路由用例（#802 判决残余 3） | 路由层只有**单组**端到端：`groups=1` 时即使 `album` / `album_artist` 读错也仍是 1 组，所以「`Report` 序列化字段名 ↔ 去重键」的接线没有守护；跨组求和只在手搓 payload 的纯函数用例里被钉住。 | 补第二张专辑要改 `album_shadow_fixture_db`（多插 2 首 + 每组各自的源曲目表），属夹具改造，超出该切片 45 分钟的范围；纯函数层已钉住去重口径。 | 做 shadow 汇总的前端切片时（夹具本来就要扩到两张专辑），或有人改 `Report` 的序列化字段名时 |
| R11 | `web/src/features/library/scrapeBatchPlan.ts` 的 `runScrapePlan`（#804 判决残余 1） | 响应里的 `album_shadow` 回传到 `runs[i]` 这一层没有断言：把 `runs.push({…, album_shadow: r.album_shadow})` 里那个字段删掉后，`node --test scripts/scrape-batch-plan.test.mjs` 仍 22/22 绿 —— 真的运行起来界面永远不显示影子那句。 | 纯测试形状缺口（`summarizeAlbumShadow` 本身已被 4 条用例钉住）；补它要在 `runScrapePlan` 的假 deps 里再让 `scrape()` 带回汇总并断言 `out.runs[i].album_shadow`，属接线断言，单独一条小切片。 | 有人改 `ScrapePlanDeps.scrape` / `ScrapeRun` 的形状，或给这段补接线用例时 |
| R12 | `web/src/features/library/BatchBar.tsx` 的完成提示拼装（#804 判决残余 2） | 提示文案没有渲染断言：把 `shadow.changed` 换成 `s.applied`（界面数字错）后 `typecheck` 通过、22/22 仍绿。 | 仓库没有组件测试框架（同 R8）；`t()` 依赖 `localStorage`，在 `node --test` 里跑不了，要钉它得先把拼装抽成注入 `t` 的纯函数，属 `testing.md` §7 第 2 步的独立任务。 | 引入组件测试框架 / 做 §7 第 2 步迁移，或把完成提示抽成注入式纯函数时 |
| R13 | `web/src/features/library/BatchBar.tsx` 的 `catch` 分支（#804 判决残余 3） | 中途异常时（前面几块已写库）的结果行只报「已刮削 K 首 + 失败原因」，不带影子那句 —— 与完成 / 用户停止两条路径的文案不统一。 | 失败行的主信息是失败原因，缺影子句**不产生错误结论**（没有哪句数字是错的），属文案统一而非缺陷；真要统一得再补一条失败路径的渲染断言（同 R12 的基建缺口）。 | 有人统一批量刮削三条路径（完成 / 停止 / 异常）的结果行文案时 |

| R14 | GitHub [#811](https://github.com/lunnlew/music-tagger/issues/811)（**归档总账，不是文件路径**） | **76 张「父单已关、缺口还成立」的旧残余单**（`[test]` / `[残余]`）已移出任务队列，逐条列在 #811 的表里。**归档后仍留 12 张** `[test]` / `[残余]` open —— 那 12 张的父单**未**关闭，是活缺口，没有归档。 | 它们是**旧残余规则的产物**：旧规则要求每个验证缺口都开 1 张单，于是积到 88 张、把产品候选压到看不见（当时残余占 open 约九成）。2026-12-08 起改为限流（`verification.md` §7：纯测试形状缺口不再开单）。归档**不是**判定「不值得做」—— 内容一字未丢（closed 可读、可 `reopen`），只是换一种跟踪方式。 | 决定「统一补一轮测试」时按 #811 的表分模块翻回；或某条的上游代码被重写/路径被删时直接销项 |
| R15 | `crates/mt-server/src/routes/scrape.rs` 的 `alignment_proposals`（#810 判决残余 1、2） | `v2` 档曲名「变了才给」的判等口径（`mt_core::search::normalized`）与曲序的**后移**方向都没有专属用例：把判等换成原串比较（只差大小写/全半角/标点/简繁时多出 `title` 建议），或把曲序条件加 `aligned_no > current_track_no`（只在前移时给建议），`cargo test -p mt-server --lib` 701 仍全绿。 | 行为当下是对的（两条都是「少给 / 多给噪音」，不产生错误结论）；补它要再加两条 `alignment_proposals` 用例，属断言强度缺口。按 `verification.md` §7 限流记清单、不开单。 | 有人改 `alignment_proposals` 的判等/方向条件时，或 `v2` 的曲名口径被裁决要换（例如改成「只在前移时给」）时 |
| R16 | `crates/mt-server/src/album_shadow.rs` 的 `align_conclusions` 分组（#810 判决残余） | 分组键的归一化与「批量路径里平铺库不参与」只在纯函数用例里钉住：把 `group_entries` 改成按原始 album 串分组（简繁写法混排时同一张专辑被拆成两组，其中一组在 `v2` 下不再给结论），或把平铺库那首塞进批量夹具，现有 `v2` / `align_conclusions` 用例仍全绿（批量用例的 ids 不含平铺曲目）。 | 纯测试形状缺口（归一化口径由 `compare_groups` 的既有用例覆盖，两处共用同一个 `group_entries`）；补它要把批量夹具扩到「简繁混排 + 平铺曲目」两种形态。 | 有人改 `group_entries` 的分组键时，或 #790 决定把 `v2` 结论接到单曲路径时 |
| R17 | `crates/mt-server/src/routes/scrape.rs` 的 `apply_all_partial_write_narrows_payload_to_pending_fields` 夹具（#813 判决残余） | 部分写入的夹具只覆盖「1 写 1 拦」：把收窄改成只剔除**第一个**已写字段（`.filter(...).take(1)`）后 `ctest mt-server` 仍 **702 全绿**，而「2 字段写成功 + 1 字段被拦」时复核队列仍列出已写字段（实测 `["title","album"]`，album 早已进库）—— 正是 #813 的症状。 | 行为当下是对的（去掉变异后同一探针绿：多字段部分写入时确实全部被剔除），缺的只是夹具形状；按 `verification.md` §7 限流，纯测试形状缺口记清单、不开单。 | 再改 `kept_for_review` 分支的 payload 收窄、或给 payload 的 `proposals` 增删字段时，把夹具扩成「2 写 1 拦」并断言只剩被拦的那个字段 |
| R18 | `web/src/features/review/ReviewPage.tsx` 的「已处理」翻页接线（#819 判决残余 1 的反例 1） | 接线本身没被任何测试钉住：把 `loadMoreResolved` 里的 `setResolvedLatestTotal(next.total)` 删掉（翻页后仍用第一页那份过期 total —— 显示「400 / 450」而不是「400 / 455」，「加载更多」照样提前消失），`web/scripts/review-resolved-paging.test.mjs` 的 15 条仍全绿 | 纯测试形状缺口，行为当下是对的（#819 已把计数改成用最新一次响应带回来的那份）。补它要一条 e2e（桩让第二页返回更大的 total，断言 `review-resolved-count` 与 `review-resolved-more`），而仓库的 e2e 必须有真实服务（`web/playwright.config.ts` 的 `BASE` 必填、`web/e2e/fixtures.ts` 登录真实 API）⇒ 补它要起后端二进制，超出该切片 45 分钟的范围 | 做「已处理」翻页的 e2e 时（桩能让第二页返回与第一页不同的 total），或有人把这段接线抽成注入式纯函数时 |
| R19 | `web/src/features/review/resolvedPaging.ts` 的 `resolvedMoreHint`「最新计数优先」的方向（#819 判决残余 1 的反例 2） | 「最新观察到的计数优先」不分方向：把 `known` 的判定改成「`latestTotal` 更大才赢」，表被别的会话恢复、计数变小时会显示过期的大 total（如「400 / 450」而不是真实的「400 / 449」），现有 15 条用例仍全绿 | 纯断言强度缺口，实现当下是对的（最新观察到的就是最新，不管变大变小）。补它只要一条：`resolvedMoreHint({loaded:400,total:450,latestTotal:449,loadingMore:false})` 断言 total=449 / remaining=49 —— 成本很小，但属于本切片范围外的补测，按 `verification.md` §7 记清单、不另开单 | 下次动 `web/scripts/review-resolved-paging.test.mjs` 或 `resolvedMoreHint` 时顺手补上 |
| R20 | `crates/mt-server/src/routes/scrape.rs` 的 `merge_album_extra` 接管分支（#812 判决残余 1） | 「对齐结论对这个字段**沉默** ⇒ 逐曲候选原样保留」没人钉住：把接管条件从「专辑级**给了**这个字段才删逐曲候选」改成「无条件删」，64 条切片（`album_shadow` / `align` / `batch`）全绿。行为会变：`v2` 档「本地艺术家与源发行艺术家完全相同」（对齐对 artist 沉默）时，payload 从 `[artist 周杰伦→周杰倫, album 未分类→叶惠美]` 变成只有 `[album 未分类→叶惠美]` —— 逐曲的 artist 建议整条消失 | 纯测试形状缺口（行为当下是对的：专辑级没给值就保留逐曲的）。补它要在 `v2` 批量用例旁再加一条夹具分支：本地 artist 与源发行 artist 相同、且逐曲桩有 artist 候选，断言 payload 里逐曲 artist 仍在 | 有人改 `merge_album_extra` 的接管条件时，或给 `v2` 批量夹具加第二张专辑时 |
| R21 | `crates/mt-server/src/routes/scrape.rs` 的逐曲桩 `per_track_artist_outcome`（#812 判决残余 2） | 「album 建议必须来自对齐行、逐曲的 album 候选必须被顶掉」没人钉住：接管列表从 `["artist","album"]` 改成 `["artist"]`，64 条切片全绿。行为会变：album 从「未分类→叶惠美」（对齐行的源专辑）变成「未分类→晴天」（逐曲候选的 album，`textsource` 填的是候选**曲名**），对齐行的源专辑被 `have` 过滤掉 | 纯测试形状缺口；现有逐曲桩只造 artist 候选、没有 album 候选。补它要给桩补一条 album 候选，并断言 payload 里 album 的 `to` 是**源专辑名**（不是逐曲候选曲名） | 有人改 `v2` 批量夹具的逐曲桩、或改 `merge_album_extra` 的接管列表时 |
| R22 | `crates/mt-server/src/routes/scrape.rs` 的 `merge_album_extra`（#812 判决残余 3） | 接管顶掉逐曲候选时没把它的值留进 `alternatives`（`merge_by_field` 的「不静默丢弃」只覆盖专辑级多源）—— 复核界面看不到逐曲曾给过什么值 | **不是用户可感知的错误结论**（顶层建议值是对的，界面不会显示错值），缺的是「逐曲候选曾给过什么」这条证据。修它要改 `v2` 的 evidence 形状（把被顶掉的 proposal 搬进 `alternatives`）并补断言，属另一张切片的活 | 有人改 `merge_album_extra` 的接管分支、或复核页要展示「被专辑级结论覆盖掉的逐曲候选」时 |

| R23 | `crates/mt-server/src/patches.rs` 的 `queue_for_review` 顶层 gate 码取舍（#823 判决残余 2） | 同一轮有**多个字段**被拦、且各自都已有提案时，顶层 `reason` 只取第一个命中字段的码（`gate_reason.is_none()` 守卫）。没人钉住这个取舍：把守卫改成无条件覆盖（取最后一个字段的码），#823 的两条新用例仍全绿 | 行为当下是对的（顶层码只是「这条为什么还在这儿」的代表值，字段级码在 `proposals` 里各有一条），属断言强度缺口。补它要一条「两个字段同时被拦、且都已有提案」的用例，并在用例里写明顶层该取哪个字段 | 有人改 `queue_for_review` 的 `gate_reason` 取舍，或复核页改成按字段展示 gate 原因时 |

## 已决定不修的（历史）

| 日期 | 内容 | 理由 |
|---|---|---|
| 2026-12-01 | `scripts/ctest.ps1` 暖卷偶发假红（`453/3/1` vs `456/0/1`） | 已在 `gates.md` 写明「先 `cargo clean -p <crate>`，仍异常换新卷重跑」；不值得为它改测试基建 |
| 2026-12-02 | `[R331-L1/L2]` `docs/04-matching.md` 两处措辞精度 | 措辞精度不影响正确性；下一轮若改该文档顺手合并 |
| 2026-12-03 | R5（`wilson_lower(k>n)` 两份实现口径冲突，`mt-core` vs `mt-eval`） | #412 选项 A 已落地：`mt-core::wilson_lower` 对 `k>n` 返回 `None`，与 `mt-eval::wilson_lower_95` 一致；交叉用例 `wilson_matches_mt_core_formula` 同时断言非法计数同口径 |
