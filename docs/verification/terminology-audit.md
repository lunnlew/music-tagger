# 跨层术语审计表 · Q16「一次全改」落地依据

> 2026-11-26 · 扫 crates/*/src + web/src
> **2026-11-26 已收尾**：表中 ⚠️/❌ 的 8 条已全部处理完——`apply_patch*` 拆分为 `accept_proposal`/`write_tags_to_file`（零残留）、`markApplied`→`mark_accepted`、`review_item`/`reviewApi` 删除、`auto_level`→`automation_level`、界面「匹配并补标签」→「查标签」、插件三层改名（文档）、`commit_log` 表名不改代码（GLOSSARY 已注明）。✅ 自洽的标识符本来就不需要改。

> 判定含义：✅ 自洽（就是该概念的规范名）· ⚠️ 错配/需改名 · ❌ 废弃要删 · 🆕 需新增

| 概念 | 规范英文标识符 | 现状变体 | 判定 | 出现处 |
|---|---|---|---|---|
| 接受建议 | `accept_proposal` | `apply_patch / apply_patch_with_origin` | ⚠️ 错配：它实际执行的是写入文件（写音频文件+同步DB+落版本），名字像「应用补丁」而非「写文件」。按 ADR-0001 要拆成 accept_proposal（只写库）与 write_tags_to_file（写文件） | 49 处（src/patches.rs×32, src/write.rs×4, routes/batch.rs×3） |
| 接受建议 | `accept_proposal` | `markApplied / mark_applied` | ⚠️ 需改名 mark_proposal_accepted：它改的是建议的状态，不是「已应用」 | 8 处（src/lib.rs×1, routes/fingerprint.rs×1, routes/mod.rs×1） |
| 接受建议 | `accept_proposal` | `scrapeApi.markApplied` | ⚠️ 随上一条改 | 5 处（api/client.ts×1, library/DetailPanel.tsx×1, library/QueueBar.tsx×1） |
| 写入文件 | `write_tags_to_file` | `write_tags / write_tags_inner / write_tags_batch` | ✅ 自洽：确实是写文件 | 20 处（src/write.rs×9, src/scanim.rs×8, src/lib.rs×2） |
| 写入文件 | `write_tags_to_file` | `WriteContext / WriteOutcome` | ✅ 自洽 | 19 处（src/write.rs×14, src/patches.rs×3, src/lib.rs×2） |
| 待写盘 | `pending_write` | `deviations` | ✅ 已有此概念（库与文件的偏差），统一命名为 pending_write | 1 处（i18n/dict.en.ts×1） |
| 建议 | `proposal` | `scrape_proposal` | ✅ 自洽（表名） | 56 处（routes/scrape.rs×15, src/schema.rs×8, src/lib.rs×7） |
| 建议 | `proposal` | `proposal / proposals` | ✅ 自洽 | 211 处（routes/scrape.rs×45, src/tests.rs×23, src/lib.rs×15） |
| 历史版本 | `tag_version` | `tag_version / save_version / TagVersion` | ✅ 自洽 | 51 处（src/repo.rs×25, src/patches.rs×10, src/schema.rs×6） |
| 历史版本 | `tag_version` | `versions（GET /api/tracks/:id/versions）` | ✅ 自洽 | 2 处（routes/mod.rs×1, api/client.ts×1） |
| 提交 | `commit` | `commit_log（表名）` | ⚠️ 表名与概念名不一致：概念叫「提交」= commit，表叫 commit_log。二选一：表改名 commit，或文档改口叫「操作日志」 | 8 处（src/schema.rs×4, src/patches.rs×3, src/repo.rs×1） |
| 提交 | `commit` | `create_commit / CommitId / commit_id` | ✅ 自洽 | 38 处（src/repo.rs×20, src/scanim.rs×4, src/patches.rs×3） |
| 回退 | `revert` | `revert_* / revert_to / revertible` | ✅ 自洽 | 54 处（i18n/dict.en.ts×24, src/patches.rs×8, src/repo.rs×5） |
| 预演 | `dry_run` | `dry_run` | ✅ 自洽 | 17 处（src/coversource.rs×8, routes/covers.rs×4, library/LibraryPage.tsx×3） |
| 复核 | `review` | `review_item（表）` | ❌ 废弃：生产代码无人写入（永远空），随 Q9 删除 | 7 处（src/review.rs×4, src/schema.rs×3） |
| 复核 | `review` | `reviewApi（前端）` | ❌ 废弃：随 Q9 删除，复核页改读 scrapeApi.proposals | 7 处（review/ReviewPage.tsx×6, api/client.ts×1） |
| 复核 | `review` | `review_risk / review_state` | ✅ 自洽 | 10 处（src/matcher.rs×8, src/schema.rs×1, routes/scrape.rs×1） |
| 数据源 | `source` | `MetadataSource / SourceId / source_trust` | ✅ 自洽 | 40 处（src/matcher.rs×13, src/candidates.rs×6, src/provider.rs×6） |
| 字段来源 | `field_source` | `field_source / fieldSources / field-sources` | ✅ 自洽 | 33 处（src/repo.rs×6, routes/misc.rs×4, routes/tracks.rs×4） |
| 锁 | `lock` | `Business / Engine / SelfProtect（kind）` | ✅ 自洽（= 谁持有） | 20 处（src/locks.rs×14, routes/locks.rs×4, i18n/dict.en.ts×2） |
| 锁 | `lock` | `effect（禁止什么）` | 🆕 新增列（ADR-0002） | 38 处（src/patches.rs×23, src/config.rs×10, src/locks.rs×3） |
| 锁 | `lock` | `scope（库/目录/专辑/曲目/字段）` | ⚠️ 需补 dir/album 两档（Q12） | 147 处（library/JobDrawer.tsx×19, src/lib.rs×18, src/locks.rs×18） |
| 自动化级别 | `automation_level` | `Level::L0..L3 / automation_level` | ✅ 自洽 | 67 处（src/patches.rs×47, src/policy.rs×18, routes/misc.rs×2） |
| 匹配 | `match` | `匹配并补标签（界面按钮）` | ⚠️ 需改名（Q23）：按新语义按钮只是「查标签/生成建议」，不含写库 | 3 处（library/LibraryPage.tsx×2, i18n/dict.en.ts×1） |
| 匹配 | `match` | `match / matcher` | ✅ 自洽（引擎召回+打分） | 696 处（i18n/dict.en.ts×38, routes/misc.rs×27, routes/library.rs×23） |

**需改动的概念条目：8 条**（⚠️ 错配 + ❌ 废弃）。✅ 自洽的标识符不需要改名——它们本来就是该概念的规范英文名。