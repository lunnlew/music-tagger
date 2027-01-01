//! 扫描入库（UI 真实数据的地基）：扫描根目录 → 写 track/tag/tag_version。
//!
//! 规则：
//! - 只入库音频扩展名；读标签失败不算失败（记 read_failed，track 仍入库，便于「无标签」统计）；
//! - 已存在的 track 按 path_key 更新 size/mtime/rel_path；
//! - 标签哈希变化才新增版本（初次入库必建版本），避免重复扫描产生版本洪水。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use rusqlite::{Connection, params};

use mt_core::{TagSet, TrackId};

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ScanImportReport {
    /// 被用户取消（未跑完）
    #[serde(default)]
    pub cancelled: bool,
    /// 标签读不出来、用文件名推断的曲目数
    #[serde(default)]
    pub inferred: u64,
    pub files: u64,
    pub audio: u64,
    /// 遍历阶段就写进库的曲目数（用户此时已能看到它们）
    #[serde(default)]
    pub indexed: u64,
    /// 推迟到后台补全的标签数（服务端扫描 = 不阻塞等标签）
    #[serde(default)]
    pub tags_deferred: u64,
    /// 这次扫描发现已经不存在的曲目数（标记为 missing，不再当 active）
    #[serde(default)]
    pub missing: u64,
    pub added: u64,
    pub updated: u64,
    pub unchanged: u64,
    pub read_failed: u64,
    /// 同名但大小写不同、实际是同一个目录的条目数（遍历只走了一份）
    #[serde(default)]
    pub case_aliases: u64,
    pub versions: u64,
    pub elapsed_ms: u64,
}

pub fn is_audio(rel: &str) -> bool {
    // 白名单只有一份：mt-tagger 的格式能力表。这里以前手写 10 种，
    // 比扫描器少了 mpc/asf/dsf/aif，两处口径不一致时「扫描发现了、入库却说不算音频」。
    Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(mt_tagger::formats::is_audio_ext)
}

fn library_for_root(conn: &Connection, root: &Path) -> Option<i64> {
    let root_s = root.to_string_lossy().replace('\\', "/");
    conn.query_row(
        "SELECT library_id FROM library_root WHERE replace(path,'\\','/')=?1 LIMIT 1",
        params![root_s],
        |r| r.get(0),
    )
    .ok()
}

/// 扫描一个根并入库。`library_id` 为空时按根反查，仍查不到则用第一个库。
pub fn import_root(
    db: &std::sync::Mutex<Connection>,
    root: &Path,
    library_id: Option<i64>,
) -> Result<ScanImportReport, rusqlite::Error> {
    // 一次性动作（测试/CLI/导出）要完整结果：扫描里直接读标签
    import_root_controlled(db, root, library_id, true, |_, _| true)
}

/// 带进度与取消的扫描：`on_progress(已处理, 总数)` 返回 false 表示取消。
///
/// 传 `Mutex<Connection>` 而不是 `&Connection`：大库扫描要跑几分钟，
/// 全程持锁会把整个服务卡住（连进度都查不到）。这里改成每个文件单独加锁，
/// 扫描期间其它接口照常响应。
pub fn import_root_controlled(
    db: &std::sync::Mutex<Connection>,
    root: &Path,
    library_id: Option<i64>,
    read_tags: bool,
    mut on_progress: impl FnMut(usize, usize) -> bool,
) -> Result<ScanImportReport, rusqlite::Error> {
    let start = Instant::now();
    let mut rep = ScanImportReport::default();
    let lib = {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        library_id
            .or_else(|| library_for_root(&conn, root))
            .or_else(|| {
                conn.query_row("SELECT id FROM library ORDER BY id LIMIT 1", [], |r| {
                    r.get(0)
                })
                .ok()
            })
    };
    let Some(lib) = lib else {
        return Ok(rep);
    };
    // 本根在 library_root 里的 id：多根库必须把曲目绑到**自己的**根，否则后续
    // 读文件（封面/补标签/指纹/写盘）只会拿第一个根拼 rel_path，非首根的曲目
    // 全部报「找不到路径」（NAS 全量只读测试 D2）。取不到就保持 NULL，
    // resolve_path 会退化为「逐个根探测」的兼容路径。
    let root_id: Option<i64> = {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let root_s = root.to_string_lossy().replace('\\', "/");
        conn.query_row(
            "SELECT id FROM library_root
             WHERE library_id=?1 AND replace(path,'\\','/')=?2
             ORDER BY id LIMIT 1",
            params![lib, root_s],
            |r| r.get(0),
        )
        .ok()
    };

    let prev: HashMap<String, (u64, i64)> = HashMap::new();
    // 用于事后判断"哪些曲目这次没被看见"：扫描期间被看见的都会把
    // last_seen_at 刷成本次时间点，没看见的仍旧是旧值。
    let scan_started: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // 遍历阶段也回报进度：total=0 表示"还在数文件"，前端据此显示“正在遍历目录”
    let cancelled_walk = std::cell::Cell::new(false);
    // 遍历中就把元数据写库：用户不必等整棵树 + 全部标签读完才看见曲目
    let mut indexed = 0i64;
    // 遍历阶段新建的 path_key：标签阶段会再查到这些行，必须认得出来，
    // 否则它们会被重复记成「未变」，报告里出现「新增 2 + 未变 16 > 音频 16」。
    let mut walk_inserted: HashSet<String> = HashSet::new();
    let rules = mt_scan::ScanRules {
        read_tags,
        // 每库的排除目录：以前只存不读，扫描时完全不生效
        exclude_paths: {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            crate::libraries::excludes_of(&conn, lib)
        },
        ..Default::default()
    };
    let (entries, skipped_dirs, stats, walk_cancelled) = mt_scan::scan_streaming_with(
        root,
        &rules,
        &prev,
        // 线程数来自界面配置（界面 > 环境变量 > 默认）
        crate::config::cached_i64("scan.read_threads").map(|n| n.max(1) as usize),
        |batch: &[mt_scan::ScanEntry]| {
            // 锁被毒化也要继续（`if let Ok` 会静默跳过写入，表现为数据凭空消失）；
            // 写失败要**留日志**：以前 `unwrap_or(0)` 把 `database is locked` 吞掉了，
            // 现场只能看到指纹那边报错，看不出到底是谁在抢写锁。
            {
                let conn = db.lock().unwrap_or_else(|e| e.into_inner());
                match upsert_meta_batch(&conn, lib, root_id, batch, &mut walk_inserted) {
                    Ok(n) => indexed += n,
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            batch = batch.len(),
                            "scan: 入库批次失败（可能被其它写者占锁）"
                        );
                    }
                }
            }
            true
        },
        |seen| {
            let go = on_progress(seen, 0);
            if !go {
                cancelled_walk.set(true);
            }
            go
        },
    );
    rep.indexed = indexed.max(0) as u64;
    rep.tags_deferred = stats.tags_deferred;
    // 同名但大小写不同的目录（如 ECHOWAVE / Echowave）：遍历只走了一份、跳过了重复那份，
    // 计数带出去让界面能提示「库里有重复目录」，而不是静默少算。
    rep.case_aliases = stats.case_aliases;
    if walk_cancelled {
        rep.cancelled = true;
        rep.files = stats.files;
        rep.elapsed_ms = start.elapsed().as_millis() as u64;
        return Ok(rep);
    }
    rep.files = stats.files;
    rep.audio = stats.audio;

    // 对账：这次扫描覆盖的是整条库根，且遍历没有因为权限/IO 跳过目录，
    // 那么"没被看见且状态仍 active"的曲目就是真的不在了。
    // 之前完全不做这件事：文件被删/改名后记录永远停在 active，界面上一直显示。
    // 只有"一个目录都没读不动"才敢判定消失；
    // stats.skipped 统计的是被跳过的条目（含非音频文件），不能拿来当判据。
    if let Ok(conn) = db.lock() {
        // 有目录读不动时，不能笼统地说"没看见就是没了"——
        // 精确做法：把这些目录下的曲目排除掉，其余照常判定。
        let mut clauses: Vec<String> = vec![
            "library_id = ?1".to_string(),
            "status = 'active'".to_string(),
            "COALESCE(last_seen_at, 0) < ?2".to_string(),
        ];
        let mut owned: Vec<String> = Vec::new();
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![&lib, &scan_started];
        for (d, reason) in skipped_dirs.iter().take(50) {
            let idx = owned.len() + 3;
            let esc = d.replace('\\', "/").replace('%', "\\%").replace('_', "\\_");
            clauses.push(format!(
                "replace(rel_path, '\\', '/') NOT LIKE ?{idx} ESCAPE '\\'"
            ));
            owned.push(format!("{esc}/%"));
            if !reason.contains("非音频") {
                tracing::warn!(dir = %d, reason = %reason, "scan: 条目读不动，其下曲目不判定为消失");
            }
        }
        for o in &owned {
            params.push(o);
        }
        let sql = format!(
            "UPDATE track SET status = 'missing' WHERE {}",
            clauses.join(" AND ")
        );
        let gone = conn.execute(&sql, params.as_slice()).unwrap_or(0);
        rep.missing = gone as u64;
        let cand: i64 = conn
            .query_row(
                "SELECT count(*) FROM track WHERE library_id = ?1 AND status = 'active'
                    AND COALESCE(last_seen_at, 0) < ?2",
                rusqlite::params![lib, scan_started],
                |r| r.get(0),
            )
            .unwrap_or(-1);
        tracing::info!(
            lib,
            scan_started,
            skipped = skipped_dirs.len(),
            cand,
            gone,
            "scan reconcile"
        );
    }

    let total_audio = entries.iter().filter(|e| is_audio(&e.rel_path)).count();
    let mut done = 0usize;
    // 每批 512 首：track 更新/插入 + tag 行 + 字段来源在**同一个事务**里落库，
    // 整批只持锁一次、只提交一次。真实 NAS 上第二遍原来每首一次 autocommit
    // UPDATE、每首一次 FTS 全表扫触发器、每 512 首才成批写标签，只有 54–56 首/s；
    // 合批事务后写库成本从「按首」降到「按批」。
    const TAG_BATCH: usize = 512;
    let mut batch: Vec<mt_scan::ScanEntry> = Vec::with_capacity(TAG_BATCH);
    for e in entries {
        if !is_audio(&e.rel_path) {
            continue;
        }
        done += 1;
        // 每 20 个回报一次进度；返回 false 就停下
        if (done.is_multiple_of(20) || done == total_audio) && !on_progress(done, total_audio) {
            rep.cancelled = true;
            break;
        }
        batch.push(e);
        if batch.len() >= TAG_BATCH {
            process_audio_batch(
                db,
                lib,
                root_id,
                &mut batch,
                read_tags,
                &walk_inserted,
                &mut rep,
            )?;
        }
    }
    // 收尾：写掉不足一批的部分（取消时同样落掉已通过进度回调的那部分）
    if !batch.is_empty() {
        process_audio_batch(
            db,
            lib,
            root_id,
            &mut batch,
            read_tags,
            &walk_inserted,
            &mut rep,
        )?;
    }

    // 用户关心的「新增 N 首」= 遍历阶段已入库的 + 标签阶段补建的（后者通常为 0）
    rep.added += rep.indexed;
    rep.elapsed_ms = start.elapsed().as_millis() as u64;
    Ok(rep)
}

