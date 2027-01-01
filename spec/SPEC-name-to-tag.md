# SPEC-name-to-tag · 文件名 → 标签

## Objective

让「文件名本身就带着信息」的曲库能被正确打标——这是最常见的真实场景：
`Artist - Title.flac`、`01 Track.mp3`、`Album/03 Song.m4a`。

现状：`mt-tagger` 有读标签，但**没有**从文件名/路径推标签的能力；
扫描时若文件没标签就是「空的」，只能靠联网刮削——而很多自建曲库
（尤其是本地音乐、现场录音）根本不上网。

## Scope

包含：
- **解析规则**：从文件名与相对路径抽取字段
  - `"Artist - Title"` → artist / title
  - `"01 - Title"` 或 `"01 Title"` → track_no / title
  - `"Artist - Album - Title"`（三段式）→ artist / album / title
  - 目录名当专辑：`Album/01 Title.flac` → album / track_no / title
- **来源标记**：文件名推出的值，来源是 `filename`（与联网来源区分，置信度低）
- **入库**：写进 `tag` 表与 `field_source`（来源标 `filename`），**不直接写文件**
- **与刮削的关系**：文件名推出的值优先级低，联网源能覆盖它（进复核队列）
- **界面**：批量「按文件名解析」→ 预览哪些字段被推出来 → 采纳

不包含：
- 智能识别（不猜「这歌叫什么」——那是刮削的事）
- 复杂命名约定（每个库自定义正则模板）——**先内置几种常见格式**
- 自动写文件（先只入库，让用户在复核里确认）

## Depends on

- `mt-tagger`：读标签
- `mt-db`：`tag` / `field_source` 表
- `write-guard`（已完成）：写入走同一闸门

## Key decisions

| 决定 | 理由 |
|---|---|
| 文件名推出的值**置信度低**（0.5） | 它是猜测，不是事实。联网源（0.8+）应该能覆盖它 |
| 解析**只生成建议**；用户点了采纳才写 | 文件名解析会出错，所以解析本身不落盘。采纳时仍走 `apply_patch`（唯一的写入路径，I10），因此一样有版本记录、一样受字段锁约束——「只入库不写文件」会制造库与文件的偏差，下次扫描又覆盖回去 |
| 内置常见格式，不做自定义正则（先） | 自定义正则 = 用户要学语法 = 门槛高。先把 80% 的情况覆盖掉 |
| 目录名当专辑**只在**父目录不是艺术家名时用 | `Artist/Album/01.flac` 和 `Album/01.flac` 都要支持，但目录名的含义得看层级 |
| 采纳时**默认只补空字段** | 文件名是低可信来源（0.5），覆盖用户已有的值是倒退。确实要覆盖时显式传 `overwrite` |
| 保留原始信息 | 解析出的 `raw` 存进 extras，不丢（符合「原始信息必须存在」） |

## Acceptance

- `Echowave - 划破长夜.flac` → artist=Echowave, title=划破长夜
- `Album/01 Song.flac` → album=Album, track_no=1, title=Song
- `A - B - C.mp3` → artist=A, album=B, title=C
- 解析结果出现在曲库「缺失标签」筛选里，来源标 `filename`
- 联网刮削给出同名标题时，进复核队列而不是直接覆盖（低置信度不覆盖高置信度）
- 原始文件名保留在 extras

## Designs

- 核心：`mt-core::parse_filename(rel_path) -> ParsedName { artist, album, title, track_no, raw }`
- API：`POST /api/name-to-tag/preview`（给一批 track_id → 预览推出的字段）
  与 `POST /api/name-to-tag/apply`（采纳）
- 界面：曲库多选 → 「按文件名解析」→ 预览表 → 采纳

## 实现状态（2026-11-24）

已实现 V1：

- 解析核心 `mt_core::nametag::parse(rel_path) -> ParsedName`
  （artist/album/title/track_no/rule/raw），置信度常量 `CONFIDENCE = 0.5`
- 支持的形态：`Artist - Title`、`01 Title` / `01 - Title` / `[03] Title`、
  `Artist - Album - Title`（四段以上把多余部分并回标题）、
  `Album/01 Title`、`Artist/Album/01 Title`
- 音轨号只在「数字后紧跟分隔符」时剥离，`1984.mp3` 不会被吃掉
- API：`POST /api/name-to-tag/preview`（只算不给）、
  `POST /api/name-to-tag/apply`（默认只补空字段，`overwrite` 可选）
- 界面：曲库多选 → 批量条「按文件名补全」→ 确认框写明「只补空字段、不覆盖」

未做：自定义命名模板（内置格式先覆盖常见情况）、按目录批量预览的独立页面。

验证：mt-core 单测 9 条（各形态、年份不被误判、原始文件名保留、畸形输入不 panic）；
端到端（清空 artist → 预览列为可补 → 采纳后补回 → 再预览无可补）；界面 3/3。
