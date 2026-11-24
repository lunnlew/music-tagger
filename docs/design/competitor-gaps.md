# 竞品能力对比与差距分析（2026-11-24）

> 目的：看清「音乐刮削管理工具」相对成熟产品缺什么、哪些值得补。
> 结论先行：我们不缺「刮削」，缺的是**批处理编辑的深度**和**库完整性追踪**。

## 1. 竞品地图（四类玩家）

| 类型 | 代表 | 强在哪 |
|---|---|---|
| 元数据编辑器 | [Mp3tag](https://mp3tag.app/features/)、Kid3、Yate | 文件列表直接编辑；**Action Groups**（可复用的批量动作：大小写、查找替换、正则）；文件名 ↔ 标签双向；自动编号向导；自定义列/字段；多 Tag 版本（ID3v1/v2.3/v2.4/MP4/Vorbis/APE） |
| 全自动刮削 | [SongKong](http://www.jthink.net/songkong/summary3.jsp)、beets、OneTagger | 无标签起步的整库自动匹配；音乐库级「智能专辑分组」；古典（work/conductor/合辑/多碟/盒装）；声学重复检测；**Undo**；详细报告；预览模式；远程/NAS |
| 库管理 | [Lidarr](https://lidarr.audio/)、beets | **缺失专辑/曲目追踪**；质量档（想留哪种格式）；自动重命名与整理；持续监控新增 |
| 中文向工具 | [music-tag-tool](https://github.com/qq85182147-arch/music-tag-tool)、MusicTag、music-tag-web | 网易云/酷狗/QQ 多源聚合；**歌词（含逐字）**；封面下载嵌入；按标签自动重命名；自动备份 |

## 2. 我们已经有、且不少是竞品没有的

| 能力 | 我们的实现 | 竞品情况 |
|---|---|---|
| 多源刮削 + 统一 provider 抽象 | MB / Discogs / iTunes / QQ 音乐 | Mp3tag 只有 Discogs/MB；中文工具不做 MusicBrainz |
| 声学指纹后台持续计算 | chromaprint + AcoustID，后台 worker | SongKong 有；Mp3tag 没有 |
| **字段级版本历史** | 每次写入留 `tag_version` 快照 + 逐字段 diff | Mp3tag **没有 undo**；SongKong 有整体 undo |
| **字段级来源与置信度** | `tag_field_source` | 普遍没有 |
| **回收站（可恢复）+ 过期清理** | `.mt-trash` + 恢复/清空 | 普遍没有（直接删/移） |
| 整理可反向 / 封面可还原 | `organize/reverse`、`cover/restore` | 普遍没有 |
| **编码诊断（GBK/乱码）** | 扫描 + 一键修复编码 | 中文库刚需，没人做 |
| **拼音** | 搜索/排序支持 | 国内工具部分有 |
| dry-run 预览 + 只读模式 | 全链路 | Mp3tag/SongKong 有预览 |
| 任务中心（进度/消息/暂停/取消） | 后台任务统一生命周期 | 普遍只有进度条 |
| 审计日志 + 通知 + 指标 | `/api/logs`、`/api/notifications`、`/api/metrics` | 少见 |

## 3. 建了一半的能力（重要，别被自己骗了）

下面这些**看起来都有**，实际没接到关键路径上。列在这里是为了避免
再把它们写进「我们领先」的表里。

| 能力 | 已有 | 缺的那一环 | 后果 |
|---|---|---|---|
| **锁（保护手工编辑）** | `lock` 表、`/api/locks` 增删查、继承判定（库级覆盖曲目级）、`can_release` | **写入路径不查锁**：`patches::apply_patch` 零次提及 lock；前端也没有任何组件调用 `locksApi` | 给某首曲子加了锁，自动刮削**照样覆盖它**。锁只是给人虚假的安全感 |
| **分级自动化 L0–L3** | `policy.rs` 决策引擎（含 `locked → Blocked`）、单测齐全、`automation_level` 可设置可显示 | `policy::decide` **只在自己的单测里被调用**；`automation_level` 只被读来显示，从未在写入前判断 | 设成 L0（只读不写）也照样写；L2/L3 的精度门控同样不生效 |
| **版本历史** | 每次写入留 `tag_version` 快照 + 逐字段 diff；`repo::revert_to` 与 `repo::blame` 已实现且有单测 | `revert_to` **没有任何调用点**（只在 repo.rs 内被测试调用）；没有 API、没有界面按钮、也没把回退结果写回音频文件 | 看得到历史，回不去 |
| **字段级来源** | `tag_field_source` 记字段→源→置信度 | 没接到写入决策上（谁来覆盖谁靠 `policy`，而 `policy` 没接线） | 只能事后查，不能事前避让 |

### 3.1 锁的准确现状（2026-11-24 逐处核对）

| 层 | 状态 |
|---|---|
| `lock` 表（kind/scope/target_key/owner/expires_at） | ✅ |
| `locks::acquire/release/purge_expired/effective_locks/is_locked/can_release` | ✅ 纯函数，有单测 |
| `GET/POST /api/locks`、`POST /api/locks/{id}/release` | ✅ |
| 库级锁覆盖曲目级、子级不能解父级锁 | ✅ |
| **写入路径遵守锁** | ❌ `patches::apply_patch` 零次查 lock |
| **界面加锁/解锁、显示锁定态** | ❌ `locksApi` 定义在 `client.ts`，但 0 个组件调用 |
| 字段级锁 | ❌ 设计要求 库/目录/专辑/曲目/字段 五级，实际只有 library/track 两级 |
| 因锁跳过的原因写进报告（`skip_reason = locked:<scope>`） | ❌ |
| 锁的增删进 `op_log` | ❌ |
| 「因锁跳过率」统计 | ❌ |

设计文档 `docs/06-automation.md` §20 已经把这一整套写清楚了（含可见性、审计、跳过率），
**缺的是实现，不是设计**。

### 3.2 为什么这件事优先

「加锁 → 以为安全 → 被自动流程覆盖」是**数据丢失类**问题，比缺功能更严重。
而且它同时解释了 A0（撤销）为什么该先做：**保护手工编辑的正确做法不是锁，
而是「能撤销 + 能区分来源」**——`tag_version` 与 `tag_field_source` 的数据已经在库里了。

## 4. 缺失能力（按「用户价值 × 实现成本」排序）

### A. 批处理编辑深度（Mp3tag 的主场）

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| **A0** | **撤销标签写入 / 恢复到某个版本** | 高 | **低** | 数据层**已经实现**：`mt_db::repo::revert_to`（回退写成新版本，I8）＋ `repo::blame`（字段来源追溯），都有单测。缺的是：① API 端点 ② 把回退后的标签**写回文件** ③ 界面按钮（`ConfirmSource` 目前只有 User/Policy/Import） |
| A1 | **批量文本动作**（大小写、查找替换、正则、去首尾空白）+ 可保存的动作组 | 高 | 低 | 我们现在只能逐首改字段；这是「收拾历史烂库」的第一步 |
| A2 | **文件名 → 标签**（可配置模板 + 预览） | 高 | 中 | 现在只有「读不出标签时按文件名推断」，不能按规则解析（`01 - 歌手 - 歌名.flac`） |
| A3 | 自动编号（轨/碟，多碟排序） | 中 | 低 | 多碟专辑常见需求 |
| A4 | 字段复制/搬移（Tag → Tag） | 中 | 低 | 如 `album_artist ← artist`、`title ← 文件名` |
| A5 | 列表内直接编辑 + 自定义列 | 高 | 中 | 我们的列表是「点选看详情」，不能原地改 |
| A6 | Tag 版本选择（ID3v2.3 vs v2.4） | 低 | 低 | 老播放器兼容 |

### B. 古典 / 合辑 / 多碟

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| B1 | 古典字段：`work` / `part` / `conductor` / `ensemble` / `catalog_no` | 中 | 中 | SongKong 的招牌；我们只有 composer/lyricist |
| B2 | 合辑识别与 `compilation` 标记、`Various Artists` 归一 | 中 | 低 | 直接影响专辑归组是否正确 |
| B3 | 专辑内碟/轨归一化（多碟盒装） | 中 | 低 | 字段有 `disc_no`/`disc_total`，缺一键归一 |

### C. 音频与派生数据

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| C1 | **ReplayGain / 响度（LUFS）分析 + 写回** | 高 | 中 | 跨专辑音量一致，本地库用户很在意；必须后台跑 |
| C2 | **歌词抓取**（LRCLIB 等，含逐字/翻译） | 高（中文场景更高） | 中 | 现在只有 `lyrics` 字段，不抓 |
| C3 | BPM / Key 检测 | 中 | 中 | 字段已有（M19），没人计算 |

### D. 封面

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| D1 | 更多来源：Bandcamp、fanart.tv、QQ/网易云 | 中 | 低 | 现有 MB/Discogs/iTunes 对小众与华语覆盖不足 |
| D2 | 封面质量评分（分辨率/同一张图去重） | 低 | 低 | 有 `cover_embedded` 状态，缺质量维度 |

### E. 库完整性（Lidarr 的主场）

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| E1 | **缺失专辑/曲目追踪**（按发行版应有曲目数对比库内） | 高 | 中 | 现在只有 CLI 一行统计，没有「缺哪些」的清单与工作流 |
| E2 | 专辑完整度评分 + 「待补」队列 | 中 | 低 | 可复用现有 review/任务机制 |
| E3 | 质量档（同一专辑 mp3 与 flac 并存时提示升级） | 中 | 中 | Lidarr 核心概念 |

### F. 自动化

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| F1 | 服务端文件监听 | 中 | 低 | `mt-server/src/watch.rs` 有 `PollWatcher`（164 行）但**未接线**：只有 `mod watch;`，没有 `/api/watch` 路由，也没有后台线程；目前只有 CLI 的 `watch` 子命令与定时扫描 |
| F2 | 规则引擎（按目录/标签自动打标、自动整理） | 中 | 高 | 与「整理归档」目标一致 |

### G. 生态

| # | 缺失 | 价值 | 成本 | 说明 |
|---|---|---|---|---|
| G1 | Plex / Navidrome / Subsonic 库元数据对接或导出 | 低 | 中 | 影响「整理完能不能直接被播放器吃」 |
| G2 | DJ 软件字段兼容（Traktor/Rekordbox） | 低 | 中 | BPM/Key 补齐后才有意义 |

## 5. 建议的下一步（按投入产出）

1. **S0 让锁真的生效**（安全修复）：`apply_patch` 写前查 `effective_locks`，
   命中就跳过该字段并回报「因锁定跳过」；顺带把 `automation_level` 接进同一处准入判断
   （两个都是「设了不生效」，一起修最省事）
2. **A0 撤销标签写入 / 恢复到版本**（数据已在库里，只缺接口与按钮——投入最小、收益最大）
3. **A1 批量文本动作 + 动作组**（低成本，Mp3tag 用户最高频）
4. **A2 文件名 → 标签**（可配置 + 预览，把命名混乱的库救回来）
5. **E1 缺失专辑/曲目追踪**（Lidarr 核心价值，直接服务「整理归档」目标）

再往后：C1 ReplayGain、C2 歌词抓取（中文场景单独评估）、B1 古典字段。

## 6. 明确不做

- **播放**（产品定位就是刮削/管理，不碰播放器）
- **CD 抓轨**（需要光驱与编码链，价值低）
- **转码/格式转换**（与「保留原始文件」冲突）
- **下载/获取音乐**（版权与定位都不对）

## 7. 本文结论的核对方法

「我们已经有」那张表里的每一条，都用 `grep` 在 `crates/*/src` 与 `web/src` 里
核过：有实现 = 有调用点，且调用点在关键路径上。
**只有定义和单测、没有调用点的，一律算「未接线」**，放进 §3 而不是 §2。

（2026-11-24 复核时发现「锁」与「分级自动化」都属于未接线，已从 §2 移入 §3。）

## 8. 参考

- Mp3tag 功能页：<https://mp3tag.app/features/>
- SongKong 50 项功能：<http://www.jthink.net/songkong/summary3.jsp>
- MusicBrainz Picard：<https://picard.musicbrainz.org/>
- beets 插件目录：<https://beets.readthedocs.io/en/stable/plugins/index.html>
- OneTagger：<https://onetagger.github.io>
- 中文向批量工具（歌词/多源）：<https://github.com/qq85182147-arch/music-tag-tool>
