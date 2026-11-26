//! 锁（§20 / T32 / ADR-0002）：业务锁、工程锁、自保锁 × 四种禁止效果 × 五档作用域。
//!
//! 三个正交维度：
//! - **kind**（谁持有）：business / engine / selfprotect；
//! - **effect**（禁止什么）：readonly / nooverwrite / nomove / nosidecar；
//! - **scope**（作用在哪）：library → dir → album → track → field。
//!
//! 规则：
//! - 同一 (kind, scope, target) 同时只有一个持有者（SQLite UNIQUE + INSERT OR IGNORE）；
//! - 继承只收紧：库 → 目录 → 专辑 → 曲目 → 字段，父级锁子级解不开；
//! - `business` 只挡自动来源的**字段写入**（Q14：手动编辑不受阻），
//!   `engine` / `selfprotect` 挡一切；移动与侧车写入一律遵守锁；
//! - 过期锁可回收；释放需 owner 匹配。

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// 用户显式锁定（不许自动改）
    Business,
    /// 引擎内部（如任务占用）
    Engine,
    /// 自保锁（升级/迁移期间冻结写入）
    SelfProtect,
}

impl LockKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LockKind::Business => "business",
            LockKind::Engine => "engine",
            LockKind::SelfProtect => "selfprotect",
        }
    }

    /// 界面/接口传来的字符串 → 枚举；未知值一律拒绝（不静默降级成业务锁）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "business" => Some(LockKind::Business),
            "engine" => Some(LockKind::Engine),
            "selfprotect" => Some(LockKind::SelfProtect),
            _ => None,
        }
    }
}

/// 禁止什么（ADR-0002 的第二个维度）。存量行由 M23 统一映射为 `readonly`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// 一切写入与移动都拒绝
    Readonly,
    /// 只拦覆盖非空字段
    NoOverwrite,
    /// 只拦整理归档的移动
    NoMove,
    /// 只拦侧车文件写入
    NoSidecar,
}

impl Effect {
    pub fn as_str(&self) -> &'static str {
        match self {
            Effect::Readonly => "readonly",
            Effect::NoOverwrite => "nooverwrite",
            Effect::NoMove => "nomove",
            Effect::NoSidecar => "nosidecar",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "readonly" => Some(Effect::Readonly),
            "nooverwrite" => Some(Effect::NoOverwrite),
            "nomove" => Some(Effect::NoMove),
            "nosidecar" => Some(Effect::NoSidecar),
            _ => None,
        }
    }
}

impl Default for Effect {
    fn default() -> Self {
        Effect::Readonly
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockScope {
    Library,
    /// 目录：target_key = 相对库根的目录路径（如 `周杰伦/叶惠美`）
    Dir,
    /// 专辑：target_key = album_key（album_artist + album 的稳定归一化）
    Album,
    Track,
    /// 字段级：只锁「这首曲目的这个字段」（SPEC-field-lock / Q14）。
    ///
    /// `target_key` 编码为 `<track_id>:<field_key>`，`field_key` 与
    /// `mt_core::Field::key()` 一致（`title` / `album_artist` / `extra:MOOD`）。
    Field,
}

impl LockScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            LockScope::Library => "library",
            LockScope::Dir => "dir",
            LockScope::Album => "album",
            LockScope::Track => "track",
            LockScope::Field => "field",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "library" => Some(LockScope::Library),
            "dir" => Some(LockScope::Dir),
            "album" => Some(LockScope::Album),
            "track" => Some(LockScope::Track),
            "field" => Some(LockScope::Field),
            _ => None,
        }
    }

    /// 继承链上的层级序号：用于排序与「父级锁在场」判定。
    pub fn depth(&self) -> u8 {
        match self {
            LockScope::Library => 0,
            LockScope::Dir => 1,
            LockScope::Album => 2,
            LockScope::Track => 3,
            LockScope::Field => 4,
        }
    }
}

/// 目录级锁的 `target_key`：相对库根的目录路径，统一 `/` 分隔、去首尾斜杠。
pub fn dir_key(rel_path: &str) -> String {
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim().trim_start_matches("./");
    let dir = Path::new(trimmed).parent().and_then(Path::to_str).unwrap_or("");
    dir.trim_matches('/').to_string()
}

