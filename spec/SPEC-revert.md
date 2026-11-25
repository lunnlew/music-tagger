# SPEC-revert · 撤销标签写入

Status: approved by directive · 2026-11-24
能力地图：[capability-map-library-governance.md](capability-map-library-governance.md)
依赖：[SPEC-write-guard.md](SPEC-write-guard.md)

## Objective

让用户能把被自动流程改坏的标签**改回去**。

> **实测修正（2026-11-24）**：初稿以为「只有数据层实现，API 与界面都没有」——**错了**。
> 实测：`POST /api/tracks/{id}/revert/{version_id}` 早已存在，`HistoryPage.tsx`
> 早已有版本列表与「回退到此版本」按钮，`apply_patch` 也会把回退结果**写回文件**。
> 真正的问题是**回退一直失败**，本能力是把它修好并补齐审计与来源展示。

## Scope

- 包含：
  - **修回退失败**（2026-11-24 实测发现的三处，见下「实测发现」）
  - 回退在审计里可区分 —— **已完成（2026-11-25）**，见下「审计可区分」
  - 界面：字段来源追溯（`repo::blame`）——「这个标题是谁写的、什么时候」
  - 版本列表可翻到更早（接口现在 `LIMIT 100`，但库里已有 500+ 版本时用户够不着更早的）
- 不包含：
  - 批量回退
  - 跨曲目回退（如「整个库回退到上周」）
  - 版本压缩策略调整（`prune_versions` 已有，不动）
  - 侧车/nfo 的同步回退（先只做音频文件，副作用留待观察）
  - `genres` / `external_ids` 的回退（`Field` 枚举里还没有这两个，暂不可寻址）

## Depends on

m-db（`revert_to` / `blame` 已实现）、m-tagger（`write_tags` 写回文件）、
m-server（API + 审计）、m-web（界面）、m-api（DTO）。

## 实测发现（2026-11-24，逐处复现）

回退功能**一直存在但一直失败**。三处真 bug：

| # | 现象 | 根因 | 修法 |
|---|---|---|---|
| R1 | 回退任何旧版本都返回「版本不存在」 | `TagSet` 有三个**必填**字段（`genres`/`external_ids`/`extras`），serde 对缺失字段**不会**用 `Default`。字段增删（M19）后，旧快照全部反序列化失败 | `TagSet` 加 `#[serde(default)]` |
| R2 | 修完 R1 后变成「回读校验失败：期望 `Unknown("ACOUSTID_FINGERPRINT")` 实际 `acoustid`」 | 回退的补丁把 `extras` 也算进变更。`extras` 是派生数据（指纹/编码器/格式特有项），键名形状在快照与读回之间不一致 | 回退补丁**排除 `extras`**（只回退用户字段） |
| R3 | 回退不恢复歌词 | `patch_between` 漏了 `lyrics` | 补上 |

另修：错误消息把「找不到版本」与「快照无法解析」混为一谈（都报「版本不存在」），已分开。

实测通过（容器 E2E）：
```
写入 title=ZZZ_回退测试_999 → 版本 521
回退到版本 520 → outcome=written, fields=6, 版本 522
回退后 title = "回退测试标题XYZ" ✅
```

## Key decisions

| 决策 | 理由 |
|---|---|
| 回退 = 「再写一个新版本」，**不是删除历史** | I8 不变量：版本链只追加；删历史的实现会让审计断链。实现上走 `apply_patch`（复用既有写入与版本逻辑），不是另写一套 |
| 回退要**同时**写文件和数据库 | 只改数据库是最危险的半成品：界面显示回去了，文件没变，下次扫描又覆盖 |
| 回退是一次**普通写入**，走 `apply_patch` | 这样它自动受 `write-guard` 保护（自动流程不能回退掉用户的改动），也自动留版本与审计 |
| 回退前显示「将被改动 N 个字段」的预览 | 回退是破坏性动作，用户要先看到差异（复用现有 diff 组件） |
| 回退只覆盖**用户字段**，不动 `extras` | `extras` 是派生数据；写回去会造出无意义标签项，并让回读校验必然失败（R2） |
| 字段来源展示用 `repo::blame` 已有数据 | 不新增存储 |
| 回退不做 dry-run 开关 | 回退本身可以预览（差异列表），再给开关是重复 |

