# 02 · 数据层：库、索引、版本与多库

> 本文包含 §5 / §21 / §24：SQLite schema、增量扫描、git 式版本模型、多库机制。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 5. 本地库与索引

### 5.1 Schema

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous  = NORMAL;
PRAGMA foreign_keys = ON;

-- 库（§24）：一个逻辑集合，拥有独立策略；可包含 1..N 个根目录
CREATE TABLE library (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,
  policy_json TEXT NOT NULL,          -- §19.5 的策略快照
  status      TEXT NOT NULL,          -- active | offline | readonly
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL
);

-- 根目录：一个库可以有多个挂载点（本地 + NAS + 移动盘）
CREATE TABLE library_root (
  id           INTEGER PRIMARY KEY,
  library_id   INTEGER NOT NULL REFERENCES library(id) ON DELETE CASCADE,
  path         TEXT NOT NULL UNIQUE,  -- 原样绝对路径
  path_key     TEXT NOT NULL UNIQUE,  -- canonicalize + 平台大小写归一
  volume_id    TEXT,                  -- 卷指纹：卷序列号 / UUID / host:share
  enabled      INTEGER NOT NULL DEFAULT 1,
  scan_mode    TEXT NOT NULL DEFAULT 'watch',  -- watch | poll | manual
  last_scan_at INTEGER,
  last_seen_at INTEGER                -- 最近一次可达时间，用于离线判定
);
CREATE INDEX idx_root_library ON library_root(library_id);

CREATE TABLE track (
  id          INTEGER PRIMARY KEY,
  library_id  INTEGER NOT NULL REFERENCES library(id),
  root_id     INTEGER NOT NULL REFERENCES library_root(id),
  path        TEXT NOT NULL UNIQUE,
  path_key    TEXT NOT NULL,          -- NFC + 平台相应大小写归一
  format      TEXT NOT NULL,
  size        INTEGER NOT NULL,
  mtime_ns    INTEGER NOT NULL,
  duration_ms INTEGER,
  status      TEXT NOT NULL,          -- scanned|matched|conflict|needs_review|write_failed|missing
  enc_hint    TEXT,                   -- 探测出的旧编码，如 "gb18030"
  tags_hash   TEXT,                   -- 当前标签的 blake3，脏检查用（§21.3）
  imported_at INTEGER NOT NULL,       -- 首次入库；支撑"最近导入"视图
  updated_at  INTEGER NOT NULL
);
CREATE INDEX idx_track_path_key ON track(path_key);
CREATE INDEX idx_track_status   ON track(status);
CREATE INDEX idx_track_imported ON track(imported_at DESC);

-- 内容寻址对象库（§21）：相同内容只存一份，封面去重收益最大
CREATE TABLE blob (
  hash  TEXT PRIMARY KEY,             -- blake3(规范化 JSON | 图片字节)
  kind  TEXT NOT NULL,                -- tagset | artwork
  size  INTEGER NOT NULL,
  data  BLOB NOT NULL,                -- zstd 压缩
  refs  INTEGER NOT NULL DEFAULT 0
);

-- 一次操作 = 一个 commit，可跨多个 track（批量刮削 / 整理）
CREATE TABLE commit (
  id             INTEGER PRIMARY KEY,
  parent_id      INTEGER REFERENCES commit(id),
  ts             INTEGER NOT NULL,
  actor          TEXT NOT NULL,       -- user | auto | external
  op             TEXT NOT NULL,       -- scrape|manual|batch|fix_encoding|rename|external
  message        TEXT,
  policy_version INTEGER,
  batch_id       TEXT
);
CREATE INDEX idx_commit_ts ON commit(ts DESC);

CREATE TABLE tag (
  track_id     INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
  title        TEXT,
  artist       TEXT,                  -- 多值用 U+001F 连接，展示时拆分
  album        TEXT,
  album_artist TEXT,
  track_no     INTEGER,
  disc_no      INTEGER,
  year         INTEGER,
  genre        TEXT,
  mb_recording TEXT
);

