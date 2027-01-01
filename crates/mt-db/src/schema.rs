//! SQLite schema 与顺序迁移。
//!
//! 规则（§5.1）：
//! - 只追加：改表必须写新的迁移，绝不改动已发布的迁移 SQL。
//! - `user_version` 是迁移指针；`LATEST` 为当前 schema 版本。
//! - 迁移在事务内执行；失败回滚且旧库完好。

use rusqlite::Connection;

pub const LATEST: i32 = 29;

fn migrations() -> Vec<&'static str> {
    vec![
        M1_INIT,
        M2_SEARCH,
        M3_DURATION,
        M4_DELETE_NONOTIFY,
        M5_TAG_IDS,
        M6_FINGERPRINT,
        M7_ACOUSTID_CACHE,
        M8_FP_COMPRESSED,
        M9_SCRAPE_PROPOSAL,
        M10_TRACK_FTS,
        M11_FTS_TRIGGER_FIX,
        M12_SCAN_HOT_INDEX,
        M13_COUNTS_INDEX,
        M14_PROPOSAL_RETRY,
        M15_TRACK_COVER,
        M16_COVER_EMBEDDED,
        M17_JOB_MESSAGE,
        M18_FP_RETRY,
        M19_RICH_FIELDS,
        M20_WATCH_EVENT,
        M21_AUDIT_SAMPLE,
        M22_DECISION_JSON,
        M23_ACCEPT_DB_ONLY,
        M24_LOCK_UNIQUE_EFFECT,
        M25_FP_MISS_RETRY,
        M26_REVIEW_RISK,
        M27_RISK_AMBIGUOUS,
        M28_RISK_FIELD_CRITICALITY,
        M29_FTS_ROWID,
    ]
}

/// 复核队列的全局风险序（#343 选项 C）。
///
/// 旧实现按 `score DESC` 取前 `queue_max` 行、再在 Rust 里排序，只能得到
/// **窗口内**风险序；`review.queue_max` 之外的更高风险项永远进不了第一页
/// （#11 AC1 未满足）。这里把风险落成列 + 索引，查询直接 `ORDER BY risk`，
/// 分页才能对全表生效。
///
/// 风险的**唯一公式**仍在 Rust（`matcher::review_risk`）：这里不复制公式。
/// `score` / `payload` 一变，触发器就把 `risk` 置空，队列读取前用同一公式
/// 回填（只处理 pending 且有建议的行）。这样写入方不需要各自记得算风险，
/// 也不会出现 SQL 与 Rust 两份口径。
const M26_REVIEW_RISK: &str = r#"
ALTER TABLE scrape_proposal ADD COLUMN risk REAL;
CREATE INDEX IF NOT EXISTS idx_scrape_proposal_pending_risk
  ON scrape_proposal(status, risk DESC);
CREATE TRIGGER IF NOT EXISTS scrape_proposal_risk_invalidate
AFTER UPDATE OF score, payload ON scrape_proposal
FOR EACH ROW
WHEN NEW.score IS NOT OLD.score OR NEW.payload IS NOT OLD.payload
BEGIN
  UPDATE scrape_proposal SET risk = NULL WHERE track_id = OLD.track_id;
END;
"#;

/// 风险分开始把 payload 的 `ambiguous` 算进去（#839）。
///
/// M26 落的 `risk` 列里，历史行是按 `ambiguous = false` 算出来的：那一项在两条
/// 生产路径上都被写死，于是「两个候选都像」的条目从来没拿到它该有的 +0.15。
/// 公式改对之后，旧值不失效就会一直按旧口径排序，用户看不到任何变化。
///
/// 只清「待确认且 payload 明确 `ambiguous=true`」的行：其余行的风险值与新公式
/// 一致，没必要重算；清空的由 `ensure_review_risk` 按 Rust 那一份唯一公式回填。
const M27_RISK_AMBIGUOUS: &str = r#"
UPDATE scrape_proposal SET risk = NULL
WHERE status = 'pending'
  AND json_valid(payload)
  AND json_extract(payload, '$.ambiguous') = 1;
"#;

/// 风险分开始看「改的是哪个字段」（#841 / #1 §9 字段关键度）。
///
/// M26 落的 `risk` 列里，历史行是按「不看字段」的旧公式算的：改 artist 与改 year
/// 拿到同样的风险分，队列按风险排序时分不出轻重。公式改对之后旧值不失效，
/// 用户就永远看不到排序变化 —— 所以把**待确认且带建议**的行全部置空重算。
///
/// 只清 `pending` 且 `proposals` 非空的行：`applied` / `dismissed` 不在队列里，
/// 清了也不会被 `ensure_review_risk` 回填；没有建议的行它同样不回填。
/// 公式本身仍然只有 Rust 一份（`matcher::review_risk`），这里不复制。
const M28_RISK_FIELD_CRITICALITY: &str = r#"
UPDATE scrape_proposal SET risk = NULL
WHERE status = 'pending'
  AND json_valid(payload)
  AND coalesce(json_array_length(payload, '$.proposals'), 0) > 0;
"#;

/// fingerprint_miss 的 noop 只允许重排一次，与 retry_count（失败退避）分开记。
const M25_FP_MISS_RETRY: &str = r#"
CREATE TABLE IF NOT EXISTS scrape_proposal (track_id INTEGER PRIMARY KEY);
ALTER TABLE scrape_proposal ADD COLUMN fp_miss_retried INTEGER NOT NULL DEFAULT 0;
"#;

/// 全文索引按 `rowid = track_id` 建，触发器用 rowid 定位。
///
/// M10 的触发器写的是 `DELETE FROM track_fts WHERE track_id = new.track_id`：
/// `track_id` 是 UNINDEXED 列，这个 DELETE 每次都全表扫 7 万行 FTS（实测每首
/// ~1.6 ms，7 万首的首次扫描仅此一项就要 110 s+）。改成 rowid 后删除/插入
/// 都是 O(1)。列与内容不变（title/artist/album/rel_path/track_id），MATCH
/// 查询口径不变，只是 rowid 固定为 track.id。
const M29_FTS_ROWID: &str = r#"
DROP TRIGGER IF EXISTS trg_tag_fts_ai;
DROP TRIGGER IF EXISTS trg_tag_fts_au;
DROP TRIGGER IF EXISTS trg_tag_fts_ad;
DROP TRIGGER IF EXISTS trg_track_fts_ai;
DROP TRIGGER IF EXISTS trg_track_fts_ad;
DROP TABLE IF EXISTS track_fts;
CREATE VIRTUAL TABLE track_fts USING fts5(
  title, artist, album, rel_path,
  track_id UNINDEXED,
  tokenize = 'trigram'
);
INSERT INTO track_fts (rowid, title, artist, album, rel_path, track_id)
SELECT t.id, COALESCE(g.title,''), COALESCE(g.artist,''), COALESCE(g.album,''), t.rel_path, t.id
FROM track t LEFT JOIN tag g ON g.track_id = t.id;
CREATE TRIGGER trg_tag_fts_ai AFTER INSERT ON tag BEGIN
  DELETE FROM track_fts WHERE rowid = new.track_id;
  INSERT INTO track_fts (rowid, title, artist, album, rel_path, track_id)
  SELECT new.track_id, COALESCE(new.title,''), COALESCE(new.artist,''), COALESCE(new.album,''),
         COALESCE((SELECT rel_path FROM track WHERE id = new.track_id),''), new.track_id;