## Acceptance

- **回退真的改文件**：写 v1 → 改成 v2 → 回退到 v1 → 音频文件的标签**确实**回到 v1
  （用 `mt_tagger::read_file` 读回文件断言，不只是查数据库）。
  **已实测通过**（容器 E2E：写 → 回退 → title 复原、版本链 +1）。
- **回退记新版本**：回退后版本链多一条（`count_versions` +1），该版本的 `tags_json` 等于 v1 的内容。
- **回退留痕**：`commit_log` 里有 `reason = "revert"` 的记录；审计日志里能查到谁在什么时候回退了。
  （现状：`apply_patch` 一律写 `reason="api-patch"`，回退与普通编辑在审计里**不可区分**——待修）
- **回退不受业务锁阻挡**：给曲目加业务锁 → 手动回退**照常执行**。
  统一语义：**业务锁挡的是自动流程，不挡用户自己的动作**（改字段与回退一样）。
- **旧版本可回退**：M19 之前写的快照也能回退（靠 `TagSet` 的 `#[serde(default)]`）。
  这与 `write-guard` 的「手动编辑绕过业务锁」是同一条语义，不各说各话。
- **回退受分级约束但不被分级阻止**：手动回退是 `ConfirmSource::User`，不受 `automation_level` 影响。
- **界面可用**：曲目页能列出历史版本（时间 + 变更摘要），点「恢复到这次」有差异预览，确认后生效。
- **来源可查**：曲目页能看到「标题来自 MusicBrainz（置信度 0.95，2026-11-23 写入）」这类信息。
- **不回归**：workspace 测试全绿；clippy 干净；桌面回归 23/23。

## Designs

界面位置：曲目页（`web/src/features/track/`）已有的版本区；沿用既有设计语言。

## Out of Scope (Deferred)

- 批量回退 / 整库回退
- 回退侧车文件（nfo / cover / lrc）
- 回退预览的逐字段 diff 着色（先给字段列表）
- 版本树（分支/合并）——I8 只要线性链

## Open Questions

- 无（语义已与 `write-guard` 对齐：业务锁挡自动流程，不挡用户自己的动作）。

- 置信度从哪取？`scrape_proposal` payload 里带置信度，回退时不需要——回退用历史快照的完整
  `TagSet`，无需置信度。

## 审计可区分（2026-11-25）

之前**所有**写入在审计里长得一样：`commit_log.reason` 硬编码 `"api-patch"`，
`decision_json` 只有级别/置信度/来源。用户回退一版之后，历史里看不出那条是回退来的。

### 做法

`patches::apply_patch_with_origin(conn, data_dir, music_dir, req, origin)`：
多一个 `origin: Option<&str>`，落到两个地方——

| 落到哪 | 内容 |
|---|---|
| `commit_log.reason` | `origin`，不传则沿用 `api-patch`（老行为不变） |
| `tag_version.decision_json.origin` | 同值，随版本一起可查 |

`apply_patch` 保留原签名、内部转调（`origin = None`），所以**20 处既有调用与测试一个字没改**。

### 五个来源

| origin | 谁写的 |
|---|---|
| `None` | 界面上手工改（历史里没有来源徽标） |
| `revert:<版本 id>` | 回退 |
| `batch` | 批量文本动作 |
| `name-to-tag` | 按文件名补空字段 |
| `scrape` | 刮削写回 |

界面（`/history`）在「人工写入 / 自动写入 Lx」徽标旁多一个来源徽标，
回退显示成「回退自 V-42」。

### 验证

- 单测 2 条：`origin_is_recorded_for_revert`（reason 与 decision 都带 `revert:42`）、
  `manual_edit_keeps_default_reason`（不传 origin 时 reason 仍是 `api-patch`、decision.origin 为 null）
- 端到端 4 项：回退后 `decision.origin = revert:6`、历史页显示「回退自 V-6」；
  批量动作 → `batch`；文件名补全 → `name-to-tag`；实际观察到的序列 `["name-to-tag", null, "batch", "revert:6"]`

## 判定规则