-- 版本链：只追加，不更新、不删除（见 I8）
CREATE TABLE tag_version (
  id          INTEGER PRIMARY KEY,
  track_id    INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  parent_id   INTEGER REFERENCES tag_version(id),
  commit_id   INTEGER REFERENCES commit(id),
  ts          INTEGER NOT NULL,
  op          TEXT NOT NULL,          -- manual|scrape|batch|fix_encoding|rename|sidecar_import
  source      TEXT,                   -- musicbrainz / discogs / local_nfo / ...
  before_json TEXT NOT NULL,          -- 完整 TagSet
  after_json  TEXT NOT NULL,
  patch_json  TEXT,                   -- 字段级 delta，加速 UI diff（可选，可由 before/after 重算）
  snapshot    TEXT,                   -- 备份文件相对路径；NULL 表示无文件级快照（仅标签级）
  decision_json TEXT,                 -- 决策上下文：分数、信号、策略版本、自动化级别
  undoable    INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX idx_version_track ON tag_version(track_id, ts DESC);
CREATE INDEX idx_version_ts    ON tag_version(ts DESC);

CREATE TABLE op_log (                 -- 撤销/审计依据（与 tag_version 一一对应）
  id         INTEGER PRIMARY KEY,
  ts         INTEGER NOT NULL,
  kind       TEXT NOT NULL,           -- tag|rename|batch|sidecar
  version_id INTEGER REFERENCES tag_version(id),
  payload    TEXT NOT NULL            -- JSON: 反向 patch / 原路径
);

CREATE TABLE job (
  id         INTEGER PRIMARY KEY,
  kind       TEXT NOT NULL,           -- scan | match | write | rename | sidecar
  state      TEXT NOT NULL,           -- queued | running | paused | failed | done | cancelled
  total      INTEGER NOT NULL DEFAULT 0,
  done       INTEGER NOT NULL DEFAULT 0,
  failed     INTEGER NOT NULL DEFAULT 0,
  last_beat  INTEGER,                 -- 心跳，用于"假运行"检测
  error      TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE http_cache (
  key        TEXT PRIMARY KEY,
  body       BLOB NOT NULL,
  etag       TEXT,
  expires_at INTEGER
);

CREATE TABLE sidecar_state (          -- 防止覆盖用户自己写的 nfo
  path        TEXT PRIMARY KEY,       -- 绝对路径
  owner       TEXT,                   -- 写入者标记，如 "music-tagger/0.2"
  content_hash TEXT,                  -- 上次写入内容的哈希，用于判断"是否被外部改过"
  written_at  INTEGER NOT NULL
);

-- 人工复核队列（§19）
CREATE TABLE review_item (
  id          INTEGER PRIMARY KEY,
  track_id    INTEGER REFERENCES track(id) ON DELETE CASCADE,
  album_key   TEXT,                   -- 聚合键：album_artist + album；专辑级问题落在专辑上
  reasons     TEXT NOT NULL,          -- JSON 数组，一个条目可多因
  severity    TEXT NOT NULL,          -- p0|p1|p2|p3|p4
  priority    REAL NOT NULL,          -- 期望损失（见 §19.6）
  decision    TEXT,                   -- 当时的自动化级别与分数（JSON）
  suggestion  TEXT,                   -- apply|skip|retry_source|ignore_rule
  status      TEXT NOT NULL DEFAULT 'open',  -- open|accepted|rejected|skipped|muted
  resolved_by TEXT,                   -- user|rule|auto
  created_at  INTEGER NOT NULL,
  resolved_at INTEGER
);
CREATE INDEX idx_review_open ON review_item(status, priority DESC);
CREATE INDEX idx_review_album ON review_item(album_key, status);

-- 自动化精度账本（抽检与熔断的依据）
CREATE TABLE precision_stat (
  id          INTEGER PRIMARY KEY,
  ts          INTEGER NOT NULL,
  library     TEXT NOT NULL,
  source      TEXT,                   -- 抽样分层维度
  level       TEXT NOT NULL,          -- l1|l2|l3
  sampled     INTEGER NOT NULL,
  errors      INTEGER NOT NULL,
  lower_bound REAL NOT NULL           -- Wilson 下界，熔断看这个而不是原始比例
);
CREATE INDEX idx_precision_ts ON precision_stat(library, ts DESC);

-- 业务锁（§20）。scope 越具体优先级越高；子级只能加锁，不能解父级的锁
CREATE TABLE lock (
  id         INTEGER PRIMARY KEY,
  scope      TEXT NOT NULL,           -- library|dir|album|track|field
  target     TEXT NOT NULL,           -- 库根路径 / 目录 / album_key / track:id / "track:12#artist"
  kind       TEXT NOT NULL,           -- readonly|nomove|nooverwrite|nosidecar
  reason     TEXT,
  created_at INTEGER NOT NULL,
  expires_at INTEGER                  -- NULL = 永久；TTL 用于"今晚别动"
);
CREATE UNIQUE INDEX idx_lock_target ON lock(scope, target, kind);
CREATE INDEX idx_lock_scope ON lock(scope);
```

**保留策略（默认值，可在设置里改）**

| 项 | 默认 | 说明 |
|---|---|---|
| 每首保留版本数 | 20 | 超出后删最旧的**备份文件**，但保留版本记录与 before/after JSON（JSON 很便宜） |
| 版本记录总量上限 | 50 万条 | 超出后按时间压缩最旧的、`op = sidecar_import` 的记录 |
| 文件级快照 | < 8MB 的文件保留最近 5 份；≥ 8MB 只留标签快照 | 避免备份目录膨胀 |

### 5.2 增量扫描

1. `jwalk` 并行遍历，跳过 `.mt-backup/`、`.git/`、隐藏目录、以及用户配置的排除规则。
2. 对每个音频文件：`(path, size, mtime_ns)` 与索引比对，未变则跳过（**不读标签**，这是 5 万首能在秒级完成的关键）。
3. 变化的文件进 rayon 池读标签，批量 500 条一个事务写库。
4. 新文件插入时写 `imported_at = now()`；已存在的文件**不更新** `imported_at`（它表示"首次进入这个库"）。
5. 扫描结束后对比集合差：索引里有、磁盘上没有 → 标记 `Missing`（不立即删，用户可能只是拔了移动硬盘）。

**性能预算**：5 万首、SSD、8 线程，冷扫描 ≤ 90s；热扫描（无变化）≤ 5s。

### 5.3 搜索

**决策：不做 SQLite FTS5，改用内存索引 + 模糊匹配。**

理由：5 万首的标题/艺术家/专辑字符串总量约 2–3MB，常驻内存完全可接受；`nucleo` 这类模糊匹配器能在 10ms 内完成全量过滤，且天然支持中文子串（"云舟" 命中 "顾云舟"）、拼音首字母（可选）、错字容错。FTS5 的分词器对 CJK 都不理想（`trigram` 要求 ≥3 字符，`unicode61` 不切中文词）。

实现：`LibraryIndex { tracks: Vec<TrackRow>, haystack: Vec<SharedString> }`，搜索时对 haystack 做 `nucleo::Pattern::parse` + `match_list`，结果按得分排序返回 `Vec<usize>`。曲库 > 50 万首时再引入 FTS5 作为降级路径。

### 5.4 路径处理

- 统一 `PathBuf`，绝不字符串拼接。
- 归一化键：Unicode NFC（macOS 返回 NFD）+ 平台大小写策略（Windows/macOS 不敏感 → 转小写；Linux 保留）。
- Windows 长路径：路径长度 > 240 时使用 `\\?\` 前缀（`dunce` crate 可做规范化）。
- 网络盘 / 移动硬盘：启用"离线库"状态，扫描失败不阻塞 UI。

---

## 21. 版本模型：向 git 借三件东西

> 结论：**不重建一个 git，只借它的三个机制**——内容寻址、提交分组、脏检查。
> 版本历史的价值不在"能回退"，而在"能解释现在为什么是这样"。

### 21.1 借什么，不借什么

| git 概念 | 借 | 在本项目里的形态 |
|---|---|---|
| blob（内容寻址） | ✅ | `TagSet` 与封面按 blake3 存 blob，相同内容只存一份 |
| commit（跨文件原子提交） | ✅ | 一次批量操作 = 一个 commit，含 N 个 `tag_version` 条目 |
| parent / DAG | ✅（线性） | 每条 track 一条链；commit 可跨 track，但不分叉 |
| 工作树 vs 索引（`status`） | ✅ | 音频文件是工作树，DB 是对象库；**脏检查**是核心 |
| blame（逐行溯源） | ✅ | 逐**字段**溯源：这个 artist 是谁、何时、以多少置信度写的 |
| reflog | ✅ | `op_log` 保留 90 天，即使"回退的回退"也能找回 |
| tag（标记） | ✅ | "已验证"书签，标记某专辑已人工确认，自动化不再碰 |
| 分支 / 合并 | ❌ | 单用户线性历史，没有并发分叉的语义 |
| rebase / reset --hard | ❌ | 禁止改写历史（对应 §4 的 I8） |
| SHA-1 | ❌ | 用 blake3，更快且无碰撞顾虑 |

### 21.2 对象模型

```
commit (id, parent, ts, actor, op, message, policy_version, batch_id)
  └─ tag_version (track_id, before_hash → blob, after_hash → blob, decision_json)
       └─ blob (hash, kind=tagset|artwork, size, zstd(data), refs)
```

§4 里的 `TagVersion` 保留，但语义收敛为「commit 下的一个文件条目」：`before/after` 不再内联 JSON，而是指向 blob 的哈希。

**为什么值得引入 blob**：

1. **去重**：5 万首 × 20 版里，绝大多数版本只差一两个字段，完整 JSON 高度重复；内容寻址后相同状态只存一次。封面更明显——一张专辑 12 首都嵌同一张图。
2. **快速判等**：写前比较 `track.tags_hash`，相同则**直接跳过写盘**——这一条能砍掉 30–50% 的无谓 IO 与文件重写，也避免产生"什么都没变"的垃圾版本。
3. **完整性**：哈希可校验 DB 是否损坏；`before/after` 对不上能立刻发现。
4. **blame 的索引**：字段级溯源本质是"沿链找最后一次改这个字段的 commit"。

**GC**：`refs = 0` 且超过 90 天的 blob 定期清理；`tag_version` 记录本身不删（见 I8）。

### 21.3 脏检查：文件是唯一真源

这是最容易做错的地方：**DB 不是真相，音频文件才是**。用户随时会用 Mp3tag / foobar / 手机 App 改文件，如果历史只记录"本工具的操作"，那它从第二次外部修改起就是假的。

所以每次扫描都要做一次 `git status` 等价物：

```
mtime/size 与索引一致           → clean，跳过（不读标签，5 万首才能秒级）
mtime 变了                      → 读标签 → 算 tags_hash
  hash == track.tags_hash       → clean（只是 touch 过）
  hash != track.tags_hash       → dirty：生成 commit(actor = external)
                                   message: "外部修改（非本工具）"
                                   历史里可见，可回退掉这次外部改动
```

效果：历史里会出现这样一条，而不是一段空白——

```
2026-11-21 14:02  auto      ● 刮削 MusicBrainz        3 fields
2026-11-20 09:11  external  ● 外部修改（Mp3tag）        2 fields   [回退]
2026-11-19 22:40  user      ● 手动编辑                 1 field
```

**边界**：外部修改只能知道"变了"，无法知道"谁改的"、也无法拿到对方的意图；`actor = external` 如实记录即可，不臆测。

### 21.4 diff 的三层呈现

不要用文本行 diff（`- artist: 顾云舟` / `+ artist: 顧雲舟` 看起来对，但字段语义丢失了）。做**结构化 diff**：

| 层 | 呈现 |
|---|---|
| 字段 | 并排两列，`changed / added / removed / unchanged` 四态，值级高亮 |
| 多值字段 | 集合 diff：`artist: [顾云舟] → [顾云舟, 方远山]`，标出新增项 |
| 图片 | 缩略图并排 + 尺寸/大小/哈希；哈希相同显示"未变化" |
| 批量 commit | `238 files changed · 1,204 fields · +87 / -12`（用字段数计，不用行数） |

支持**任意两个版本比较**（`A..B`），不只是相邻版本——用户经常要问"和我最初导入时相比变了什么"。

### 21.5 blame：这个字段是谁写的

每个字段可回答三个问题：**谁写的、什么时候、多可信**。

```
artist        顾云舟        ← 2026-11-20 09:11 刮削 MusicBrainz (0.993)
album         旧时光        ← 2026-11-19 22:40 手动编辑
genre         华语流行      ← 2026-10-02 08:00 刮削 网易云 (0.71)  ⚠ 低置信
```

实现二选一：

- **按需回溯**：链长 ≤ 20，逐版本比对该字段，取最后一次变化；单次查询 < 1ms。
- **缓存表** `field_provenance(track_id, field, commit_id, source, confidence)`：写入时更新，查询 O(1)，代价是写入多一次 upsert。

建议先做按需回溯（实现简单），有性能问题再加缓存。

**用途**：排查"为什么这首歌的流派是空的"、判断某字段要不要信、以及生成"低置信字段清单"直接喂给复核队列。

### 21.6 与交互的映射

| 用户动作 | git 类比 | 实现 |
|---|---|---|
| 勾选字段 | `git add -p` | 暂存区 = `ConfirmedPatch.deltas[].selected` |
| 应用 | `git commit` | 生成 commit + N 个 tag_version |
| 提交信息 | commit message | 自动生成（"批量刮削 MusicBrainz · 238 files"），可加备注 |
| 历史时间线 | `git log --graph` | 按 commit 分组的单线视图 |
| 回退某次 | `git revert` | 生成新 commit，反向 patch |
| 恢复误操作 | `git reflog` | `op_log` 保留 90 天 |
| 标记已验证 | `git tag` | 书签 + `readonly` 锁（§20） |

**关键**：回退是 `revert` 语义（产生新提交），不是 `reset`（抹掉历史）。用户点"回退"后，历史变成：

```
14:05  user  ● 回退到 2026-11-19 22:40 的状态
14:02  auto  ● 刮削 MusicBrainz
```

这样"回退"本身也是可审计、可再回退的。

### 21.7 容量与性能

| 项 | 估算 |
|---|---|
| 5 万首 × 20 版 | 100 万 `tag_version` |
| 去重后唯一 blob | 约 20–30 万（保守） |
| 单 blob（zstd） | 0.3–0.8 KB |
| 总占用 | **100–250 MB**，远低于内联 JSON 的 1–2 GB |
| 历史列表查询 | 按 `track_id` 走索引，< 5ms |
| 任意版本 diff | O(字段数) ≈ 微秒级 |
| blame | 链长 ≤ 20，按需回溯 < 1ms/字段 |

### 21.8 明确不做

- **分支 / 合并**：没有"两条历史需要汇合"的场景，引入只会增加理解成本。
- **历史改写**：`reset --hard` 式操作一律不提供，只提供 revert。
- **跨设备同步**：v1 不做；未来若做，blob 哈希天然适合做增量同步的锚点。
- **完整 git 兼容**：不导出 `.git`，也不解析 git 仓库；只在概念上对齐。

---

## 24. 多库机制

> 用户的真实情况：主库在本地 SSD、古典乐在 NAS、还有一块装着老歌的移动硬盘。
> 他们既要"一起搜"，又要"各管各的策略"，还要"拔了盘别把我的索引删了"。

### 24.1 三级模型

```
库 Library（用户心智单位：主库 / 古典 / 老歌备份）
 └─ 根 Root（物理挂载点：C:\Music、D:\Music、\\nas\music）
     └─ 曲目 Track（属于某个根，进而属于某个库）
```

- **库**承载策略（§19.5 的自动化等级、命名模板、源偏好）与状态。
- **根**承载物理位置、扫描方式、卷指纹。
- **曲目**只认 `root_id`，`library_id` 冗余存一份以加速过滤（写入时同步，校验时对账）。

### 24.2 为什么是单 DB，不是一库一 DB

| 维度 | 单 DB + `library_id` | 一库一 DB |
|---|---|---|
| 跨库搜索 / 去重 | 一条 SQL | 需要联邦层 |
| 迁移升级 | 一次 | N 次，版本可能不一致 |
| 备份 | 一个文件 | N 个文件 + 一致性 |
| 内存索引 | 按库分片加载 | 天然隔离 |
| 故障半径 | **全部库** | 单库 |

选单 DB。故障半径的风险用三件事兜：WAL、启动时 `PRAGMA integrity_check`（可异步）、DB 备份轮转 7 份。
"一库一 DB"的隔离收益，实际用"导出库"就能覆盖大半——用户要的是"能把库搬走"，不是"库之间互不影响"。

### 24.3 约束与校验（加库时就拦住）

| 规则 | 原因 |
|---|---|
| `path_key` 全局唯一 | 同一物理文件属于两个库会让版本链分叉 |
| 新根不得是已有根的父/子目录 | 嵌套会导致重复扫描、移动越界、去重误判 |
| 符号链接 / junction 先解析再判重 | 否则同一目录能挂两次 |
| 路径先 `canonicalize` 再比较 | macOS NFD、Windows 大小写、`..` 都会造成"看起来不同其实相同" |
| 根必须是绝对路径且存在 | 对应 §9.3 的路径白名单 |

**嵌套冲突的处理**：直接拒绝，并给出建议——"`D:\Music\Live` 已在库 B 中，建议把 `D:\Music` 加入库 B，而不是新建库"。

**修改根路径（换盘符 / 目录搬迁）**：`POST /api/libraries/{id}/roots/update`
只把新路径与**其它**已注册根比较（排除正在被替换的那一行），所以旧根自身
不会把合法搬迁误伤成「嵌套 / 重复」：

| 输入 | 结果 |
|---|---|
| 换盘符、平级搬迁、迁到旧根自身的子目录或父目录 | 允许（曲目记录保留，改完自动重扫） |
| 只改大小写、斜杠方向或尾部 `\`（归一化后与旧根相同） | 允许，落库为输入的新写法 |
| 与同库或其它库的其它根相同 / 互为父子目录 | 409；`message` 点名撞了哪个库的哪个根并给出改选建议 |
| 路径为空 | 400；`message` 提示填写根目录路径 |

路径比较保留盘符与 UNC 服务器/共享名前缀（`X:\music` 与 `Y:\music` 不是同一个根，
`\\nas\share1\music` 与 `\\nas\share2\music` 也不是）。添加根（`POST .../roots`）
同样按「所有已注册根（含其它库）」做嵌套/重复校验。

### 24.4 离线与移动盘

这是多库最容易做烂的地方。三个机制：

**1. 可达性探测**：扫描前 `stat` 根目录；只读介质跳过写探针。

**2. 卷指纹（`volume_id`）**：解决"移动硬盘换了盘符/挂载点"。

| 平台 | 来源 |
|---|---|
| Windows | 卷序列号（`GetVolumeInformationW`） |
| macOS | 卷 UUID（`diskutil` / `getattrlist`） |
| Linux | `blkid` 的 fs UUID，或 `statfs` 的 fsid |
| 网络盘 | `host:share` 字符串 |

挂载点变了但 `volume_id` 匹配 → 弹一次："检测到「老歌备份」挂载点从 `E:\` 变为 `F:\`，是否更新？"更新后所有 `path_key` 批量重写，历史与统计不受影响。

**3. 离线降级**：根不可达 → 该库 `status = offline`，曲目标 `Missing`，**不删索引**；界面显示离线横幅，自动重试按 5 分钟退避、最多 12 次，之后只能手动。

索引在离线后保留 **30 天**，超时才清理（可配置）。

### 24.5 跨库操作

| 操作 | 行为 |
|---|---|
| **搜索** | 默认当前库；切"全部库"时合并结果，每条带库徽章 |
| **批量写入/整理** | 默认只作用于当前库；"多库批量"必须显式勾选目标库 |
| **移动曲目到另一个库** | 移动文件 + 更新 `library_id/root_id` + `commit(op=relocate)`；**目标库策略立即生效** |
| **跨库去重** | 只报告（同 recording 出现在两个库），删除必须显式确认并进回收区 |
| **跨库统计** | 首页按库分段展示，不混在一起算 |

**禁止**"作用于所有库"的默认值——一次误操作横扫三个库，是这类工具最典型的事故。

### 24.6 策略与锁的作用域

- `policy` 挂在库上；`scan_mode`（watch/poll/manual）可被根覆盖。
- 锁（§20）`scope = library` 时作用于该库所有根。
- **新库默认 L0（演练）**：首跑只出报告，用户确认后才按库策略解锁 L1/L2。

### 24.7 UI

```
┌ [◉ 主库 ▾]  [⟳ 扫描]  …                         ← 库切换器 + 状态点
│   ● 主库      12,480 首   在线
│   ● 古典      3,120 首    在线
│   ○ 老歌备份  8,900 首    离线（F: 未挂载）
└
```

- 状态点：绿=在线、灰=离线、锁=只读。
- 离线库的曲目仍可浏览、搜索、看历史，但不能写入（按钮置灰 + 说明原因）。
- 拖入文件夹时询问："加入现有库 / 新建库？"
- 设置 → 库管理：添加根、改扫描方式、重扫、导出、移除。

### 24.8 性能与容量

| 项 | 值 |
|---|---|
| 单库建议上限 | 50 万首 |
| 全部库建议上限 | 100 万首（超出提示拆分） |
| 内存索引 | 每 10 万首约 6–8 MB；启动只加载 `active` 库 |
| 扫描并发 | 不同库可并行；**同一库内单写** |
| 全库搜索 | 各库索引分别匹配后归并，尾部截断到 200 条 |

### 24.9 备份、迁移与删除

- **导出库**：JSON（名字、根、策略、统计），不含版本历史——历史跟 DB 走，体积太大。
- **导入库**：按当前机器重新解析根路径，`volume_id` 不匹配则提示手动指定。
- **删除库**：默认只删索引与历史；**文件不动**；需输入库名确认。
- **DB 备份**：单文件 + 轮转 7 份；迁移前自动备份（§15）。

### 24.10 边界情况

| 场景 | 行为 |
|---|---|
| 两个库指向同一路径 | 拒绝，提示已有归属 |
| 库内根互相嵌套 | 拒绝，建议合并 |
| 修改根路径（换盘符 / 目录搬迁） | 只与其它已注册根比对；旧根本身不参与嵌套/判重；冲突时 409 带原因与建议 |
| 根目录被删除 | 转 `offline`，索引保留 30 天 |
| 云盘占位文件（OneDrive/iCloud） | 默认跳过并在报告里单列，避免触发全量下载 |
| 只读介质（光盘、只读挂载） | 库设 `readonly`，禁止写入与移动 |
| 同一卷上大小写不同的路径 | 平台大小写不敏感时 `path_key` 归一后判重（Windows SMB 挂载大小写敏感 NAS 时，同目录枚举出、按读句柄确认为不同文件的多份大小写同名文件各自保留：字典序最大的用归一后的键，其余用保留大小写的键，避免撞 `UNIQUE(library_id, path_key)` 丢行） |
| 移动盘换盘符 | `volume_id` 匹配，提示更新路径 |
| 根下出现另一个库的符号链接 | 扫描时跳过，避免曲目串库 |

### 24.11 不做的

- **多用户 / 共享库**：v1 单用户；锁是防手滑，不是权限。
- **跨设备同步**：v1 不做；未来可用 blob 哈希（§21）做增量。
- **同一录音多副本的抽象**：不同库里的副本各自独立记录，跨库只报告重复，不做"合并实体"。

---
