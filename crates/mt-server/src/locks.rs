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
//!
//! 两条容易踩空的地方（代码评审 F8/F9）：
//! - **TTL 真的会到期**：`expires_at` 是毫秒（与 `now_ms() + ttl_ms` 同单位），
//!   取锁时一律过滤掉已过期的行；过期锁还在库里就会永远挡着写入。
//! - **目录锁按前缀命中**：锁住 A 目录要管到 A/B 子目录（§20.1 继承链），
//!   否则「锁住目录」对绝大多数曲目形同虚设。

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Effect {
    /// 一切写入与移动都拒绝
    #[default]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockScope {
    Library,
    /// 目录：target_key = 相对库根的目录路径（如 `陆云舟/晨雾岭`）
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

/// 目录级锁的 `target_key`：相对库根的**目录**路径（如 `陆云舟/晨雾岭`）。
///
/// 归一走 `path_key` 的同一套规则（`mt_scan::normalize_key`：反斜杠→斜杠、
/// 压连续分隔符、转小写），只多去掉开头的 `./` 与首尾斜杠。
/// 不另立一套规则：目录锁的 key 与曲目的 `path_key` 是同一类标识（相对库根的路径），
/// 归一不一致就会让「同一个目录」分裂成两条锁，其中一条永远匹配不到任何曲目
/// （虚假的安全感：用户以为锁住了，其实没锁住）。
pub fn dir_key(dir_path: &str) -> String {
    normalize_rel_path(dir_path)
}

/// 相对库根路径的归一：与 `path_key` 同规则（见 `dir_key`）。
fn normalize_rel_path(rel: &str) -> String {
    let trimmed = rel.trim().replace('\\', "/");
    let trimmed = trimmed.trim_start_matches("./");
    mt_scan::normalize_key(trimmed)
}

/// 曲目的**祖先目录**（归一后）：`a/b/c.flac` → `["a", "a/b"]`。
///
/// 目录作用域按**前缀**命中（§20.1 继承链）：锁住 A 目录必须管到 A/B 子目录。
/// 按路径段对齐（不是字符串前缀），所以「合集/20」不会命中「合集/2020」。
fn dir_ancestor_keys(rel_path: &str) -> Vec<String> {
    let norm = normalize_rel_path(rel_path);
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        // 直接躺在库根下的文件：没有祖先目录
        return Vec::new();
    }
    let mut out = Vec::with_capacity(parts.len() - 1);
    let mut acc = String::new();
    for p in &parts[..parts.len() - 1] {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(p);
        out.push(acc.clone());
    }
    out
}

fn normalize_part(s: &str) -> String {
    // `split_whitespace` 自己吃首尾空白，不必再 trim（clippy: trim_split_whitespace）
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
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
///
/// **过期锁不算**：TTL 到期后锁自动解除（§20.1「TTL 锁到期自动解除」），
/// 还在库里就等于永远挡着写入。
pub fn field_lock_rows(conn: &Connection, track_id: i64) -> rusqlite::Result<Vec<LockRow>> {
    let prefix = format!("{track_id}:");
    let mut stmt = conn.prepare(
        "SELECT id, kind, scope, effect, target_key, owner, expires_at FROM lock
         WHERE scope = 'field' AND target_key LIKE ?1
           AND (expires_at IS NULL OR expires_at > ?2)
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![format!("{prefix}%"), now_ms()], row_from_db)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|l| {
            l.target_key
                .as_deref()
                .is_some_and(|k| k.starts_with(&prefix))
        })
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
    acquire_with_effect(
        conn,
        kind,
        scope,
        Effect::Readonly,
        target_key,
        owner,
        ttl_ms,
    )
}