END;
CREATE TRIGGER trg_tag_fts_au AFTER UPDATE ON tag BEGIN
  DELETE FROM track_fts WHERE rowid = new.track_id;
  INSERT INTO track_fts (rowid, title, artist, album, rel_path, track_id)
  SELECT new.track_id, COALESCE(new.title,''), COALESCE(new.artist,''), COALESCE(new.album,''),
         COALESCE((SELECT rel_path FROM track WHERE id = new.track_id),''), new.track_id;
END;
CREATE TRIGGER trg_tag_fts_ad AFTER DELETE ON tag BEGIN
  DELETE FROM track_fts WHERE rowid = old.track_id;
END;
CREATE TRIGGER trg_track_fts_ai AFTER INSERT ON track BEGIN
  INSERT INTO track_fts (rowid, title, artist, album, rel_path, track_id)
  VALUES (new.id, '', '', '', new.rel_path, new.id);
END;
CREATE TRIGGER trg_track_fts_ad AFTER DELETE ON track BEGIN
  DELETE FROM track_fts WHERE rowid = old.id;
END;
"#;

/// ADR-0001（SPEC-migrate-accept-semantics）：「接受建议只写库」语义的一次性转换。
///
/// 三件事（转换规则见 spec 的表格）：
/// 1. `tag.pending_write` 位（待写盘）：旧语义下所有写路径都先写文件、DB 与文件恒等，
///    存量行一律 0（由列默认值给出），「库领先于文件」只可能由新语义的接受产生。
/// 2. `tag_version.snapshot`：区分**文件级**（写文件时落的历史版本，非空）与
///    **标签级**（只改库、零成本可撤销，NULL）。存量行**一次性回填 `'file'`**——
///    它们全是旧语义（接受即写文件）的产物，本来就是文件级；回填后同一列两种
///    NULL 的歧义消失（用户裁定 Q27）。
/// 3. `lock.effect`：ADR-0002 的三维锁（kind × effect × scope）。存量行是最严的
///    「禁止自动写入」语义，统一映射为 `readonly`，不会漏拦。
///
/// 另外 `review_item` 整表删除（Q9 裁决：生产代码无人写入、恒空，复核队列已由
/// `scrape_proposal` 承担）。`scrape_proposal.status` 的 `accepted` 是取值约定，
/// 不需要改 schema。
///
/// 幂等性：迁移由 `user_version` 指针守卫，同一库只会执行一次；重复调用
/// `migrate` 在版本已到 LATEST 时是空操作（见 tests::migrate_is_idempotent_*）。
const M23_ACCEPT_DB_ONLY: &str = r#"
ALTER TABLE tag ADD COLUMN pending_write INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tag_version ADD COLUMN snapshot TEXT;
-- Q27：存量版本全是旧语义下写文件产生的，回填 'file' 消除「NULL 两种含义」的歧义。
-- 新写入的版本由代码显式指定：标签级 NULL、文件级 'file'。
UPDATE tag_version SET snapshot = 'file' WHERE snapshot IS NULL;
ALTER TABLE lock ADD COLUMN effect TEXT NOT NULL DEFAULT 'readonly';
DROP INDEX IF EXISTS idx_review_state;
DROP TABLE IF EXISTS review_item;
"#;

/// ADR-0002：锁是 kind × effect × scope 三维，唯一约束必须含 effect——
/// 否则同一目标上无法并存「禁覆盖」与「禁移动」两条业务锁。
/// SQLite 改不了 UNIQUE 约束，只能重建表：先建新表 → 逐列搬数据 → 换名。
/// 旧约束 (kind,scope,target_key) 比新约束严格，搬迁不可能撞唯一键。
const M24_LOCK_UNIQUE_EFFECT: &str = r#"
CREATE TABLE lock_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  effect TEXT NOT NULL DEFAULT 'readonly',
  scope TEXT NOT NULL,
  target_key TEXT,
  owner TEXT NOT NULL,
  acquired_at INTEGER NOT NULL DEFAULT (unixepoch()),
  expires_at INTEGER,
  UNIQUE(kind, effect, scope, target_key)
);
INSERT INTO lock_new (id, kind, effect, scope, target_key, owner, acquired_at, expires_at)
  SELECT id, kind, effect, scope, target_key, owner, acquired_at, expires_at FROM lock;
DROP TABLE lock;
ALTER TABLE lock_new RENAME TO lock;
"#;

/// 文件监听发现的变化（SPEC-auto-watch / T81）。
///
/// 默认**只报告不改库**：文件监听天然会误报（正在下载的半个文件、
/// 临时文件、网络盘抖动），自动改库的风险远大于收益。
const M20_WATCH_EVENT: &str = r#"
CREATE TABLE IF NOT EXISTS watch_event (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  library_id INTEGER NOT NULL,
  rel_path TEXT NOT NULL,
  -- new: 磁盘上有、库里没有；missing: 库里有、磁盘上没了
  kind TEXT NOT NULL,
  size INTEGER,
  mtime INTEGER,
  -- open: 待处理；acked: 用户已确认（不再提示）
  status TEXT NOT NULL DEFAULT 'open',
  created_at INTEGER NOT NULL DEFAULT (unixepoch()),
  -- 同一变化只记一条：重复轮询不该刷屏
  UNIQUE(library_id, rel_path, kind)
);
CREATE INDEX IF NOT EXISTS idx_watch_event_open
  ON watch_event(status, created_at DESC);
"#;

