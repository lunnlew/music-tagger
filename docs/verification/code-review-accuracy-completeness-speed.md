# 代码评审 · 准确率 / 完整度 / 刮削速度（2026-11-26）

- 评审范围：`git diff a80deb2...HEAD -- crates/`（ADR-0001/0002 落地轮，23 个提交里的 5 个动后端）
- 工具：`/code-review` 两轴并行（Standards 子代理 + Spec 子代理），标准源：`AGENTS.md`、
  `docs/README.md`、`docs/agents/domain.md`、`GLOSSARY.md`、`docs/01-architecture.md`（不变量）、
  `docs/03-tagging.md`、`docs/04-matching.md`、`docs/06-automation.md`、`docs/08-quality.md`、
  `docs/09-accuracy.md`；基线为 Fowler 代码坏味道清单。

## 结论：**没有完整到达**（两轴一致）

### 准确率 — 未达成（缺的是「证明」，不是「功能」）
- `docs/09-accuracy.md` 要求 **300 张专辑**的 Golden Set；仓库里 `tests/golden/v1/known-good.jsonl` 只有 **15 张**，
  `docs/ACCEPTANCE.md` 记着「n=21 的 Wilson 下界约 0.85，统计上无法支撑 ≥99%」。
- Auto precision ≥99%、Album exact ≥95%、Coverage ≥60%、Lyric ≥98% **都还没有可信测量**；
  CI 门禁、漂移监控、影子模式在代码里都不存在。
- 结论：**这轮改的是写回语义与安全边界，没有让准确率数字变好一个百分点**；
  要证明准确率，缺的是人工标注的 Golden Set（需要人）。

### 完整度 — 有真缺口（本轮引入，已修）
- **红线级数据丢失**：写入文件时用 `diff(file_tags, db_tags)` 组补丁，
  对「文件有值、DB 无值」的字段产出 `to: None` —— 会把文件里的标签**清空**。
  DB 的 tag 行稀疏时必然发生（`set_pending_write` 自己就建空行）。→ **已修**（写入文件只写 DB 有值的字段）。
- **原子性**：接受建议的「改 tag 行 + 记历史版本 + 置待写盘」是三个独立事务，
  中途崩溃会留下无法回退的库值（违反不变量 I6）。→ **已修**（同一事务）。
- **锁语义漏洞**：用户自己锁住的曲目，「写入文件」照样重写音频文件（整批动作被当成手动编辑放行）；
  且预演说「锁定跳过」、执行却照写。→ **已修**（分界线改为「动作的形状」：改单个字段放行，批量动作拦）。
- **状态过滤用错**：`accepted` 是新状态，但还有过滤在用不可达的 `applied`。→ **已修**。
- **锁的继承链没兑现**：目录级锁只匹配直接父目录，管不到子目录；过期 TTL 锁永不过期。→ **已修**。
- **批量补标签每首建一个 commit**（应为一个批次一个 commit）。→ **已修**。

### 刮削速度 — 有一处明显回退（已修）
- 「写入文件」原来在 HTTP 处理器里**持全局 DB 锁**逐首读+写音频文件（每次 fsync + 快照），
  期间所有其他 API 被阻塞；无 job / 进度 / 取消，违反 `docs/08-quality.md` §12–13。→ **已修**（改为后台任务）。
- **自动补封面把整张 track 表读进内存**（真实库 7 万首）再做 O(N·M) 过滤。→ **已修**（SQL 直接按 id 过滤）。
- 匹配流水线本身（六步、七维打分、召回上限）本轮**未改动**，没有速度回退；
  也没有新增性能测试。

## 两轴发现的其余问题（已修）
- 分级跳过原因的门槛映射写反（L2/L3 与 `policy::decide` 不一致）→ 收敛到单一来源。
- tag 行 SELECT 重复两份 → 统一到 `current_tags_from_tag_row`。
- ADR-0002 与 GLOSSARY 对「业务锁挡不挡手动」自相矛盾（两轮里各写一半）→ 已统一口径并写进两处。

## 仍然是缺口（本轮之外，需要人）
1. **Golden Set 300 张**（当前 15 张）——需要人工标注，机器做不了。
2. **CI 门禁 / 漂移监控 / 影子模式**（`docs/09-accuracy.md`）——尚未实现，且 GitHub Actions 计费问题未解决。
3. **性能预算测试**（`docs/08-quality.md` §14 十二项）——本轮未补自动化测试。
4. **国内文本源能补多少**——`docs/06-automation.md` §19 记着「仍是未知数」，需要限流解除后重测。

## 修完后的验收（2026-11-26 已完成，提交 4c511e6）

- `cargo test -p mt-server -p mt-db`：**248 + 22 全绿**（基线 224 + 21 → 新增 25 项测试）
- `cargo build`：**零警告**
- 前端 `npm run build`（含导航守卫 + i18n 守卫）全绿
- `shell-regression` 29/29
- 新增回归测试（节选）：
  - `write_file_keeps_tags_the_db_does_not_have` / `write_tags_to_file_keeps_fields_absent_in_db`
    —— DB 无值时写文件**不得**清空文件标签
  - `accept_proposal_is_atomic` —— 失败整笔回滚，不留「改了库没有版本」的孤儿值
  - `write_file_skips_business_locked_track` / `write_file_field_lock_skips_only_that_field`
    / `write_file_respects_track_level_nooverwrite_lock` —— 锁住的曲目在批量写入时被跳过
  - `preview_and_apply_agree` —— 预演与执行结论一致
  - `expired_lock_does_not_block_writes` / `expired_lock_is_purged_at_the_admission_gate`
    / `expired_lock_can_be_reacquired` —— 过期锁不再挡写入、也不再占唯一键名额
  - `dir_lock_covers_subdirectories` / `dir_lock_matches_by_path_segment` —— 目录锁管得住子目录
  - `proposal_status_vocabulary_is_reachable` —— 状态词表里没有不可达的 `applied`
  - `confidence_thresholds_are_monotonic_and_shared` —— 分级门槛单一来源

## 评审里没修、仍然缺口的（诚实记录）

1. **准确率数字仍然不可信**：Golden Set 15 张 vs 要求的 300 张，Wilson 下界约 0.85，
   撑不起 ≥99% 的断言。需要人工标注才能补，机器做不了。
2. **CI 门禁 / 漂移监控 / 影子模式**（`docs/09-accuracy.md`）未实现。
3. **性能预算测试**（`docs/08-quality.md` §14 十二项）本轮未补自动化测试；
   本轮只修掉了两处明显回退（同步写文件阻塞全局 DB 锁、补封面全表读进内存）。
4. **存量 dir 锁的语义差**：旧代码把目录锁的 target_key 存成父目录，
   新语义是存该目录本身；旧行用户原意已不可恢复，只能记为已知偏差
   （前缀命中下会比原意图更宽）。
5. **文件名推断出的 extras 会被写进音频文件**（`InferredFrom=filename`）：
   用户采纳过就写进去是合理的，但值得单开一条规格说明。
6. **M19 扩展列（label/isrc…）永远写不进文件**：`mt_core::diff` 不覆盖它们，
   库里能存、文件里没有。本轮只保证不被清空。
7. **两处既有偶发失败**（与本次改动无关，基线 HEAD 上可复现）：
   - `qqsource::rate_guard` 三个用例共用全局状态且都调 `reset_all()`，并行跑互相清零；
   - `automation::tests::bad_precision_suspends_and_good_precision_recovers` 受
     进程级全局 `config::CACHE` 污染 + Windows bind mount 的 SQLite I/O 抖动影响。