/// 三维锁的加锁入口：成功 true，已被占用 false。
///
/// 先清一遍过期锁：**过期锁还占着 UNIQUE(kind, effect, scope, target_key) 的名额**，
/// 不清的话同一条 TTL 锁到期后再也加不上（用户只能等重启）。
pub fn acquire_with_effect(
    conn: &Connection,
    kind: LockKind,
    scope: LockScope,
    effect: Effect,
    target_key: Option<&str>,
    owner: &str,
    ttl_ms: Option<i64>,
) -> rusqlite::Result<bool> {
    let _ = purge_expired_if_any(conn);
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

/// 清理过期锁（TTL 到期）。
///
/// `expires_at` 单位是**毫秒**（写入时是 `now_ms() + ttl_ms`）：
/// 用秒级时钟（`unixepoch()`）去比会永远成立，过期锁就永远解不掉。
/// 幂等，锁表很小。
pub fn purge_expired(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM lock WHERE expires_at IS NOT NULL AND expires_at <= ?1",
        params![now_ms()],
    )
}

/// 清理过期锁，但只在**真有东西要清**时才开写事务。
///
/// 为什么不是直接 DELETE：准入闸门是**每首曲目**都会走的路径（整理归档扫 7 万首），
/// 无条件 DELETE 会把「读判定」变成「写事务」，还会跟扫描/指纹抢库级写锁。
/// 先做一次只读的 EXISTS 检查，没有过期锁就直接返回（常态）。
pub fn purge_expired_if_any(conn: &Connection) -> rusqlite::Result<usize> {
    let has: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lock WHERE expires_at IS NOT NULL AND expires_at <= ?1)",
        params![now_ms()],
        |r| r.get(0),
    )?;
    if has == 0 {
        return Ok(0);
    }
    purge_expired(conn)
}