fn normalize_part(s: &str) -> String {
    s.trim().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// 专辑级锁的 `target_key`：album_artist + album 的稳定归一化。
///
/// 大小写/空白不影响锁定，用 US 分隔符避免 artist 与 album 组合碰撞。
pub fn album_key(album_artist: Option<&str>, album: Option<&str>) -> String {
    format!(
        "{}\u{1f}{}",
        normalize_part(album_artist.unwrap_or("")),
        normalize_part(album.unwrap_or(""))
    )
}

/// 字段级锁的 `target_key`：`<track_id>:<field>`。
pub fn field_key(track_id: i64, field: &str) -> String {
    format!("{track_id}:{field}")
}

/// 某曲目被字段级锁住的字段（`(lock_id, field_key)`）。
///
/// 只查 `scope='field'`，不掺库级/曲目级——那两个是「整首」语义，
/// 由 `effective_locks` 负责。字段锁与它们的区别见 `SPEC-field-lock.md`。
pub fn field_locks(conn: &Connection, track_id: i64) -> rusqlite::Result<Vec<(i64, String)>> {
    Ok(field_lock_rows(conn, track_id)?
        .into_iter()
        .map(|l| {
            let field = l
                .target_key
                .as_deref()
                .and_then(|k| k.split_once(':'))
                .map(|(_, f)| f.to_string())
                .unwrap_or_default();
            (l.id, field)
        })
        .collect())
}

/// 字段级锁的完整行（含 kind/effect，Q14 后要按来源与效果判定）。
pub fn field_lock_rows(conn: &Connection, track_id: i64) -> rusqlite::Result<Vec<LockRow>> {
    let prefix = format!("{track_id}:");
    let mut stmt = conn.prepare(
        "SELECT id, kind, scope, effect, target_key, owner, expires_at FROM lock
         WHERE scope = 'field' AND target_key LIKE ?1
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![format!("{prefix}%")], row_from_db)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|l| l.target_key.as_deref().is_some_and(|k| k.starts_with(&prefix)))
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockRow {
    pub id: i64,
    pub kind: String,
    pub scope: String,
    pub effect: String,
    pub target_key: Option<String>,
    pub owner: String,
    pub expires_at: Option<i64>,
}

fn row_from_db(r: &rusqlite::Row<'_>) -> rusqlite::Result<LockRow> {
    Ok(LockRow {
        id: r.get(0)?,
        kind: r.get(1)?,
        scope: r.get(2)?,
        effect: r.get(3)?,
        target_key: r.get(4)?,
        owner: r.get(5)?,
        expires_at: r.get(6)?,
    })
}

/// 尝试加锁（兼容入口）：未指定效果时按存量语义 `readonly`。
pub fn acquire(
    conn: &Connection,
    kind: LockKind,
    scope: LockScope,
    target_key: Option<&str>,
    owner: &str,
    ttl_ms: Option<i64>,
) -> rusqlite::Result<bool> {
    acquire_with_effect(conn, kind, scope, Effect::Readonly, target_key, owner, ttl_ms)
}

/// 三维锁的加锁入口：成功 true，已被占用 false。
pub fn acquire_with_effect(
    conn: &Connection,
    kind: LockKind,
    scope: LockScope,
    effect: Effect,
    target_key: Option<&str>,
    owner: &str,
    ttl_ms: Option<i64>,
) -> rusqlite::Result<bool> {
    let expires = ttl_ms.map(|t| now_ms() + t);
    let n = conn.execute(
        "INSERT OR IGNORE INTO lock (kind, effect, scope, target_key, owner, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            kind.as_str(),
            effect.as_str(),
            scope.as_str(),
            target_key,
            owner,
            expires
        ],
    )?;
    Ok(n == 1)
}

/// 释放：owner 不匹配返回 false（子级/他人不能解）。
pub fn release(conn: &Connection, id: i64, owner: &str) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "DELETE FROM lock WHERE id=?1 AND owner=?2",
        params![id, owner],
    )?;
    Ok(n > 0)
}

/// 清理过期锁。
pub fn purge_expired(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM lock WHERE expires_at IS NOT NULL AND expires_at <= ?1",
        params![now_ms()],
    )
}