/// 处理一批音频（≤ `TAG_BATCH` 首）：查已有 track → 更新/插入元数据 →
/// 推断/写标签 → 补字段来源，全部放在**一个写事务**里。
///
/// 语义与逐首处理完全一致（大小/时间未测时不覆盖真实值、未变也要机会补时长、
/// 待写盘曲目保留库值、推断标签不建版本），只是把「每首一次持锁 + 一次提交」
/// 合并成「每批一次」。
fn process_audio_batch(
    db: &std::sync::Mutex<Connection>,
    lib: i64,
    root_id: Option<i64>,
    batch: &mut Vec<mt_scan::ScanEntry>,
    read_tags: bool,
    walk_inserted: &HashSet<String>,
    rep: &mut ScanImportReport,
) -> Result<(), rusqlite::Error> {
    if batch.is_empty() {
        return Ok(());
    }
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    let mut real: Vec<(i64, TagSet)> = Vec::new();
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let res = (|| -> rusqlite::Result<()> {
        let mut existing_stmt = conn.prepare_cached(
            "SELECT id, file_size, mtime, tags_hash, duration_sec FROM track WHERE library_id=?1 AND path_key=?2",
        )?;
        let mut has_tag_stmt = conn.prepare_cached("SELECT 1 FROM tag WHERE track_id=?1")?;
        for e in batch.drain(..) {
            // 已有 track：比大小/时间
            let existing: Option<(i64, i64, i64, Option<String>, i64)> = existing_stmt
                .query_row(params![lib, e.path_key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .ok();

            // 遍历阶段刚建的行：标签阶段会以「已存在」查到它。它已经算进 indexed→added，
            // 这里只补时长/标签，**不再记一次未变或更新**，否则报告里 新增+未变 会超过音频。
            let from_walk = walk_inserted.contains(&e.path_key);
            let mut write_tags = true;
            let track_id = match existing {
                Some((id, size, mtime, _, stored_dur)) => {
                    // 遍历阶段没取元数据时 `e.size` / `e.mtime` 恒为 0（`fetch_metadata=false`，
                    // 为了 SMB 上不做「每文件一次往返」）。这时**不能拿 0 去比、更不能拿 0 去覆盖**：
                    // 库里那份是补标签时 stat 出来的真实值，覆盖回 0 会让重复文件页的
                    // 「大小 / 建议保留 / 可回收体积」全部失效，而且补标签 worker 之后
                    // 不会再碰这些行（它们已不是 InferredFrom 待办），等于永久损坏。
                    //
                    // 所以：`e.size == 0` 视为「这次没测」，只刷新 rel_path 与 last_seen_at。
                    let measured = e.size > 0;
                    if measured && size == e.size as i64 && mtime == e.mtime {
                        // 未变也要机会补时长（早期入库没有 duration）
                        if e.duration_sec > 0 && stored_dur != e.duration_sec as i64 {
                            conn.execute(
                                "UPDATE track SET duration_sec=?2 WHERE id=?1",
                                params![id, e.duration_sec],
                            )?;
                            if !from_walk {
                                rep.updated += 1;
                            }
                        } else if !from_walk {
                            rep.unchanged += 1;
                        }
                        // 早期入库（如 wma）可能只有 track 行、没有 tag 行：这类要补写标签，
                        // 否则曲库里永远显示「—」
                        if has_tag_stmt.query_row(params![id], |_| Ok(())).is_ok() {
                            write_tags = false;
                        }
                    } else if measured {
                        conn.execute(
                            "UPDATE track SET rel_path=?2, file_size=?3, mtime=?4, duration_sec=?5, root_id=COALESCE(?6, root_id), last_seen_at=unixepoch(), status='active' WHERE id=?1",
                            params![id, e.rel_path, e.size as i64, e.mtime, e.duration_sec, root_id],
                        )?;
                        // 遍历阶段插入的行可能只有 0 大小的占位（没取元数据），这里补真实值；
                        // 但它是本次「新增」的一部分，不能再记一次「更新」。
                        if !from_walk {
                            rep.updated += 1;
                        }
                    } else {
                        // 没测到大小/时间：保住库里的真实值，只认「又见到这个文件」。
                        conn.execute(
                            "UPDATE track SET rel_path=?2,
                               duration_sec=CASE WHEN ?3 > 0 THEN ?3 ELSE duration_sec END,
                               root_id=COALESCE(?4, root_id),
                               last_seen_at=unixepoch(), status='active' WHERE id=?1",
                            params![id, e.rel_path, e.duration_sec, root_id],
                        )?;
                        if !from_walk {
                            rep.unchanged += 1;
                        }
                    }
                    id
                }
                None => {
                    conn.execute(
                        "INSERT INTO track (library_id, root_id, path_key, rel_path, file_size, mtime, duration_sec, last_seen_at)
                         VALUES (?1, ?7, ?2, ?3, ?4, ?5, ?6, unixepoch())",
                        params![lib, e.path_key, e.rel_path, e.size as i64, e.mtime, e.duration_sec, root_id],
                    )?;
                    rep.added += 1;
                    conn.last_insert_rowid()
                }
            };

            if !write_tags {
                continue;
            }
            // 有内嵌标签就用真实标签；读不出来（如 wma）就用文件名推断，
            // 并在 extras 里标注 InferredFrom，避免把推断值当真实标签。
            //
            // 注意：`read_tags=false` 时这里是"还没读"而不是"读失败"——别记成
            // read_failed，否则报告里会出现「4 首读取失败」的假警报。
            let tags = match e.tags {
                Some(tags) => tags,
                None => {
                    if read_tags {
                        rep.read_failed += 1;
                    }
                    rep.inferred += 1;
                    inferred_tags(&e.rel_path)
                }
            };
            // 只有「真实标签 + 内容真的变了」才进版本链：
            // 推断值不建版本；未变化的真实标签重扫也不重复建（REVIEW 修正）。
            let changed = write_tags_inner(&conn, track_id, &tags)?;
            if changed && !tags.extras.contains_key("InferredFrom") {
                real.push((track_id, tags));
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            batch.clear();
            return Err(e);
        }
    }
    // 版本在事务外建：create_commit / save_versions_with_snapshot 内部是独立事务。
    // 一批一个 commit；真实标签逐首进版本链。
    if !real.is_empty() {
        let commit =
            mt_db::create_commit(&conn, Some(lib), "scan", Some("import")).map_err(repo_err)?;
        let payload: Vec<(TrackId, TagSet)> = real
            .iter()
            .map(|(id, tags)| (TrackId(*id), tags.clone()))
            .collect();
        match mt_db::repo::save_versions_with_snapshot(&conn, &payload, commit, None) {
            Ok(hashes) => rep.versions += hashes.len() as u64,
            Err(e) => tracing::warn!(error = %e, count = real.len(), "scan: 标签版本批量写入失败"),
        }
    }
    Ok(())
}

/// 把 TagSet 写进 tag 表并回写 track.tags_hash；返回新的哈希（不建版本）。
pub fn upsert_tag(
    conn: &Connection,
    track_id: i64,
    tags: &TagSet,
) -> Result<String, rusqlite::Error> {
    let json = mt_db::tags_json(tags).unwrap_or_default();
    let hash = mt_db::stable_hash(&json);
    upsert_tag_hashed(conn, track_id, tags, &hash)?;
    Ok(hash)
}

/// 已经算好哈希的写 tag 路径（避免同一批里重复序列化/哈希）。
fn upsert_tag_hashed(
    conn: &Connection,
    track_id: i64,
    tags: &TagSet,
    hash: &str,
) -> Result<(), rusqlite::Error> {
    let extras = serde_json::to_string(&tags.extras).unwrap_or_else(|_| "{}".into());
    mt_db::repo::upsert_tag_row(conn, track_id, tags, &extras, hash)?;
    conn.execute(
        "UPDATE track SET tags_hash=?2 WHERE id=?1",
        params![track_id, hash],
    )?;
    Ok(())
}

/// 后台补标签（Q20）：是否要给这条真实标签补建**标签级版本**。
///
/// 条件：文件真实标签与 DB `tag` 不一致，且没有**待写盘**标记。
/// 待写盘时库值领先于文件（ADR-0001），此时扫描/补标签都不许覆盖库值，
/// 也就不该把文件旧值写进版本链——记一条冲突审计后跳过。
pub fn should_backfill_tag(
    conn: &Connection,
    track_id: i64,
    tags: &TagSet,
) -> Result<bool, rusqlite::Error> {
    let pending: i64 = conn
        .query_row(
            "SELECT pending_write FROM tag WHERE track_id=?1",
            params![track_id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if pending == 1 {
        let detail =
            serde_json::json!({"reason": "pending_write", "origin": "fill-backfill"}).to_string();
        let _ = conn.execute(
            "INSERT INTO op_log (track_id, op, detail) VALUES (?1, 'scan_conflict', ?2)",
            params![track_id, detail],
        );
        return Ok(false);
    }
    let old = mt_db::repo::current_tags_from_tag_row(conn, TrackId(track_id))
        .ok()
        .flatten();
    Ok(old.as_ref() != Some(tags))
}

/// 补建一批标签级版本（Q20）：**一个 commit**，N 条 `tag_version` 挂在它下面。
///
/// 为什么要批：docs/02-data.md §21.1「一次批量操作 = 一个 commit，含 N 个
/// tag_version 条目」。逐首建 commit 时 500 首就是 500 个提交——版本链被灌水，
/// 回退一次要退 500 条。
///
/// 标签级版本：`snapshot=NULL`（没有写音频文件，零成本可撤销），
/// `commit.actor='scan'`，reason 写 `fill-backfill`，与写文件/扫描入库区分开。
/// 返回新建的版本 id（与 `items` 同序）。单曲就是「一批里只有一首」。
pub fn record_backfill_versions(
    conn: &Connection,
    items: &[(i64, TagSet)],
    library_id: Option<i64>,
) -> Result<Vec<i64>, rusqlite::Error> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    // 一批一个 commit：N 条版本挂在它下面
    let commit =
        mt_db::create_commit(conn, library_id, "scan", Some("fill-backfill")).map_err(repo_err)?;
    let payload: Vec<(TrackId, TagSet)> = items
        .iter()
        .map(|(id, tags)| (TrackId(*id), tags.clone()))
        .collect();
    mt_db::repo::save_versions_with_snapshot(conn, &payload, commit, None).map_err(repo_err)?;
    // 版本 id（每首最后一条）：一次查询一首
    let mut ids = Vec::with_capacity(items.len());
    for (id, _) in items {
        let vid: i64 = conn.query_row(
            "SELECT id FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 1",
            params![id],
            |r| r.get(0),
        )?;
        ids.push(vid);
    }
    Ok(ids)
}

/// 从相对路径推断标签：`Artist - 01. Title.flac` / `01 - Title.flac` / `Title.flac`。
/// 专辑取父目录名（根目录下则为空）。推断结果会带 `InferredFrom=filename`。
pub fn inferred_tags(rel: &str) -> TagSet {
    // 统一走 mt-core::infer：那里有完整规则（副标题、年份、合集目录、
    // 纯 ID 文件名拒绝）和单测；这里只负责把「推断」标出来（InferredFrom），
    // 全库的 SQL 靠它判断哪些曲目还需要刮削。
    let inf = mt_core::infer::from_rel_path(rel);
    if inf.confidence >= 0.6 {
        inf.tags
    } else {
        TagSet::default()
    }
}

fn repo_err(e: mt_db::RepoError) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(e))
}

/// 记录这些字段的值来自文件本身。
///
/// 扫描读到的标签是后续一切刮削的基线：没有它，界面上的核心字段
/// （标题/艺术家/专辑/年份）来源列永远是空的，用户看不出值是哪来的。
/// 只记**有值**的字段，空值不算来源。
pub fn record_file_sources(
    conn: &Connection,
    track_id: i64,
    tags: &TagSet,
    source: &str,
) -> Result<(), rusqlite::Error> {
    let mut pairs: Vec<(&str, bool)> = vec![
        ("title", tags.title.is_some()),
        ("artist", tags.artist.is_some()),
        ("album_artist", tags.album_artist.is_some()),
        ("album", tags.album.is_some()),
        ("track_no", tags.track_no.is_some()),
        ("disc_no", tags.disc_no.is_some()),
        ("year", tags.year.is_some()),
        ("genre", tags.genre.is_some()),
        ("genres", !tags.genres.is_empty()),
        ("composer", tags.composer.is_some()),
        ("lyricist", tags.lyricist.is_some()),
        ("label", tags.label.is_some()),
        ("catalog_no", tags.catalog_no.is_some()),
        ("barcode", tags.barcode.is_some()),
        ("isrc", tags.isrc.is_some()),
        ("language", tags.language.is_some()),
        ("script", tags.script.is_some()),
        ("media", tags.media.is_some()),
        ("bpm", tags.bpm.is_some()),
        ("initial_key", tags.initial_key.is_some()),
        ("disc_total", tags.disc_total.is_some()),
        ("track_total", tags.track_total.is_some()),
        ("release_date", tags.release_date.is_some()),
        ("release_country", tags.release_country.is_some()),
        ("lyrics", tags.lyrics.is_some()),
        ("comment", tags.comment.is_some()),
    ];
    pairs.retain(|(_, present)| *present);
    for (field, _) in pairs {
        mt_db::repo::record_field_source_if_absent(conn, track_id, field, source, 1.0)?;
    }
    Ok(())
}

fn write_tags_inner(
    conn: &Connection,
    track_id: i64,
    tags: &TagSet,
) -> Result<bool, rusqlite::Error> {
    // —— 脏检查分方向（ADR-0001）——
    //
    // pending_write=1：**待写盘**——库值领先于文件（用户接受过建议、还没写盘）。
    // 此时「文件与库不一致」是预期状态，不是外部改动：**保留库值，不覆盖**，
    // 待写盘标记原样保留（要落库值须走「写入文件」动作）。
    //
    // 冲突语义（Q10 已否决时间戳自动判定方向，这里不猜）：
    // 若文件后来又被外部改过，数据上与「只是库领先」无法区分——统一以库为准，
    // 但把差异记进 op_log（op='scan_conflict'），界面/日志能看出
    // 「待写盘期间文件也变过」，由用户决定接受哪个方向。
    let row: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT pending_write, tags_hash FROM tag WHERE track_id=?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let (pending, old) = match row {
        Some((pending, old)) => (pending, old),
        None => (0, None),
    };
    let file_hash = mt_db::stable_hash(&mt_db::tags_json(tags).unwrap_or_default());
    if pending == 1 {
        if old.as_deref() != Some(file_hash.as_str()) {
            tracing::info!(
                track_id,
                "scan: 待写盘曲目文件与库不同——保留库值，不覆盖（ADR-0001）"
            );
            let detail = serde_json::json!({
                "reason": "pending_write",
                "file_hash": file_hash,
            })
            .to_string();
            let _ = conn.execute(
                "INSERT INTO op_log (track_id, op, detail) VALUES (?1, 'scan_conflict', ?2)",
                params![track_id, detail],
            );
        }
        return Ok(false);
    }
    // 字段来源要分清两种"看起来都像文件里的值"：
    // - file：真的从内嵌标签读出来的
    // - filename：从文件名推断的（`InferredFrom` 标记）
    // 混为一谈会让"这个值从哪来"失去意义——真实 NAS 验证发现 99.6% 的
    // 曲目一开始只有推断值，却全被记成 file。
    let source = if tags.extras.contains_key("InferredFrom") {
        "filename"
    } else {
        "file"
    };
    // 内容未变（哈希相同）：tag 行与 FTS 索引都不必重写——重扫 7 万首时这里
    // 省掉的是每首一次 tag upsert + FTS 删除/插入。字段来源仍按「只补缺失」
    // 补一遍，历史库里缺的来源不会因为跳过 upsert 而永远补不上。
    if old.as_deref() == Some(file_hash.as_str()) {
        record_file_sources(conn, track_id, tags, source)?;
        return Ok(false);
    }
    upsert_tag_hashed(conn, track_id, tags, &file_hash)?;
    record_file_sources(conn, track_id, tags, source)?;
    Ok(true)
}

/// 补一次 `file_size` / `mtime`（只在缺失时写）。
///
/// 为什么需要它：服务端扫描为了不在 SMB 上「每文件一次网络往返」
/// （实测 255ms/文件，9.5 万文件要 6.7 小时）默认不开 `fetch_metadata`，
/// 于是 `track.file_size` 在真实扫描入库后**恒为 0**。重复文件页要按大小
/// 做「建议保留」与「可回收体积」，读到 0 就会给用户相反的建议
/// （把 20 MB 的标成副本、把 5 KB 的标成建议保留）。
///
/// 修在补标签这条路上而不是扫描遍历里：补标签本来就要打开每个文件读头尾，
/// 顺手 stat 一次几乎不增加成本，也不会把「每文件一次往返」加回目录遍历。
/// 只在 `file_size = 0` 时写，已正确的行不产生写事务。
pub fn fill_file_meta(conn: &Connection, track_id: i64, size: u64, mtime: i64) -> bool {
    if size == 0 {
        return false;
    }
    conn.execute(
        "UPDATE track SET file_size = ?2, mtime = CASE WHEN mtime = 0 THEN ?3 ELSE mtime END
         WHERE id = ?1 AND file_size = 0",
        params![track_id, size as i64, mtime],
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

/// 从磁盘取一次大小/时间并补进库（补标签路径调用）。
///
/// 抽成函数是为了**可测**：`fill_file_meta` 只被测到 SQL 谓词，
/// 「谁调用它、真的读了磁盘」没有覆盖——验证会话的反例 1 正是把调用点
/// 改成 `find(|_| false)` 后 572 条测试全绿（#491 验证轮 3 残余）。
pub fn fill_file_meta_from_disk(
    conn: &Connection,
    root: &str,
    rel_path: &str,
    track_id: i64,
) -> bool {
    let path = std::path::Path::new(root).join(rel_path);
    // 用**打开的读句柄**取元数据，不用 std::fs::metadata：后者在 Windows 上走
    // GetFileAttributesEx，SMB 服务端对大小写不敏感——同一目录下并存
    // `Song.flac` / `song.flac` 两个真文件时，两个名字都会 stat 到同一份。
    // `File::open` 带 GENERIC_READ，服务端按大小写精确匹配，拿到的是这一首自己的大小。
    let Ok(file) = std::fs::File::open(&path) else {
        return false;
    };
    let Ok(md) = file.metadata() else {
        return false;
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    fill_file_meta(conn, track_id, md.len(), mtime)
}

/// 补标签批次里的一条：按 `(id, root, rel)` 从磁盘补一次大小/时间。
///
/// 把「从批次里找到 root」这一步也收进来，是为了让**调用点本身可测**：
/// 验证会话的反例把 `lib.rs` 里这段改成 `find(|_| false)` 后 574 条测试全绿
/// （#491 验证轮 3 残余）。现在 `backfill_file_meta_is_wired` 直接调它。
///
/// 返回是否真的写入了大小（文件不存在、已正确、或大小本来就非 0 都返回 false）。
pub fn backfill_file_meta(
    conn: &Connection,
    batch: &[(i64, String, String)],
    track_id: i64,
    rel: &str,
) -> bool {
    let Some((_, root, _)) = batch.iter().find(|(i, _, _)| i == &track_id) else {
        return false;
    };
    fill_file_meta_from_disk(conn, root, rel, track_id)
}

/// 只写「文件存在」这一层事实（路径/大小/时间），不读标签。
/// 用 ON CONFLICT 保持幂等；**不更新 size/mtime**——留给后面的标签阶段判定要不要重读。
///
/// `inserted` 收下这一批**真正新建**的 path_key。标签阶段据此把这些曲目只算进
/// 「新增」一次，不再重复记成「未变」（#481 现象 2：16 首的库报出 新增 2 + 未变 16）。
fn upsert_meta_batch(
    conn: &Connection,
    lib: i64,
    root_id: Option<i64>,
    batch: &[mt_scan::ScanEntry],
    inserted: &mut HashSet<String>,
) -> rusqlite::Result<i64> {
    if batch.is_empty() {
        return Ok(0);
    }
    let mut added = 0i64;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let res = (|| -> rusqlite::Result<()> {
        // 先只试插入（冲突即放弃），插入成功与否直接告诉我们哪些是新建；
        // 冲突的行再单独刷新 rel_path/last_seen_at。两条语句都走 prepare_cached。
        let mut ins = conn.prepare_cached(
            "INSERT INTO track (library_id, root_id, path_key, rel_path, file_size, mtime, last_seen_at, status)
             VALUES (?1, ?6, ?2, ?3, ?4, ?5, unixepoch(), 'active')
             ON CONFLICT(library_id, path_key) DO NOTHING",
        )?;
        let mut upd = conn.prepare_cached(
            "UPDATE track SET rel_path=?3, root_id=COALESCE(?4, root_id), last_seen_at=unixepoch()
             WHERE library_id=?1 AND path_key=?2",
        )?;
        for e in batch {
            let n = ins.execute(params![
                lib,
                e.path_key,
                e.rel_path,
                e.size as i64,
                e.mtime,
                root_id
            ])?;
            if n == 1 {
                inserted.insert(e.path_key.clone());
                added += 1;
            } else {
                upd.execute(params![lib, e.path_key, e.rel_path, root_id])?;
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(added)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn silence_wav(path: &Path) {
        let samples: u32 = 400;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.extend(std::iter::repeat_n(0u8, data_len as usize));
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&b).unwrap();
    }

    fn env(name: &str) -> (std::path::PathBuf, std::sync::Mutex<Connection>) {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-scanim-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root/陆云舟/晨雾岭")).unwrap();
        let conn = std::sync::Mutex::new(mt_db::open_migrated(dir.join("d.db")).unwrap());
        conn.lock()
            .unwrap()
            .execute(
                "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
                params![dir.join("root").to_string_lossy()],
            )
            .unwrap();
        conn.lock()
            .unwrap()
            .execute(
                "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
                params![dir.join("root").to_string_lossy()],
            )
            .unwrap();
        (dir, conn)
    }

    /// 每库排除目录以前只存不读：设置里排了目录，扫描照扫不误。
    #[test]
    fn library_excludes_are_applied_while_scanning() {
        let (dir, conn) = env("excludes");
        std::fs::create_dir_all(dir.join("root/临时备份")).unwrap();
        silence_wav(&dir.join("root/陆云舟/晨雾岭/01.wav"));
        silence_wav(&dir.join("root/临时备份/02.wav"));
        // 库里给这个库设一条排除路径
        crate::libraries::set_excludes(&conn.lock().unwrap(), 1, &["临时备份".to_string()])
            .unwrap();

        import_root(&conn, &dir.join("root"), Some(1)).unwrap();

        let rels: Vec<String> = conn
            .lock()
            .unwrap()
            .prepare("SELECT rel_path FROM track ORDER BY rel_path")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert!(
            rels.iter().any(|r| r.contains("陆云舟")),
            "未排除的目录应入库: {rels:?}"
        );
        assert!(
            !rels.iter().any(|r| r.contains("临时备份")),
            "被排除的目录不该入库: {rels:?}"
        );
    }

    /// 服务端扫描只建索引，标签推迟到后台补全。
    ///
    /// 这是「先看见数据」的产品决策：7 万首的库读标签要两小时，
    /// 不能把用户挡在门外两小时。
    #[test]
    fn scan_can_defer_tags_to_background() {
        let (dir, conn) = env("defer");
        for i in 0..3 {
            silence_wav(&dir.join(format!("root/陆云舟/晨雾岭/{i:02} 曲目.wav")));
        }
        let rep =
            import_root_controlled(&conn, &dir.join("root"), None, false, |_, _| true).unwrap();
        assert_eq!(rep.indexed, 3, "索引阶段应写入 3 行");
        assert_eq!(rep.tags_deferred, 3, "标签应全部推迟");
        {
            let r = mt_db::open_migrated(dir.join("d.db")).unwrap();
            let tracks: i64 = r
                .query_row("SELECT count(*) FROM track", [], |x| x.get(0))
                .unwrap();
            assert_eq!(tracks, 3, "扫描一结束就该看见 3 首");
            // 不读标签时，行上的标签只是「文件名推断」（InferredFrom 标记），
            // 真实标签留给后台补全——backfill worker 正是按这个标记挑活儿的。
            let real: i64 = r
                .query_row(
                    "SELECT count(*) FROM tag WHERE coalesce(extras_json,'') NOT LIKE '%InferredFrom%'",
                    [],
                    |x| x.get(0),
                )
                .unwrap();
            assert_eq!(real, 0, "扫描阶段不该读真实标签（应全部是推断值）");
        }
        // 后台补全：再扫一次并读标签（生产里由 backfill worker 承担）
        let rep2 =
            import_root_controlled(&conn, &dir.join("root"), None, true, |_, _| true).unwrap();
        assert_eq!(rep2.tags_deferred, 0, "读标签时不应再有推迟");
        let r = mt_db::open_migrated(dir.join("d.db")).unwrap();
        let tags: i64 = r
            .query_row("SELECT count(*) FROM tag", [], |x| x.get(0))
            .unwrap();
        assert!(tags >= 3, "补全后每首都要有标签行（实际 {tags}）");
    }

    /// 关键行为：元数据在**遍历阶段**就入库，标签是之后才补的。
    /// 断言点：标签阶段一开始（第一个 total>0 的回调），所有行都已在库里。
    #[test]
    fn rows_are_visible_before_tags_are_read() {
        let (dir, conn) = env("streaming");
        for i in 0..6 {
            silence_wav(&dir.join(format!("root/陆云舟/晨雾岭/{i:02} 曲目.wav")));
        }
        let reader = mt_db::open_migrated(dir.join("d.db")).unwrap();
        let obs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(usize, usize, i64)>::new()));
        let obs2 = obs.clone();
        let _rep =
            import_root_controlled(&conn, &dir.join("root"), None, true, move |done, total| {
                let n: i64 = reader
                    .query_row("SELECT count(*) FROM track", [], |r| r.get(0))
                    .unwrap_or(0);
                obs2.lock().unwrap().push((done, total, n));
                true
            })
            .unwrap();

        let o = obs.lock().unwrap();
        let first_tag_phase = o.iter().find(|(_, total, _)| *total > 0).copied();
        let (done, total, rows) = first_tag_phase.expect("应当有标签阶段的进度回调");
        assert_eq!(
            rows, 6,
            "标签阶段开始时 {rows} 行在库、应已 6 行（done={done} total={total}）——否则用户要等标签读完才看见数据"
        );
    }
    /// `fill_file_meta`：只补「缺失」的大小，已有真实值不被覆盖。
    ///
    /// 背景（#491 验证轮 2 的阻塞项）：服务端扫描为了 SMB 性能不 stat，
    /// `track.file_size` 入库后恒为 0；重复文件页据此算「可回收体积」与
    /// 「建议保留」（无损 → 更大优先）会给出相反结论——把 5 KB 的标成
    /// 「建议保留」、把 20 MB 的建议移进回收区。修复在补标签路径上顺手 stat，
    /// 这条用例钉的就是那个写回谓词。
    #[test]
    fn fill_file_meta_only_fills_missing_size() {
        let (dir, db) = env("fill-meta");
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, file_size, mtime)
             VALUES (1, 1, 'a', 'a.flac', 0, 0), (2, 1, 'b', 'b.flac', 5037, 0)",
            [],
        )
        .unwrap();

        assert!(
            fill_file_meta(&conn, 1, 20_000, 1_700_000_000),
            "file_size=0 的行必须被补上（否则界面显示 0 B、建议保留失效）"
        );
        let (size, mtime): (i64, i64) = conn
            .query_row("SELECT file_size, mtime FROM track WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(size, 20_000);
        assert_eq!(mtime, 1_700_000_000, "mtime 同时缺失时应一并补上");

        assert!(
            !fill_file_meta(&conn, 2, 999_999, 1),
            "已有真实大小的行不该被覆盖（重复补标签不能改写事实）"
        );
        let size2: i64 = conn
            .query_row("SELECT file_size FROM track WHERE id = 2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(size2, 5037, "原值必须保留");

        assert!(
            !fill_file_meta(&conn, 1, 0, 1),
            "stat 失败（size=0）时不能把 0 写回去"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `fill_file_meta_from_disk`：真的去读磁盘并把真实大小写回。
    ///
    /// 钉的是**调用点**（验证会话反例 1：把调用改成 `find(|_| false)` 后 572 条全绿）。
    /// 这条用例直接给一个真实文件，断言库里的 0 变成磁盘上的字节数。
    #[test]
    fn fill_file_meta_from_disk_reads_real_size() {
        let (dir, db) = env("fill-meta-disk");
        let root = dir.join("root");
        let rel = "陆云舟/晨雾岭/01 长夜将明.wav";
        let file = root.join(rel);
        silence_wav(&file);
        let on_disk = std::fs::metadata(&file).unwrap().len();
        assert!(on_disk > 0, "夹具文件应有非零大小");

        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, file_size, mtime)
             VALUES (42, 1, 'k', ?1, 0, 0)",
            params![rel],
        )
        .unwrap();

        assert!(
            fill_file_meta_from_disk(&conn, &root.to_string_lossy(), rel, 42),
            "应真的 stat 到文件并写回大小（0 → 磁盘字节数）"
        );
        let (size, mtime): (i64, i64) = conn
            .query_row(
                "SELECT file_size, mtime FROM track WHERE id = 42",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(size as u64, on_disk, "写回的必须是磁盘上的真实字节数");
        assert!(mtime > 0, "mtime 也应一并补上");

        // 文件不存在：不写、不 panic、不把 0 当成事实
        assert!(!fill_file_meta_from_disk(
            &conn,
            &root.to_string_lossy(),
            "不存在.wav",
            42
        ));
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// **再次扫描不能把真实大小抹回 0**（#491 验证轮 3 的阻塞项）。
    ///
    /// 机理：遍历阶段为了 SMB 性能不开 `fetch_metadata`，`e.size` 恒为 0。
    /// 旧代码拿它去比、不相等就走「更新」分支，把库里 stat 出来的真实大小
    /// 覆盖成 0——补标签 worker 之后也不会再碰这些行（已不是 InferredFrom 待办），
    /// 等于**永久损坏**：重复页大小全是 0 B、建议保留退回 id 最小、「可回收」变 0。
    ///
    /// 这条用例跑两次 `import_root_controlled`（`read_tags=false`，与生产同形态），
    /// 断言第二次之后大小仍是第一次补上的真实值。
    #[test]
    fn rescan_does_not_zero_out_known_file_size() {
        let (dir, db) = env("rescan-keeps-size");
        let root = dir.join("root");
        let rel = "陆云舟/晨雾岭/01 长夜将明.wav";
        silence_wav(&root.join(rel));
        let on_disk = std::fs::metadata(root.join(rel)).unwrap().len();

        // 第一轮：索引（不 stat，大小落 0）
        import_root_controlled(&db, &root, None, false, |_, _| true).unwrap();
        // 模拟后台补标签把真实大小补上
        {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            let id: i64 = conn
                .query_row("SELECT id FROM track ORDER BY id LIMIT 1", [], |r| r.get(0))
                .unwrap();
            assert!(
                fill_file_meta_from_disk(&conn, &root.to_string_lossy(), rel, id),
                "补标签阶段应能把真实大小补上"
            );
        }

        // 第二轮：同一批文件、磁盘未变（生产里「用户再点一次扫描」）
        import_root_controlled(&db, &root, None, false, |_, _| true).unwrap();

        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let (size, mtime): (i64, i64) = conn
            .query_row(
                "SELECT file_size, mtime FROM track ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            size as u64, on_disk,
            "再次扫描不得把已知大小抹回 0（否则重复页的大小/建议保留/可回收全部失效）"
        );
        assert!(mtime > 0, "再次扫描不得把 mtime 抹回 0");
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// **调用点**：补标签批次里的一条真的会把大小补进库。
    ///
    /// 钉「谁调用它」这一层（#491 验证轮 3 反例 1：把调用点改成 `find(|_| false)`
    /// 后全绿）。这条用例走的是 `lib.rs` 后台补标签用的同一个函数，
    /// 删掉接线就会红。
    #[test]
    fn backfill_file_meta_is_wired() {
        let (dir, db) = env("backfill-wired");
        let root = dir.join("root");
        let rel = "陆云舟/晨雾岭/02 晚风.wav";
        silence_wav(&root.join(rel));
        let on_disk = std::fs::metadata(root.join(rel)).unwrap().len();

        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, file_size, mtime)
             VALUES (7, 1, 'k7', ?1, 0, 0)",
            params![rel],
        )
        .unwrap();
        let batch = vec![(7i64, root.to_string_lossy().into_owned(), rel.to_string())];

        assert!(
            backfill_file_meta(&conn, &batch, 7, rel),
            "补标签批次里的一行必须能真的把大小补进库"
        );
        let size: i64 = conn
            .query_row("SELECT file_size FROM track WHERE id = 7", [], |r| r.get(0))
            .unwrap();
        assert_eq!(size as u64, on_disk);

        // 批次里没有这一首 → 不写、不 panic（不猜 root）
        assert!(!backfill_file_meta(&conn, &batch, 999, rel));
        // 已在批次但大小已正确 → 幂等，不再产生写事务
        assert!(!backfill_file_meta(&conn, &batch, 7, rel));
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_creates_tracks_tags_and_versions() {
        let (dir, conn) = env("import");
        let wav = dir.join("root/陆云舟/晨雾岭/01 长夜将明.wav");
        silence_wav(&wav);
        // 文件先有标签，扫描才能读到并建版本
        {
            use mt_core::{ConfirmSource, ConfirmedPatch, Field, FieldChange, TagPatch};
            let patch = TagPatch {
                changes: vec![
                    FieldChange {
                        field: Field::Title,
                        from: None,
                        to: Some("长夜将明".into()),
                    },
                    FieldChange {
                        field: Field::Artist,
                        from: None,
                        to: Some("陆云舟".into()),
                    },
                ],
            };
            let cp = ConfirmedPatch::new(patch, ConfirmSource::User);
            mt_tagger::write_tags(&wav, &cp, mt_tagger::write::WriteOptions::default()).unwrap();
        }
        let rep = import_root(&conn, &dir.join("root"), None).unwrap();
        assert_eq!(rep.added, 1, "首次扫描新增 1 首");
        assert_eq!(rep.versions, 1, "初次入库建 1 条版本");
        let (title, artist, lib): (Option<String>, Option<String>, i64) = conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT t.title, t.artist, tr.library_id FROM tag t JOIN track tr ON tr.id=t.track_id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(lib, 1);
        assert_eq!(title.as_deref(), Some("长夜将明"));
        assert_eq!(artist.as_deref(), Some("陆云舟"));

        // 重扫无变化：unchanged 1，不新增版本
        let rep2 = import_root(&conn, &dir.join("root"), None).unwrap();
        assert_eq!(rep2.unchanged, 1);
        assert_eq!(rep2.versions, 0);
        assert_eq!(rep2.added, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #481 现象 2：扫描报告里「新增 + 更新 + 未变」必须恰好划分「音频」。
    ///
    /// 遍历阶段会先把曲目写进库（用户立刻能看见），标签阶段再按 path_key 查到这些行。
    /// 旧实现把它们当「未变」又数一遍：16 首的库报出「新增 2 + 未变 16」，
    /// 部分大于整体，用户不知道该信哪个数。
    #[test]
    fn scan_report_partitions_audio_into_added_updated_unchanged() {
        let (dir, conn) = env("partition");
        silence_wav(&dir.join("root/陆云舟/晨雾岭/01.wav"));
        silence_wav(&dir.join("root/陆云舟/晨雾岭/02.wav"));

        let first = import_root(&conn, &dir.join("root"), Some(1)).unwrap();
        assert_eq!(first.audio, 2);
        assert_eq!(first.added, 2, "两首都是新增");
        assert_eq!(first.unchanged, 0, "刚入库的曲目不能同时算「未变」");
        assert_eq!(first.updated, 0);
        assert_eq!(first.indexed, 2, "遍历阶段已入库 2 首");

        // 再放一首进来重扫：1 新增 + 2 未变，仍然恰好等于音频 3
        silence_wav(&dir.join("root/陆云舟/晨雾岭/03.wav"));
        let second = import_root(&conn, &dir.join("root"), Some(1)).unwrap();
        assert_eq!(second.audio, 3);
        assert_eq!(second.added, 1);
        assert_eq!(second.unchanged, 2);
        assert_eq!(second.updated, 0);
        assert_eq!(
            second.added + second.updated + second.unchanged,
            second.audio,
            "新增/更新/未变 必须恰好划分音频：部分不能大于整体"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn audio_filter() {
        assert!(is_audio("a/b.flac"));
        assert!(is_audio("x.MP3"));
        assert!(!is_audio("cover.jpg"));
        assert!(!is_audio("notes.txt"));
    }

    #[test]
    fn inferred_from_filename() {
        let a = inferred_tags("陆云舟 - 01.深夜来客.wma");
        assert_eq!(a.artist.as_deref(), Some("陆云舟"));
        assert_eq!(a.title.as_deref(), Some("深夜来客"));
        assert_eq!(a.track_no, Some(1));
        assert_eq!(
            a.extras.get("InferredFrom").map(String::as_str),
            Some("filename")
        );

        let b = inferred_tags("album/01 - 划破长夜.flac");
        assert_eq!(b.artist, None);
        assert_eq!(b.title.as_deref(), Some("划破长夜"));
        assert_eq!(b.album.as_deref(), Some("album"));
        assert_eq!(b.track_no, Some(1));

        let c = inferred_tags("Bye-Bye.mp3");
        assert_eq!(c.title.as_deref(), Some("Bye-Bye"));
        assert_eq!(c.album, None);
    }

    #[test]
    fn records_file_sources_for_non_empty_fields_only() {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 't', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, status) VALUES (1, 1, 'a.flac', 'k1', 'active')",
            [],
        )
        .unwrap();
        let tags = TagSet {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            year: Some(2003),
            genre: None, // 空值不该产生来源
            label: Some("星澜唱片".into()),
            ..Default::default()
        };
        record_file_sources(&conn, 1, &tags, "file").unwrap();
        let rows = mt_db::repo::field_sources(&conn, 1).unwrap();
        let mut got: Vec<(String, String)> =
            rows.into_iter().map(|(f, s, _c, _t)| (f, s)).collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("album".to_string(), "file".to_string()),
                ("artist".to_string(), "file".to_string()),
                ("label".to_string(), "file".to_string()),
                ("title".to_string(), "file".to_string()),
                ("year".to_string(), "file".to_string()),
            ]
        );
    }

    #[test]
    fn file_sources_do_not_overwrite_user_source() {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 't', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, status) VALUES (1, 1, 'a.flac', 'k1', 'active')",
            [],
        )
        .unwrap();
        // 用户先确认过标题
        mt_db::repo::record_field_source(&conn, 1, "title", "user", 1.0).unwrap();
        let tags = TagSet {
            title: Some("新标题".into()),
            artist: Some("某人".into()),
            ..Default::default()
        };
        record_file_sources(&conn, 1, &tags, "file").unwrap();
        let rows = mt_db::repo::field_sources(&conn, 1).unwrap();
        let title = rows.iter().find(|(f, ..)| f == "title").unwrap();
        assert_eq!(title.1, "user", "重扫不能把用户来源盖成 file");
        let artist = rows.iter().find(|(f, ..)| f == "artist").unwrap();
        assert_eq!(artist.1, "file");
    }

    /// 脏检查分方向（ADR-0001）：待写盘曲目**不**被扫描覆盖。
    ///
    /// 库值领先于文件时，扫描遇到「文件 ≠ 库」应保留库值、保持待写盘标记，
    /// 并留下冲突记录；同一情形在没有待写盘标记时仍以文件为准（外部改动）。
    #[test]
    fn pending_write_track_is_not_overwritten_by_scan() {
        let (dir, conn) = env("pending-keep");
        let wav = dir.join("root/陆云舟/晨雾岭/01 曲目.wav");
        silence_wav(&wav);
        // 文件先有标签，扫描入库
        {
            use mt_core::{ConfirmSource, ConfirmedPatch, Field, FieldChange, TagPatch};
            let patch = TagPatch {
                changes: vec![FieldChange {
                    field: Field::Title,
                    from: None,
                    to: Some("原标题".into()),
                }],
            };
            let cp = ConfirmedPatch::new(patch, ConfirmSource::User);
            mt_tagger::write_tags(&wav, &cp, mt_tagger::write::WriteOptions::default()).unwrap();
        }
        import_root(&conn, &dir.join("root"), None).unwrap();

        // 模拟「接受建议只写库」：改库值 + 置待写盘（tags_hash 同步成库真值的哈希）
        let accepted = TagSet {
            title: Some("新标题（只写库）".into()),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        let db_json = mt_db::tags_json(&accepted).unwrap();
        {
            let c = &mut conn.lock().unwrap();
            c.execute(
                "UPDATE tag SET title=?2, tags_hash=?3, pending_write=1 WHERE track_id=1",
                rusqlite::params![1, accepted.title, mt_db::stable_hash(&db_json)],
            )
            .unwrap();
        }

        // 外部把文件标签改掉，再扫描
        {
            use mt_core::{ConfirmSource, ConfirmedPatch, Field, FieldChange, TagPatch};
            let patch = TagPatch {
                changes: vec![FieldChange {
                    field: Field::Title,
                    from: None,
                    to: Some("外部改动".into()),
                }],
            };
            let cp = ConfirmedPatch::new(patch, ConfirmSource::User);
            mt_tagger::write_tags(&wav, &cp, mt_tagger::write::WriteOptions::default()).unwrap();
        }
        import_root(&conn, &dir.join("root"), None).unwrap();

        {
            let c = conn.lock().unwrap();
            let (title, pending): (Option<String>, i64) = c
                .query_row(
                    "SELECT title, pending_write FROM tag WHERE track_id=1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(
                title.as_deref(),
                Some("新标题（只写库）"),
                "待写盘曲目的库值不得被扫描覆盖（ADR-0001）"
            );
            assert_eq!(pending, 1, "待写盘标记应保留");
            let conflicts: i64 = c
                .query_row(
                    "SELECT count(*) FROM op_log WHERE track_id=1 AND op='scan_conflict'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(conflicts >= 1, "冲突要能被看出来（op_log 记录）");
        }

        // 对照：清掉待写盘标记后，同样的差异以文件为准（外部改动语义不变）。
        // 扫描只在 size/mtime 变化时重读标签（mtime 是秒级粒度），
        // 这里把 track.mtime 抹成 0 模拟「文件变了」，让第三次扫描重读标签。
        {
            let c = &mut conn.lock().unwrap();
            c.execute("UPDATE tag SET pending_write=0 WHERE track_id=1", [])
                .unwrap();
            c.execute("UPDATE track SET mtime=0 WHERE id=1", [])
                .unwrap();
        }
        import_root(&conn, &dir.join("root"), None).unwrap();
        {
            let c = conn.lock().unwrap();
            let title: Option<String> = c
                .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                title.as_deref(),
                Some("外部改动"),
                "没有待写盘标记时仍以文件为准（决策 #2）"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Q20：后台补标签读到真实标签、且库里值不同时，除了同步 tag 行还要
    /// 追加一条**标签级版本**（snapshot=NULL，commit.actor='scan'，reason=fill-backfill）。
    #[test]
    fn backfill_adds_tag_level_version() {
        let (dir, conn) = env("q20-version");
        let c = conn.lock().unwrap();
        c.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1,1,'a.wav','a.wav')",
            [],
        )
        .unwrap();
        upsert_tag(
            &c,
            1,
            &TagSet {
                title: Some("旧的推断标题".into()),
                extras: std::collections::BTreeMap::from([(
                    "InferredFrom".to_string(),
                    "filename".to_string(),
                )]),
                ..Default::default()
            },
        )
        .unwrap();

        let real = TagSet {
            title: Some("文件里的真实标题".into()),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        assert!(should_backfill_tag(&c, 1, &real).unwrap());
        upsert_tag(&c, 1, &real).unwrap();
        // 单曲也是「一批里只有一首」：一个 commit、一条版本
        let version_id = record_backfill_versions(&c, &[(1, real.clone())], Some(1)).unwrap();
        assert_eq!(version_id.len(), 1, "单曲补标签应建一条版本");

        let (n, snap, actor, reason): (i64, Option<String>, String, Option<String>) = c
            .query_row(
                "SELECT count(*), v.snapshot, l.actor, l.reason
                 FROM tag_version v LEFT JOIN commit_log l ON l.id=v.commit_id
                 WHERE v.track_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(n, 1, "补标签应追加一条版本");
        assert!(snap.is_none(), "标签级版本 snapshot 必须是 NULL");
        assert_eq!(actor, "scan");
        assert_eq!(reason.as_deref(), Some("fill-backfill"));
        let _: Vec<i64> = version_id;
        drop(c);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F11：一次补标签批次 = **一个 commit**，N 条历史版本挂在它下面
    /// （docs/02-data.md §21.1）。原来逐首建 commit，500 首就是 500 个提交。
    #[test]
    fn backfill_batch_uses_one_commit_for_many_versions() {
        let (dir, conn) = env("q20-batch");
        let c = conn.lock().unwrap();
        for id in 1..=3i64 {
            c.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1,1,?1,?1)",
                params![id],
            )
            .unwrap();
        }
        let items: Vec<(i64, TagSet)> = (1..=3i64)
            .map(|id| {
                (
                    id,
                    TagSet {
                        title: Some(format!("标题{id}")),
                        artist: Some("陆云舟".into()),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let vids = record_backfill_versions(&c, &items, Some(1)).unwrap();
        assert_eq!(vids.len(), 3, "每首一条版本");

        let (commits, versions, distinct): (i64, i64, i64) = c
            .query_row(
                "SELECT (SELECT count(*) FROM commit_log),
                        (SELECT count(*) FROM tag_version),
                        (SELECT count(DISTINCT commit_id) FROM tag_version)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(commits, 1, "一个批次只建一个 commit");
        assert_eq!(versions, 3, "N 条历史版本");
        assert_eq!(distinct, 1, "N 条版本挂在同一个 commit 下");

        // 版本仍是标签级（snapshot=NULL），actor/reason 与扫描入库区分得开
        let (snap, actor, reason): (Option<String>, String, Option<String>) = c
            .query_row(
                "SELECT v.snapshot, l.actor, l.reason
                 FROM tag_version v JOIN commit_log l ON l.id=v.commit_id LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert!(snap.is_none(), "标签级版本 snapshot 必须是 NULL");
        assert_eq!(actor, "scan");
        assert_eq!(reason.as_deref(), Some("fill-backfill"));
        drop(c);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 待写盘时不补建版本（ADR-0001：扫描/补标签都不能覆盖库值）。
    #[test]
    fn backfill_skips_pending_write_track() {
        let (dir, conn) = env("q20-pending");
        let c = conn.lock().unwrap();
        c.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1,1,'a.wav','a.wav')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO tag (track_id, title, pending_write) VALUES (1,'库里的新标题',1)",
            [],
        )
        .unwrap();
        let file_tags = TagSet {
            title: Some("文件里的旧标题".into()),
            ..Default::default()
        };
        assert!(!should_backfill_tag(&c, 1, &file_tags).unwrap());
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM tag_version WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "待写盘期间不能给文件旧值建版本");
        let conflicts: i64 = c
            .query_row(
                "SELECT count(*) FROM op_log WHERE track_id=1 AND op='scan_conflict'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(conflicts, 1);
        drop(c);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 多根库：扫描必须把曲目绑到**它自己的**根（D2）。否则后续读文件
    /// 永远按第一个根拼路径，非首根曲目全部「找不到文件」。
    #[test]
    fn upsert_meta_batch_binds_track_to_its_root_and_keeps_it() {
        let conn = mt_db::open_migrated(":memory:").expect("内存库");
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (id, library_id, path) VALUES (7, 1, '/m/a'), (8, 1, '/m/b')",
            [],
        )
        .unwrap();

        let entry = mt_scan::ScanEntry {
            rel_path: "x.flac".into(),
            path_key: "k1".into(),
            size: 0,
            mtime: 0,
            duration_sec: 0,
            tags: None,
            read_error: None,
        };
        let mut inserted = HashSet::new();
        upsert_meta_batch(
            &conn,
            1,
            Some(8),
            std::slice::from_ref(&entry),
            &mut inserted,
        )
        .unwrap();
        let root: Option<i64> = conn
            .query_row("SELECT root_id FROM track WHERE path_key='k1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(root, Some(8), "新建行必须写入本次扫描的根");

        // 后续扫描没拿到 root_id（旧调用/根被删）时不能把已有绑定清空
        upsert_meta_batch(&conn, 1, None, &[entry], &mut inserted).unwrap();
        let root: Option<i64> = conn
            .query_row("SELECT root_id FROM track WHERE path_key='k1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(root, Some(8), "COALESCE 不能把已有 root_id 覆盖成 NULL");
    }

    /// 扫描第二遍的批量写：一次扫描 > 1 批（512）时，所有曲目都写进 track/tag/FTS/
    /// 字段来源，且第二遍重扫不重写未变的 tag 行（不刷新 updated_at）。
    #[test]
    fn batch_scan_writes_everything_and_rescan_skips_unchanged_tag_rows() {
        let (dir, db) = env("batch-600");
        let root = dir.join("root");
        for i in 0..600 {
            silence_wav(&root.join(format!("陆云舟/晨雾岭/陆云舟 - {i:03}.晚风{i}.wav")));
        }
        let rep = import_root_controlled(&db, &root, Some(1), false, |_, _| true).unwrap();
        assert_eq!(rep.audio, 600);
        assert_eq!(rep.added, 600);
        assert_eq!(rep.indexed, 600);
        assert_eq!(rep.unchanged, 0);

        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT count(*) FROM track"), 600);
        assert_eq!(count("SELECT count(*) FROM tag"), 600);
        assert_eq!(count("SELECT count(*) FROM track_fts"), 600);
        // 推断标签的字段来源必须写进去（filename，不是 file），且每个非空字段一条
        let expected_sources: i64 = conn
            .query_row(
                "SELECT sum((title IS NOT NULL) + (artist IS NOT NULL) + (album IS NOT NULL)
                            + (track_no IS NOT NULL) + (year IS NOT NULL))
                 FROM tag",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(expected_sources > 0, "夹具文件名应能推断出若干字段");
        assert_eq!(
            count("SELECT count(*) FROM tag_field_source WHERE source='filename'"),
            expected_sources,
            "每个非空推断字段一条 filename 来源"
        );
        assert_eq!(
            count("SELECT count(*) FROM tag_field_source WHERE source='file'"),
            0
        );
        // FTS 行按 rowid=track_id 建，MATCH 能命中推断出来的标题
        assert!(
            count("SELECT count(*) FROM track_fts WHERE track_fts MATCH '晚风123'") >= 1,
            "全文索引必须能搜到刚扫进来的推断标题"
        );

        // 把 updated_at 抹成 0，再扫一遍：未变的 tag 行不该被重写
        conn.execute("UPDATE tag SET updated_at = 0", []).unwrap();
        drop(conn);
        let rep2 = import_root_controlled(&db, &root, Some(1), false, |_, _| true).unwrap();
        assert_eq!(rep2.unchanged, 600);
        assert_eq!(rep2.updated, 0);
        assert_eq!(rep2.added, 0);
        assert_eq!(rep2.versions, 0);
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let rewritten: i64 = conn
            .query_row("SELECT count(*) FROM tag WHERE updated_at > 0", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            rewritten, 0,
            "内容未变的 tag 行重扫不该被重写（否则 7 万首重扫就是 7 万次 FTS 删插）"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 取消时已通过进度回调的批次仍然落库（批量事务边界不吞已确认的曲目）。
    #[test]
    fn cancelled_scan_keeps_already_processed_batches() {
        let (dir, db) = env("cancel-batch");
        let root = dir.join("root");
        for i in 0..40 {
            silence_wav(&root.join(format!("陆云舟/晨雾岭/{i:03}.wav")));
        }
        let rep = import_root_controlled(&db, &root, Some(1), false, |done, total| {
            total == 0 || done < 20
        })
        .unwrap();
        assert!(rep.cancelled, "进度回调返回 false 后应标记取消");
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let tracks: i64 = conn
            .query_row("SELECT count(*) FROM track", [], |r| r.get(0))
            .unwrap();
        let tags: i64 = conn
            .query_row("SELECT count(*) FROM tag", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tracks, 40, "遍历阶段已把 40 首元数据入库");
        assert_eq!(tags, 19, "取消前回调已确认的 19 首必须落库，之后的不再处理");
        assert_eq!(tags, tracks - 21, "取消边界不吞已确认曲目");
    }

    /// 同一目录下名字只差大小写、但确是两份不同文件（大小写敏感的 NAS）：
    /// 两首都要落成两条 track，重扫幂等，不会互相顶掉或被对账误判成 missing。
    ///
    /// 真实 NAS 上就有这样的文件对（如 `Song.wav` 与 `song.wav`，大小/内容不同），
    /// 修复前每个目录只入一条。
    /// 仅在大小写敏感文件系统上能造夹具（容器测试环境是 Linux）；
    /// 夹具放系统临时目录（`/tmp`），不放仓库内 `target/tmp-test`——后者在 WSL 下
    /// 挂在 drvfs（Windows 盘）上仍是大小写不敏感的。
    #[cfg(target_os = "linux")]
    #[test]
    fn case_only_sibling_files_are_both_indexed_and_rescan_is_stable() {
        let dir = std::env::temp_dir().join(format!(
            "mt-scanim-case-sibling-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        let db = std::sync::Mutex::new(mt_db::open_migrated(dir.join("d.db")).unwrap());
        {
            let conn = db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
                params![dir.join("root").to_string_lossy()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
                params![dir.join("root").to_string_lossy()],
            )
            .unwrap();
        }
        let root = dir.join("root");
        silence_wav(&root.join("Song.wav"));
        silence_wav(&root.join("song.wav"));
        let rep = import_root_controlled(&db, &root, Some(1), false, |_, _| true).unwrap();
        assert_eq!(rep.audio, 2, "两份不同的文件都要计入音频");
        assert_eq!(rep.added, 2, "两份都要入库");
        assert_eq!(rep.missing, 0);

        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let rows: Vec<(String, String, String)> = conn
            .prepare("SELECT rel_path, path_key, status FROM track ORDER BY rel_path")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 2, "两首必须各有一条 track: {rows:?}");
        assert_eq!(rows[0].0, "Song.wav");
        assert_eq!(rows[1].0, "song.wav");
        assert_ne!(rows[0].1, rows[1].1, "path_key 必须互不相同: {rows:?}");
        assert!(rows.iter().all(|r| r.2 == "active"), "{rows:?}");
        drop(conn);

        // 重扫：两首都还在、仍是两条、不新增也不漏
        let rep2 = import_root_controlled(&db, &root, Some(1), false, |_, _| true).unwrap();
        assert_eq!(rep2.added, 0, "重扫不应再新增");
        assert_eq!(rep2.missing, 0, "重扫不能把其中一首判成缺失");
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let (total, active): (i64, i64) = conn
            .query_row(
                "SELECT count(*), sum(status='active') FROM track",
                [],
                |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
            )
            .unwrap();
        assert_eq!((total, active), (2, 2), "重扫后两条都 active");
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }
}