/// 自动写入的抽检待办（§19.7 抽检 → 熔断闭环）。
///
/// 背景：`precision_stat` 与熔断状态机早就实现了，也有测试，但**没有任何生产
/// 路径调用 `record_sample`** → 抽检精度永远是空 → 熔断状态恒为 Auto，
/// 界面上的「熔断状态」和「抽检精度」等于摆设。
///
/// 这张表是闭环的第一环：自动写入（Policy 来源）每 N 次挑一条进来，
/// 用户在界面上判「对/错」→ 写 precision_stat → Wilson 下界 → 熔断状态机。
const M21_AUDIT_SAMPLE: &str = r#"
CREATE TABLE IF NOT EXISTS audit_sample (
  track_id INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
  -- 写盘产生的版本号，便于人工核对「当时写进去的是什么」
  version_id INTEGER,
  -- 抽到的这条是哪个批次/什么级别写的，追溯用
  origin TEXT,
  created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_audit_sample_created
  ON audit_sample(created_at DESC);
"#;

/// 决策审计：每次写入都记下「当时凭什么这么写」（§19.11）。
///
/// 抽检是「事后看」，审计是「当时记」——没有审计，用户在抽检时根本不知道
/// 系统当时依据什么（级别/置信度/来源/改了哪些字段）。
const M22_DECISION_JSON: &str = r#"
ALTER TABLE tag_version ADD COLUMN decision_json TEXT;
"#;

const M1_INIT: &str = r#"
CREATE TABLE library (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL,
  volume_id TEXT,
  base_dir TEXT NOT NULL,
  offline_at INTEGER,
  created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE library_root (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  library_id INTEGER NOT NULL REFERENCES library(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  is_active INTEGER NOT NULL DEFAULT 1,
  UNIQUE (library_id, path)
);

CREATE TABLE track (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  library_id INTEGER NOT NULL REFERENCES library(id) ON DELETE CASCADE,
  root_id INTEGER REFERENCES library_root(id) ON DELETE SET NULL,
  path_key TEXT NOT NULL,
  rel_path TEXT NOT NULL,
  file_size INTEGER NOT NULL DEFAULT 0,
  mtime INTEGER NOT NULL DEFAULT 0,
  imported_at INTEGER NOT NULL DEFAULT (unixepoch()),
  last_seen_at INTEGER,
  status TEXT NOT NULL DEFAULT 'active',
  tags_hash TEXT,
  album_dir TEXT,
  UNIQUE (library_id, path_key)
);
CREATE INDEX idx_track_library_status ON track(library_id, status);

CREATE TABLE tag (
  track_id INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
  title TEXT, artist TEXT, album_artist TEXT, album TEXT,
  track_no INTEGER, disc_no INTEGER, year INTEGER,
  genre TEXT, composer TEXT, lyricist TEXT, comment TEXT, lyrics TEXT,
  extras_json TEXT NOT NULL DEFAULT '{}',
  tags_hash TEXT,
  updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE commit_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  library_id INTEGER REFERENCES library(id) ON DELETE CASCADE,
  actor TEXT NOT NULL,
  reason TEXT,
  prev_hash TEXT,
  created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE tag_version (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  track_id INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  commit_id INTEGER REFERENCES commit_log(id),
  tags_hash TEXT NOT NULL,
  tags_json TEXT NOT NULL,
  created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_tag_version_track ON tag_version(track_id, created_at);

CREATE TABLE op_log (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  commit_id INTEGER REFERENCES commit_log(id),
  track_id INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  op TEXT NOT NULL,
  detail TEXT,
  created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_op_log_track ON op_log(track_id, created_at);

CREATE TABLE job (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'queued',
  progress INTEGER NOT NULL DEFAULT 0,
  total INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  payload_json TEXT,
  created_at INTEGER NOT NULL DEFAULT (unixepoch()),
  updated_at INTEGER,
  heartbeat_at INTEGER
);
CREATE INDEX idx_job_status ON job(status);

CREATE TABLE http_cache (
  url TEXT PRIMARY KEY,
  body BLOB,
  etag TEXT,
  status INTEGER,
  fetched_at INTEGER NOT NULL DEFAULT (unixepoch()),
  expires_at INTEGER
);

CREATE TABLE sidecar_state (
  path TEXT PRIMARY KEY,
  hash TEXT,
  updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE review_item (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  track_id INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  reason TEXT,
  expected_loss REAL NOT NULL DEFAULT 0,
  candidate_json TEXT,
  state TEXT NOT NULL DEFAULT 'open',
  created_at INTEGER NOT NULL DEFAULT (unixepoch()),
  resolved_at INTEGER
);
CREATE INDEX idx_review_state ON review_item(state, expected_loss DESC);

CREATE TABLE precision_stat (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  source_name TEXT,
  sample_count INTEGER NOT NULL DEFAULT 0,
  correct_count INTEGER NOT NULL DEFAULT 0,
  evaluated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE lock (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  scope TEXT NOT NULL,
  target_key TEXT,
  owner TEXT NOT NULL,
  acquired_at INTEGER NOT NULL DEFAULT (unixepoch()),
  expires_at INTEGER,
  UNIQUE(kind, scope, target_key)
);

CREATE TABLE blob (
  hash TEXT PRIMARY KEY,
  data BLOB NOT NULL,
  size INTEGER NOT NULL DEFAULT 0,
  ref_count INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE preference (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
"#;

/// 音频指纹：后台持续性任务写入，供精确去重与「同一录音」判定。
const M6_FINGERPRINT: &str = r#"
CREATE TABLE IF NOT EXISTS fingerprint (
  track_id INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
  -- acoustid: 文件里已有的 AcoustID/Chromaprint；content: 本机算的内容指纹
  kind TEXT NOT NULL,
  fp TEXT NOT NULL,
  source_bytes INTEGER NOT NULL DEFAULT 0,
  computed_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX IF NOT EXISTS idx_fingerprint_fp ON fingerprint(fp);

CREATE INDEX IF NOT EXISTS idx_track_fp_status ON track(fp_status);
"#;

/// AcoustID 查询缓存：避免反复请求第三方服务被限流。
/// 命中缓存 30 天、未命中 7 天、错误 1 小时，指纹变化时自动失效（fp_hash 不同）。
const M7_ACOUSTID_CACHE: &str = r#"
CREATE TABLE IF NOT EXISTS acoustid_cache (
  track_id INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
  fp_hash TEXT NOT NULL,
  -- hit: 查到录音；miss: 服务明确说没有；error: 网络/服务错误
  status TEXT NOT NULL,
  payload TEXT,
  fetched_at INTEGER NOT NULL DEFAULT (unixepoch())
);
"#;

/// AcoustID 只接受 fpcalc 的压缩格式指纹；本地比对需要 raw。
/// 两个都存下来，查询时就不必再读音频文件。
const M8_FP_COMPRESSED: &str = r#"
ALTER TABLE fingerprint ADD COLUMN fp_compressed TEXT;
"#;

/// 刮削建议独立成表：preference 键值对在数万条时查询靠 LIKE 拼接，太慢。
const M9_SCRAPE_PROPOSAL: &str = r#"
CREATE TABLE IF NOT EXISTS scrape_proposal (
  track_id INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
  -- pending: 待确认；applied: 已写入；dismissed: 已忽略；failed: 查询失败
  status TEXT NOT NULL DEFAULT 'pending',
  score REAL,
  payload TEXT,
  reason TEXT,
  updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_scrape_proposal_status
  ON scrape_proposal(status, score DESC);
-- 把 preference 里的历史建议搬进来（applied/dismissed 标记也一起识别）
INSERT OR IGNORE INTO scrape_proposal (track_id, status, score, payload, reason, updated_at)
SELECT CAST(substr(key, 13) AS INTEGER),
       CASE
         WHEN value LIKE '%"applied":true%' THEN 'applied'
         WHEN value LIKE '%"dismissed":true%' THEN 'dismissed'
         WHEN COALESCE(json_extract(value, '$.ok'), 0) = 0 THEN 'failed'
         ELSE 'pending'
       END,
       json_extract(value, '$.score'),
       value,
       json_extract(value, '$.reason'),
       updated_at
FROM preference
WHERE key LIKE 'scrape.prop.%'
  AND CAST(substr(key, 13) AS INTEGER) IN (SELECT id FROM track);
DELETE FROM preference WHERE key LIKE 'scrape.prop.%';
"#;

/// 曲目全文索引：trigram 分词支持 LIKE '%x%' 走索引（10 万行下搜索不再全表扫）。
/// 用触发器保持同步，写入路径不必改。
const M10_TRACK_FTS: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS track_fts USING fts5(
  title, artist, album, rel_path,
  track_id UNINDEXED,
  tokenize = 'trigram'
);

INSERT INTO track_fts (title, artist, album, rel_path, track_id)
SELECT COALESCE(g.title,''), COALESCE(g.artist,''), COALESCE(g.album,''), t.rel_path, t.id
FROM track t LEFT JOIN tag g ON g.track_id = t.id
WHERE t.id > (SELECT COALESCE(MAX(track_id), 0) FROM track_fts);

CREATE TRIGGER IF NOT EXISTS trg_tag_fts_ai AFTER INSERT ON tag BEGIN
  DELETE FROM track_fts WHERE track_id = new.track_id;
  INSERT INTO track_fts (title, artist, album, rel_path, track_id)
  SELECT COALESCE(new.title,''), COALESCE(new.artist,''), COALESCE(new.album,''),
         COALESCE((SELECT rel_path FROM track WHERE id = new.track_id),''), new.track_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_tag_fts_au AFTER UPDATE ON tag BEGIN
  DELETE FROM track_fts WHERE track_id = new.track_id;
  INSERT INTO track_fts (title, artist, album, rel_path, track_id)
  SELECT COALESCE(new.title,''), COALESCE(new.artist,''), COALESCE(new.album,''),
         COALESCE((SELECT rel_path FROM track WHERE id = new.track_id),''), new.track_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_tag_fts_ad AFTER DELETE ON tag BEGIN
  DELETE FROM track_fts WHERE track_id = old.track_id;
END;

CREATE TRIGGER IF NOT EXISTS trg_track_fts_ai AFTER INSERT ON track BEGIN
  INSERT INTO track_fts (title, artist, album, rel_path, track_id)
  VALUES ('', '', '', new.rel_path, new.id);
END;

CREATE TRIGGER IF NOT EXISTS trg_track_fts_ad AFTER DELETE ON track BEGIN
  DELETE FROM track_fts WHERE track_id = old.id;
END;
"#;

/// 修正 M10 的 track 删除触发器（误用 old.track_id，track 表主键是 id）。
/// 已迁移的库需要重建触发器才能生效。
const M11_FTS_TRIGGER_FIX: &str = r#"
DROP TRIGGER IF EXISTS trg_track_fts_ad;
CREATE TRIGGER trg_track_fts_ad AFTER DELETE ON track BEGIN
  DELETE FROM track_fts WHERE track_id = old.id;
END;
"#;

/// 后台任务的候选查询在 10 万行下会全表扫：补索引。
const M12_SCAN_HOT_INDEX: &str = r#"
CREATE INDEX IF NOT EXISTS idx_fingerprint_kind ON fingerprint(kind, track_id);
CREATE INDEX IF NOT EXISTS idx_track_library ON track(library_id, id);
"#;

/// 刮削失败原来是一次性的：写 failed 之后领取条件（NOT EXISTS 任何建议行）
/// 会把这批曲目永久排除，等于静默丢结果。这里加退避重试所需的两列。
const M14_PROPOSAL_RETRY: &str = r#"
ALTER TABLE scrape_proposal ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scrape_proposal ADD COLUMN next_retry_at INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS idx_proposal_status_retry ON scrape_proposal(status, next_retry_at);
"#;

/// 封面是否已存在不该每次扫目录：`cover_at` 记住"这张有封面"以及版本号（秒）。
/// 索引撑起「缺封面」筛选与计数（按库过滤）。
const M15_TRACK_COVER: &str = r#"
ALTER TABLE track ADD COLUMN cover_at INTEGER;
CREATE INDEX IF NOT EXISTS idx_track_cover ON track(library_id, cover_at);
"#;

/// 任务的「当前在做什么」：进度是数字，这条是人话（"正在下载封面…"）。
const M17_JOB_MESSAGE: &str = r#"
ALTER TABLE job ADD COLUMN message TEXT;
"#;

/// 内嵌封面状态：NULL = 从未检测过（需要时才读文件），0/1 = 已确认有几张前缀封面。
/// 有了它，列表/详情不必每次打开音频文件（大文件上很贵）。
const M16_COVER_EMBEDDED: &str = r#"
ALTER TABLE track ADD COLUMN cover_embedded INTEGER;
"#;

/// 指纹的瞬时失败计数：网络盘抖一下就把曲目打成 missing 并永久排除，
/// 太亏。这里记录重试次数，超过上限才判定为"确实不行"。
const M18_FP_RETRY: &str = r#"
ALTER TABLE track ADD COLUMN fp_retry INTEGER NOT NULL DEFAULT 0;
"#;

/// 扩展标签字段 + 字段级来源。
///
/// 目标：让"刮削管理"有数据可管——不仅知道字段值，还要知道
/// **这个值来自哪个源、置信度多少**，这样冲突时才能让用户选，而不是覆盖。
const M19_RICH_FIELDS: &str = r#"
ALTER TABLE tag ADD COLUMN label TEXT;
ALTER TABLE tag ADD COLUMN catalog_no TEXT;
ALTER TABLE tag ADD COLUMN barcode TEXT;
ALTER TABLE tag ADD COLUMN language TEXT;
ALTER TABLE tag ADD COLUMN script TEXT;
ALTER TABLE tag ADD COLUMN media TEXT;
ALTER TABLE tag ADD COLUMN bpm INTEGER;
ALTER TABLE tag ADD COLUMN initial_key TEXT;
ALTER TABLE tag ADD COLUMN disc_total INTEGER;
ALTER TABLE tag ADD COLUMN track_total INTEGER;
ALTER TABLE tag ADD COLUMN release_date TEXT;
ALTER TABLE tag ADD COLUMN release_country TEXT;
ALTER TABLE tag ADD COLUMN genres_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE tag ADD COLUMN external_ids_json TEXT NOT NULL DEFAULT '{}';
CREATE TABLE IF NOT EXISTS tag_field_source (
  track_id INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  field TEXT NOT NULL,
  source TEXT NOT NULL,
  confidence REAL,
  updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
  PRIMARY KEY (track_id, field)
);
CREATE INDEX IF NOT EXISTS idx_tag_field_source_source ON tag_field_source(source);
"#;

/// counts 的重复检测按 (kind, fp) 分组：没有索引就只能全表扫 fingerprint
/// 再排序，实测 1.3 秒，是首屏最慢的一环。
const M13_COUNTS_INDEX: &str = r#"
CREATE INDEX IF NOT EXISTS idx_fingerprint_kind_fp ON fingerprint(kind, fp);
"#;

#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error("数据库版本 {0} 高于程序支持的 {1}，需先升级程序")]
    TooNew(i32, i32),
    #[error("sqlite 错误: {0}")]
    Sql(#[from] rusqlite::Error),
}

/// 逐版本迁移到最新；任何一步失败整体回滚。
pub fn migrate(conn: &mut Connection) -> Result<(), MigrateError> {
    let cur: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if cur > LATEST {
        return Err(MigrateError::TooNew(cur, LATEST));
    }
    let ms = migrations();
    for (i, sql) in ms.iter().enumerate().skip(cur as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i32)?;
        tx.commit()?;
    }
    Ok(())
}

/// v2：搜索键（拼音/简体）与音频指纹队列字段。
/// 原始标签值仍在 `tag`/`tag_version` 中；这里是派生索引，可重建。
const M2_SEARCH: &str = r#"
ALTER TABLE track ADD COLUMN title_norm TEXT;
ALTER TABLE track ADD COLUMN artist_norm TEXT;
ALTER TABLE track ADD COLUMN album_norm TEXT;
ALTER TABLE track ADD COLUMN title_py TEXT;
ALTER TABLE track ADD COLUMN artist_py TEXT;
ALTER TABLE track ADD COLUMN album_py TEXT;
ALTER TABLE track ADD COLUMN fp_status TEXT NOT NULL DEFAULT 'pending';
ALTER TABLE track ADD COLUMN fp_hash TEXT;
CREATE INDEX idx_track_search ON track(title_norm, artist_norm, album_norm);
CREATE INDEX idx_track_py ON track(title_py);
CREATE INDEX idx_track_fp ON track(fp_status);
"#;

/// v3：扫描阶段已经算出时长，但此前没有列可存（T27 发现）。
const M3_DURATION: &str = r#"
ALTER TABLE track ADD COLUMN duration_sec INTEGER NOT NULL DEFAULT 0;
"#;

/// v5：补齐设计里有、schema 漏掉的 isrc / mbid 两个标签列。
const M5_TAG_IDS: &str = r#"
ALTER TABLE tag ADD COLUMN isrc TEXT;
ALTER TABLE tag ADD COLUMN mbid TEXT;
"#;

/// v4：回收区（.mt-trash 生命周期）与通知（分级 + 已读）。
const M4_DELETE_NONOTIFY: &str = r#"
CREATE TABLE trash (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  library_id INTEGER NOT NULL REFERENCES library(id) ON DELETE CASCADE,
  track_id INTEGER REFERENCES track(id) ON DELETE SET NULL,
  batch TEXT NOT NULL,
  orig_path TEXT NOT NULL,
  trash_path TEXT NOT NULL,
  file_size INTEGER NOT NULL DEFAULT 0,
  deleted_at INTEGER NOT NULL DEFAULT (unixepoch()),
  expires_at INTEGER NOT NULL
);
CREATE INDEX idx_trash_expires ON trash(expires_at, id);

CREATE TABLE notification (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  sev TEXT NOT NULL DEFAULT 'info',
  title TEXT NOT NULL,
  body TEXT,
  created_at INTEGER NOT NULL DEFAULT (unixepoch()),
  read_at INTEGER
);
CREATE INDEX idx_notification_read ON notification(read_at, id);
"#;

pub const ALL_TABLES: [&str; 19] = [
    "library",
    "library_root",
    "track",
    "tag",
    "commit_log",
    "tag_version",
    "op_log",
    "job",
    "http_cache",
    "sidecar_state",
    "precision_stat",
    "lock",
    "blob",
    "preference",
    "trash",
    "notification",
    "fingerprint",
    "acoustid_cache",
    "scrape_proposal",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(name: &str) -> (std::path::PathBuf, rusqlite::Connection) {
        let path =
            std::env::temp_dir().join(format!("mt-db-test-{}-{name}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let conn = rusqlite::Connection::open(&path).unwrap();
        (path, conn)
    }

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[test]
    fn fresh_migrate_creates_all_tables() {
        let (path, mut conn) = temp_db("fresh");
        migrate(&mut conn).unwrap();
        let cur: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cur, LATEST);
        let t = tables(&conn);
        for name in ALL_TABLES {
            assert!(t.iter().any(|x| x == name), "缺表 {name}");
        }
        assert!(
            conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap()
                == "ok"
        );
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn fresh_migrate_has_fp_miss_retry_column() {
        let (path, mut conn) = temp_db("fp-miss-retry");
        migrate(&mut conn).unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(scrape_proposal)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(cols.iter().any(|c| c == "fp_miss_retried"));
        drop(stmt);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn migrate_is_idempotent_and_preserves_rows() {
        let (path, mut conn) = temp_db("idem");
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', '/music')",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap(); // 再跑一次
        let n: i64 = conn
            .query_row("SELECT count(*) FROM library", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn too_new_database_is_rejected_and_untouched() {
        let (path, mut conn) = temp_db("newer");
        migrate(&mut conn).unwrap();
        conn.pragma_update(None, "user_version", 999).unwrap();
        assert!(matches!(
            migrate(&mut conn),
            Err(MigrateError::TooNew(999, _))
        ));
        let cur: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cur, 999);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn foreign_keys_enforced() {
        let (path, mut conn) = temp_db("fk");
        migrate(&mut conn).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        let err = conn
            .execute(
                "INSERT INTO track (library_id, path_key, rel_path) VALUES (999, 'x', 'y')",
                [],
            )
            .unwrap_err();
        assert!(err.to_string().contains("FOREIGN KEY"));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// M23（ADR-0001 一次性转换）：存量行按规则表转换，且重复迁移不报错。
    #[test]
    fn m23_converts_legacy_rows_and_is_idempotent() {
        let (path, mut conn) = temp_db("m23");
        migrate(&mut conn).unwrap();

        // ① 存量 tag 行 pending_write 一律 0（旧语义下 DB 与文件恒等）
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, '主库', '/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1, 1, 'a.flac', 'a.flac')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO tag (track_id) VALUES (1)", [])
            .unwrap();
        let pending: i64 = conn
            .query_row("SELECT pending_write FROM tag WHERE track_id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(pending, 0, "存量行不得标待写盘");

        // ② 存量 lock 行 effect='readonly'（旧锁语义 → 最严映射）
        conn.execute(
            "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business','track','1','u')",
            [],
        )
        .unwrap();
        let effect: String = conn
            .query_row("SELECT effect FROM lock", [], |r| r.get(0))
            .unwrap();
        assert_eq!(effect, "readonly", "存量锁应映射为 readonly");

        // ③ review_item 整表删除
        let gone: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='review_item'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gone, 0, "review_item 应已删除");

        // ④ 幂等：再跑一次迁移不报错、不重复加列、行不变
        migrate(&mut conn).unwrap();
        let pending2: i64 = conn
            .query_row("SELECT pending_write FROM tag WHERE track_id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(pending2, 0);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// tag_version.snapshot 的两级语义：文件级非空（含存量回填 'file'）、标签级 NULL。
    #[test]
    fn tag_version_snapshot_column_exists() {
        let (path, mut conn) = temp_db("snap");
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, '主库', '/music')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1, 1, 'a.flac', 'a.flac')",
            [],
        )
        .unwrap();
        // 不带 snapshot 的插入 = 标签级（NULL）
        conn.execute(
            "INSERT INTO tag_version (track_id, tags_hash, tags_json) VALUES (1,'h','{}')",
            [],
        )
        .unwrap();
        // 文件级：snapshot 非空
        conn.execute(
            "INSERT INTO tag_version (track_id, tags_hash, tags_json, snapshot) VALUES (1,'h2','{}','file')",
            [],
        )
        .unwrap();
        let snap: Option<String> = conn
            .query_row(
                "SELECT snapshot FROM tag_version ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            snap.as_deref(),
            Some("file"),
            "文件级版本应带 snapshot 标记"
        );
        let tag_level: Option<String> = conn
            .query_row(
                "SELECT snapshot FROM tag_version ORDER BY id ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tag_level, None, "新写入的标签级版本 snapshot 必须是 NULL");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// Q27：存量版本（迁移前生成、snapshot 列为 NULL）必须被一次性回填 'file'。
    /// 用「先建到 v22 的库 → 插入无 snapshot 列概念的版本 → 再 migrate 到 v23」模拟。
    #[test]
    fn m23_backfills_existing_versions_as_file_level() {
        let (path, mut conn) = temp_db("snap-backfill");
        // 直接造一张 v22 的库（跳过 M23）
        conn.execute_batch(
            "CREATE TABLE library (id INTEGER PRIMARY KEY, name TEXT NOT NULL, base_dir TEXT NOT NULL);
             CREATE TABLE track (id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, path_key TEXT NOT NULL, rel_path TEXT NOT NULL);
             CREATE TABLE tag (track_id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT);
             CREATE TABLE tag_version (id INTEGER PRIMARY KEY, track_id INTEGER NOT NULL, tags_hash TEXT, tags_json TEXT, created_at INTEGER DEFAULT 0);
             CREATE TABLE lock (id INTEGER PRIMARY KEY, kind TEXT, scope TEXT, target_key TEXT, owner TEXT, acquired_at INTEGER, expires_at INTEGER);
             CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             -- v22 的真实库从 M9 起就有 scrape_proposal；M26 要给它加列/建索引/触发器。
             CREATE TABLE scrape_proposal (track_id INTEGER PRIMARY KEY, status TEXT NOT NULL DEFAULT 'pending',
                                           score REAL, payload TEXT, reason TEXT, updated_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO library (id, name, base_dir) VALUES (1, '主库', '/music');
             INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1, 1, 'a.flac', 'a.flac');
             INSERT INTO tag (track_id) VALUES (1);
             INSERT INTO tag_version (id, track_id, tags_hash, tags_json) VALUES (1, 1, 'h', '{}');
             INSERT INTO tag_version (id, track_id, tags_hash, tags_json) VALUES (2, 1, 'h2', '{}');
             PRAGMA user_version = 22;",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM tag_version WHERE snapshot = 'file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2, "存量两条都应是文件级 'file'");
        let n_null: i64 = conn
            .query_row(
                "SELECT count(*) FROM tag_version WHERE snapshot IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n_null, 0, "不能留下 NULL=文件级 的歧义");
        // 幂等：再 migrate 一次不报错、不重复
        migrate(&mut conn).unwrap();
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// ADR-0002：唯一约束必须含 effect，同一目标可并存不同效果，但同效果仍去重；
    /// 重建表时存量锁行不能丢。
    #[test]
    fn m24_lock_unique_includes_effect() {
        let (path, mut conn) = temp_db("lock-unique");
        // 造一张刚过 M23 的库（v23，lock 已有 effect，但唯一约束仍是三列）
        conn.execute_batch(
            "CREATE TABLE track (id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, path_key TEXT NOT NULL, rel_path TEXT NOT NULL);
             CREATE TABLE tag (track_id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT);
             CREATE TABLE lock (id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL,
               effect TEXT NOT NULL DEFAULT 'readonly', scope TEXT NOT NULL, target_key TEXT,
               owner TEXT NOT NULL, acquired_at INTEGER NOT NULL DEFAULT 0, expires_at INTEGER,
               UNIQUE(kind, scope, target_key));
             -- v23 的真实库同样有 scrape_proposal；M26 的索引/触发器依赖它。
             CREATE TABLE scrape_proposal (track_id INTEGER PRIMARY KEY, status TEXT NOT NULL DEFAULT 'pending',
                                           score REAL, payload TEXT, reason TEXT, updated_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO lock (kind, effect, scope, target_key, owner)
               VALUES ('business','readonly','track','1','u');
             PRAGMA user_version = 23;",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        // 存量行还在、effect 保留
        let (k, e): (String, String) = conn
            .query_row("SELECT kind, effect FROM lock WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(k, "business");
        assert_eq!(e, "readonly", "存量锁的 effect 不能丢");
        // 同一目标、不同 effect：可以并存
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner) VALUES ('business','nomove','track','1','u')",
            [],
        )
        .unwrap();
        // 同一目标、相同 effect：仍被唯一约束挡住
        let dup = conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner) VALUES ('business','readonly','track','1','u')",
            [],
        );
        assert!(dup.is_err(), "相同三维组合必须去重");
        let n: i64 = conn
            .query_row("SELECT count(*) FROM lock", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2, "应恰好两条");
        // 没有遗留的 lock_new 表
        let leftover: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='lock_new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leftover, 0);
        migrate(&mut conn).unwrap(); // 幂等
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// #343：`risk` 落列 + `(status, risk DESC)` 索引；`score` / `payload` 一变，
    /// 旧风险必须失效（触发器置空），否则队列会拿过期风险排序。
    #[test]
    fn m26_adds_risk_and_invalidates_on_score_or_payload_change() {
        let (path, mut conn) = temp_db("m26-risk");
        migrate(&mut conn).unwrap();
        let idx: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type='index' AND name='idx_scrape_proposal_pending_risk'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1, "缺 (status, risk) 索引");

        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (7, 1, 'a.flac', 'a.flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, risk)
             VALUES (7, 'pending', 0.5, '{}', 0.55)",
            [],
        )
        .unwrap();
        let risk = |c: &Connection| -> Option<f64> {
            c.query_row(
                "SELECT risk FROM scrape_proposal WHERE track_id=7",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };

        conn.execute(
            "UPDATE scrape_proposal SET payload='{\"a\":1}' WHERE track_id=7",
            [],
        )
        .unwrap();
        assert_eq!(risk(&conn), None, "payload 变更后旧风险必须失效");

        conn.execute("UPDATE scrape_proposal SET risk=0.1 WHERE track_id=7", [])
            .unwrap();
        conn.execute("UPDATE scrape_proposal SET score=0.9 WHERE track_id=7", [])
            .unwrap();
        assert_eq!(risk(&conn), None, "score 变更后旧风险必须失效");

        // 只改 status 不影响风险：风险只由 score/payload 决定。
        conn.execute("UPDATE scrape_proposal SET risk=0.2 WHERE track_id=7", [])
            .unwrap();
        conn.execute(
            "UPDATE scrape_proposal SET status='applied' WHERE track_id=7",
            [],
        )
        .unwrap();
        assert_eq!(risk(&conn), Some(0.2));

        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// #839：v26 → v27 只清「待确认且 payload 明确 `ambiguous=true`」行的风险值
    /// （旧公式没算歧义那 +0.15，不清就永远按旧口径排序）；其余行原样保留。
    #[test]
    fn m27_invalidates_risk_only_for_ambiguous_pending_rows() {
        let (path, mut conn) = temp_db("m27-risk-ambiguous");
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for id in 1..=4i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                rusqlite::params![id, format!("t{id}.flac")],
            )
            .unwrap();
        }
        // 1：待确认 + ambiguous=true ⇒ 要清
        // 2：待确认 + 没有 ambiguous 键（旧 payload）⇒ 保留
        // 3：待确认 + ambiguous=false ⇒ 保留
        // 4：已处理 + ambiguous=true ⇒ 保留（队列看不到已处理行）
        let rows = [
            (1i64, "pending", r#"{"ambiguous":true}"#),
            (2, "pending", r#"{"ok":true}"#),
            (3, "pending", r#"{"ambiguous":false}"#),
            (4, "accepted", r#"{"ambiguous":true}"#),
        ];
        for (id, status, payload) in rows {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, risk)
                 VALUES (?1, ?2, 0.5, ?3, 0.55)",
                rusqlite::params![id, status, payload],
            )
            .unwrap();
        }
        // 退回 v26 再升级：只重放 M27，模拟「旧库升上来」
        conn.pragma_update(None, "user_version", 26).unwrap();
        migrate(&mut conn).unwrap();
        let risk = |c: &Connection, id: i64| -> Option<f64> {
            c.query_row(
                "SELECT risk FROM scrape_proposal WHERE track_id=?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(risk(&conn, 1), None, "歧义待确认行的旧风险必须失效");
        assert_eq!(risk(&conn, 2), Some(0.55), "缺 ambiguous 键的旧行不该被清");
        assert_eq!(
            risk(&conn, 3),
            Some(0.55),
            "ambiguous=false 的行与新公式一致，不该清"
        );
        assert_eq!(risk(&conn, 4), Some(0.55), "已处理行不该被清");

        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// #841：v27 → v28 把「待确认且带建议」行的风险值置空，让队列按新公式
    /// （带字段关键度）重算；已处理行、没有建议的行、坏 JSON 行原样保留。
    #[test]
    fn m28_invalidates_risk_for_pending_rows_with_proposals() {
        let (path, mut conn) = temp_db("m28-risk-field-criticality");
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for id in 1..=5i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                rusqlite::params![id, format!("t{id}.flac")],
            )
            .unwrap();
        }
        // 1：待确认 + 有建议 ⇒ 要清（新公式与旧值不同）
        // 2：已处理 + 有建议 ⇒ 保留（不在队列里，清了也没人回填）
        // 3：待确认 + 没有 proposals 键 ⇒ 保留（`ensure_review_risk` 不回填）
        // 4：待确认 + 坏 JSON ⇒ 保留（读不出建议）
        // 5：待确认 + proposals 为空数组 ⇒ 保留（同样不进队列）
        let rows = [
            (1i64, "pending", r#"{"proposals":[{"field":"artist"}]}"#),
            (2, "applied", r#"{"proposals":[{"field":"artist"}]}"#),
            (3, "pending", r#"{"ambiguous":false}"#),
            (4, "pending", r#"not-json"#),
            (5, "pending", r#"{"proposals":[]}"#),
        ];
        for (id, status, payload) in rows {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, risk)
                 VALUES (?1, ?2, 0.5, ?3, 0.55)",
                rusqlite::params![id, status, payload],
            )
            .unwrap();
        }
        // 退回 v27 再升级：只重放 M28，模拟「旧库升上来」
        conn.pragma_update(None, "user_version", 27).unwrap();
        migrate(&mut conn).unwrap();
        let risk = |c: &Connection, id: i64| -> Option<f64> {
            c.query_row(
                "SELECT risk FROM scrape_proposal WHERE track_id=?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(risk(&conn, 1), None, "带建议的待确认行必须按新公式重算");
        assert_eq!(risk(&conn, 2), Some(0.55), "已处理行不该被清");
        assert_eq!(risk(&conn, 3), Some(0.55), "没有建议的行不该被清");
        assert_eq!(risk(&conn, 4), Some(0.55), "坏 JSON 行不该被清");
        assert_eq!(risk(&conn, 5), Some(0.55), "空建议数组不该被清");

        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// M29：全文索引改按 `rowid = track_id` 建，触发器用 rowid 定位（O(1) 删除/插入，
    /// 不再每次全表扫 FTS）。搜索口径不变：标题/艺术家/专辑/路径都能 MATCH 到，
    /// 更新后旧值搜不到、新值搜得到，删除后消失。
    #[test]
    fn m29_fts_rowid_keeps_search_behavior() {
        let (path, mut conn) = temp_db("m29-fts-rowid");
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for id in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                rusqlite::params![id, format!("{id}.flac")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, album) VALUES (1, '晚风娃娃', '陆云舟', '晨雾岭啊'),
                   (2, '春街雨啊', '陆云舟', '春街雨啊')",
            [],
        )
        .unwrap();
        let hits = |c: &Connection, q: &str| -> Vec<i64> {
            let mut st = c
                .prepare(
                    "SELECT track_id FROM track_fts WHERE track_fts MATCH ?1 ORDER BY track_id",
                )
                .unwrap();
            st.query_map([q], |r| r.get(0))
                .unwrap()
                .filter_map(Result::ok)
                .collect()
        };
        assert_eq!(hits(&conn, "晚风娃娃"), vec![1]);
        assert_eq!(hits(&conn, "陆云舟"), vec![1, 2]);
        assert_eq!(hits(&conn, "晨雾岭啊"), vec![1]);
        assert_eq!(hits(&conn, "flac"), vec![1, 2]);

        // rowid 就是 track.id（触发器按 rowid 删插的前提）
        let rowid: i64 = conn
            .query_row("SELECT rowid FROM track_fts WHERE track_id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(rowid, 1);

        // 更新：旧标题搜不到，新标题搜得到
        conn.execute("UPDATE tag SET title = '麦浪来啦' WHERE track_id = 1", [])
            .unwrap();
        assert!(hits(&conn, "晚风娃娃").is_empty());
        assert_eq!(hits(&conn, "麦浪来啦"), vec![1]);

        // 删除 tag 行：索引里对应条目一并消失
        conn.execute("DELETE FROM tag WHERE track_id = 2", [])
            .unwrap();
        assert!(hits(&conn, "春街雨啊").is_empty());
        assert_eq!(hits(&conn, "陆云舟"), vec![1]);

        // 删除 track：trg_track_fts_ad 按 rowid 清掉
        conn.execute("DELETE FROM track WHERE id = 1", []).unwrap();
        assert!(hits(&conn, "陆云舟").is_empty());

        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    /// M29 升级：旧库（v28，FTS 用 UNINDEXED 列 track_id 定位）升级后存量曲目
    /// 仍能按标题/路径搜到，触发器换成 rowid 版本。
    #[test]
    fn m29_upgrades_legacy_fts_index_without_losing_rows() {
        let (path, mut conn) = temp_db("m29-fts-upgrade");
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 'a.flac', 'a.flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist) VALUES (1, '旧标题', '旧艺术家')",
            [],
        )
        .unwrap();
        // 模拟 v28 的旧索引形态：无 rowid 绑定 + 旧触发器（按 UNINDEXED 列删）
        conn.execute_batch(
            "DROP TRIGGER trg_tag_fts_ai; DROP TRIGGER trg_tag_fts_au; DROP TRIGGER trg_tag_fts_ad;
             DROP TRIGGER trg_track_fts_ai; DROP TRIGGER trg_track_fts_ad;
             DROP TABLE track_fts;
             CREATE VIRTUAL TABLE track_fts USING fts5(title, artist, album, rel_path, track_id UNINDEXED, tokenize='trigram');
             INSERT INTO track_fts (title, artist, album, rel_path, track_id) VALUES ('旧标题', '旧艺术家', '', 'a.flac', 1);
             CREATE TRIGGER trg_tag_fts_au AFTER UPDATE ON tag BEGIN
               DELETE FROM track_fts WHERE track_id = new.track_id;
               INSERT INTO track_fts (title, artist, album, rel_path, track_id)
               SELECT COALESCE(new.title,''), COALESCE(new.artist,''), COALESCE(new.album,''),
                      COALESCE((SELECT rel_path FROM track WHERE id = new.track_id),''), new.track_id;
             END;
             PRAGMA user_version = 28;",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM track_fts WHERE track_fts MATCH '旧标题'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "升级后存量全文索引行不能丢");
        // 新触发器：写 tag 行后能按 rowid 更新到新内容
        conn.execute(
            "INSERT INTO tag (track_id, title, artist) VALUES (1, '新标题', '新艺术家')
             ON CONFLICT(track_id) DO UPDATE SET title=excluded.title, artist=excluded.artist",
            [],
        )
        .unwrap();
        let old: i64 = conn
            .query_row(
                "SELECT count(*) FROM track_fts WHERE track_fts MATCH '旧标题'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let new: i64 = conn
            .query_row(
                "SELECT count(*) FROM track_fts WHERE track_fts MATCH '新标题'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((old, new), (0, 1), "升级后的触发器必须按 rowid 替换旧行");

        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