/// 某曲目当前生效的锁（含继承链：库 → 目录 → 专辑 → 曲目 → 字段）。
///
/// `target_key` 的推导只依赖曲目行与 tag 行，不要求调用方知道目录/专辑名，
/// 这样所有写入路径只要传 track_id + library_id 就会看到同一条继承链。
pub fn effective_locks(
    conn: &Connection,
    track_id: i64,
    library_id: i64,
) -> rusqlite::Result<Vec<LockRow>> {
    let chain: Option<(String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT t.rel_path, g.album_artist, g.album FROM track t
             LEFT JOIN tag g ON g.track_id = t.id WHERE t.id=?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (dir, album) = match chain {
        Some((rel, aa, al)) => (dir_key(&rel), album_key(aa.as_deref(), al.as_deref())),
        None => (String::new(), String::new()),
    };
    let mut stmt = conn.prepare(
        "SELECT id, kind, scope, effect, target_key, owner, expires_at FROM lock
         WHERE (scope='library' AND target_key=?1)
            OR (scope='dir' AND target_key=?2)
            OR (scope='album' AND target_key=?3)
            OR (scope='track' AND target_key=?4)
            OR (scope='field' AND target_key LIKE ?5)
         ORDER BY CASE scope
             WHEN 'library' THEN 0 WHEN 'dir' THEN 1 WHEN 'album' THEN 2
             WHEN 'track' THEN 3 WHEN 'field' THEN 4 ELSE 5 END, id",
    )?;
    let rows = stmt
        .query_map(
            params![
                library_id.to_string(),
                dir,
                album,
                track_id.to_string(),
                format!("{track_id}:%")
            ],
            row_from_db,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 是否被锁（任意一类）。
pub fn is_locked(conn: &Connection, track_id: i64, library_id: i64) -> rusqlite::Result<bool> {
    Ok(!effective_locks(conn, track_id, library_id)?.is_empty())
}

/// 曲目被彻底删除时，清掉它身上的锁（曲目级与字段级）。
///
/// `lock` 表没有对 `track` 的外键，不显式清理就会留孤儿锁；
/// 曲目 id 被复用时，新曲目会莫名继承旧锁。
pub fn purge_for_track(conn: &Connection, track_id: i64) -> rusqlite::Result<usize> {
    let n = conn.execute(
        "DELETE FROM lock
         WHERE (scope = 'track' AND target_key = ?1)
            OR (scope = 'field' AND target_key LIKE ?2)",
        params![track_id.to_string(), format!("{track_id}:%")],
    )?;
    Ok(n)
}

/// 解锁请求：父级（库/目录/专辑）锁在场时，子级解锁一律拒绝（继承只收紧）。
pub fn can_release(
    conn: &Connection,
    id: i64,
    owner: &str,
    track_library: i64,
) -> rusqlite::Result<bool> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT scope, target_key FROM lock WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((scope, target)) = row else {
        return Ok(false);
    };
    if scope == "library" {
        // 库级锁只能由 owner 解
        return release(conn, id, owner);
    }
    // 任意父级锁在场就不许解子级锁（沿用「库级锁存在时曲目级解锁拒绝」并推广到继承链）。
    let parent: i64 = conn
        .query_row(
            "SELECT count(*) FROM lock WHERE scope='library' AND target_key=?1",
            params![track_library.to_string()],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if parent > 0 {
        return Ok(false);
    }
    if scope == "track" || scope == "field" {
        let tid = target
            .as_deref()
            .and_then(|k| if scope == "track" { k.parse::<i64>().ok() } else { k.split_once(':').and_then(|(t, _)| t.parse::<i64>().ok()) });
        if let Some(tid) = tid {
            let inherited = effective_locks(conn, tid, track_library)?;
            if inherited
                .iter()
                .any(|l| LockScope::parse(&l.scope).is_some_and(|s| s.depth() < LockScope::Track.depth()))
            {
                return Ok(false);
            }
        }
    }
    release(conn, id, owner)
}

/// 一次写入的动作类型：决定哪些 effect 适用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// 写标签字段（接受建议 / 写入文件）
    WriteField,
    /// 整理归档的移动
    Move,
    /// 侧车文件写入
    Sidecar,
}

/// 按 (kind, effect, scope) 判一条锁是否拦下这次操作，返回审计原因。
///
/// Q14：业务锁只挡自动来源的**字段写入**；engine/selfprotect 一律挡。
/// 移动与侧车是用户显式设置「不许做」的禁令，业务锁同样生效。
pub fn blocking_reason(
    lock: &LockRow,
    manual: bool,
    op: Op,
    field: Option<&str>,
    overwrite: bool,
) -> Option<String> {
    let scope = LockScope::parse(&lock.scope)?;
    if scope == LockScope::Field {
        let locked_field = lock
            .target_key
            .as_deref()
            .and_then(|k| k.split_once(':'))
            .map(|(_, f)| f);
        if field.is_none() || locked_field != field {
            // 整首级准入不因单个字段锁失败；字段锁由逐字段过滤处理。
            return None;
        }
    }
    let applies = match Effect::parse(&lock.effect).unwrap_or(Effect::Readonly) {
        Effect::Readonly => true,
        Effect::NoOverwrite => op == Op::WriteField && overwrite,
        Effect::NoMove => op == Op::Move,
        Effect::NoSidecar => op == Op::Sidecar,
    };
    if !applies {
        return None;
    }
    if manual && op == Op::WriteField && lock.kind == LockKind::Business.as_str() {
        return None;
    }
    Some(format!("locked:{}", scope.as_str()))
}

/// 曲目所属库 id（继承链入口）；曲目不存在时 None。
pub fn library_of(conn: &Connection, track_id: i64) -> Option<i64> {
    conn.query_row(
        "SELECT library_id FROM track WHERE id=?1",
        params![track_id],
        |r| r.get(0),
    )
    .ok()
}

/// 便捷入口：查继承链并给出第一条拦下的原因（None = 放行）。
pub fn blocked_for_track(
    conn: &Connection,
    track_id: i64,
    library_id: i64,
    manual: bool,
    op: Op,
    field: Option<&str>,
    overwrite: bool,
) -> rusqlite::Result<Option<String>> {
    let locks = effective_locks(conn, track_id, library_id)?;
    Ok(locks
        .iter()
        .find_map(|l| blocking_reason(l, manual, op, field, overwrite)))
}

/// 磁盘余量闸：≥5% 且 ≥2GB 才允许 L2/L3。
pub fn disk_headroom_ok(free_bytes: u64, total_bytes: u64) -> bool {
    const MIN_FREE: u64 = 2 * 1024 * 1024 * 1024;
    if total_bytes == 0 {
        return true;
    }
    free_bytes >= MIN_FREE && (free_bytes as f64 / total_bytes as f64) >= 0.05
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn db(name: &str) -> (Connection, PathBuf) {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-locks-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        (conn, dir)
    }

    fn track(conn: &Connection, lib: i64, rel: &str, aa: &str, al: &str) {
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (?1,'L','/m')",
            params![lib],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1,?1,?2,?2)",
            params![lib, rel],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, album_artist, album) VALUES (1,?1,?2)",
            params![aa, al],
        )
        .unwrap();
    }

    fn lock(conn: &Connection, kind: &str, effect: &str, scope: &str, key: &str) -> LockRow {
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner) VALUES (?1,?2,?3,?4,'u')",
            params![kind, effect, scope, key],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        conn.query_row(
            "SELECT id, kind, scope, effect, target_key, owner, expires_at FROM lock WHERE id=?1",
            params![id],
            row_from_db,
        )
        .unwrap()
    }

    #[test]
    fn only_one_owner_can_hold_a_lock() {
        let (conn, dir) = db("exclusive");
        assert!(
            acquire(
                &conn,
                LockKind::Engine,
                LockScope::Track,
                Some("1"),
                "jobA",
                None
            )
            .unwrap()
        );
        assert!(
            !acquire(
                &conn,
                LockKind::Engine,
                LockScope::Track,
                Some("1"),
                "jobB",
                None
            )
            .unwrap(),
            "并发写只允许一个成功"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_owner_cannot_release() {
        let (conn, dir) = db("owner");
        acquire(
            &conn,
            LockKind::Business,
            LockScope::Track,
            Some("1"),
            "user",
            None,
        )
        .unwrap();
        let id: i64 = conn
            .query_row("SELECT id FROM lock", [], |r| r.get(0))
            .unwrap();
        assert!(!release(&conn, id, "someone-else").unwrap());
        assert!(release(&conn, id, "user").unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn library_lock_covers_tracks_and_blocks_track_release() {
        let (conn, dir) = db("inherit");
        acquire(
            &conn,
            LockKind::Business,
            LockScope::Library,
            Some("7"),
            "user",
            None,
        )
        .unwrap();
        assert!(is_locked(&conn, 1, 7).unwrap(), "库级锁必须覆盖曲目");
        assert!(!is_locked(&conn, 1, 8).unwrap(), "别的库不受影响");

        // 曲目锁存在时，库锁在场 → 不允许解曲目锁
        acquire(
            &conn,
            LockKind::Engine,
            LockScope::Track,
            Some("1"),
            "job",
            None,
        )
        .unwrap();
        let track_lock: i64 = conn
            .query_row("SELECT id FROM lock WHERE scope='track'", [], |r| r.get(0))
            .unwrap();
        assert!(
            !can_release(&conn, track_lock, "job", 7).unwrap(),
            "父级(库)锁在场时子级不得解锁"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// ADR-0002：五档作用域沿继承链全部生效，顺序是 库→目录→专辑→曲目→字段。
    #[test]
    fn five_scopes_are_collected_along_inheritance_chain() {
        let (conn, dir) = db("five-scopes");
        track(&conn, 7, "周杰伦/叶惠美/01 晴天.flac", "周杰伦", "叶惠美");
        lock(&conn, "business", "readonly", "library", "7");
        lock(&conn, "business", "nomove", "dir", "周杰伦/叶惠美");
        lock(&conn, "business", "nooverwrite", "album", &album_key(Some("周杰伦"), Some("叶惠美")));
        lock(&conn, "business", "readonly", "track", "1");
        lock(&conn, "business", "nooverwrite", "field", &field_key(1, "title"));

        let got = effective_locks(&conn, 1, 7).unwrap();
        let scopes: Vec<&str> = got.iter().map(|l| l.scope.as_str()).collect();
        assert_eq!(
            scopes,
            vec!["library", "dir", "album", "track", "field"],
            "五档锁都要进入生效链，且按继承顺序"
        );
        assert_eq!(got[1].effect, "nomove");
        assert_eq!(got[4].effect, "nooverwrite");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 四种 effect 的准入判定：readonly 挡一切；nooverwrite 只挡覆盖；
    /// nomove 只挡移动；nosidecar 只挡侧车。
    #[test]
    fn four_effects_decide_admission() {
        let (conn, dir) = db("effects");
        track(&conn, 7, "a.flac", "", "");
        let ro = lock(&conn, "business", "readonly", "track", "1");
        let now = lock(&conn, "business", "nooverwrite", "field", &field_key(1, "title"));
        let nm = lock(&conn, "business", "nomove", "dir", "");
        let ns = lock(&conn, "business", "nosidecar", "album", "");

        assert!(blocking_reason(&ro, false, Op::WriteField, None, false).is_some());
        assert!(blocking_reason(&ro, false, Op::Move, None, false).is_some());
        assert!(blocking_reason(&ro, false, Op::Sidecar, None, false).is_some());
        assert!(blocking_reason(&now, false, Op::WriteField, Some("title"), true).is_some());
        assert!(blocking_reason(&now, false, Op::WriteField, Some("title"), false).is_none());
        assert!(blocking_reason(&nm, false, Op::Move, None, false).is_some());
        assert!(blocking_reason(&nm, false, Op::WriteField, None, true).is_none());
        assert!(blocking_reason(&ns, false, Op::Sidecar, None, false).is_some());
        assert!(blocking_reason(&ns, false, Op::WriteField, None, true).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Q14：业务锁不挡手动编辑；工程锁/自保锁挡手动。
    #[test]
    fn business_lock_skips_manual_but_engine_and_selfprotect_block_it() {
        let (conn, dir) = db("manual");
        track(&conn, 7, "a.flac", "", "");
        let biz = lock(&conn, "business", "readonly", "track", "1");
        let engine = lock(&conn, "engine", "readonly", "library", "7");
        let selfp = lock(&conn, "selfprotect", "readonly", "field", &field_key(1, "title"));

        assert!(blocking_reason(&biz, true, Op::WriteField, None, false).is_none());
        assert!(blocking_reason(&biz, false, Op::WriteField, None, false).is_some());
        assert!(blocking_reason(&engine, true, Op::WriteField, None, false).is_some());
        assert!(
            blocking_reason(&selfp, true, Op::WriteField, Some("title"), false).is_some(),
            "自保的字段锁同样挡手动"
        );
        // 移动类操作不享手动豁免
        assert!(blocking_reason(&biz, true, Op::Move, None, false).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn expired_locks_are_purged() {
        let (conn, dir) = db("ttl");
        acquire(
            &conn,
            LockKind::SelfProtect,
            LockScope::Track,
            Some("9"),
            "upgrade",
            Some(-1),
        )
        .unwrap();
        assert_eq!(purge_expired(&conn).unwrap(), 1);
        assert!(
            acquire(
                &conn,
                LockKind::SelfProtect,
                LockScope::Track,
                Some("9"),
                "upgrade2",
                None
            )
            .unwrap()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disk_headroom_gate() {
        let gb = 1024u64 * 1024 * 1024;
        assert!(disk_headroom_ok(100 * gb, 200 * gb));
        assert!(!disk_headroom_ok(gb, 200 * gb), "低于 2GB 必须停");
        assert!(!disk_headroom_ok(5 * gb, 200 * gb), "低于 5% 必须停");
        assert!(disk_headroom_ok(0, 0), "未知总量不阻拦");
    }
}