/// 某曲目当前生效的锁（含继承链：库 → 目录 → 专辑 → 曲目 → 字段）。
///
/// `target_key` 的推导只依赖曲目行与 tag 行，不要求调用方知道目录/专辑名，
/// 这样所有写入路径只要传 track_id + library_id 就会看到同一条继承链。
///
/// 两条判定规则：
/// - **过期锁不算数**：TTL 到期即自动解除（§20.1）。`expires_at` 是毫秒。
/// - **目录锁按前缀命中**：锁住 `陆云舟` 同样管到 `陆云舟/晨雾岭/01 晚风.flac`
///   （§20.1 继承链）。目录锁在 Rust 侧按归一后的祖先目录比对，
///   按路径段对齐，「合集/20」不会命中「合集/2020」。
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
    let (rel_path, album) = match chain {
        Some((rel, aa, al)) => (rel, album_key(aa.as_deref(), al.as_deref())),
        None => (String::new(), String::new()),
    };
    let mut stmt = conn.prepare(
        "SELECT id, kind, scope, effect, target_key, owner, expires_at FROM lock
         WHERE (expires_at IS NULL OR expires_at > ?1)
           AND ( (scope='library' AND target_key=?2)
              OR (scope='dir')
              OR (scope='album' AND target_key=?3)
              OR (scope='track' AND target_key=?4)
              OR (scope='field' AND target_key LIKE ?5) )
         ORDER BY CASE scope
             WHEN 'library' THEN 0 WHEN 'dir' THEN 1 WHEN 'album' THEN 2
             WHEN 'track' THEN 3 WHEN 'field' THEN 4 ELSE 5 END, id",
    )?;
    let rows = stmt
        .query_map(
            params![
                now_ms(),
                library_id.to_string(),
                album,
                track_id.to_string(),
                format!("{track_id}:%")
            ],
            row_from_db,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    // 目录锁：曲目的相对路径落在锁定目录之下即命中（含多级子目录）。
    let ancestors = dir_ancestor_keys(&rel_path);
    Ok(rows
        .into_iter()
        .filter(|l| {
            if l.scope != "dir" {
                return true;
            }
            let Some(key) = l.target_key.as_deref() else {
                return false;
            };
            let key = normalize_rel_path(key);
            !key.is_empty() && ancestors.iter().any(|a| a == &key)
        })
        .collect())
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
    // 过期锁不在场（TTL 到期即解除），否则一条到期的库锁会永久堵死子级解锁。
    let parent: i64 = conn
        .query_row(
            "SELECT count(*) FROM lock WHERE scope='library' AND target_key=?1
             AND (expires_at IS NULL OR expires_at > ?2)",
            params![track_library.to_string(), now_ms()],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if parent > 0 {
        return Ok(false);
    }
    if scope == "track" || scope == "field" {
        let tid = target.as_deref().and_then(|k| {
            if scope == "track" {
                k.parse::<i64>().ok()
            } else {
                k.split_once(':').and_then(|(t, _)| t.parse::<i64>().ok())
            }
        });
        if let Some(tid) = tid {
            let inherited = effective_locks(conn, tid, track_library)?;
            if inherited.iter().any(|l| {
                LockScope::parse(&l.scope).is_some_and(|s| s.depth() < LockScope::Track.depth())
            }) {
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
///
/// 这是**写入准入闸门**（`patches::write_admission`）与整理归档的判定入口，
/// 所以过期锁的清理放在这里顺手做掉：
/// - 选这里而不是后台 worker，是因为闸门是**唯一**「锁会不会挡住写入」说了算的地方，
///   在这里清理能保证「锁挡住写入」与「锁已从库里消失」不会各说各话；
/// - 清理是幂等的（先只读看一眼，有才删），常态下不产生写事务；
/// - 不用再加一个后台线程（少一个要管生命周期的常驻任务）。
///
/// 清理失败也不影响判定：`effective_locks` 自己会过滤过期锁。
pub fn blocked_for_track(
    conn: &Connection,
    track_id: i64,
    library_id: i64,
    manual: bool,
    op: Op,
    field: Option<&str>,
    overwrite: bool,
) -> rusqlite::Result<Option<String>> {
    if let Err(e) = purge_expired_if_any(conn) {
        tracing::debug!(error = %e, "locks: 清理过期锁失败（不影响判定）");
    }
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

/// 「现在」的毫秒时钟（与 `lock.expires_at` 同单位）。
///
/// **全仓只此一处**：`expires_at` 是毫秒，任何拿 `unixepoch()`（秒）去比的判定
/// 都会恒真，过期锁就永远解不掉（#641 就是这么把过期锁算进「已锁定」的）。
/// 路由层要判定锁是否过期，一律调它，不要再现算一套。
pub(crate) fn now_ms() -> i64 {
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

    /// 库里还剩多少条锁（用来验证过期锁有没有被清掉）。
    fn lock_count(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM lock", [], |r| r.get(0))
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
        track(&conn, 7, "陆云舟/晨雾岭/01 晚风.flac", "陆云舟", "晨雾岭");
        lock(&conn, "business", "readonly", "library", "7");
        lock(&conn, "business", "nomove", "dir", "陆云舟/晨雾岭");
        lock(
            &conn,
            "business",
            "nooverwrite",
            "album",
            &album_key(Some("陆云舟"), Some("晨雾岭")),
        );
        lock(&conn, "business", "readonly", "track", "1");
        lock(
            &conn,
            "business",
            "nooverwrite",
            "field",
            &field_key(1, "title"),
        );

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
        let now = lock(
            &conn,
            "business",
            "nooverwrite",
            "field",
            &field_key(1, "title"),
        );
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
        let selfp = lock(
            &conn,
            "selfprotect",
            "readonly",
            "field",
            &field_key(1, "title"),
        );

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

    /// F8：TTL 锁到期自动解除（§20.1）——过期的锁不再进入生效链、不再挡写入。
    #[test]
    fn expired_lock_does_not_block_writes() {
        let (conn, dir) = db("ttl-expired");
        track(&conn, 7, "陆云舟/晨雾岭/01 晚风.flac", "陆云舟", "晨雾岭");
        acquire(
            &conn,
            LockKind::SelfProtect,
            LockScope::Track,
            Some("1"),
            "upgrade",
            Some(-1), // 已经到期
        )
        .unwrap();
        assert!(
            effective_locks(&conn, 1, 7).unwrap().is_empty(),
            "过期锁不该进入生效链"
        );
        assert!(!is_locked(&conn, 1, 7).unwrap());
        assert!(
            blocked_for_track(&conn, 1, 7, false, Op::WriteField, None, false)
                .unwrap()
                .is_none(),
            "过期锁不该挡住写入"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F8：过期锁要有清理路径——准入闸门（写入判定入口）顺手清掉它。
    #[test]
    fn expired_lock_is_purged_at_the_admission_gate() {
        let (conn, dir) = db("ttl-purge");
        track(&conn, 7, "a.flac", "", "");
        acquire(
            &conn,
            LockKind::SelfProtect,
            LockScope::Track,
            Some("1"),
            "upgrade",
            Some(-1),
        )
        .unwrap();
        assert_eq!(lock_count(&conn), 1, "刚加的锁还在库里");
        assert!(
            blocked_for_track(&conn, 1, 7, false, Op::WriteField, None, false)
                .unwrap()
                .is_none()
        );
        assert_eq!(lock_count(&conn), 0, "过期锁应在闸门处被清掉");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F8：过期锁还占着 UNIQUE 的名额，不清就再也加不上同一把锁。
    #[test]
    fn expired_lock_can_be_reacquired() {
        let (conn, dir) = db("ttl-reacquire");
        track(&conn, 7, "a.flac", "", "");
        acquire(
            &conn,
            LockKind::SelfProtect,
            LockScope::Track,
            Some("1"),
            "upgrade",
            Some(-1),
        )
        .unwrap();
        assert!(
            acquire(
                &conn,
                LockKind::SelfProtect,
                LockScope::Track,
                Some("1"),
                "upgrade2",
                None
            )
            .unwrap(),
            "过期锁到期后应能被新锁接管"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F8：字段级锁同样受 TTL 约束。
    #[test]
    fn expired_field_lock_is_ignored() {
        let (conn, dir) = db("ttl-field");
        track(&conn, 7, "a.flac", "", "");
        acquire(
            &conn,
            LockKind::Business,
            LockScope::Field,
            Some(&field_key(1, "title")),
            "u",
            Some(-1),
        )
        .unwrap();
        assert!(
            field_lock_rows(&conn, 1).unwrap().is_empty(),
            "过期字段锁不该生效"
        );
        assert!(field_locks(&conn, 1).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F9：§20.1 继承链——锁住 A 目录必须管到 A/B 子目录里的曲目。
    #[test]
    fn dir_lock_covers_subdirectories() {
        let (conn, dir) = db("dir-prefix");
        track(&conn, 7, "陆云舟/晨雾岭/01 晚风.flac", "陆云舟", "晨雾岭");
        lock(&conn, "business", "readonly", "dir", "陆云舟");
        let got = effective_locks(&conn, 1, 7).unwrap();
        assert_eq!(got.len(), 1, "锁住父目录应命中子目录里的曲目");
        assert_eq!(got[0].scope, "dir");
        // 锁到曲目所在目录本身同样命中
        conn.execute("DELETE FROM lock", []).unwrap();
        lock(&conn, "business", "readonly", "dir", "陆云舟/晨雾岭");
        assert_eq!(
            effective_locks(&conn, 1, 7).unwrap().len(),
            1,
            "锁到曲目所在目录应命中"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F9：按**路径段**对齐，不是字符串前缀——「合集/20」不该命中「合集/2020」。
    #[test]
    fn dir_lock_matches_by_path_segment() {
        let (conn, dir) = db("dir-segments");
        track(&conn, 7, "合集/2020/01.flac", "", "");
        lock(&conn, "business", "readonly", "dir", "合集/20");
        assert!(
            effective_locks(&conn, 1, 7).unwrap().is_empty(),
            "「合集/20」不该命中「合集/2020」"
        );
        conn.execute("DELETE FROM lock", []).unwrap();
        lock(&conn, "business", "readonly", "dir", "合集/2020");
        assert_eq!(effective_locks(&conn, 1, 7).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F9：目录锁的大小写/分隔符归一与 `path_key` 同规则。
    #[test]
    fn dir_lock_matching_uses_path_key_normalization() {
        let (conn, dir) = db("dir-case");
        track(&conn, 7, "ECHOWAVE/张三/01.flac", "", "");
        lock(&conn, "business", "readonly", "dir", "echowave");
        assert_eq!(
            effective_locks(&conn, 1, 7).unwrap().len(),
            1,
            "大小写不同应命中（与 path_key 同规则）"
        );
        assert_eq!(dir_key("A//B\\C/"), "a/b/c");
        assert_eq!(dir_key("./A/B"), "a/b");
        assert_eq!(dir_key("陆云舟/晨雾岭"), "陆云舟/晨雾岭");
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
