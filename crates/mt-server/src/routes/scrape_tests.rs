//! 从 `scrape.rs` 拆出的内联测试模块（#1036，纯搬迁，行为零变更）。

use super::*;
use mt_core::TrackMeta;

/// #99：冲突判定必须走项目唯一归一化（简繁 / 全角 / 标点 / 空白 / 大小写）。
///
/// 前端另写一份比较的话，「Willow Lane!」vs「Willow Lane」、「念歸期」vs「念归期」
/// 会被误报成两个答案——复核页就会把「两个源同意」标成冲突。
#[test]
fn conflict_annotations_use_single_normalization() {
    let mut props = vec![
        serde_json::json!({
            "field": "title",
            "to": "Willow Lane!",
            "source": "musicbrainz",
            "alternatives": [
                { "source": "discogs", "to": "willow lane" },
                { "source": "qq", "to": "念歸期 (Live)" },
            ],
        }),
        // 简繁差异不算冲突。
        serde_json::json!({
            "field": "artist",
            "to": "念歸期",
            "alternatives": [{ "source": "qq", "to": "念归期" }],
        }),
        // 没有顶层值可比时不做判定。
        serde_json::json!({
            "field": "genre",
            "to": null,
            "alternatives": [{ "source": "qq", "to": "摇滚" }],
        }),
        // 无 alternatives 的旧提案：空数组，不是缺键。
        serde_json::json!({ "field": "year", "to": "2003" }),
    ];
    annotate_conflicts(&mut props);
    assert_eq!(
        props[0]["conflict_alternatives"],
        serde_json::json!([{ "source": "qq", "value": "念歸期 (Live)" }]),
        "标点 / 大小写 / 空格归一后同值不算冲突，Live 版才是分歧"
    );
    assert_eq!(
        props[1]["conflict_alternatives"],
        serde_json::json!([]),
        "简繁差异归一后同值，不能报冲突"
    );
    assert_eq!(props[2]["conflict_alternatives"], serde_json::json!([]));
    assert_eq!(props[3]["conflict_alternatives"], serde_json::json!([]));
}

/// #99 写入闸：从 payload 里挑出真正冲突的字段，口径必须与复核页一致。
///
/// 前端另写一份比较的话，「Willow Lane!」vs「willow lane」会被当成两个答案；
/// 写盘侧同样只能有一个口径，否则复核页说「没事」、自动写入却拦下来。
#[test]
fn conflict_fields_use_same_normalization_as_view() {
    let payload = serde_json::json!({
        "proposals": [
            // 标点 / 大小写 / 空格归一后同值不算冲突；Live 版才是分歧。
            {
                "field": "title",
                "to": "Willow Lane!",
                "alternatives": [
                    { "source": "discogs", "to": "willow lane" },
                    { "source": "qq", "to": "Willow Lane (Live)" }
                ]
            },
            // 简繁差异归一后同值。
            {
                "field": "artist",
                "to": "念歸期",
                "alternatives": [{ "source": "qq", "to": "念归期" }]
            },
            // 空备选没有信息量。
            {
                "field": "genre",
                "to": "摇滚",
                "alternatives": [{ "source": "qq", "to": "  " }]
            },
            // 旧提案没有 alternatives。
            { "field": "year", "to": "2003" }
        ]
    });
    assert_eq!(
        conflict_fields(&payload),
        vec!["title".to_string()],
        "只有归一化后确实不同的字段才算冲突"
    );
}

/// 同值多源是「大家同意」的证据，不是冲突：不能因为带了 alternatives 就拦写。
#[test]
fn conflict_fields_treat_same_value_as_agreement() {
    let payload = serde_json::json!({
        "proposals": [{
            "field": "title",
            "to": "晚风",
            "source": "nfo",
            "alternatives": [{ "source": "qq", "to": "晚风", "score": 0.9 }]
        }]
    });
    assert!(conflict_fields(&payload).is_empty());
}

/// 坏/旧 payload 不能 panic，也不能凭空造冲突。
#[test]
fn conflict_fields_handles_missing_proposals_and_values() {
    assert!(conflict_fields(&serde_json::json!({ "ok": true })).is_empty());
    assert!(conflict_fields(&serde_json::json!({ "proposals": "bad" })).is_empty());
    let payload = serde_json::json!({
        "proposals": [
            { "to": "没有字段名" },
            { "field": "album", "to": null, "alternatives": [{ "source": "qq", "to": "x" }] }
        ]
    });
    assert!(
        conflict_fields(&payload).is_empty(),
        "缺字段名 / 缺顶层值都判不了冲突"
    );
}

/// 提案 payload 里的分差要被读出来，交给写入侧的覆盖闸；
/// 旧提案没有这个键时必须返回 None（写入侧据此保持原行为，不误判成 0）。
#[test]
fn proposal_margin_reads_top_level_only() {
    assert_eq!(
        proposal_margin(r#"{"margin":0.12,"proposals":[]}"#),
        Some(0.12)
    );
    assert_eq!(proposal_margin(r#"{"proposals":[]}"#), None);
    assert_eq!(proposal_margin("not json"), None);
    // 字段级 proposals 里就算有 margin 也不算——它回答的是候选之间的分差
    assert_eq!(
        proposal_margin(r#"{"proposals":[{"field":"title","margin":0.9}]}"#),
        None
    );
    assert_eq!(proposal_margin(r#"{"margin":null}"#), None);
}

/// apply_all 的后台线程在 spawn 时读 MT_NO_WORKERS：外部一旦设了 all/2，
/// worker 会直接返回、不写 job，令「不得产生副作用」的测试假绿。
/// 两个 apply_all 端到端测试共用此守卫；RAII 在测试结束时恢复原值。
/// 环境变量是进程级全局量，必须用进程内锁串行到观察窗结束，否则先结束的
/// 测试把 all 还原后，仍在观察窗内的另一个测试会假绿。用 tokio::sync::Mutex：
/// guard 跨 await，clippy -D warnings 禁止跨 await 持有阻塞式 std Mutex。
/// crate 顶层 forbid(unsafe_code)，且 Rust 2024 的 std::env::set_var 是 unsafe，
/// 故复用已有依赖 dotenvy 的安全 setter；空串与「未设置」对该变量的读取方等价。
static NO_WORKERS_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct NoWorkersGuard {
    original: Option<String>,
    // 声明顺序保证 Drop::drop 先恢复 env，随后字段析构才释放锁。
    _env_slot: tokio::sync::MutexGuard<'static, ()>,
}

impl NoWorkersGuard {
    async fn install() -> Self {
        let env_slot = NO_WORKERS_ENV_LOCK.lock().await;
        let original = std::env::var("MT_NO_WORKERS").ok();
        let _ = dotenvy::from_read_override(std::io::Cursor::new(b"MT_NO_WORKERS=\n"));
        Self {
            original,
            _env_slot: env_slot,
        }
    }
}

impl Drop for NoWorkersGuard {
    fn drop(&mut self) {
        if let Some(value) = &self.original {
            let mut content = b"MT_NO_WORKERS=".to_vec();
            content.extend_from_slice(value.as_bytes());
            content.push(b'\n');
            let _ = dotenvy::from_read_override(std::io::Cursor::new(content));
        }
        // 原本未设置时保留空串：对本变量的读取方与未设置语义一致。
        // _env_slot 在 Drop::drop 返回后析构：先恢复 env，再放行下一个测试。
    }
}

/// apply_all 两个端到端测试共用的临时目录 RAII 守卫（issue #264 / PR234-L1）：
/// 目录一创建就安装，断言 panic 的 unwind 路径也能清理，不再靠尾部手工调用。
struct DirGuard {
    dir: std::path::PathBuf,
}

impl DirGuard {
    fn install(dir: &std::path::Path) -> Self {
        // 清掉上一次崩溃遗留的同名目录，随后由 Drop 负责最终清理。
        let _ = std::fs::remove_dir_all(dir);
        Self {
            dir: dir.to_path_buf(),
        }
    }
}

impl Drop for DirGuard {
    fn drop(&mut self) {
        // worker 写完 job 终态后还会做补封面收尾，可能仍在写这个目录。
        // 单次 remove_dir_all（或固定 sleep）会撞上未关闭的文件句柄；
        // 改成有界重试，让清理最终一致，不再靠时序赌运气。
        for _ in 0..20 {
            if !self.dir.exists() || std::fs::remove_dir_all(&self.dir).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
}

/// 轮询等待谓词成立（20ms × 250 ≈ 5s）；超时 panic 带上下文。
fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
    for _ in 0..250 {
        if predicate() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("等待超时：{what}");
}

/// 最近一条 scrape-apply 任务：(id, status, progress, total, error)。
fn latest_apply_job(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
) -> Option<(i64, String, i64, i64, String)> {
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    conn.query_row(
        "SELECT id, status, progress, total, COALESCE(error, '') FROM job
         WHERE kind='scrape-apply' ORDER BY id DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )
    .ok()
}

/// 等 apply 任务出现（worker 在 spawn 之后才建 job 行）。
fn wait_new_apply_job(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
) -> (i64, String, i64) {
    for _ in 0..250 {
        if let Some((id, status, progress, _, _)) = latest_apply_job(db) {
            return (id, status, progress);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("scrape-apply 任务 5 秒内未创建");
}

/// 等一个 id 大于 `after` 的 apply 任务出现（同一夹具里连跑两次时用；
/// `wait_new_apply_job` 只适合夹具里的第一次）。
fn wait_apply_job_after(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    after: i64,
) -> i64 {
    for _ in 0..250 {
        if let Some((id, _, _, _, _)) = latest_apply_job(db)
            && id > after
        {
            return id;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("scrape-apply 未在 5 秒内创建新任务（after={after}）");
}

/// 等 apply 任务真正静止：终态 + 无 `applying` 行 + 进度连续一个静默窗不变。
///
/// 「连续两次读数相同」不够：循环每项之间还有 150ms 节流，取消晚生效的
/// 实现可能刚好卡在两次读数之间继续领取下一项。静默窗取 500ms（>3×节流），
/// 任何后续领取都会在窗口内改变进度，从而重置观察。
fn wait_apply_job_terminal(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    job_id: i64,
    terminal: &[&str],
) -> (String, i64, i64, String) {
    const QUIET: std::time::Duration = std::time::Duration::from_millis(500);
    let mut last: Option<((String, i64, i64), std::time::Instant)> = None;
    for _ in 0..2000 {
        let job = latest_apply_job(db);
        let applying = proposal_status_count(db, "applying");
        let now = std::time::Instant::now();
        let terminal_read = match job {
            Some((id, status, progress, total, error))
                if id == job_id && terminal.contains(&status.as_str()) && applying == 0 =>
            {
                Some((status, progress, total, error))
            }
            _ => None,
        };
        if let Some((status, progress, total, error)) = terminal_read {
            let sig = (status.clone(), progress, total);
            match &last {
                Some((seen, since)) if *seen == sig => {
                    if now.duration_since(*since) >= QUIET {
                        return (status, progress, total, error);
                    }
                }
                _ => last = Some((sig, now)),
            }
        } else {
            last = None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!(
        "scrape-apply job {job_id} 40 秒内未静止到终态 {terminal:?}：{:?}（applying={}）",
        latest_apply_job(db),
        proposal_status_count(db, "applying")
    );
}

fn proposal_status_count(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    status: &str,
) -> i64 {
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    conn.query_row(
        "SELECT count(*) FROM scrape_proposal WHERE status=?1",
        params![status],
        |r| r.get(0),
    )
    .unwrap()
}

/// 提案状态快照：track_id → status，按 track_id 排序（用于比对暂停前后）。
fn proposal_statuses(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
) -> Vec<(i64, String)> {
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    let mut stmt = conn
        .prepare("SELECT track_id, status FROM scrape_proposal ORDER BY track_id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn tag_version_count(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    track_id: i64,
) -> i64 {
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    conn.query_row(
        "SELECT count(*) FROM tag_version WHERE track_id=?1",
        params![track_id],
        |r| r.get(0),
    )
    .unwrap()
}

fn tag_title(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    track_id: i64,
) -> Option<String> {
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    conn.query_row(
        "SELECT title FROM tag WHERE track_id=?1",
        params![track_id],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// schema 驱动的全库快照：枚举 `sqlite_master` 的每张普通表，逐行折叠成
/// `(table, rows, hash)`。用于证明只读路径没有写**任何**表，而不是只挑几张
/// 关键表数一数（漏表就等于给未来新增的写入面留后门）。
fn full_db_snapshot(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
) -> Vec<(String, i64, u64)> {
    use std::hash::{Hash, Hasher};

    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    let tables: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table'
                 AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    tables
        .into_iter()
        .map(|table| {
            let columns: Vec<String> = {
                let mut stmt = conn
                    .prepare(&format!("PRAGMA table_info(\"{table}\")"))
                    .unwrap();
                stmt.query_map([], |r| r.get::<_, String>(1))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap()
            };
            let expr = columns
                .iter()
                .map(|c| format!("quote(\"{c}\")"))
                .collect::<Vec<_>>()
                .join("||'|'||");
            let mut stmt = conn
                .prepare(&format!("SELECT {expr} FROM \"{table}\" ORDER BY 1"))
                .unwrap();
            let rows = stmt
                .query_map([], |r| r.get::<_, Option<String>>(0))
                .unwrap();
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            let mut count = 0i64;
            for row in rows {
                row.unwrap().unwrap_or_default().hash(&mut hasher);
                count += 1;
            }
            (table, count, hasher.finish())
        })
        .collect()
}

/// 批量 apply 端到端夹具：每条 `(track_id, score)` 预置一条 title 补空提案
/// （tag.title 为空 → L1「只补空」放行，确实会写库）。`cover_at` 非空让
/// 自动补封面提前返回，测试全程离线。
struct ApplyFixture {
    _no_workers: NoWorkersGuard,
    _dir: DirGuard,
    st: AppState,
}

async fn apply_fixture(name: &str, tracks: &[(i64, f64)]) -> ApplyFixture {
    apply_fixture_with_source(name, tracks, "qq").await
}

/// 同 `apply_fixture`，但提案 payload 的源名可换（#500）。
///
/// 「按档降级」按 `<源>|<置信度档>|<文件类型>` 查表，所以源名一旦被写死成 `qq`，
/// 只有 `qq` 那一档的失准会生效。要测出这种改坏，就必须有一条**非 qq 源**的用例。
async fn apply_fixture_with_source(
    name: &str,
    tracks: &[(i64, f64)],
    source: &str,
) -> ApplyFixture {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mt-scrape-batch-{name}-{}-{seq}",
        std::process::id()
    ));
    let dir_guard = DirGuard::install(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
        [],
    )
    .unwrap();
    for (id, score) in tracks {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
             VALUES (?1, 1, ?2, ?2, 1)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal
                (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES (?1, 'pending', ?2, ?3, 0, 0, 0, unixepoch())",
            params![
                id,
                *score,
                serde_json::json!({
                    "ok": false,
                    "proposals": [{
                        "field": "title",
                        "from": null,
                        "to": format!("t{id}-title"),
                        "source": source,
                    }],
                    "score": score,
                    "reason": "文本召回",
                })
                .to_string()
            ],
        )
        .unwrap();
    }
    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    let st = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    ApplyFixture {
        _no_workers: NoWorkersGuard::install().await,
        _dir: dir_guard,
        st,
    }
}

/// recheck 生命周期用例的假提案：不碰网络，只产出带建议的 pending 结果。
fn fake_recheck_outcome(track_id: i64) -> ProposeOutcome {
    ProposeOutcome {
        ok: false,
        score: Some(0.9),
        proposals: vec![musicbrainz::Proposal {
            script_only: false,
            field: "title".into(),
            from: Some("旧标题".into()),
            to: format!("t{track_id}-title"),
            source: "qq".into(),
            alternatives: Vec::new(),
        }],
        evidence: Vec::new(),
        reason: Some("recheck test".into()),
        fingerprint_miss: false,
        margin: None,
        ambiguous: None,
        top_score: None,
        second_score: None,
        known: None,
        field_confidence: None,
        fusion: Vec::new(),
    }
}

/// scrape-recheck 生命周期夹具：内存库 + 3 首待重查曲目 + 一条 running 任务。
fn recheck_fixture() -> (
    std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    i64,
    Vec<i64>,
) {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
        [],
    )
    .unwrap();
    for id in 1..=3i64 {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key)
             VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO job (kind, status, progress, total, heartbeat_at)
         VALUES ('scrape-recheck', 'running', 0, 3, unixepoch())",
        [],
    )
    .unwrap();
    let job_id = conn.last_insert_rowid();
    (
        std::sync::Arc::new(std::sync::Mutex::new(conn)),
        job_id,
        vec![1, 2, 3],
    )
}

fn set_job_status(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    job_id: i64,
    status: &str,
) {
    db.lock()
        .unwrap_or_else(|e| e.into_inner())
        .execute(
            "UPDATE job SET status=?2, updated_at=unixepoch() WHERE id=?1",
            params![job_id, status],
        )
        .unwrap();
}

fn recheck_job_state(
    db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    job_id: i64,
) -> (String, i64, i64) {
    db.lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row(
            "SELECT status, progress, total FROM job WHERE id=?1",
            params![job_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

fn tag_db(rows: &[(i64, &str, &str)]) -> rusqlite::Connection {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE tag(track_id INTEGER PRIMARY KEY, album TEXT, artist TEXT,
         year INTEGER, title TEXT, track_no INTEGER, disc_no INTEGER, label TEXT,
         catalog_no TEXT, track_total INTEGER);",
    )
    .unwrap();
    for (id, album, artist) in rows {
        c.execute(
            "INSERT INTO tag(track_id, album, artist) VALUES (?1,?2,?3)",
            params![id, album, artist],
        )
        .unwrap();
    }
    c
}

fn stub_sources(album: &str) -> AlbumSources {
    AlbumSources {
        mb: Some(albumsource::ReleaseInfo {
            release_id: format!("rel-{album}"),
            album: album.to_string(),
            artist: None,
            year: Some(2003),
            track_count: Some(13),
        }),
        dg: None,
    }
}

/// issue #104：13 首同专辑（简繁 + 大小写差异）只发一次源查询，结果映射回每首。
#[test]
fn batch_groups_same_album_into_one_source_lookup() {
    let rows: Vec<(i64, &str, &str)> = (1..=13)
        .map(|i| {
            (
                i,
                if i % 2 == 0 { "風暴夜" } else { "风暴夜" },
                if i % 3 == 0 { "ECHOWAVE" } else { "Echowave" },
            )
        })
        .collect();
    let conn = tag_db(&rows);
    let ids: Vec<i64> = (1..=13).collect();
    let calls = std::cell::Cell::new(0);
    let fetched = album_sources_by_group(&conn, &ids, |_, album, artist| {
        calls.set(calls.get() + 1);
        assert_eq!(mt_core::search::normalized(album), "风暴夜");
        assert_eq!(
            artist.map(mt_core::search::normalized).unwrap_or_default(),
            "echowave"
        );
        AlbumSources::default()
    });
    assert_eq!(calls.get(), 1, "同专辑 13 首只应发一次源查询");
    assert_eq!(fetched.len(), 13, "每首都应拿到映射回来的源结果");
}

/// issue #104：聚合后每首结果与逐曲路径一致；不同专辑各自查一次，无专辑名不查。
#[test]
fn batch_grouping_matches_per_track_sources() {
    let rows = vec![(1i64, "A", "X"), (2, "A", "X"), (3, "B", "X"), (4, "", "X")];
    let conn = tag_db(&rows);
    let ids = vec![1, 2, 3, 4];
    let calls = std::cell::Cell::new(0);
    let grouped = album_sources_by_group(&conn, &ids, |_, album, _| {
        calls.set(calls.get() + 1);
        stub_sources(album)
    });
    assert_eq!(calls.get(), 2, "A 组一次 + B 组一次；无专辑名不查询");
    for (id, got) in ids.iter().zip(grouped.iter()) {
        let ctx = track_ctx(&conn, *id);
        let expected = match ctx.album.as_deref().filter(|a| !a.trim().is_empty()) {
            Some(a) => stub_sources(a),
            None => AlbumSources::default(),
        };
        assert_eq!(
            got.mb.as_ref().map(|r| r.release_id.clone()),
            expected.mb.as_ref().map(|r| r.release_id.clone()),
            "track {id} 聚合结果与逐曲路径不一致"
        );
    }
}

/// 确定性 DB：3 首同专辑曲目 + 生产可注入 seam 预置的 MB 发行缓存。
/// 批量路径（album_sources_by_group）与逐曲路径（album_level_proposals）
/// 因此读到同一份源结果，差异只可能来自两条路径的提案构造本身。
fn album_source_fixture_db() -> rusqlite::Connection {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    // fixture 必须完全离线：MB 文本兜底与 QQ / 网易云兜底默认开启，
    // 不显式关掉的话 propose_one_core 仍可能触网，并改写进程级 retry/cooldown 状态。
    // 用 config::save 写活配置（source_enabled 每次读库，不依赖进程缓存），并断言确实关闭。
    for (id, key) in [
        ("text-fallback", "scrape.text_fallback"),
        ("qq", "qq.fallback"),
        ("netease", "netease.fallback"),
    ] {
        config::save(&conn, key, Some("0")).unwrap();
        assert_eq!(
            config::source_enabled(&conn, id),
            Some(false),
            "{key} 必须显式关闭，测试不得触网"
        );
    }
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    for id in 1..=3i64 {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, album, artist, year, title, track_no)
             VALUES (?1, '晨雾岭', '陆云舟', NULL, ?2, ?3)",
            params![id, format!("曲{id}"), id as i32],
        )
        .unwrap();
    }
    // 用生产 seam 写缓存：不触网，且两条路径都读同一份确定源结果。
    albumsource::lookup_with(&conn, "晨雾岭", Some("陆云舟"), |_| {
        Ok(vec![mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: "rel-fixed".into(),
            title: "晨雾岭".into(),
            artist: Some("陆云舟".into()),
            year: Some(2003),
            track_count: Some(3),
            extra: Default::default(),
        }])
    })
    .expect("预置发行缓存应成功");
    conn
}

/// #106 等价性回归：同专辑 3 首在批量路径与逐曲路径下，可写建议必须逐首一致。
/// 跨 PR 冲突消解：origin/main 删除了 propose_one_with_sources，改走
/// batch_propose_with 的 fetch/propose seam；fetch 复用生产分组加载，
/// propose 复用生产核心提议。差异只能出在专辑级建议合并处。
#[test]
fn batch_proposals_match_sequential_for_same_tracks_and_sources() {
    let conn = album_source_fixture_db();
    let ids: Vec<i64> = vec![1, 2, 3];

    // 批量路径：核心逐曲提议 + 只为成功项按 (album, artist) 组抓一次源
    // （api_scrape_batch 的新内部 seam）。
    let batch_out = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |conn, ok_ids| album_sources_by_group(conn, ok_ids, load_album_sources),
        |conn, id, min_score| {
            propose_one_core(conn, id, min_score, false).map_err(|e| e.to_string())
        },
    );
    let batch: Vec<serde_json::Value> = batch_out
        .iter()
        .map(|payload| payload["proposals"].clone())
        .collect();

    // 逐曲路径：每首单独走生产 propose_one（专辑级源结果来自同一份缓存）
    let sequential: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| {
            let out = propose_one(&conn, *id, 0.85, false)
                .unwrap_or_else(|e| panic!("逐曲路径 track {id} 失败：{e}"));
            out.to_payload()["proposals"].clone()
        })
        .collect();

    assert!(
        sequential
            .iter()
            .all(|p| p.as_array().is_some_and(|a| !a.is_empty())),
        "fixture 必须产出非空建议，避免两侧空集合相等造成假绿：{sequential:?}"
    );
    assert_eq!(
        batch.len(),
        ids.len(),
        "批量必须为每首产出一条结果：{batch:?}"
    );
    assert_eq!(
        batch, sequential,
        "批量与逐曲路径的可写建议必须逐首一致（#106 聚合不得改变语义）"
    );
}

// ---- issue #102 AC1：后台刮削也必须在 MB 关闭后零 MB 请求 ----

/// `MT_MB_BASE` 是进程级环境变量：crate 顶层 `forbid(unsafe_code)`，Rust 2024 的
/// `std::env::set_var` 是 unsafe，故复用已有依赖 dotenvy 的安全 setter（与本文件
/// `NoWorkersGuard` 同一手法）。
///
/// 但它**只负责让别的用例不打真实 MB**，不参与本用例的断言：
/// `cargo test` 并行跑时任何线程都会读到 `MT_MB_BASE`，别的用例的真实 MB 路径
/// （`coversource::tests::fill_with_reports_progress_and_can_cancel` 的 dry_run
/// 补封面就会走到）不持这把锁，于是它们的请求会被打进「设置覆盖的那个用例」
/// 的桩，把桩的计数污染成「全进程的 MB 请求数」而不是「本用例的」——实测
/// 7 次全量跑红 1 次（issue #422）。所以计数桩由**线程级**覆盖
/// （`mt_sources::musicbrainz::BaseOverrideGuard`）指向，见用例正文。
static MB_BASE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct MbBaseEnvGuard {
    original: Option<String>,
    // 声明在最后：`Drop::drop` 先恢复 env，随后字段析构才释放锁。
    _slot: std::sync::MutexGuard<'static, ()>,
}

impl MbBaseEnvGuard {
    fn install(base: &str) -> Self {
        let slot = MB_BASE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let original = std::env::var("MT_MB_BASE").ok();
        let _ = dotenvy::from_read_override(std::io::Cursor::new(format!("MT_MB_BASE={base}\n")));
        Self {
            original,
            _slot: slot,
        }
    }
}

impl Drop for MbBaseEnvGuard {
    fn drop(&mut self) {
        // 原本未设置时写空串：`musicbrainz::default_base()` 对空串按未设置处理。
        let content = match &self.original {
            Some(v) => format!("MT_MB_BASE={v}\n"),
            None => "MT_MB_BASE=\n".to_string(),
        };
        let _ = dotenvy::from_read_override(std::io::Cursor::new(content));
    }
}

/// 给每个 [`MbStub`] 发进程内唯一编号（拼进 URL 路径前缀，见 `MbStub::start`）。
static NEXT_MB_STUB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 本地 MB 搜索桩：数「**发给本桩**的请求条数」，回一条最小合法 release 搜索结果。
/// 不依赖外网（仓内既有回环桩手法，见 `scripts/stub503.rs` 与
/// `mt-sources/src/http.rs` 的 `ureq_client_surfaces_retry_after_header`）。
///
/// **计数只认可本桩自己的请求**（迭代 13）：每个桩的 `base` 带唯一路径前缀
/// `/mbstub-<pid>-<n>`，桩只把请求行里带这个前缀的请求算进 `hits`/`times`。
///
/// 为什么不能数「本端口收到的所有连接」：另一条用例可能在某个 MB base 覆盖窗口里
/// 构造了 `MusicBrainz::default()`（base 指向当时那个桩），随后那个桩释放、端口
/// 被 OS 回收再分配给本用例的桩；那条用例的请求失败后按 `retry` 策略退避重试
/// （attempts=3，1.2s/2.4s），重试就会打到本桩端口上（实测 CI：`counted.hits()`
/// 为 2，恰好是第 2/3 次重试）。那些请求的 base 仍是旧桩地址，URL 路径不带本桩
/// 前缀，因此不计入；而「覆盖泄漏到别的线程」时，别的线程拿到的正是**本桩**的
/// `base`（带本桩前缀），照样会被数到、断言照样变红——回归守卫语义不变。
struct MbStub {
    base: String,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// 请求到达时刻（#105 AC2 的「时间断言」用：并发下 MB 请求仍要相隔 ≥1 秒）。
    times: std::sync::Arc<std::sync::Mutex<Vec<std::time::Instant>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MbStub {
    fn start() -> Self {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
        let addr = listener.local_addr().expect("本地地址");
        listener.set_nonblocking(true).expect("非阻塞监听");
        let id = NEXT_MB_STUB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 请求路径里带的前缀（`/ws/2/release/...` 拼在它后面）。
        let prefix = format!("/mbstub-{}-{id}", std::process::id());
        // 匹配用带尾斜杠的完整段，避免 `/mbstub-1-1` 误配 `/mbstub-1-10/...`。
        let needle = format!("{prefix}/");
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let times = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (hits_srv, times_srv, stop_srv) = (hits.clone(), times.clone(), stop.clone());
        let handle = std::thread::spawn(move || {
            // 兜底截止时间：断言 panic 时桩线程也不会永久挂住测试进程。
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !stop_srv.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let arrived = std::time::Instant::now();
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                        // 读到请求头结束（\r\n\r\n）再回响应，避免客户端看到 RST。
                        let mut seen = Vec::new();
                        let mut chunk = [0u8; 512];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    seen.extend_from_slice(&chunk[..n]);
                                    if seen.windows(4).any(|w| w == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        // 只统计发给本桩的请求（请求行形如 `GET /mbstub-<pid>-<n>/ws/... HTTP/1.1`）；
                        // 端口回收带来的残留重试照常应答但不计数（见类型注释）。
                        let first_line = seen.split(|b| *b == b'\n').next().unwrap_or(&[]);
                        if String::from_utf8_lossy(first_line).contains(&needle) {
                            hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            times_srv
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(arrived);
                        }
                        let body = r#"{"releases":[{"id":"rel-stub","title":"晨雾岭","artist-credit":[{"name":"陆云舟"}],"date":"2003-07-31","track-count":11}]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base: format!("http://{addr}{prefix}"),
            hits,
            times,
            stop,
            handle: Some(handle),
        }
    }

    /// **发给本桩**的请求条数（每条连接一次请求：响应带 Connection: close，
    /// 客户端不复用连接，故连接数即请求数）。别的测试的残留重试打到同一端口
    /// 不计入（路径前缀不同，见类型注释）。
    fn hits(&self) -> usize {
        self.hits.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 发给本桩的请求到达时刻（按到达顺序）。用于「并发下请求速率有没有被放大」的时间断言。
    fn times(&self) -> Vec<std::time::Instant> {
        self.times.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for MbStub {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 后台刮削夹具：一首带专辑/艺术家/标题的曲目。
///
/// 只显式关掉 QQ / 网易云（它们会真的出网且与本 AC 无关）；**保留** MB 文本兜底，
/// 这样 MB 在刮削路径上的两个调用点——文本兜底（`textsource`）与专辑级查询
/// （`albumsource`）——都会被覆盖到。
fn scrape_mb_fixture(mb_on: bool) -> rusqlite::Connection {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    for key in ["qq.fallback", "netease.fallback"] {
        config::save(&conn, key, Some("0")).unwrap();
    }
    if !mb_on {
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz")
            .enabled = false;
        crate::sources::save(&conn, &list).unwrap();
    }
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 'a.mp3', 'a.mp3')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tag (track_id, album, artist, year, title, track_no)
         VALUES (1, '晨雾岭', '陆云舟', NULL, '晚风', 1)",
        [],
    )
    .unwrap();
    conn
}

/// 取观察点前清掉**进程级** MB 繁忙冷却（`mt_sources::retry`）。
///
/// 这份冷却是**别的用例**（走真实 MB 且失败）留下的全局副作用，和本用例要
/// 观测的「数据源开关是否挡住请求」无关。留着它，`run_guarded` 会在真正出网
/// 之前直接快速失败、一个请求都不发，把对照组打成 0 命中（假红）；清掉只是
/// 让本次观测从「冷却已结束」这一现实起点开始，不改变被测路径的语义
/// （成功一次本来也会清除冷却）。
fn clear_mb_cooldown() {
    mt_sources::retry::clear_busy();
}

/// issue #102 AC1：**后台刮削**（worker 入口 `lib.rs` → `propose_one_typed`）
/// 在 MB 关闭后零 MB 请求；MB 开启时同一路径必须真的请求（对照组）。
///
/// 观测方式：MB base 指向本地回环桩，桩自己数收到的请求条数。既不是「没报错」，
/// 也不依赖外网；对照组让这个 0 无法用「这条路径本来就不出网」解释。
///
/// 计数必须只含**本用例自己**的流量（issue #422）：两个桩分工如下——
/// - `stub`（计数桩）：由**线程级**覆盖引导，只有本用例这条线程的请求会进来；
/// - `shared`（共享桩）：进程级 `MT_MB_BASE` 指向它，让覆盖期内并发跑着的
///   别的用例继续打本地桩而不是真实 MB（否则它们的 503/超时会给进程级繁忙
///   冷却打标记，反而把本用例的对照组打成 0 命中）。它不参与任何断言。
///
/// 两个桩各自只统计发给自己的请求（`base` 带唯一路径前缀，见 `MbStub`）：
/// 别的用例的残留请求/重试即使打到同一端口（端口回收）也不会把计数打歪。
#[test]
fn mb_off_scrape_entry_makes_zero_mb_requests() {
    let stub = MbStub::start();
    let shared = MbStub::start();
    let _env = MbBaseEnvGuard::install(&shared.base);
    // 本线程：覆盖成计数桩。别的线程读不到这条覆盖，所以它们的 MB 请求不会
    // 落进 `stub`（进程级 `MT_MB_BASE` 只能全进程改道，那样会把别人的请求
    // 一起数进来——实测 7 次全量跑红 1 次，left: 1）。
    let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&stub.base);
    // 代理是另一份进程级全局量（别的用例会整体替换 override map）：
    // 持有同一把守卫，避免 MB 请求被并发用例改道到代理、把桩的计数打歪。
    let _proxy = crate::tests::ProxyOverridesGuard::acquire();

    // ① MB 关闭：后台刮削零 MB 请求
    let off = scrape_mb_fixture(false);
    assert_eq!(
        config::source_enabled(&off, "musicbrainz"),
        Some(false),
        "夹具必须是「MB 关闭」"
    );
    let out =
        propose_one_typed(&off, 1, 0.85, false).expect("源关闭只能降级，不得把这首记成硬失败");
    assert_eq!(stub.hits(), 0, "MB 关闭后后台刮削不得发起任何 MB 请求");
    assert!(
        out.proposals.iter().all(|p| p.source != "musicbrainz"),
        "MB 关闭后不得产出 MB 建议：{:?}",
        out.proposals
    );

    // ② 对照组：MB 开启时同一路径必须真的请求
    let on = scrape_mb_fixture(true);
    assert_eq!(
        config::source_enabled(&on, "musicbrainz"),
        Some(true),
        "对照组必须是「MB 开启」"
    );
    // 别的用例留下的进程级繁忙冷却会让这条路径**在出网前**快速失败，
    // 一个请求都不发 → 对照组假红。观测前先清掉（与本用例的开关判定无关）。
    clear_mb_cooldown();
    let _ = propose_one_typed(&on, 1, 0.85, false);
    let hits = stub.hits();
    assert!(
        hits >= 1,
        "对照组：MB 开启后后台刮削必须请求 MB（否则①的 0 是真空断言），实际 {hits}"
    );
}

/// issue #422 回归守卫：计数桩的命中**只能来自安装覆盖的那条线程**。
///
/// 历史实现把进程级 `MT_MB_BASE` 指到计数桩：并行跑着的别的用例（真实 MB
/// 路径，例如 `coversource::tests::fill_with_reports_progress_and_can_cancel`
/// 的 dry_run 补封面）构造 MB 客户端时会读到同一个 base，请求被打进本用例
/// 的桩，`assert_eq!(hits, 0)` 于是数到别人的请求——实测 7 次全量跑红 1 次
/// （`left: 1`，桩收到的查询是「专辑A/甲」「专辑C/丙」，不是本用例的夹具）。
///
/// 现在覆盖是线程局部的：别的线程读到的仍是进程级 base（共享桩）。去掉这个
/// 作用域（改回进程级覆盖/环境变量）时，本用例第二条断言会红。
///
/// 迭代 13：计数桩只统计发给**本桩 base**（带唯一路径前缀）的请求。另一条用例
/// 在某个覆盖窗口里拿到的旧桩地址、桩释放后按重试策略（3 次，1.2s/2.4s）打回来
/// 的残留请求，即使端口被回收分给本桩也不算命中（实测 CI `counted.hits()` 为 2，
/// 正是第 2/3 次重试）；而覆盖真泄漏时别的线程用的就是本桩 base，照样数得到。
#[test]
fn mb_base_override_is_thread_local_so_other_tests_cannot_inflate_hits() {
    let counted = MbStub::start();
    let shared = MbStub::start();
    let _env = MbBaseEnvGuard::install(&shared.base);
    let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&counted.base);
    // 代理 override 同样是进程级，别的用例会整体替换它：不持锁就可能把请求
    // 改道到代理，让「请求真的发出去了」这条对照失效。
    let _proxy = crate::tests::ProxyOverridesGuard::acquire();

    // 本线程：覆盖生效，请求会打到计数桩。
    assert_eq!(
        mt_sources::musicbrainz::default_base(),
        counted.base,
        "本线程必须被覆盖到计数桩"
    );

    // 另一条线程 = 并行跑着的别的用例：不得看到本线程的覆盖。
    let other_base = std::thread::spawn(mt_sources::musicbrainz::default_base)
        .join()
        .expect("探针线程不得 panic");
    assert_eq!(
        other_base, shared.base,
        "覆盖泄漏到别的线程：别的用例的 MB 请求会被算进本用例的计数（issue #422）"
    );

    // 而且它真的发一次 MB 请求：打到它自己的共享桩，计数桩必须保持 0。
    std::thread::spawn(|| {
        // 先清掉别的用例可能留下的进程级繁忙冷却，否则这条请求会在出网前
        // 直接快速失败，让下面的「对照」变成假红（见 `clear_mb_cooldown`）。
        clear_mb_cooldown();
        let q = mt_sources::musicbrainz::ReleaseQuery {
            title: "别的用例的专辑".into(),
            artist: Some("别的用例的歌手".into()),
        };
        let _ = mt_sources::MusicBrainz::default().search_release(&q);
    })
    .join()
    .expect("出网线程不得 panic");
    assert!(
        shared.hits() >= 1,
        "对照：别的线程的 MB 请求必须真的打到它自己的桩（否则下面的 0 是真空断言）"
    );
    assert_eq!(
        counted.hits(),
        0,
        "别的线程的 MB 请求不得计入本用例的计数桩"
    );
}

/// 回归（issue #207）：MB 专辑级查询 miss（Ok(None)）时，Discogs 必须独立兜底，
/// 把 year / track_no / label 三类提案合并进同一个返回列表（#41）。
/// fixture 全离线：MB 显式关闭，Discogs token + 带详情的 DiscogsInfo 通过生产 seam
/// 预置进 preference 缓存，album_level_proposals 不触网。
#[test]
fn mb_miss_discogs_fallback_proposals_merge() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");

    // MB 关闭 → albumsource::lookup_with 在缓存 miss 时直接 Ok(None)，不出网。
    let mut sources = crate::sources::defaults();
    sources
        .iter_mut()
        .find(|s| s.id == "musicbrainz")
        .expect("默认源清单应含 musicbrainz")
        .enabled = false;
    crate::sources::save(&conn, &sources).unwrap();

    // Discogs 打开 + 测试 token：lookup 在缓存检查前先看 enabled/token，
    // 两者缺一都会在读到缓存前就返回 None（假绿）。
    discogssource::save(
        &conn,
        &discogssource::Config {
            enabled: true,
            token: "test-token-207".into(),
        },
    )
    .unwrap();

    // 生产注入 seam 预置带详情的 Discogs 缓存：year / label / track_titles
    // 都来自详情；曲2 在 tracklist 第 2 位，用来验证曲序建议。
    let seeded = discogssource::lookup_with_detail(
        &conn,
        "晨雾岭",
        Some("陆云舟"),
        |_| {
            Ok(vec![mt_sources::Candidate {
                source: Some("discogs".into()),
                release_id: "9".into(),
                title: "晨雾岭".into(),
                artist: Some("陆云舟".into()),
                year: Some(2003),
                track_count: None,
                extra: Default::default(),
            }])
        },
        |_| {
            Ok(mt_sources::DiscogsRelease {
                id: 9,
                title: "晨雾岭".into(),
                year: Some(2003),
                artists: vec!["陆云舟".into()],
                labels: vec![("青禾".into(), "cat-207".into())],
                formats: vec!["CD".into()],
                track_titles: vec!["曲1".into(), "曲2".into(), "曲3".into()],
                track_positions: vec![
                    Some("1-01".into()),
                    Some("1-02".into()),
                    Some("1-03".into()),
                ],
                track_composers: Vec::new(),
                genres: Vec::new(),
                cover_url: Some("https://img/cover.jpg".into()),
                images: Vec::new(),
            })
        },
    )
    .expect("预置 Discogs 缓存应成功")
    .expect("Discogs 应命中注入候选");
    assert_eq!(seeded.year, Some(2003));
    assert_eq!(seeded.label.as_deref(), Some("青禾"));
    assert_eq!(seeded.track_titles.len(), 3);

    // 本地缺 year / label / catalog_no / track_total，曲序故意写错（1 vs 2）。
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 't1.mp3', 't1.mp3')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tag (track_id, album, artist, year, title, track_no) \
         VALUES (1, '晨雾岭', '陆云舟', NULL, '曲2', 1)",
        [],
    )
    .unwrap();

    // 锁死前置条件，避免两侧都空让断言假绿：MB 确实 miss、Discogs 确实开启。
    assert!(
        albumsource::lookup(&conn, "晨雾岭", Some("陆云舟"))
            .expect("MB 查询不应报错")
            .is_none(),
        "前置条件：MB 必须 miss"
    );
    assert!(
        discogssource::load(&conn).enabled,
        "前置条件：Discogs 必须开启"
    );

    let proposals = album_level_proposals(&conn, 1);
    let has = |field: &str, to: &str| {
        proposals
            .iter()
            .any(|p| p.field == field && p.to == to && p.source == "discogs")
    };
    assert!(
        has("year", "2003"),
        "MB miss 后 Discogs 必须补 year：{proposals:?}"
    );
    assert!(
        has("track_no", "2"),
        "MB miss 后 Discogs 必须补 track_no：{proposals:?}"
    );
    assert!(
        has("extra:label", "青禾"),
        "MB miss 后 Discogs 必须补 label：{proposals:?}"
    );
    assert!(
        proposals.iter().all(|p| p.source != "musicbrainz"),
        "MB miss 时不应有 MB 来源提案：{proposals:?}"
    );
    // 三个来源函数（proposals / extra_field_proposals / track_no_proposal）
    // 的结果必须合并进同一列表，不互相覆盖、不重复。
    let fields: Vec<&str> = proposals.iter().map(|p| p.field.as_str()).collect();
    for field in ["year", "track_no", "extra:label"] {
        assert_eq!(
            fields.iter().filter(|f| **f == field).count(),
            1,
            "{field} 合并后应恰好出现一次：{proposals:?}"
        );
    }
}

/// R17-F88-2 / #219：M19 迁移新增的 label / catalog_no / track_total 三列
/// 必须被 track_ctx 按列名读出。全离线确定性 fixture：迁移库 + 真实列名写入。
fn migrated_track_ctx_db() -> rusqlite::Connection {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    for id in 1..=2i64 {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
    }
    // track 1：三列都有真实值；track 2：三列都未写（NULL）。
    conn.execute(
        "INSERT INTO tag (track_id, album, artist, year, title, track_no,
                          label, catalog_no, track_total)
         VALUES (1, '晨雾岭', '陆云舟', 2003, '曲1', 1, '青禾', 'CAT-2003', 13)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tag (track_id, album, artist, year, title, track_no)
         VALUES (2, '风暴夜', 'Echowave', 1992, '曲2', 2)",
        [],
    )
    .unwrap();
    conn
}

#[test]
fn track_ctx_reads_extra_columns_after_migration() {
    let conn = migrated_track_ctx_db();
    let ctx = track_ctx(&conn, 1);
    assert_eq!(ctx.album.as_deref(), Some("晨雾岭"));
    assert_eq!(ctx.artist.as_deref(), Some("陆云舟"));
    assert_eq!(ctx.year, Some(2003));
    assert_eq!(ctx.title.as_deref(), Some("曲1"));
    assert_eq!(ctx.track_no, Some(1));
    assert_eq!(ctx.label.as_deref(), Some("青禾"), "迁移后 label 必须读出");
    assert_eq!(
        ctx.catalog_no.as_deref(),
        Some("CAT-2003"),
        "迁移后 catalog_no 必须读出"
    );
    assert_eq!(ctx.track_total, Some(13), "迁移后 track_total 必须读出 i32");
}

#[test]
fn track_ctx_missing_extra_columns_never_produce_wrong_values() {
    let conn = migrated_track_ctx_db();
    let ctx = track_ctx(&conn, 2);
    assert_eq!(ctx.album.as_deref(), Some("风暴夜"), "基础列仍应正常读取");
    assert_eq!(ctx.track_no, Some(2));
    assert_eq!(ctx.label, None, "NULL label 不得变成空串/占位值");
    assert_eq!(ctx.catalog_no, None, "NULL catalog_no 不得变成空串/占位值");
    assert_eq!(ctx.track_total, None, "NULL track_total 不得变成 0");

    // 未迁移的旧库没有这三列：查询失败只能回退到默认值，不能拼出错值。
    let legacy = rusqlite::Connection::open_in_memory().unwrap();
    legacy
        .execute_batch(
            "CREATE TABLE tag(track_id INTEGER PRIMARY KEY, album TEXT, artist TEXT,
              year INTEGER, title TEXT, track_no INTEGER);
             INSERT INTO tag(track_id, album, artist, year, title, track_no)
             VALUES (1, '旧库', 'X', 2000, '曲', 1);",
        )
        .unwrap();
    let legacy_ctx = track_ctx(&legacy, 1);
    assert_eq!(legacy_ctx.label, None);
    assert_eq!(legacy_ctx.catalog_no, None);
    assert_eq!(legacy_ctx.track_total, None);
}

/// 提案 → 写模型 → track_ctx 回读闭环：extra:* 必须落到强类型列，
/// 且写回的列名与 track_ctx 读取的列名一致。
#[test]
fn extra_proposals_reach_typed_write_model_and_track_ctx_round_trip() {
    let conn = migrated_track_ctx_db();
    let mut sources = crate::sources::defaults();
    sources
        .iter_mut()
        .find(|s| s.id == "musicbrainz")
        .expect("默认源清单应含 musicbrainz")
        .enabled = false;
    crate::sources::save(&conn, &sources).unwrap();
    discogssource::save(
        &conn,
        &discogssource::Config {
            enabled: true,
            token: "test-token-219".into(),
        },
    )
    .unwrap();
    let titles: Vec<String> = (1..=13).map(|i| format!("曲{i}")).collect();
    let seeded = discogssource::lookup_with_detail(
        &conn,
        "风暴夜",
        Some("Echowave"),
        |_| {
            Ok(vec![mt_sources::Candidate {
                source: Some("discogs".into()),
                release_id: "219".into(),
                title: "风暴夜".into(),
                artist: Some("Echowave".into()),
                year: Some(1992),
                track_count: None,
                extra: Default::default(),
            }])
        },
        |_| {
            Ok(mt_sources::DiscogsRelease {
                id: 219,
                title: "风暴夜".into(),
                year: Some(1992),
                artists: vec!["Echowave".into()],
                labels: vec![("青禾".into(), "CAT-219".into())],
                formats: vec!["CD".into()],
                track_titles: titles.clone(),
                track_positions: (1..=titles.len())
                    .map(|i| Some(format!("1-{i:02}")))
                    .collect(),
                track_composers: Vec::new(),
                genres: Vec::new(),
                cover_url: Some("https://img/cover.jpg".into()),
                images: Vec::new(),
            })
        },
    )
    .expect("预置 Discogs 缓存应成功")
    .expect("Discogs 应命中注入候选");
    assert_eq!(seeded.track_count, Some(13));

    // track 2 本地三列均为 NULL → 必须产生三条 extra:* 提案。
    let proposals = album_level_proposals(&conn, 2);
    let proposal = |field: &str| {
        proposals
            .iter()
            .find(|p| p.field == field && p.source == "discogs")
            .unwrap_or_else(|| panic!("缺少 {field} 提案：{proposals:?}"))
    };
    let label_p = proposal("extra:label");
    let catno_p = proposal("extra:catalog_no");
    let total_p = proposal("extra:track_total");
    assert_eq!(label_p.to, "青禾");
    assert_eq!(catno_p.to, "CAT-219");
    assert_eq!(total_p.to, "13");

    // 生产共享映射（Field::from_key → TagSet::set_extra）模拟接受提案。
    let mut tags = mt_core::TagSet::default();
    for p in [label_p, catno_p, total_p] {
        let field = mt_core::Field::from_key(&p.field).expect("extra:* 必须可解析");
        match field {
            mt_core::Field::Extra(k) => tags.set_extra(&k, Some(p.to.clone())),
            other => panic!("extra 提案不应解析为 {other:?}"),
        }
    }
    assert_eq!(tags.label.as_deref(), Some("青禾"));
    assert_eq!(tags.catalog_no.as_deref(), Some("CAT-219"));
    assert_eq!(
        tags.track_total,
        Some(13),
        "extra:track_total 必须落到 i32 强类型列"
    );

    // 写回同名三列再由 track_ctx 读回：提案写模型与读取列必须对齐。
    conn.execute(
        "UPDATE tag SET label = ?1, catalog_no = ?2, track_total = ?3 WHERE track_id = 2",
        params![tags.label, tags.catalog_no, tags.track_total],
    )
    .unwrap();
    let ctx = track_ctx(&conn, 2);
    assert_eq!(ctx.label, tags.label);
    assert_eq!(ctx.catalog_no, tags.catalog_no);
    assert_eq!(ctx.track_total, tags.track_total);
}

/// R51-5：批量 seam 按位置消费 fetch 结果，锁死「不同专辑 A/B/C 输入时返回值
/// 严格等长同序」的契约；输入 id 故意乱序，排除「恰好按排序返回」的巧合。
/// 现有实现本就满足契约，故本测试为 GREEN-only（无可失败前置条件）。
#[test]
fn album_sources_by_group_returns_equal_length_in_input_order() {
    let rows = vec![(1i64, "A", "X"), (2, "B", "X"), (3, "C", "X")];
    let conn = tag_db(&rows);
    let ids = vec![3, 1, 2]; // 乱序输入：期望源顺序 C, A, B
    let fetched = album_sources_by_group(&conn, &ids, |_, album, _| stub_sources(album));
    assert_eq!(fetched.len(), ids.len(), "返回值必须与输入 id 等长");
    let expected_album = ["C", "A", "B"];
    for (got, album) in fetched.iter().zip(expected_album.iter()) {
        assert_eq!(
            got.mb.as_ref().map(|r| r.album.as_str()),
            Some(*album),
            "第 n 项源必须对应第 n 个输入 id 的专辑（等长同序契约）"
        );
    }
}

/// R44-F125-1：批量路径的每一首都必须发出与单点路径相同的完成事件。
/// 否则 30–60 秒的批次（10 首 × AcoustID + MB）在日志里完全不可观测。
#[test]
fn batch_propose_emits_one_completion_event_per_track() {
    use std::fmt;
    use std::sync::{Arc, Mutex};
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

    #[derive(Default, Debug)]
    struct Captured {
        track_id: Option<i64>,
        ok: Option<bool>,
        score: Option<String>,
        fields: Option<u64>,
        sources: Option<String>,
        fingerprint_miss: Option<bool>,
        reason: Option<String>,
        message: Option<String>,
    }

    impl Visit for Captured {
        fn record_i64(&mut self, field: &Field, value: i64) {
            if field.name() == "track_id" {
                self.track_id = Some(value);
            }
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            if field.name() == "fields" {
                self.fields = Some(value);
            }
        }
        fn record_f64(&mut self, field: &Field, value: f64) {
            if field.name() == "score" {
                self.score = Some(value.to_string());
            }
        }
        fn record_bool(&mut self, field: &Field, value: bool) {
            match field.name() {
                "ok" => self.ok = Some(value),
                "fingerprint_miss" => self.fingerprint_miss = Some(value),
                _ => {}
            }
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            if field.name() == "reason" {
                self.reason = Some(value.to_string());
            }
        }
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            match field.name() {
                "score" => self.score = Some(format!("{value:?}")),
                "sources" => self.sources = Some(format!("{value:?}")),
                "message" => self.message = Some(format!("{value:?}")),
                _ => {}
            }
        }
    }

    struct Capture(Arc<Mutex<Vec<Captured>>>);
    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
            if event.metadata().target() != "mt_server::propose" {
                return;
            }
            let mut c = Captured::default();
            event.record(&mut c);
            self.0.lock().unwrap().push(c);
        }
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(Capture(events.clone()));
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    tracing::subscriber::with_default(subscriber, || {
        // 跨 PR 冲突消解（R51-2）：#153 把 propose_one_with_sources 换成
        // batch_propose_with，这里改用新 seam；fetch 注入空源（等价原
        // AlbumSources::default()），propose 仍是真实离线核心提议。
        batch_propose_with(
            &conn,
            &[11i64, 12],
            0.85,
            // R51-5：fetch 返回值必须与 ok_ids 等长同序；每首注入一份空源，
            // 与原来的 Vec::new()（逐首取 default）语义完全等价。
            |_conn, ok_ids| vec![AlbumSources::default(); ok_ids.len()],
            |_conn, id, _min_score| {
                Ok(ProposeOutcome {
                    ok: false,
                    score: None,
                    proposals: Vec::new(),
                    evidence: Vec::new(),
                    reason: Some(format!("track {id} 已转文本召回")),
                    fingerprint_miss: true,
                    margin: None,
                    ambiguous: None,
                    top_score: None,
                    second_score: None,
                    known: None,
                    field_confidence: None,
                    fusion: Vec::new(),
                })
            },
        );
    });

    let got = events.lock().unwrap();
    assert_eq!(
        got.len(),
        2,
        "批量每首都要有一条 mt_server::propose 完成事件，实际 {got:?}"
    );
    let ids: Vec<i64> = got.iter().filter_map(|e| e.track_id).collect();
    assert_eq!(ids, vec![11, 12], "每条事件要带对应曲目 id：{got:?}");
    for e in got.iter() {
        // 离线路径没有匹配分数，tracing 对 None 不落字段（"as available"），
        // 因此这里只断言确实可用的字段都发出了。
        assert!(e.ok.is_some(), "ok 字段缺失：{e:?}");
        assert!(
            e.fields.is_some() && e.sources.is_some(),
            "字段计数/来源缺失：{e:?}"
        );
        assert!(e.fingerprint_miss.is_some(), "fingerprint_miss 缺失：{e:?}");
        assert!(
            e.reason
                .as_deref()
                .is_some_and(|r| r.contains("已转文本召回")),
            "reason 应保留文本召回原因：{e:?}"
        );
        assert_eq!(
            e.message.as_deref(),
            Some("propose: 完成"),
            "完成事件消息：{e:?}"
        );
    }
}

fn local() -> TrackMeta {
    TrackMeta {
        title: Some("晚风".into()),
        artist: Some("陆云舟".into()),
        album: Some("晨雾岭".into()),
        duration_sec: 269,
        track_no: Some(3),
        year: Some(2003),
        source_trust: 1.0,
        album_artist: None,
        disc_no: None,
    }
}

fn hit(source: &str, title: &str, artist: &str, fingerprint_miss: bool) -> textsource::UnifiedHit {
    textsource::UnifiedHit {
        source: source.into(),
        score: 0.9,
        proposals: Vec::new(),
        reason: source.into(),
        meta: TrackMeta {
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: Some("晨雾岭".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        },
        fingerprint_miss,
    }
}

/// 单字段提案 fixture：NFO/QQ 信任度冲突用例共用（R299-M1）。
/// #1029：Discogs 流派只在本地为空时补；已有流派不覆盖。
#[test]
fn genre_proposal_fills_only_empty_local_genre() {
    let di = discogssource::DiscogsInfo {
        release_id: "dg-1".into(),
        album: "晨雾岭".into(),
        artist: Some("陆云舟".into()),
        year: Some(2003),
        label: None,
        catno: None,
        cover_url: None,
        track_count: None,
        track_titles: Vec::new(),
        track_positions: Vec::new(),
        track_composers: Vec::new(),
        genres: vec!["摇滚".into()],
        images: Vec::new(),
    };
    let sources = AlbumSources {
        dg: Some(di),
        ..Default::default()
    };
    let mut ctx = TrackCtx {
        album: Some("晨雾岭".into()),
        artist: Some("陆云舟".into()),
        year: Some(2003),
        ..Default::default()
    };
    let props = album_proposals_from_sources(&sources, &ctx, AlbumAlignment::Off);
    assert!(
        props.iter().any(|p| p.field == "genre" && p.to == "摇滚"),
        "空流派应给 Discogs 建议：{props:?}"
    );
    ctx.genre = Some("流行".into());
    let props = album_proposals_from_sources(&sources, &ctx, AlbumAlignment::Off);
    assert!(
        props.iter().all(|p| p.field != "genre"),
        "已有流派不得自动覆盖：{props:?}"
    );
}

fn proposal(field: &str, from: &str, to: &str, source: &str) -> musicbrainz::Proposal {
    musicbrainz::Proposal {
        script_only: false,
        field: field.into(),
        from: Some(from.into()),
        to: to.into(),
        source: source.into(),
        alternatives: Vec::new(),
    }
}

#[test]
fn apply_all_stops_when_processed_reaches_cap() {
    // 成功、失败、noop、被门控拦下都算已处理；合计到 total 就不能再领取。
    assert!(batch_slot_available(3, 0));
    assert!(batch_slot_available(3, 2));
    assert!(!batch_slot_available(3, 3));
    assert!(!batch_slot_available(3, 4));
}

#[test]
fn apply_all_with_empty_cap_claims_nothing() {
    assert!(!batch_slot_available(0, 0));
    assert!(!batch_slot_available(-1, 0));
}

#[test]
fn apply_all_final_status_reflects_failed_items() {
    assert_eq!(batch_final_status(0), "done");
    assert_eq!(batch_final_status(2), "failed");
}

#[test]
fn batch_item_separates_write_failure_from_noop() {
    assert_eq!(batch_item_status(true, false, false), "accepted");
    assert_eq!(
        batch_item_status(false, true, false),
        "pending",
        "被门控拦下的项留在待确认，下一批再试"
    );
    assert_eq!(
        batch_item_status(true, true, false),
        "pending",
        "部分写入（有字段被分级拦下）必须留在待确认，不能记 accepted"
    );
    assert_eq!(batch_item_status(false, false, false), "noop");
    // 写入失败绝不能与「无变化」混为 noop
    assert_eq!(batch_item_status(false, false, true), "failed");

    let ok = batch_item_payload(true, None, 123);
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["accepted"], true);

    let bad = batch_item_payload(false, Some("数据库磁盘已满"), 123);
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["error"], true);
    assert_eq!(bad["error_message"], "数据库磁盘已满");
    assert_eq!(
        proposal_status(&bad),
        "failed",
        "失败体必须能被 worker 识别"
    );
}

#[test]
fn write_failure_keeps_original_proposals_for_retry_review() {
    let original = serde_json::json!({
        "ok": true,
        "proposals": [{"field": "title", "from": "旧", "to": "新", "source": "qq"}],
        "score": 0.87,
        "reason": "文本召回",
        "accepted": false,
        "error": false,
    })
    .to_string();

    let merged = batch_item_payload_with_error(&original, "数据库磁盘已满", 123);
    // 复核闭环：retry-failed 翻回 pending 后，原提案必须仍在 payload 里可见
    assert_eq!(merged["proposals"].as_array().map(Vec::len), Some(1));
    assert_eq!(merged["proposals"][0]["field"], "title");
    assert_eq!(merged["score"], 0.87);
    assert_eq!(merged["reason"], "文本召回");
    // 失败语义不能因为保留提案而被削弱
    assert_eq!(merged["ok"], false);
    assert_eq!(merged["accepted"], false);
    assert_eq!(merged["error"], true);
    assert_eq!(merged["error_message"], "数据库磁盘已满");
    assert_eq!(merged["at"], 123);
    assert_eq!(proposal_status(&merged), "failed");
}

/// 写失败时若原 payload 已损坏（非法 JSON），无法合并提案，只能退回干净的
/// 失败体；但失败语义必须完整，否则 worker 会把该项当成 noop，退避重试失效。
#[test]
fn write_failure_with_corrupt_payload_still_flags_failed_for_retry() {
    let degraded = batch_item_payload_with_error("{not valid json", "数据库磁盘已满", 123);
    // 原 payload 不可解析、无法合并提案 → 退回干净的失败体，但失败语义必须完整。
    assert_eq!(degraded["ok"], false);
    assert_eq!(degraded["accepted"], false);
    assert_eq!(degraded["error"], true);
    assert_eq!(degraded["error_message"], "数据库磁盘已满");
    assert_eq!(degraded["at"], 123);
    assert_eq!(degraded["proposals"].as_array().map(Vec::len), Some(0));
    assert_eq!(
        proposal_status(&degraded),
        "failed",
        "损坏 payload 的降级体也必须能被 worker 识别为 failed，否则退避重试失效"
    );
}

/// F-70-3 / #183：端到端验证 api_scrape_apply_all 遇到 PatchError（写失败）
/// 后的落库状态，以及 retry-failed → 再次 apply → accepted 的完整闭环。
/// 既有测试只直接调用 batch_item_payload* / batch_item_status 这些 helper，
/// 没有覆盖 handler 的后台线程 + payload 合并 + retry_count/next_retry_at 落库。
/// 注意范围：retry-failed 只把 status 翻回 pending（不清 next_retry_at），
/// apply_all 的待处理查询也只看 status，不检查 next_retry_at；
/// 因此本测试只验证失败状态的持久化和重试闭环，不验证「未到期跳过」的退避行为
/// （那属于后台 worker 的职责，改它会涉及生产代码，不在本测试范围内）。
#[tokio::test]
async fn apply_all_patch_error_persists_failed_state_and_recovers_via_retry_failed() {
    use crate::api_scrape_retry_failed;
    use axum::body::to_bytes;

    /// 测试局部 fake：在测试库里装一个 SQLite 触发器，让 accept_proposal
    /// 事务里的 tag_version 插入抛错（等价于 PatchError::Db：磁盘/版本链写失败）。
    /// 只在测试库里装/卸，不改生产写入闸门、ConfirmedPatch 或 append-only 语义。
    fn install_patch_error_fake(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch(
            "CREATE TRIGGER inject_patch_error BEFORE INSERT ON tag_version
             BEGIN SELECT RAISE(ABORT, 'injected PatchError'); END;",
        )
        .unwrap();
    }

    fn remove_patch_error_fake(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute_batch("DROP TRIGGER IF EXISTS inject_patch_error;");
    }

    static HARNESS_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct Harness {
        // 声明顺序与原 Harness::drop 一致：守卫先析构，st 随后释放连接。
        _dir_guard: DirGuard,
        st: AppState,
    }

    fn harness() -> Harness {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = HARNESS_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 用系统临时目录 + pid/时间/序号，避免并行测试或多次运行复用同一路径。
        let dir = std::env::temp_dir().join(format!(
            "mt-applyall-patcherr-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        // cover_at 非空：让自动补封面守卫提前返回，测试全程离线。
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
             VALUES (1, 1, 'a.mp3', 'a.mp3', 1)",
            [],
        )
        .unwrap();
        // score=1.0 过精度门槛；title 为空 → 默认 L1「只补空」放行，
        // 因此恢复后第二次 apply 确实会走到 written/accepted。
        conn.execute(
            "INSERT INTO scrape_proposal
                (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES (1, 'pending', 1.0, ?1, 0, 0, 0, unixepoch())",
            params![
                serde_json::json!({
                    "ok": false,
                    "proposals": [{"field": "title", "from": null, "to": "晚风", "source": "qq"}],
                    "score": 1.0,
                    "reason": "文本召回",
                })
                .to_string()
            ],
        )
        .unwrap();
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };
        Harness {
            _dir_guard: dir_guard,
            st,
        }
    }

    async fn body_json(res: axum::response::Response) -> serde_json::Value {
        let bytes = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        serde_json::from_slice(bytes.as_ref()).unwrap()
    }

    fn max_apply_job_id(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) -> i64 {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM job WHERE kind='scrape-apply'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    fn wait_apply_job(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        after_id: i64,
    ) -> (String, String) {
        for _ in 0..500 {
            let got: Option<(String, String)> = {
                let conn = db.lock().unwrap_or_else(|e| e.into_inner());
                conn.query_row(
                    "SELECT status, COALESCE(error,'') FROM job
                     WHERE kind='scrape-apply' AND id > ?1 ORDER BY id DESC LIMIT 1",
                    params![after_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok()
            };
            if let Some((status, error)) = got
                && status != "running"
            {
                return (status, error);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("scrape-apply 任务 10 秒内未写终态");
    }

    fn proposal_row(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
    ) -> (String, String, i64, i64) {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT status, payload, retry_count, next_retry_at
             FROM scrape_proposal WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    }

    // 环境隔离必须在第一个 apply_all 之前装好：后台线程在 spawn 时读环境变量。
    let _no_workers = NoWorkersGuard::install().await;
    let h = harness();
    install_patch_error_fake(&h.st.db);

    // —— 第一次 apply：注入写失败 ——
    let before = max_apply_job_id(&h.st.db);
    let res = api_scrape_apply_all(State(h.st.clone())).await;
    assert_eq!(body_json(res).await["queued"], 1);
    let (job_status, job_error) = wait_apply_job(&h.st.db, before);
    assert_eq!(job_status, "failed", "写失败不能谎报 done：{job_error}");
    let (status, payload, retry_count, next_retry_at) = proposal_row(&h.st.db);
    assert_eq!(status, "failed", "写入失败必须落 failed 供退避重试");
    let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(p["error"], true);
    assert!(
        p["error_message"]
            .as_str()
            .is_some_and(|m| m.contains("injected PatchError")),
        "error_message 应保留可读写失败原因: {p}"
    );
    assert_eq!(
        p["proposals"][0]["to"], "晚风",
        "失败不能清空原提案，否则 retry-failed 后无字段可写"
    );
    assert_eq!(p["proposals"][0]["field"], "title");
    assert_eq!(p["reason"], "文本召回");
    assert!(retry_count >= 1, "写失败必须递增 retry_count");
    // 仅证明退避信息已落库；apply_all 不按 next_retry_at 过滤，
    // 「未到期跳过」由后台 worker 负责，本端到端测试不覆盖该行为。
    assert!(next_retry_at > 0, "写失败必须持久化 next_retry_at");

    // —— retry-failed：只翻状态，不重建 payload ——
    let res = api_scrape_retry_failed(State(h.st.clone())).await;
    assert_eq!(body_json(res).await["requeued"], 1);
    let (status, payload, _, _) = proposal_row(&h.st.db);
    assert_eq!(status, "pending");
    let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(p["proposals"][0]["to"], "晚风", "retry-failed 不得丢原提案");

    // —— 故障排除后再次 apply：accepted ——
    remove_patch_error_fake(&h.st.db);
    let before = max_apply_job_id(&h.st.db);
    let res = api_scrape_apply_all(State(h.st.clone())).await;
    assert_eq!(body_json(res).await["queued"], 1);
    let (job_status, job_error) = wait_apply_job(&h.st.db, before);
    assert_eq!(job_status, "done", "恢复后应正常完成：{job_error}");
    let (status, _, _, _) = proposal_row(&h.st.db);
    assert_eq!(status, "accepted", "重试成功后必须落 accepted");
    let title: String =
        h.st.db
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
    assert_eq!(title, "晚风", "accepted 的值必须真的写进 tag 表");
    // 目录清理交给 DirGuard::drop 的有界重试，不再在这里固定 sleep 赌后台收尾。
}

/// #106 AC2（取消）：批量接受中途取消后必须**立刻**停止领取剩余曲目 ——
/// 终态进度不得超过「取消生效时进度 + 1 个在飞项」；剩余提案保持 pending，
/// 不再写 tag / tag_version。取消走真实 HTTP handler
/// （job_cancel → JobHub::cancel → 未注册任务落库），与任务中心按钮同一路径。
#[tokio::test]
async fn apply_all_cancel_mid_batch_stops_remaining_and_keeps_counts_consistent() {
    use crate::routes::jobs::job_cancel;
    use axum::body::to_bytes;
    use axum::extract::Path as AxumPath;

    // 20 首：取消若失效会跑到 20，与「取消前进度 + 1」的上界有足够区分度。
    let tracks: Vec<(i64, f64)> = (1..=20)
        .map(|id| (id, 1.0 - (id - 1) as f64 * 0.001))
        .collect();
    let fx = apply_fixture("cancel", &tracks).await;
    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    assert_eq!(body["queued"], 20, "夹具 20 首都应进本批：{body}");

    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    wait_until(
        || latest_apply_job(&fx.st.db).is_some_and(|j| j.1 == "running" && j.2 >= 1),
        "第一首处理完成（progress ≥ 1）",
    );
    // 快照取在 handler **返回之后**：写状态本身也要花时间，等待期间 worker
    // 可以合法多收尾一个已领取项；提前取会把「at+1」压成「at+2」造成假红。
    // 上界仍是「取消生效时进度 + 1 个在飞项」。
    let code = job_cancel(State(fx.st.clone()), AxumPath(job_id as i32)).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    let progress_at_cancel = latest_apply_job(&fx.st.db).unwrap().2;

    let (status, progress, total, _error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["cancelled", "done", "failed"]);
    assert_eq!(
        status, "cancelled",
        "取消是用户显式动作，终态不能被后台收尾改写成 done/failed"
    );
    assert_eq!(total, 20, "取消不改本批预算 total");
    assert!(
        progress <= progress_at_cancel + 1,
        "取消后不得继续领取剩余曲目：取消时={progress_at_cancel}，终态={progress}/{total}"
    );
    assert!(progress < total, "取消不得跑完整批");

    let statuses = proposal_statuses(&fx.st.db);
    let accepted = statuses.iter().filter(|(_, s)| s == "accepted").count() as i64;
    let pending = statuses.iter().filter(|(_, s)| s == "pending").count() as i64;
    let failed = statuses.iter().filter(|(_, s)| s == "failed").count() as i64;
    assert_eq!(
        accepted, progress,
        "进度必须等于已接受数（不能把取消算成处理）"
    );
    assert_eq!(pending, total - progress, "剩余曲目必须原样待在 pending");
    assert_eq!(failed, 0, "正常写入路径不该出现 failed");
    assert_eq!(
        proposal_status_count(&fx.st.db, "applying"),
        0,
        "终态不得留下 applying 悬挂行"
    );
    assert_eq!(
        proposal_status_count(&fx.st.db, "noop"),
        0,
        "title 补空都应 accepted；出现 noop 说明写入没发生"
    );
    for (track_id, st) in &statuses {
        if st == "pending" {
            assert_eq!(
                tag_version_count(&fx.st.db, *track_id),
                0,
                "取消后曲目 {track_id} 不得产生任何版本写入"
            );
            assert!(
                tag_title(&fx.st.db, *track_id).is_none(),
                "取消后曲目 {track_id} 不得写 tag"
            );
        }
    }
}

/// #106 AC2（暂停）：暂停在「项与项之间」生效 —— 在飞项可收尾，但不得再
/// 领取下一项；暂停期间状态与进度必须冻结，剩余项原样 pending。
///
/// 范围边界：本用例只锁定「暂停期间不再领取下一项、不留 applying 悬挂行」。
/// **resume 续跑**（暂停 = 线程原地等待、恢复后继续处理剩余项）由
/// `apply_all_pause_then_resume_finishes_remaining_without_redoing` 覆盖（#418 已修）；
/// 通用任务控制的 resume 语义由 `jobs::tests::pause_stops_progress_and_resume_continues`
/// 与 `tests::job_tick_follows_status_lifecycle` 锁定。
#[tokio::test]
async fn apply_all_pause_mid_batch_halts_without_touching_remaining_items() {
    use crate::routes::jobs::job_pause;
    use axum::body::to_bytes;
    use axum::extract::Path as AxumPath;

    let fx = apply_fixture(
        "pause",
        &[
            (1, 1.0),
            (2, 0.99),
            (3, 0.98),
            (4, 0.97),
            (5, 0.96),
            (6, 0.95),
        ],
    )
    .await;
    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    assert_eq!(body["queued"], 6, "夹具 6 首都应进本批：{body}");

    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    wait_until(
        || latest_apply_job(&fx.st.db).is_some_and(|j| j.1 == "running" && j.2 >= 1),
        "第一首处理完成（progress ≥ 1）",
    );
    let code = job_pause(State(fx.st.clone()), AxumPath(job_id as i32)).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    // 与取消用例同理：快照取在 handler 返回之后，写状态期间的在飞项不算违规。
    let progress_at_pause = latest_apply_job(&fx.st.db).unwrap().2;
    let (status, progress, total, _) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["paused", "done", "failed"]);
    assert_eq!(status, "paused", "暂停后作业必须停在 paused");
    assert!(
        progress <= progress_at_pause + 1,
        "暂停后不得继续领取剩余曲目：暂停时={progress_at_pause}，终态={progress}/{total}"
    );
    assert!(progress < total, "暂停后不得跑完整批：{progress}/{total}");

    let frozen = proposal_statuses(&fx.st.db);
    let accepted = frozen.iter().filter(|(_, s)| s == "accepted").count() as i64;
    let pending = frozen.iter().filter(|(_, s)| s == "pending").count() as i64;
    assert_eq!(accepted, progress, "进度必须等于已接受数");
    assert_eq!(pending, total - progress, "剩余曲目必须原样待在 pending");
    assert_eq!(
        proposal_status_count(&fx.st.db, "applying"),
        0,
        "暂停冻结时不得留下 applying 悬挂行"
    );
    assert_eq!(
        proposal_status_count(&fx.st.db, "noop"),
        0,
        "title 补空都应 accepted；出现 noop 说明写入没发生"
    );
    for (track_id, st) in &frozen {
        if st == "pending" {
            assert_eq!(
                tag_version_count(&fx.st.db, *track_id),
                0,
                "暂停后曲目 {track_id} 不得产生任何版本写入"
            );
        }
    }
}

/// #418（scrape-apply）：暂停后线程不得退出；resume 后剩余 pending 必须
/// 处理完，进度不倒退，已完成项不重做。既有暂停用例只断言「暂停时冻结」，
/// 这里补上恢复续跑这条真实用户路径。
#[tokio::test]
async fn apply_all_pause_then_resume_finishes_remaining_without_redoing() {
    use crate::routes::jobs::{job_pause, job_resume};
    use axum::body::to_bytes;
    use axum::extract::Path as AxumPath;

    let tracks: Vec<(i64, f64)> = (1..=6)
        .map(|id| (id, 1.0 - (id - 1) as f64 * 0.01))
        .collect();
    let fx = apply_fixture("resume", &tracks).await;
    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    assert_eq!(body["queued"], 6, "夹具 6 首都应进本批：{body}");

    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    wait_until(
        || latest_apply_job(&fx.st.db).is_some_and(|j| j.1 == "running" && j.2 >= 1),
        "第一首处理完成（progress ≥ 1）",
    );
    let code = job_pause(State(fx.st.clone()), AxumPath(job_id as i32)).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    let (status, progress_at_pause, total, _) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["paused", "done", "failed"]);
    assert_eq!(status, "paused", "暂停后作业必须停在 paused");
    assert!(
        progress_at_pause < total,
        "暂停必须发生在整批跑完之前：{progress_at_pause}/{total}"
    );

    // 观察窗：暂停期间线程若已退出/继续跑，进度或状态会在这里变化。
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (_, status, progress, _, _) = latest_apply_job(&fx.st.db).unwrap();
    assert_eq!(status, "paused", "暂停期间状态必须冻结");
    assert_eq!(progress, progress_at_pause, "暂停期间进度必须冻结");

    let code = job_resume(State(fx.st.clone()), AxumPath(job_id as i32)).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    let (final_status, final_progress, final_total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["done", "failed"]);
    assert_eq!(final_status, "done", "恢复后应正常跑完：{error}");
    assert_eq!(
        (final_progress, final_total),
        (total, total),
        "恢复后剩余项必须全部处理完"
    );
    assert!(
        final_progress >= progress_at_pause,
        "进度不得倒退：暂停时={progress_at_pause}，终态={final_progress}"
    );

    let statuses = proposal_statuses(&fx.st.db);
    assert_eq!(
        statuses.iter().filter(|(_, s)| s == "accepted").count() as i64,
        total,
        "恢复后所有曲目都应 accepted：{statuses:?}"
    );
    assert_eq!(proposal_status_count(&fx.st.db, "pending"), 0);
    assert_eq!(proposal_status_count(&fx.st.db, "applying"), 0);
    for track_id in 1..=total {
        assert_eq!(
            tag_version_count(&fx.st.db, track_id),
            1,
            "曲目 {track_id} 只应写一条版本（恢复不得重做已完成项）"
        );
        assert_eq!(
            tag_title(&fx.st.db, track_id),
            Some(format!("t{track_id}-title")),
            "曲目 {track_id} 的标签必须真的写入"
        );
    }
}

/// #418（scrape-recheck）：暂停后线程不得退出；恢复后剩余项要全部跑完，
/// 已完成项不重做。假 propose 在第一首阻塞，保证暂停发生在「第一首在飞、
/// 后面还有两项」的确定时点，不靠网络/时序碰运气。
#[test]
fn recheck_pause_then_resume_processes_remaining_without_rework() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (db, job_id, todo) = recheck_fixture();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_calls = calls.clone();
    let worker_db = db.clone();
    let handle = std::thread::spawn(move || {
        run_recheck_worker(
            worker_db,
            job_id,
            todo,
            0.85,
            900, // 繁忙等待预算：非繁忙路径用不到
            move |conn, track_id, _min_score, _force| {
                worker_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if track_id == 1 {
                    started_tx.send(()).unwrap();
                    // 模拟用户在 propose（在飞项）期间点暂停：worker 此时持有
                    // DB 锁，测试线程拿不到锁，必须在注入的 propose 里改状态。
                    conn.execute(
                        "UPDATE job SET status='paused', updated_at=unixepoch() WHERE id=?1",
                        params![job_id],
                    )
                    .unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                Ok(fake_recheck_outcome(track_id))
            },
        );
    });

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("第一首应进入 propose");
    release_tx.send(()).unwrap();
    wait_until(
        || recheck_job_state(&db, job_id) == ("paused".to_string(), 1, 3),
        "第一首完成且作业停在 paused",
    );
    // 观察窗：暂停期间进度不得继续前进（防线程已经悄悄跑完造成假绿）。
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        recheck_job_state(&db, job_id),
        ("paused".to_string(), 1, 3),
        "暂停期间进度必须冻结"
    );

    set_job_status(&db, job_id, "running");
    wait_until(
        || recheck_job_state(&db, job_id) == ("done".to_string(), 3, 3),
        "恢复后剩余两项应跑完并收尾为 done",
    );
    handle.join().unwrap();
    assert_eq!(proposal_status_count(&db, "pending"), 3);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "每首必须恰好 propose 一次：已完成项不得重做，也不得漏项"
    );
}

/// M1（#418 残留）：暂停恰好落在最后一项时，队列已跑空，收尾必须写 done；
/// 若仍保留 paused，`/resume` 只把状态改回 running，线程已退出 → 永久卡住。
///
/// 变异自证：把收尾 CASE 改回 `WHEN status IN ('paused','cancelled') THEN status`，
/// 本用例立刻红（终态变成 running 孤儿）。
#[test]
fn recheck_pause_on_last_item_finishes_done_not_orphan_running() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (db, job_id, todo) = recheck_fixture();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_calls = calls.clone();
    let worker_db = db.clone();
    let handle = std::thread::spawn(move || {
        run_recheck_worker(
            worker_db,
            job_id,
            todo,
            0.85,
            900, // 繁忙等待预算：非繁忙路径用不到
            move |conn, track_id, _min_score, _force| {
                worker_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if track_id == 3 {
                    started_tx.send(()).unwrap();
                    // 最后一项在飞时暂停：收尾时 remaining 必须为 0。
                    conn.execute(
                        "UPDATE job SET status='paused', updated_at=unixepoch() WHERE id=?1",
                        params![job_id],
                    )
                    .unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                Ok(fake_recheck_outcome(track_id))
            },
        );
    });

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("最后一项应进入 propose");
    release_tx.send(()).unwrap();
    handle.join().unwrap();

    let mut state = recheck_job_state(&db, job_id);
    if state.0 == "paused" {
        // 模拟用户看到 paused 后点「恢复」：真实 API 只改状态，
        // 没有线程会再回来收尾（评审实测的 running 孤儿）。
        crate::jobs::JobHub::new(db.clone()).resume(job_id as i32);
        std::thread::sleep(Duration::from_millis(300));
        state = recheck_job_state(&db, job_id);
    }
    assert_eq!(
        state,
        ("done".to_string(), 3, 3),
        "最后一项暂停时队列已空，必须直接 done，不能留下 paused/running 孤儿"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "最后一项只应处理一次"
    );
}

/// #419（scrape-recheck）：取消后在收尾 SQL 处必须保留 cancelled，
/// 不能被改写成 done；观察窗内终态稳定，剩余项不再处理。
#[test]
fn recheck_cancel_terminal_survives_observation_window() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (db, job_id, todo) = recheck_fixture();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker_db = db.clone();
    let handle = std::thread::spawn(move || {
        run_recheck_worker(
            worker_db,
            job_id,
            todo,
            0.85,
            900, // 繁忙等待预算：非繁忙路径用不到
            move |conn, track_id, _min_score, _force| {
                if track_id == 1 {
                    started_tx.send(()).unwrap();
                    // 取消同样发生在第一首在飞期间；worker 持有 DB 锁，由注入的
                    // propose 直接落库，精确复现「取消后收尾 SQL 覆盖终态」。
                    conn.execute(
                        "UPDATE job SET status='cancelled', updated_at=unixepoch() WHERE id=?1",
                        params![job_id],
                    )
                    .unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                Ok(fake_recheck_outcome(track_id))
            },
        );
    });

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("第一首应进入 propose");
    release_tx.send(()).unwrap();
    handle.join().unwrap();

    assert_eq!(
        recheck_job_state(&db, job_id).0,
        "cancelled",
        "取消是用户显式动作，收尾 SQL 不得把终态改写成 done"
    );
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        recheck_job_state(&db, job_id).0,
        "cancelled",
        "观察窗内终态必须稳定为 cancelled"
    );
    assert_eq!(
        recheck_job_state(&db, job_id),
        ("cancelled".to_string(), 1, 3),
        "取消后不得继续处理剩余曲目"
    );
    assert_eq!(proposal_status_count(&db, "pending"), 1);
}

/// R2：源繁忙（MB 5xx）超预算 → 收尾必须是 **failed**，不是 paused。
///
/// 队列非空时若写成 paused，用户点「恢复」只会把状态改回 running，而线程
/// 已退出 → 作业永久卡住（R2）。failed 是非 resume 态：界面不会给出恢复
/// 入口（`canResumeJob` 对 failed 为 false），与 error 文案「请稍后重新运行
/// 本任务」一致——繁忙 = 本轮失败、需要重新发起。
///
/// 变异自证：把 busy 分支改回写 'paused'，本用例立刻红。
#[test]
fn recheck_busy_timeout_finishes_failed_not_resumable_paused() {
    let (db, job_id, todo) = recheck_fixture();
    let worker_db = db.clone();
    let handle = std::thread::spawn(move || {
        run_recheck_worker(
            worker_db,
            job_id,
            todo,
            0.85,
            0, // 预算 0 秒：立刻判定 GiveUp（繁忙超预算）
            |_conn, _track_id, _min_score, _force| {
                Err("MusicBrainz 繁忙（服务端 5xx），请稍后重试".to_string())
            },
        );
    });
    handle.join().unwrap();

    let (status, progress, total) = recheck_job_state(&db, job_id);
    assert_eq!(
        status, "failed",
        "繁忙超时必须收尾成 failed（不可 resume 的终态）"
    );
    assert_ne!(status, "paused", "不能写成 paused：能点恢复却没有线程续跑");
    assert_ne!(status, "running", "不能停在 running：没有线程会再推进它");
    let error: String = db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row(
            "SELECT COALESCE(error, '') FROM job WHERE id=?1",
            params![job_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        error.contains("稍后重新运行本任务"),
        "error 应提示「稍后重新运行本任务」：{error}"
    );
    // 繁忙的那一首保持 pending，等用户重新运行本任务
    assert_eq!(proposal_status_count(&db, "pending"), 1);
    assert_eq!((progress, total), (1, 3));
}

/// R-new：繁忙退避 + 暂停 → 终态必须是 **failed**。
///
/// busy 分支必然退出线程；若仍保留 paused，UI 会给「恢复」入口，却没有
/// 任何线程会续跑 → resume 只改状态 → 永久 running 孤儿（与 R2 同一口径）。
/// `canResumeJob(failed) = false`，因此界面不会给出恢复入口。
///
/// 变异自证：把 busy 分支改回写 'paused'（或把 'paused' 移出 failed 白名单），
/// 本用例立刻红。
#[test]
fn recheck_busy_with_pause_finishes_failed_not_resumable_paused() {
    let (db, job_id, todo) = recheck_fixture();
    let worker_db = db.clone();
    let handle = std::thread::spawn(move || {
        run_recheck_worker(
            worker_db,
            job_id,
            todo,
            0.85,
            0, // 预算 0 秒：立即判定 GiveUp（繁忙超预算）
            |conn, _track_id, _min_score, _force| {
                // 在飞项期间用户点了暂停，随后源仍繁忙 → 走 busy 分支收尾。
                conn.execute(
                    "UPDATE job SET status='paused', updated_at=unixepoch() WHERE id=?1",
                    params![job_id],
                )
                .unwrap();
                Err("MusicBrainz 繁忙（服务端 5xx），请稍后重试".to_string())
            },
        );
    });
    handle.join().unwrap();

    let (status, progress, total) = recheck_job_state(&db, job_id);
    assert_eq!(
        status, "failed",
        "busy + 暂停必须收尾成 failed（既不是 paused 也不是 running）"
    );
    assert_ne!(status, "paused", "不能写 paused：能点恢复却没有线程续跑");
    assert_ne!(status, "running", "不能停在 running：没有线程会再推进它");
    assert_eq!((progress, total), (1, 3));
}

/// N2：收尾 CASE 只改写白名单里的状态，未知状态原样保留。
///
/// 变异自证：把 `ELSE status` 改成 `ELSE 'done'`（繁忙分支同样），本用例
/// 立刻红。
#[test]
fn recheck_finish_keeps_unknown_status_untouched() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO job (kind, status, progress, total, heartbeat_at)
         VALUES ('scrape-recheck', 'weird-status', 0, 1, unixepoch())",
        [],
    )
    .unwrap();
    let job_id = conn.last_insert_rowid();
    let status_of = |conn: &rusqlite::Connection| -> String {
        conn.query_row("SELECT status FROM job WHERE id=?1", params![job_id], |r| {
            r.get(0)
        })
        .unwrap()
    };

    finish_recheck_job(&conn, job_id, 0, false, 0).unwrap();
    assert_eq!(
        status_of(&conn),
        "weird-status",
        "非繁忙收尾不得改写未知状态"
    );
    finish_recheck_job(&conn, job_id, 0, true, 0).unwrap();
    assert_eq!(
        status_of(&conn),
        "weird-status",
        "繁忙收尾同样只改写白名单里的状态"
    );
}

/// `after_tick` 真值表：running 才处理当前曲目，paused 必须回 tick 等恢复，
/// 其余状态一律结束整批。
///
/// 变异自证：把 `"paused"` 的映射改成 `AfterTick::Stop`（MU1）或
/// `AfterTick::Proceed`（MU2），本用例必须红。修复前这两种变异跑全量
/// 482 用例仍全绿，说明 paused 分支没有用例可区分（`paused-arm-unreachable`）。
#[test]
fn after_tick_maps_running_paused_and_terminal_states() {
    assert_eq!(after_tick("running"), AfterTick::Proceed);
    assert_eq!(after_tick("paused"), AfterTick::Repoll);
    for status in ["done", "failed", "cancelled", ""] {
        assert_eq!(
            after_tick(status),
            AfterTick::Stop,
            "{status:?} 不是 running/paused，必须结束整批"
        );
    }
}

/// 决策→控制转移真值表（recheck）：paused 必须 Continue 回 tick，
/// running 必须 Break 出内层循环处理当前曲目，终态必须 BreakItems 收整批。
/// 变异自证：把 `recheck_flow` 的 Repoll 改成 Break、Stop 改成 Break/Continue、
/// Proceed 改成 Continue/Noop，本用例都必须红。
#[test]
fn after_tick_recheck_flow_truth_table() {
    let cases = [
        ("running", AfterTickFlow::Break),
        ("paused", AfterTickFlow::Continue),
        ("done", AfterTickFlow::BreakItems),
        ("failed", AfterTickFlow::BreakItems),
        ("cancelled", AfterTickFlow::BreakItems),
        ("", AfterTickFlow::BreakItems),
    ];
    for (status, expected) in cases {
        assert_eq!(
            recheck_flow(after_tick(status)),
            expected,
            "recheck 决策错：status={status:?}"
        );
    }
}

/// 决策→控制转移真值表（apply）：paused 必须 Continue 回 tick，
/// running 必须 Noop 继续往下处理，终态必须 Break 退出 worker。
/// 变异自证：把 `apply_flow` 的 Repoll 改成 Noop/Break、Stop 改成 Continue、
/// Proceed 改成 Break/Continue，本用例都必须红。
#[test]
fn after_tick_apply_flow_truth_table() {
    let cases = [
        ("running", AfterTickFlow::Noop),
        ("paused", AfterTickFlow::Continue),
        ("done", AfterTickFlow::Break),
        ("failed", AfterTickFlow::Break),
        ("cancelled", AfterTickFlow::Break),
        ("", AfterTickFlow::Break),
    ];
    for (status, expected) in cases {
        assert_eq!(
            apply_flow(after_tick(status)),
            expected,
            "apply 决策错：status={status:?}"
        );
    }
}

/// tick 之后读 job 状态失败必须回退到 running：两处 worker 都走这个口径，
/// 直接喂 Err 覆盖原先零覆盖的 fallback 分支；正常读取不得被改写。
#[test]
fn after_tick_status_read_failure_falls_back_to_running() {
    assert_eq!(
        status_after_tick(|| Err(rusqlite::Error::QueryReturnedNoRows)),
        "running"
    );
    assert_eq!(
        status_after_tick(|| Ok("paused".to_string())),
        "paused",
        "正常读到的状态必须原样返回"
    );
    assert_eq!(
        status_after_tick(|| Ok("cancelled".to_string())),
        "cancelled",
        "终态同样不能回退"
    );
}

/// #106 AC2（失败隔离）：单曲写入失败只标记该曲 failed，不得终止整批；
/// 其余曲目照常 accepted 并真的写库，job 终态 failed、失败计数进 error。
/// 注入方式与既有 `apply_all_patch_error_*` 一致：只在测试库装触发器。
/// 端到端钉住「提案分差 → 覆盖闸」的生产接线：
/// 低分差的覆盖不许写、必须留待确认；分差够的照写；混合字段部分写入也要留待确认。
///
/// 这条用例的意义在于它跑的是真实 `api_scrape_apply_all` 链路：
/// 把 `proposal_margin(&value)` 换成 `None` 时，第 1 首会被直接覆盖成新标题、
/// 状态从 pending 变 accepted，本用例立刻红。
#[tokio::test]
async fn apply_all_margin_gate_keeps_low_margin_overwrite_pending() {
    use axum::body::to_bytes;

    let fx = apply_fixture("margin-gate", &[(1, 0.99), (2, 0.99), (3, 0.99)]).await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 覆盖场景需要 L2（L1 只补空，原因会是 policy:L1_fill_only）
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        for id in [1_i64, 2, 3] {
            conn.execute(
                "INSERT INTO tag (track_id, title, extras_json) VALUES (?1, ?2, '{}')",
                params![id, format!("旧标题{id}")],
            )
            .unwrap();
        }
        let set_payload = |track_id: i64, payload: serde_json::Value| {
            conn.execute(
                "UPDATE scrape_proposal SET payload=?2 WHERE track_id=?1",
                params![track_id, payload.to_string()],
            )
            .unwrap();
        };
        // 1：只覆盖已有标题，分差 0.03 → 应被拦下
        set_payload(
            1,
            serde_json::json!({
                "margin": 0.03,
                "top_score": 0.99,
                "proposals": [{"field": "title", "from": "旧标题1", "to": "新标题1"}],
            }),
        );
        // 2：同样的覆盖，分差 0.50 → 应写入
        set_payload(
            2,
            serde_json::json!({
                "margin": 0.50,
                "proposals": [{"field": "title", "from": "旧标题2", "to": "新标题2"}],
            }),
        );
        // 3：混合字段——album 为空（可填），title 已有值且分差 0.03（不许覆盖）
        set_payload(
            3,
            serde_json::json!({
                "margin": 0.03,
                "proposals": [
                    {"field": "album", "from": null, "to": "新专辑3"},
                    {"field": "title", "from": "旧标题3", "to": "新标题3"},
                ],
            }),
        );
    }

    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    // 必读响应体：不读的话后台任务的 panic/早退不会被发现
    let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "done", "没有写入失败：{error}");
    assert_eq!((progress, total), (3, 3), "三首都应处理");

    let statuses = proposal_statuses(&fx.st.db);
    let status_of = |track_id: i64| {
        statuses
            .iter()
            .find(|(id, _)| *id == track_id)
            .map(|(_, s)| s.as_str())
            .unwrap_or("<missing>")
    };
    assert_eq!(
        status_of(1),
        "pending",
        "分差不足的覆盖不许写，必须留在待确认：{statuses:?}"
    );
    assert_eq!(status_of(2), "accepted", "分差够的覆盖应写入：{statuses:?}");
    assert_eq!(
        status_of(3),
        "pending",
        "部分写入（title 被拦）也要留在待确认，不能记 accepted：{statuses:?}"
    );

    let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
    let field = |track_id: i64, col: &str| -> String {
        conn.query_row(
            &format!("SELECT coalesce({col},'') FROM tag WHERE track_id=?1"),
            params![track_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(field(1, "title"), "旧标题1", "分差不足时库值不得被覆盖");
    assert_eq!(field(2, "title"), "新标题2", "分差足够时应写入");
    assert_eq!(field(3, "album"), "新专辑3", "空字段照写，不受分差影响");
    assert_eq!(field(3, "title"), "旧标题3", "已有值仍不许被低分差覆盖");
}

/// #813（父单 #790）：部分写入后 payload 必须**收窄成仍待处理的字段**。
///
/// 症状（用户看得见）：点「全部接受」后，被分差闸拦下的字段是对的（留待确认），
/// 但同一条记录里**已经写进库**的字段也跟着留在待确认里——复核页把它们的旧值
/// 当待处理再列一遍，用户以为还有事没做完，实际再点一次只是 no-op。
///
/// 观察点是真实链路：`api_scrape_apply_all` 写库 → `/api/scrape/proposals` 取队列。
/// 第 1 首 title 被分差拦下、artist 写成功 ⇒ 该行仍 `pending`，但 proposals 里
/// **只剩 title**；第 2 首两列都写成功 ⇒ `accepted`，payload 与写入前**逐字相同**
/// （历史展示口径不回退）。
///
/// 把收窄那一步去掉，第一条断言立刻红；把它挪进 accepted 分支，第二条立刻红。
#[tokio::test]
async fn apply_all_partial_write_narrows_payload_to_pending_fields() {
    use axum::body::to_bytes;

    let fx = apply_fixture("payload-narrow", &[(1, 0.99), (2, 0.99)]).await;
    let accepted_before: String;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 覆盖已有值需要 L2（L1 只补空，原因会是 policy:L1_fill_only）
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        // 第 1 首：title 已有值且分差 0.03 → 被拦；artist 为空 → 可写（部分写入）
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json) VALUES (1, '旧标题1', '{}')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE scrape_proposal SET payload=?2 WHERE track_id=1",
            params![
                1_i64,
                serde_json::json!({
                    "margin": 0.03,
                    "proposals": [
                        {"field": "title", "from": "旧标题1", "to": "新标题1"},
                        {"field": "artist", "from": null, "to": "新艺术家1"},
                    ],
                })
                .to_string()
            ],
        )
        .unwrap();
        // 第 2 首：两列都为空、分差够 → 全部写成功（payload 必须原样留着）
        conn.execute(
            "UPDATE scrape_proposal SET payload=?2 WHERE track_id=2",
            params![
                2_i64,
                serde_json::json!({
                    "margin": 0.50,
                    "proposals": [
                        {"field": "title", "from": null, "to": "新标题2"},
                        {"field": "artist", "from": null, "to": "新艺术家2"},
                    ],
                })
                .to_string()
            ],
        )
        .unwrap();
        accepted_before = conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=2",
                [],
                |r| r.get(0),
            )
            .unwrap();
    }

    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    // 必读响应体：不读的话后台任务的 panic/早退不会被发现
    let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "done", "没有写入失败：{error}");
    assert_eq!((progress, total), (2, 2), "两首都应处理");

    let statuses = proposal_statuses(&fx.st.db);
    let status_of = |track_id: i64| {
        statuses
            .iter()
            .find(|(id, _)| *id == track_id)
            .map(|(_, s)| s.as_str())
            .unwrap_or("<missing>")
    };
    assert_eq!(
        status_of(1),
        "pending",
        "被拦下的字段要留在待确认：{statuses:?}"
    );
    assert_eq!(
        status_of(2),
        "accepted",
        "全部写成功应记 accepted：{statuses:?}"
    );

    // 写入真的发生了（否则「收窄」测的是空集合）
    let (title1, artist1) = {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let get = |col: &str| -> String {
            conn.query_row(
                &format!("SELECT coalesce({col},'') FROM tag WHERE track_id=1"),
                [],
                |r| r.get(0),
            )
            .unwrap_or_default()
        };
        (get("title"), get("artist"))
    };
    assert_eq!(title1, "旧标题1", "低分差覆盖不得写库");
    assert_eq!(artist1, "新艺术家1", "可分差的字段应写进去");

    // ① 复核队列这一行只剩 title（已生效的 artist 不再以「待确认」出现）
    let res = api_scrape_proposals(
        State(fx.st.clone()),
        Query(ProposalsQuery {
            limit: Some(50),
            offset: None,
            track_id: Some(1),
            group_by: None,
        }),
    )
    .await;
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    let fields: Vec<String> = body["items"][0]["proposals"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| p["field"].as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        fields,
        vec!["title".to_string()],
        "已写生效的 artist 必须从待确认提案里剔除：{body}"
    );
    assert_eq!(
        body["items"][0]["margin"], 0.03,
        "收窄只换 proposals，候选分差要原样留着（下一轮覆盖闸靠它）"
    );

    // ② 全部写成功的行：payload 与写入前逐字相同
    let accepted_after: String = {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=2",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        accepted_after, accepted_before,
        "accepted 行的 payload 不得被改动（历史展示口径不回退）"
    );
}

/// #474-1（#10 AC3 选项 A「按档降级」）：失准档必须在**真实批量接受链路**上被降级。
///
/// 这条用例存在的唯一理由，是钉住 `routes/scrape.rs` 里把提案源名交给写入侧的
/// 那一处接线（`proposal_source`）。把它换成 `None` 时，写入侧查不到档键，
/// 第 1 首会被直接写库、状态从 `pending` 变 `accepted`，本用例立刻红；
/// 而 `patches.rs` 里的三条按档单测仍全绿——它们直接调写入层，不经过这条接线。
///
/// 对照组刻意放在**另一档**（0.90-0.95，未失准）：它必须照常写入，证明降级
/// 只作用于失准的那一档，而不是把整批都停掉（否则测试会因为「什么都不写」而假绿）。
/// 全局熔断状态保持默认 `Auto`，不能让全局熔断替按档降级挡下写入。
#[tokio::test]
async fn apply_all_band_degraded_stratum_keeps_proposals_pending() {
    use axum::body::to_bytes;

    // 0.96 → 档 `0.95-0.99`（下面预置为失准档）；0.92 → 档 `0.90-0.95`（对照）。
    let fx = apply_fixture("band-degraded", &[(1, 0.96), (2, 0.92)]).await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 失准档：30 条样本全错 ⇒ Wilson 下界 0 < 0.95，且样本数正好达到 30 的门槛。
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('qq|0.95-0.99|mp3', 30, 0, unixepoch())",
            [],
        )
        .unwrap();
        assert_eq!(
            crate::automation::circuit_state(&conn),
            mt_core::CircuitState::Auto,
            "前置条件：全局熔断必须是 Auto，否则本用例测不到「按档」"
        );
        for (id, score) in [(1_i64, 0.96_f64), (2_i64, 0.92_f64)] {
            conn.execute(
                "UPDATE scrape_proposal SET payload=?2 WHERE track_id=?1",
                params![
                    id,
                    serde_json::json!({
                        "ok": false,
                        "score": score,
                        "reason": "文本召回",
                        "proposals": [
                            {
                                "field": "title",
                                "from": null,
                                "to": format!("t{id}-title"),
                                "source": "qq",
                            },
                            {
                                "field": "album",
                                "from": null,
                                "to": format!("t{id}-album"),
                                "source": "qq",
                            },
                        ],
                    })
                    .to_string()
                ],
            )
            .unwrap();
        }
    }

    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    // 必读响应体：不读的话后台任务的 panic/早退不会被发现
    let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "done", "没有写入失败：{error}");
    assert_eq!((progress, total), (2, 2), "两首都应处理");

    let statuses = proposal_statuses(&fx.st.db);
    let status_of = |track_id: i64| {
        statuses
            .iter()
            .find(|(id, _)| *id == track_id)
            .map(|(_, s)| s.as_str())
            .unwrap_or("<missing>")
    };
    assert_eq!(
        status_of(1),
        "pending",
        "失准档的写入必须降级为建议、留在待确认：{statuses:?}"
    );
    assert_eq!(
        status_of(2),
        "accepted",
        "未失准的档必须照常写入（否则本用例证明不了「只降这一档」）：{statuses:?}"
    );

    let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
    let field = |track_id: i64, col: &str| -> String {
        conn.query_row(
            &format!("SELECT coalesce((SELECT {col} FROM tag WHERE track_id=?1),'')"),
            params![track_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(field(1, "title"), "", "失准档不得写标题");
    assert_eq!(field(1, "album"), "", "失准档不得写专辑");
    assert_eq!(field(2, "title"), "t2-title", "对照档应写入标题");
    assert_eq!(field(2, "album"), "t2-album", "对照档应写入专辑");
}

/// #500：失准档的源名必须取自提案 payload，而不是写死 `qq`。
///
/// 上一条用例的提案源名与写死的值恰好都是 `qq`，所以把接线写成
/// `Some("qq")` 时它照样绿 —— 而生产上 `musicbrainz` 来源的待确认提案
/// 即使所在档已失准也会被直接写库并记成 `accepted`。
///
/// 本用例只把 `musicbrainz` 那一档预置成失准，`qq` 档不预置。于是：
/// - 源名取自 payload ⇒ 查到失准档 ⇒ 提案留在 `pending`、字段不写（绿）；
/// - 源名写死成 `qq` ⇒ 查不到档键 ⇒ 直接写库、状态 `accepted`（红）。
#[tokio::test]
async fn apply_all_band_degraded_uses_proposal_source_name() {
    use axum::body::to_bytes;

    // 0.96 → 置信度档 `0.95-0.99`；rel_path 是 t1.mp3 ⇒ 文件类型 mp3。
    let fx = apply_fixture_with_source("band-degraded-src", &[(1, 0.96)], "musicbrainz").await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 30 条样本全错 ⇒ Wilson 下界 0 < 0.95，且样本数达到 30 的门槛。
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|0.95-0.99|mp3', 30, 0, unixepoch())",
            [],
        )
        .unwrap();
        assert_eq!(
            crate::automation::degraded_lb(&conn, "musicbrainz", 0.96, "mp3"),
            Some(0.0),
            "前置条件：musicbrainz 这一档必须被判为失准"
        );
        assert_eq!(
            crate::automation::degraded_lb(&conn, "qq", 0.96, "mp3"),
            None,
            "反向对照：qq 这一档没有样本，源名写死成 qq 时会直接写库"
        );
        assert_eq!(
            crate::automation::circuit_state(&conn),
            mt_core::CircuitState::Auto,
            "前置条件：全局熔断必须是 Auto，否则测不到「按档」"
        );
    }

    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    // 必读响应体：不读的话后台任务的 panic/早退不会被发现
    let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "done", "没有写入失败：{error}");
    assert_eq!((progress, total), (1, 1), "这首应被处理");

    let statuses = proposal_statuses(&fx.st.db);
    assert_eq!(
        statuses.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(),
        vec!["pending"],
        "按提案源名查到的失准档必须降级为建议、留在待确认：{statuses:?}"
    );

    let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
    let title: String = conn
        .query_row(
            "SELECT coalesce((SELECT title FROM tag WHERE track_id=1),'')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(title, "", "失准档不得写标题");
}

/// #99 AC：多源冲突未解决时，自动写入不得覆盖已有字段。
///
/// NFO 与网络源冲突是典型形态：NFO 胜出但值不同（备选 qq），自动写入若直接
/// 采纳就是「按票数静默改掉库里已有值」。本用例跑真实 `api_scrape_apply_all`
/// 链路：把 `conflict_fields` 的接线去掉，第 1 首的 year 会被改成 2003、
/// 状态变 accepted，立刻红。
///
/// 另外两条边界：
/// - 冲突但字段为空 → 补空照写（没有旧值可毁，冲突只说明两源说法不同）；
/// - alternatives 归一化后同值 → 是「两个源同意」的证据，不算冲突，照常覆盖。
#[tokio::test]
async fn apply_all_conflict_gate_keeps_conflicted_overwrite_pending() {
    use axum::body::to_bytes;

    let fx = apply_fixture("conflict-gate", &[(1, 0.99), (2, 0.99), (3, 0.99)]).await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 覆盖场景需要 L2（L1 只补空，原因会是 policy:L1_fill_only）
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, year, extras_json) VALUES (1, 2002, '{}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json) VALUES (3, '旧标题3', '{}')",
            [],
        )
        .unwrap();
        let set_payload = |track_id: i64, payload: serde_json::Value| {
            conn.execute(
                "UPDATE scrape_proposal SET payload=?2 WHERE track_id=?1",
                params![track_id, payload.to_string()],
            )
            .unwrap();
        };
        // 1：year 已有 2002；NFO 提案 2003、QQ 备选 1999 → 冲突，不许覆盖
        set_payload(
            1,
            serde_json::json!({
                "margin": 0.50,
                "proposals": [{
                    "field": "year", "from": "2002", "to": "2003", "source": "nfo",
                    "alternatives": [
                        {"field": "year", "source": "qq", "to": "1999", "score": 0.7}
                    ],
                }],
            }),
        );
        // 2：同样的 NFO/QQ 冲突，但 album 为空 → 补空不受影响
        set_payload(
            2,
            serde_json::json!({
                "margin": 0.50,
                "proposals": [{
                    "field": "album", "from": null, "to": "新专辑2", "source": "nfo",
                    "alternatives": [
                        {"field": "album", "source": "qq", "to": "别专辑2", "score": 0.7}
                    ],
                }],
            }),
        );
        // 3：备选只差标点（归一化后同值）→ 不是冲突，照常覆盖
        set_payload(
            3,
            serde_json::json!({
                "margin": 0.50,
                "proposals": [{
                    "field": "title", "from": "旧标题3", "to": "新标题3",
                    "source": "musicbrainz",
                    "alternatives": [
                        {"field": "title", "source": "qq", "to": "新标题3!", "score": 0.9}
                    ],
                }],
            }),
        );
    }

    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    // 必读响应体：不读的话后台任务的 panic/早退不会被发现
    let _ = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "done", "没有写入失败：{error}");
    assert_eq!((progress, total), (3, 3), "三首都应处理");

    let statuses = proposal_statuses(&fx.st.db);
    let status_of = |track_id: i64| {
        statuses
            .iter()
            .find(|(id, _)| *id == track_id)
            .map(|(_, s)| s.as_str())
            .unwrap_or("<missing>")
    };
    assert_eq!(
        status_of(1),
        "pending",
        "冲突覆盖不许写，必须留在待确认：{statuses:?}"
    );
    assert_eq!(
        status_of(2),
        "accepted",
        "冲突但字段为空，补空照写：{statuses:?}"
    );
    assert_eq!(
        status_of(3),
        "accepted",
        "同值备选不是冲突，照常覆盖：{statuses:?}"
    );

    let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
    let year: Option<i64> = conn
        .query_row("SELECT year FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(year, Some(2002), "冲突时库里的已有年份不得被自动覆盖");
    let text = |track_id: i64, col: &str| -> String {
        conn.query_row(
            &format!("SELECT coalesce({col},'') FROM tag WHERE track_id=?1"),
            params![track_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(text(2, "album"), "新专辑2", "空字段照写");
    assert_eq!(text(3, "title"), "新标题3", "同值备选不拦覆盖");
}

/// 连续两轮「全部接受」：低分差的覆盖第二轮也不许写。
///
/// 这条钉的是 `queue_for_review` 在**生产状态 `applying`** 下读得到原 payload：
/// 若读不到，第一轮就会把 `margin` 一起覆盖掉，第二轮没有分差 → 直接覆盖写库。
#[tokio::test]
async fn apply_all_low_margin_overwrite_survives_second_round() {
    use axum::body::to_bytes;

    let fx = apply_fixture("margin-round2", &[(1, 0.99)]).await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json) VALUES (1, '旧标题1', '{}')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE scrape_proposal SET payload = json_set(payload, '$.margin', 0.03)",
            [],
        )
        .unwrap();
    }

    for round in 1..=2 {
        let prev_job = latest_apply_job(&fx.st.db).map(|j| j.0).unwrap_or(0);
        let res = api_scrape_apply_all(State(fx.st.clone())).await;
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
        assert_eq!(body["queued"], 1, "第 {round} 轮应领取这一首：{body}");
        let job_id = wait_apply_job_after(&fx.st.db, prev_job);
        let (status, progress, total, error) =
            wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
        assert_eq!(status, "done", "第 {round} 轮：{error}");
        assert_eq!((progress, total), (1, 1), "第 {round} 轮应处理一首");

        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        let title: String = conn
            .query_row(
                "SELECT coalesce(title,'') FROM tag WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title, "旧标题1", "第 {round} 轮后低分差覆盖仍不得写库");
        let status: String = conn
            .query_row(
                "SELECT status FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "pending", "第 {round} 轮后仍应留在待确认");
        let payload: String = conn
            .query_row(
                "SELECT payload FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(p["margin"], 0.03, "第 {round} 轮后提案仍要带着候选分差");
    }
}

/// 保留项超过固定窗口（旧实现是 64）时，同一批也必须把它们都处理掉，
/// 不能只处理前 64 首就报 done、让后面的永远轮不到。
#[tokio::test]
async fn apply_all_processes_preserved_items_beyond_a_single_window() {
    use axum::body::to_bytes;

    const N: i64 = 65;
    let tracks: Vec<(i64, f64)> = (1..=N).map(|id| (id, 0.99)).collect();
    let fx = apply_fixture("margin-window", &tracks).await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json)
             SELECT id, '旧标题'||id, '{}' FROM track",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE scrape_proposal SET payload = json_set(payload, '$.margin', 0.03)",
            [],
        )
        .unwrap();
    }

    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    assert_eq!(body["queued"], N, "本批应覆盖全部待确认项：{body}");
    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "done", "{error}");
    assert_eq!(
        (progress, total),
        (N, N),
        "保留项超过窗口时也必须全部处理，不能只处理前 64 首"
    );

    let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
    let overwritten: i64 = conn
        .query_row("SELECT count(*) FROM tag WHERE title LIKE 't%'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(overwritten, 0, "低分差覆盖一首都不许写");
    let pending: i64 = conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE status='pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, N, "全部留在待确认");
}

#[tokio::test]
async fn apply_all_isolates_single_item_failure_and_finishes_other_items() {
    use axum::body::to_bytes;

    // 分数必须都过精度门控：低分会被「保留待确认」而不是 accepted，
    // 那样就无法区分「失败隔离」与「分级拦下」。
    let fx = apply_fixture("isolate", &[(1, 1.0), (2, 0.99), (3, 0.98)]).await;
    {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch(
            "CREATE TRIGGER inject_track1_failure BEFORE INSERT ON tag_version
             WHEN NEW.track_id = 1
             BEGIN SELECT RAISE(ABORT, 'injected failure for track 1'); END;",
        )
        .unwrap();
    }
    let res = api_scrape_apply_all(State(fx.st.clone())).await;
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    assert_eq!(body["queued"], 3, "夹具 3 首都应进本批：{body}");

    let (job_id, _, _) = wait_new_apply_job(&fx.st.db);
    let (status, progress, total, error) =
        wait_apply_job_terminal(&fx.st.db, job_id, &["failed", "done"]);
    assert_eq!(status, "failed", "有失败项不得谎报 done：{error}");
    assert_eq!((progress, total), (3, 3), "失败项也计入已处理/本批总数");
    assert!(
        error.contains("1 首写入失败"),
        "失败计数应写进 job.error：{error}"
    );

    let statuses = proposal_statuses(&fx.st.db);
    // 结构化计数优先：job.error 只是给用户看的辅助文案。
    assert_eq!(
        statuses.iter().filter(|(_, s)| s == "failed").count(),
        1,
        "只有注入失败的那一首应计 failed：{statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|(_, s)| s == "accepted").count(),
        2,
        "另外两首必须 accepted：{statuses:?}"
    );
    assert_eq!(
        proposal_status_count(&fx.st.db, "applying"),
        0,
        "终态不得留下 applying 悬挂行"
    );
    assert_eq!(
        proposal_status_count(&fx.st.db, "pending"),
        0,
        "整批跑完后不得有残留 pending"
    );
    assert_eq!(
        proposal_status_count(&fx.st.db, "noop"),
        0,
        "有实际字段写入的项不应落 noop"
    );
    let status_of = |track_id: i64| {
        statuses
            .iter()
            .find(|(id, _)| *id == track_id)
            .map(|(_, s)| s.as_str())
            .unwrap_or("<missing>")
    };
    assert_eq!(status_of(1), "failed", "失败项必须落 failed 供退避重试");
    assert_eq!(status_of(2), "accepted", "前面的失败不得拖垮后续曲目");
    assert_eq!(status_of(3), "accepted", "整批必须继续跑完");
    // 一次失败不能回滚整批：只有失败曲没有版本，其余两项各有一条。
    assert_eq!(tag_version_count(&fx.st.db, 1), 0);
    assert_eq!(tag_version_count(&fx.st.db, 2), 1);
    assert_eq!(tag_version_count(&fx.st.db, 3), 1);
    assert_eq!(tag_title(&fx.st.db, 2).as_deref(), Some("t2-title"));
    assert_eq!(tag_title(&fx.st.db, 3).as_deref(), Some("t3-title"));
    assert!(tag_title(&fx.st.db, 1).is_none(), "失败曲不得写 tag");

    // 失败 payload 保留原提案（retry-failed 闭环依赖）并落退避信息。
    let (payload, retry_count, next_retry_at): (String, i64, i64) = {
        let conn = fx.st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT payload, retry_count, next_retry_at FROM scrape_proposal WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(p["error"], true);
    assert_eq!(
        p["proposals"][0]["to"], "t1-title",
        "失败不能清空原提案，否则 retry-failed 后无字段可写"
    );
    assert!(retry_count >= 1, "写失败必须递增 retry_count");
    assert!(next_retry_at > 0, "写失败必须持久化 next_retry_at");
}

#[test]
fn unified_selection_ranks_candidates_with_core_engine() {
    let hits = vec![
        hit("qq", "完全不同的歌", "别人", false),
        hit("netease", "晚风", "陆云舟", false),
    ];
    let picked = select_unified_hit(&local(), &hits, 0.6).expect("应选出正确候选");
    assert_eq!(picked.hit.source, "netease");
    assert!(picked.score > 0.95, "统一打分应接近 1.0：{}", picked.score);
    assert!(picked.accepted, "高分且无并列候选应通过 recognizer 判定");
}

#[test]
fn unified_selection_keeps_fingerprint_miss_marker() {
    let hits = vec![hit("netease", "晚风", "陆云舟", true)];
    let picked = select_unified_hit(&local(), &hits, 0.6).expect("应选出候选");
    assert!(picked.hit.fingerprint_miss, "指纹未命中的标记不能丢");
}

/// #707 第 1 条：「引擎字段 → 数组下标」这一步无法由纯函数 `field_confidence_json`
/// 的用例钉住（那里只钉键序）。这里让**专辑不同、时长相同**，断言
/// `album < 1.0` 且 `duration == 1.0` —— 把 `breakdown_values` 里的
/// album 与 duration 对调，本用例红，而只钉键序的用例仍绿。
#[test]
fn unified_selection_maps_engine_dimensions_to_field_confidence_by_position() {
    // 下标口径来自 `ScoreBreakdown::known`：0 title / 1 artist / 2 album /
    // 3 duration / 4 track / 5 trust / 6 year。
    const ALBUM: usize = 2;
    const DURATION: usize = 3;
    let mut candidate = hit("netease", "晚风", "陆云舟", false);
    candidate.meta.album = Some("星海集".into());
    candidate.meta.duration_sec = 269;
    let picked = select_unified_hit(&local(), &[candidate], 0.0).expect("应选出候选");
    let fc = picked.field_confidence;
    assert!(
        fc[ALBUM] < 1.0,
        "专辑不同，album 置信度必须小于 1（否则下标错位）：{fc:?}"
    );
    assert!(
        fc[DURATION] > 0.99,
        "时长相同，duration 置信度必须接近 1（否则下标错位）：{fc:?}"
    );
}

/// #210 机械重构等价性证明：参考函数是重构前 `select_unified_hit` 的逐字副本
/// （按值拿走 Vec）；对代表输入分别跑旧/新两条路径，逐字段比对选择结果，
/// 证明去掉 `hits.clone()`、改为借用 slice 后行为完全一致。
#[test]
fn unified_selection_borrowed_slice_matches_owned_vec_reference() {
    fn select_owned_reference(
        local: &TrackMeta,
        hits: Vec<textsource::UnifiedHit>,
        min_score: f64,
    ) -> Option<SelectedHit> {
        if hits.is_empty() {
            return None;
        }
        let metas: Vec<TrackMeta> = hits.iter().map(|h| h.meta.clone()).collect();
        let rec = recognize(
            local,
            &metas,
            &Weights::default(),
            min_score,
            mt_core::MIN_MARGIN,
        );
        let top = rec.ranked.first()?;
        let mut hit = hits.get(top.index)?.clone();
        hit.score = top.score;
        hit.reason = format!(
            "{}（综合 {:.2}，分差 {:.2}{}）",
            hit.reason,
            top.score,
            rec.margin,
            if rec.ambiguous { "，不确定" } else { "" }
        );
        Some(SelectedHit {
            hit,
            score: top.score,
            margin: rec.margin as f32,
            ambiguous: rec.ambiguous,
            second_score: rec.ranked.get(1).map(|s| s.score),
            accepted: rec.best.is_some() && !rec.ambiguous,
            known: top.breakdown.known,
            field_confidence: breakdown_values(&top.breakdown),
        })
    }

    // SelectedHit 没有 PartialEq：把全部可观察字段展开成签名再比对。
    fn signature(sel: &SelectedHit) -> String {
        format!(
            "source={} src_score={} reason={} fp_miss={} meta={:?} proposals={:?} \
             score={} margin={} ambiguous={} second_score={:?} accepted={} fc={:?}",
            sel.hit.source,
            sel.hit.score,
            sel.hit.reason,
            sel.hit.fingerprint_miss,
            sel.hit.meta,
            sel.hit.proposals,
            sel.score,
            sel.margin,
            sel.ambiguous,
            sel.second_score,
            sel.accepted,
            sel.field_confidence,
        )
    }

    let mut with_proposals = hit("qq", "晚风", "陆云舟", false);
    with_proposals.proposals.push(musicbrainz::Proposal {
        script_only: false,
        field: "title".into(),
        from: Some("晚风".into()),
        to: "晚风 (Live)".into(),
        source: "qq".into(),
        alternatives: Vec::new(),
    });

    let cases: Vec<(&str, Vec<textsource::UnifiedHit>)> = vec![
        ("empty", Vec::new()),
        ("single", vec![hit("netease", "晚风", "陆云舟", false)]),
        (
            "conflicting",
            vec![
                hit("qq", "完全不同的歌", "别人", false),
                hit("netease", "晚风", "陆云舟", false),
            ],
        ),
        (
            "tie",
            vec![
                hit("qq", "晚风", "陆云舟", false),
                hit("netease", "晚风", "陆云舟", false),
            ],
        ),
        (
            "fingerprint-miss",
            vec![hit("netease", "晚风", "陆云舟", true)],
        ),
        ("with-proposals", vec![with_proposals]),
    ];

    for (name, hits) in cases {
        for min_score in [0.6_f64, mt_core::MIN_SCORE] {
            let expected = select_owned_reference(&local(), hits.clone(), min_score);
            let actual = select_unified_hit(&local(), &hits, min_score);
            assert_eq!(
                expected.is_none(),
                actual.is_none(),
                "case {name} min_score={min_score}: 是否选出候选必须一致"
            );
            if let (Some(expected), Some(actual)) = (expected, actual) {
                assert_eq!(
                    signature(&expected),
                    signature(&actual),
                    "case {name} min_score={min_score}: 借用 slice 与旧版按值 Vec 的选择结果必须一致"
                );
            }
        }
    }
}

#[test]
fn agreeing_local_sidecar_beats_conflicting_online_source() {
    let mut sidecar = hit("mt.json", "晚风", "陆云舟", false);
    sidecar.reason = "本地 sidecar 与标签一致".into();
    // 无字段差异也必须参与排序：它是最强的「不要信在线源」信号。
    let conflicting = hit("qq", "完全不同的歌", "别人", false);
    let out = outcome_from_hits(&local(), vec![conflicting, sidecar], None, true);
    assert!(out.proposals.is_empty(), "本地证据一致时不覆盖");
    assert_eq!(proposal_status(&out.to_payload()), "noop");
}

/// #100 的「单源」一类（生产路径）：单命中、非 AcoustID 源的提案必须留在待确认。
///
/// 既有的 #100 生产路径用例只覆盖「两源冲突」，「单源」这一类此前没有任何用例。
/// 单命中时没有第二个来源可比，`alternatives` 无从产生，但提案本身照样要落到
/// 待确认队列：`ok` 的判定含 `sel.hit.source == "acoustid"`，文本兜底源
/// （NFO / QQ / 网易云）单源命中时 `ok` 必为 false；`proposal_status` 因提案
/// 非空而为 "pending"。迭代 8 起 `ok` 还要求融合信任校准为 `auto`
/// （单源支持数 1 < 2 → review，同样只会是 `ok=false`）。
///
/// 这里单候选的 margin = 得分 − 0（没有第二名），远大于 MIN_MARGIN，
/// 因此**不是 ambiguous**——`ok=false` **只**由「源不是 AcoustID」造成，
/// 与两源冲突无关（变异自证：把 `source == "acoustid"` 判成恒真，本用例立刻红）。
#[test]
fn single_source_hit_is_review_level_and_pending() {
    let mut nfo = hit("nfo", "晚风", "陆云舟", false);
    nfo.proposals = vec![proposal("title", "晚风", "晚风 (Live)", "nfo")];
    let out = outcome_from_hits(&local(), vec![nfo], None, false);
    assert_eq!(
        out.proposals.len(),
        1,
        "单源的提案要保留下来供人工复核：{:?}",
        out.proposals
    );
    let p = &out.proposals[0];
    assert_eq!(p.field, "title");
    assert_eq!(p.to, "晚风 (Live)");
    assert!(
        p.alternatives.is_empty(),
        "单源没有第二个来源，alternatives 必须为空：{:?}",
        p.alternatives
    );
    assert!(!out.ok, "非 AcoustID 源的提案一律不进自动写盘（ok=false）");
    assert_eq!(
        proposal_status(&out.to_payload()),
        "pending",
        "单源提案也要落到待确认队列"
    );
    // R334-03：必须显式断言「候选只有一条」。上面四条（提案数 1、无 alternatives、
    // !ok、pending）对「两源同值」同样成立，fixture 一旦改成两源就会静默脱节。
    // outcome 没有来源个数/来源列表字段，最近的可观测等价物是 second_score：
    // 它取自 recognize 的第二名，只有候选 ≥2 时才存在（fuse 侧对应 sources.len()==1）。
    assert!(
        out.second_score.is_none(),
        "单源只有一条候选，不应存在第二名：second_score={:?}",
        out.second_score
    );
}

/// 与 `local()` 全面不一致的候选：七维归一化相似度必然低于采纳线（0.6）。
///
/// 只用于「低分该怎么处理」的口径用例：本地侧车与在线源喂同一个低分候选，
/// 行为必须**不同**——侧车进复核，在线源丢弃。
fn conflicting_meta(source: &str) -> textsource::UnifiedHit {
    let mut h = hit(source, "Seven Miles", "Someone Else", false);
    h.meta.album = Some("Other Album".into());
    h.meta.year = Some(1999);
    h.meta.duration_sec = 0;
    h.meta.track_no = None;
    h
}

/// #493 验收 1：本地 `.mt.json` 与现标签不一致时，**不能**被在线源的相似度
/// 采纳线一刀切丢掉。低分在这里是「有差异」的证据，不是「猜不准」——
/// 带真实字段差异的侧车必须进复核队列（ok=false，不自动写入）。
#[test]
fn conflicting_mt_json_sidecar_enters_review_below_floor() {
    let mut sidecar = conflicting_meta("mt.json");
    sidecar.proposals = vec![proposal("title", "晚风", "Seven Miles", "mt.json")];
    sidecar.reason = "本地 .mt.json（用户维护，最高可信）".into();
    let out = outcome_from_hits(&local(), vec![sidecar], None, false);
    assert!(
        out.score.unwrap_or(1.0) < mt_core::MIN_SCORE,
        "夹具必须真的低于采纳线：{:?}",
        out.score
    );
    assert_eq!(
        out.proposals.len(),
        1,
        "本地侧车的字段差异必须保留为复核建议：{:?}",
        out.proposals
    );
    assert_eq!(out.proposals[0].to, "Seven Miles");
    assert!(!out.ok, "本地侧车差异不得自动写入（ok=false）");
    assert_eq!(
        proposal_status(&out.to_payload()),
        "pending",
        "侧车差异必须落到待确认队列"
    );
    let reason = out.reason.unwrap_or_default();
    assert!(
        reason.contains("进复核") && reason.contains("不自动写入"),
        "界面要能解释「为什么进复核、为什么不自动写」：{reason}"
    );
}

/// #655 / 父单 #7 AC1：提案 payload 必须带七维 known 掩码，且「缺值的那一维」
/// 真的被判成 unknown —— 用户才知道那个 0.5 是「中性缺值」还是「一半像」。
///
/// 变异自证：删掉 `to_payload` 里的 `"known"` 键 → 本用例红；
/// 把取值改成恒 `true` → 本用例红（album/duration/track/year 应为 false）。
#[test]
fn proposal_payload_carries_seven_dim_known_mask() {
    // 本地只有 title + artist：album / duration / track / year 两边不齐，
    // 这四维没有可比信息（known=false）；trust 恒有值（引擎口径）。
    let mut only_text = local();
    only_text.album = None;
    only_text.duration_sec = 0;
    only_text.track_no = None;
    only_text.year = None;
    let mut nfo = hit("nfo", "晚风", "陆云舟", false);
    nfo.proposals = vec![proposal("title", "晚风", "晚风 (Live)", "nfo")];
    let out = outcome_from_hits(&only_text, vec![nfo], None, false);
    let payload = out.to_payload();
    let known = payload
        .get("known")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("提案 payload 必须带 known 掩码：{payload}"));
    for (dim, want) in [
        ("title", true),
        ("artist", true),
        ("album", false),
        ("duration", false),
        ("track", false),
        ("trust", true),
        ("year", false),
    ] {
        assert_eq!(
            known.get(dim).and_then(|v| v.as_bool()),
            Some(want),
            "known.{dim} 应为 {want}：{payload}"
        );
    }
    assert_eq!(known.len(), 7, "known 必须是七维，不多不少：{payload}");
}

/// 没有候选时 payload 的 `known` 是 `null`（未知），不是七维全 `false`。
///
/// 两者语义不同：`null` = 这一轮没走到打分；全 `false` = 打过分且每一维都没信息。
/// 合并它们会让旧记录/空结果在界面上凭空长出七个「没有可比信息」的维度。
#[test]
fn no_candidate_leaves_known_null_not_all_false() {
    let out = outcome_from_hits(&local(), Vec::new(), None, false);
    assert!(
        out.known.is_none(),
        "没有候选就不该有 known 掩码：{:?}",
        out.known
    );
    let payload = out.to_payload();
    assert!(
        payload.get("known").is_some_and(|v| v.is_null()),
        "`known` 键必须存在且为 null（未知），不能缺席也不能是七维 false：{payload}"
    );
    // 逐字段置信度与 known 成对：这一轮没打分，两者都必须是 null。
    assert!(
        payload.get("field_confidence").is_some_and(|v| v.is_null()),
        "没有候选时 field_confidence 同样为 null，不能是七维数字：{payload}"
    );
}

/// #7 AC1：提案 payload 带逐字段置信度，键与 `known` 是同一套七维。
///
/// 变异自证：把 `field_confidence_json` 的 known 判断去掉（未知维也写数字）
/// → 本用例与下面的 null 用例一起红。
#[test]
fn proposal_payload_carries_per_field_confidence() {
    let mut nfo = hit("nfo", "晚风", "陆云舟", false);
    nfo.proposals = vec![proposal("title", "晚风", "晚风 (Live)", "nfo")];
    let out = outcome_from_hits(&local(), vec![nfo], None, false);
    let payload = out.to_payload();
    let fc = payload
        .get("field_confidence")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("提案 payload 必须带 field_confidence：{payload}"));
    assert_eq!(fc.len(), 7, "逐字段置信度必须是七维，不多不少：{payload}");
    for (dim, value) in fc {
        let n = value
            .as_f64()
            .unwrap_or_else(|| panic!("{dim} 应是数值相似度：{payload}"));
        assert!(
            (0.0..=1.0).contains(&n),
            "{dim} 的置信度必须落在 0..=1，实际 {n}：{payload}"
        );
    }
    // local() 与 hit() 的标题逐字相同 ⇒ 标题相似度是满分，不是「看起来还行」。
    assert_eq!(
        fc["title"].as_f64(),
        Some(1.0),
        "逐字相同的标题置信度应为 1.0：{payload}"
    );
}

/// 未知维必须是 null，不能写出引擎内部的中性占位 0.5。
///
/// 那个 0.5 不参与归一化总分，是「两边没有可比信息」的占位；照抄给用户
/// 就会被读成「一半像」。这正是 #7 要消除的误导。
#[test]
fn field_confidence_writes_null_for_unknown_dimensions() {
    // 本地只有 title + artist/trust：album / duration / track / year 没有可比信息。
    let mut only_text = local();
    only_text.album = None;
    only_text.duration_sec = 0;
    only_text.track_no = None;
    only_text.year = None;
    let mut nfo = hit("nfo", "晚风", "陆云舟", false);
    nfo.proposals = vec![proposal("title", "晚风", "晚风 (Live)", "nfo")];
    let out = outcome_from_hits(&only_text, vec![nfo], None, false);
    let payload = out.to_payload();
    let fc = payload
        .get("field_confidence")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("提案 payload 必须带 field_confidence：{payload}"));
    let known = payload
        .get("known")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("提案 payload 必须带 known：{payload}"));
    // 两个对象同键：null 的位置必须与 known=false 逐一对应，不能错位。
    for (dim, value) in fc {
        let k = known
            .get(dim)
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| panic!("known 缺维度 {dim}：{payload}"));
        if k {
            assert!(
                value.as_f64().is_some(),
                "known=true 的 {dim} 必须有数值：{payload}"
            );
        } else {
            assert!(
                value.is_null(),
                "known=false 的 {dim} 必须是 null，不能写中性占位：{payload}"
            );
        }
    }
    assert!(
        fc["album"].is_null() && fc["duration"].is_null(),
        "本地没有专辑/时长 ⇒ 这两维不可比：{payload}"
    );
}

/// 逐字段置信度的端点值原样保留：0 与 1 都是合法相似度。
///
/// 被夹取到 0.01、或「为了好看」抬到 0.5，都是在篡改证据。
/// 变异自证：把 album 与 duration 两个键对调 → 本用例红。
#[test]
fn field_confidence_json_preserves_endpoints_and_keys() {
    let all = field_confidence_json([0.0, 1.0, 0.25, 0.5, 1.0, 0.0, 1.0], [true; 7]);
    assert_eq!(all["title"], 0.0);
    assert_eq!(all["artist"], 1.0);
    assert_eq!(all["album"], 0.25);
    assert_eq!(all["duration"], 0.5);
    assert_eq!(all["track"], 1.0);
    assert_eq!(all["trust"], 0.0);
    assert_eq!(all["year"], 1.0);

    // 未知维：引擎给了数字也照样写 null。
    let partial = field_confidence_json([0.5; 7], [true, false, true, false, true, true, false]);
    assert_eq!(partial["title"], 0.5);
    assert!(partial["artist"].is_null(), "known=false ⇒ null");
    assert!(partial["duration"].is_null(), "known=false ⇒ null");
    assert!(partial["year"].is_null(), "known=false ⇒ null");
}

/// 同样的低分候选若来自**在线源**，仍然按弱猜测丢弃，不进复核队列。
/// 与上一条成对：证明开的是「本地侧车」这一个口子，不是把采纳线整体拆掉。
#[test]
fn conflicting_online_source_below_floor_stays_noop() {
    let mut online = conflicting_meta("qq");
    online.proposals = vec![proposal("title", "晚风", "Seven Miles", "qq")];
    let out = outcome_from_hits(&local(), vec![online], None, false);
    assert!(
        out.proposals.is_empty(),
        "在线源的弱猜测不得进复核队列：{:?}",
        out.proposals
    );
    assert_eq!(proposal_status(&out.to_payload()), "noop");
    let reason = out.reason.unwrap_or_default();
    assert!(
        reason.contains("低于采纳下限"),
        "丢弃时必须留下可解释的原因：{reason}"
    );
}

/// 只有简繁差异的侧车不进复核：整库繁体用户不该被这种条目刷满队列。
#[test]
fn script_only_sidecar_difference_does_not_flood_review() {
    let mut sidecar = conflicting_meta("mt.json");
    let mut p = proposal("title", "晚风", "晚风", "mt.json");
    p.script_only = true;
    sidecar.proposals = vec![p];
    let out = outcome_from_hits(&local(), vec![sidecar], None, false);
    assert!(
        out.proposals.is_empty(),
        "纯简繁差异不建复核条目：{:?}",
        out.proposals
    );
    assert_eq!(proposal_status(&out.to_payload()), "noop");
}

/// #100 四类之一（生产路径）：本地 NFO 与网络源（QQ）同字段不同值。
///
/// 统一识别按来源可信度排序：NFO（TRUST_NFO=0.95）压过 QQ（共享信任表 0.55），
/// 顶层写盘集合取 NFO 的值；QQ 的异值必须保留为 alternatives；
/// 低可信网络源排在输入最前：若实现退化成「第一个候选赢」，本用例 RED。
///
/// R299-M1：两源候选的年份统一设为 2003（与本地 2002 差 1 年按同年计分），
/// 让「源信任度」成为唯一差异维度。旧 fixture 里 QQ 候选给 1999，
/// year_sim 的 0.04 权重贡献 0.040 分差，盖过信任度的 0.06×(0.95−0.55)=0.024，
/// 把 NFO 信任度降到 0.5（低于 QQ）用例仍绿——等于没守住这条规则。
///
/// 自动写盘的事实口径：**非 AcoustID 源的提案一律不进自动写盘**
/// （`ok=false` → `status=pending`）；冲突值保留在 alternatives。
/// `ok` 的判定是 `accepted && !ambiguous && source=="acoustid" && !fingerprint_miss`
/// 叠加迭代 8 的融合信任校准 `auto`（本用例单源支持数 1 → review）：
/// 本用例里胜者源不是 AcoustID，且两源分差 0.024 < MIN_MARGIN 0.05（ambiguous），
/// **每个条件各自都足以让 ok=false**——都与「冲突」本身无关；
/// `status=pending` 也只因为提案非空。
#[test]
fn nfo_vs_network_conflict_keeps_alternatives_and_review_mark() {
    let mut local = local();
    local.year = Some(2002);

    let mut qq = hit("qq", "晚风", "陆云舟", false);
    // 候选 meta 年份与 NFO 相同（提案值仍是 1999）：meta 只喂七维打分，
    // 年份维度对两源同分，胜负只剩信任度一个变量。
    qq.meta.year = Some(2003);
    qq.meta.source_trust = mt_sources::trust::source_trust("qq");
    qq.proposals = vec![proposal("year", "2002", "1999", "qq")];

    let mut nfo = hit("nfo", "晚风", "陆云舟", false);
    nfo.meta.year = Some(2003);
    nfo.meta.source_trust = mt_sources::nfo::TRUST_NFO;
    nfo.proposals = vec![proposal("year", "2002", "2003", "nfo")];

    let out = outcome_from_hits(&local, vec![qq, nfo], None, false);

    assert_eq!(
        out.proposals.len(),
        1,
        "只应有 NFO 的 year 建议：{:?}",
        out.proposals
    );
    let p = &out.proposals[0];
    assert_eq!(p.field, "year");
    assert_eq!(p.to, "2003", "NFO 的可信度高于 QQ，应选 NFO 的值");
    assert_eq!(p.source, "nfo");
    assert!(
        p.alternatives
            .iter()
            .any(|a| a.source == "qq" && a.to.as_deref() == Some("1999")),
        "网络源的异值必须保留为 alternatives：{:?}",
        p.alternatives
    );
    assert!(
        !out.ok,
        "非 AcoustID 源的提案一律不进自动写盘（与是否冲突无关）"
    );
    assert_eq!(
        proposal_status(&out.to_payload()),
        "pending",
        "非 AcoustID 源的提案要落到待确认队列"
    );
    // 手算（七维全已知，den=1.0）：其余五维两源同为 1.0（合计 0.90），
    // 年份同为 2003（0.04），分差只能来自信任度 0.06×(0.95−0.55)=0.024。
    // 若胜者其实靠年份等别的维度赢，这里会立刻偏出 0.024。
    let margin = out.top_score.expect("胜者必须有 top_score")
        - out.second_score.expect("两源在场必须有 second_score");
    assert!(
        (margin - 0.024).abs() < 1e-4,
        "分差必须恰为信任度差 0.06×(0.95-0.55)=0.024，实际 {margin}"
    );
}

/// R299-M1 镜像自证：fixture 与上一用例完全一致，只把两源信任度对调
/// （QQ 拿走 TRUST_NFO=0.95，NFO 降到共享信任表 QQ 值 0.55）→ 胜者必须翻转成 QQ，分差不变。
/// 若上一用例其实靠年份等别的维度取胜，对调信任度不会翻转胜者，本用例 RED。
///
/// 自动写盘的事实口径同上一用例：**非 AcoustID 源的提案一律不进自动写盘**
/// （`ok=false` → `status=pending`）；冲突值保留在 alternatives。
/// 谁赢都一样：胜者源不是 AcoustID，且分差 0.024 < MIN_MARGIN 0.05（ambiguous）。
#[test]
fn nfo_vs_network_winner_flips_when_trust_swapped() {
    let mut local = local();
    local.year = Some(2002);

    let mut qq = hit("qq", "晚风", "陆云舟", false);
    qq.meta.year = Some(2003);
    // 对调：这次高信任度在 QQ 一侧。
    qq.meta.source_trust = mt_sources::nfo::TRUST_NFO;
    qq.proposals = vec![proposal("year", "2002", "1999", "qq")];

    let mut nfo = hit("nfo", "晚风", "陆云舟", false);
    nfo.meta.year = Some(2003);
    nfo.meta.source_trust = mt_sources::trust::source_trust("qq");
    nfo.proposals = vec![proposal("year", "2002", "2003", "nfo")];

    let out = outcome_from_hits(&local, vec![qq, nfo], None, false);

    assert_eq!(
        out.proposals.len(),
        1,
        "只应有 QQ 的 year 建议：{:?}",
        out.proposals
    );
    let p = &out.proposals[0];
    assert_eq!(p.field, "year");
    assert_eq!(p.source, "qq", "信任度对调后胜者必须翻转");
    assert_eq!(p.to, "1999", "顶层写盘值必须跟着高信任度源走");
    assert!(
        p.alternatives
            .iter()
            .any(|a| a.source == "nfo" && a.to.as_deref() == Some("2003")),
        "落败 NFO 的异值必须保留为 alternatives：{:?}",
        p.alternatives
    );
    assert!(
        !out.ok,
        "非 AcoustID 源的提案一律不进自动写盘（谁赢都一样）"
    );
    assert_eq!(
        proposal_status(&out.to_payload()),
        "pending",
        "非 AcoustID 源的提案要落到待确认队列"
    );
    // 对调只交换两源的信任度，不改变 0.06×(0.95−0.55) 的分差绝对值。
    let margin = out.top_score.expect("胜者必须有 top_score")
        - out.second_score.expect("两源在场必须有 second_score");
    assert!(
        (margin - 0.024).abs() < 1e-4,
        "分差绝对值应仍为 0.024，实际 {margin}"
    );
}

#[test]
fn outcome_payload_keeps_structured_margin_and_scores() {
    let hits = vec![
        hit("qq", "晚风", "陆云舟", false),
        hit("netease", "晚风", "陆云舟", false),
    ];
    let out = outcome_from_hits(&local(), hits, None, false);
    let payload = out.to_payload();
    let margin = payload
        .get("margin")
        .and_then(|v| v.as_f64())
        .expect("新 payload 必须带机器可读 margin");
    assert_eq!(margin, 0.0, "同分候选的 margin 必须为 0");
    assert_eq!(
        payload.get("ambiguous").and_then(|v| v.as_bool()),
        Some(true),
        "同分候选必须与纯识别引擎一致地标为不确定"
    );
    assert!(
        payload
            .get("top_score")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            > 0.95,
        "top_score 应来自统一识别：{payload}"
    );
    assert!(
        payload
            .get("second_score")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            > 0.95,
        "同曲两源的 second_score 应可读取：{payload}"
    );
}

/// #209 / review:crates/mt-server/src/routes/scrape.rs:maintainability:evidence-no-consumer
/// 源码守卫：evidence 只经 payload 落库/回传；消费方待 #99，写路径目前不读它。
/// 与 `unselected_source_candidates_never_enter_writable_proposals` 的运行时断言互补。
#[test]
fn evidence_reaches_payload_only_and_never_the_write_path() {
    let src = include_str!("scrape.rs");

    // 出口：to_payload 必须把 evidence 放进 payload（持久化 + 回传都走这里）。
    let payload_start = src.find("fn to_payload(").expect("to_payload 定义必须存在");
    let tail = &src[payload_start..];
    let payload_body = &tail[..tail.find("\n    }\n").unwrap_or(tail.len())];
    assert!(
        payload_body.contains("\"evidence\": self.evidence"),
        "evidence 必须随 payload 落库/回传：\n{payload_body}"
    );

    // 收集口：非选中源候选只进 evidence，绝不提升到顶层可写集合 proposals。
    let collect_start = src
        .find("fn collect_multi_source_evidence(")
        .expect("collect_multi_source_evidence 定义必须存在");
    let tail = &src[collect_start..];
    let collect_body = &tail[..tail.find("\nfn ").unwrap_or(tail.len())];
    assert!(
        collect_body.contains("evidence.push("),
        "非写盘证据集合必须仍然生成：\n{collect_body}"
    );
    assert!(
        !collect_body.contains("top.push(")
            && !collect_body.contains("top.insert(")
            && !collect_body.contains("top.extend("),
        "evidence 不得进入顶层 proposals 写盘集合（ConfirmedPatch 口）：\n{collect_body}"
    );

    // 消费口：payload 的 evidence 键还没有读取方（#99 未实现）。
    // 用 concat! 拼 needle，避免守卫自身的源码文本误命中。
    let read_back = concat!("get", "(\"evidence\")");
    let index_back = concat!("[", "\"evidence\"", "]");
    assert!(
        !src.contains(read_back) && !src.contains(index_back),
        "刮削路径不得从 payload 读回 evidence 喂给写路径（消费方待 #99）"
    );
    let worker_src = include_str!("../lib.rs");
    assert!(
        !worker_src.contains(read_back) && !worker_src.contains(index_back),
        "worker 持久化/排队路径不得读回 evidence（消费方待 #99）"
    );
}

#[test]
fn old_payload_without_signals_stays_pending_review() {
    let legacy = serde_json::json!({
        "ok": false,
        "score": 0.93,
        "proposals": [{ "field": "title", "from": "旧值", "to": "晚风" }],
    });
    assert_eq!(proposal_status(&legacy), "pending");
    assert!(legacy.get("margin").is_none(), "旧 payload 没有 margin");
    assert!(
        legacy.get("ambiguous").is_none(),
        "旧 payload 没有 ambiguous"
    );
}

#[test]
fn fallback_collection_skips_failures_and_marks_miss() {
    let results = vec![
        textsource::Fallback::Failed("MB 繁忙".into()),
        textsource::Fallback::NoHit,
        textsource::Fallback::Hit(hit("qq", "晚风", "陆云舟", false)),
    ];
    let hits = collect_fallback_hits(results, true);
    assert_eq!(hits.len(), 1);
    assert!(hits[0].fingerprint_miss);
    assert_eq!(hits[0].source, "qq");
}

#[test]
fn no_hits_are_noop_with_fingerprint_miss_marker() {
    let out = outcome_from_hits(
        &local(),
        Vec::new(),
        Some("AcoustID 没有匹配结果，已转文本召回".into()),
        true,
    );
    assert!(out.ok, "没有匹配不是查询失败");
    assert!(out.proposals.is_empty());
    assert!(out.fingerprint_miss);
    assert_eq!(proposal_status(&out.to_payload()), "noop");
}

#[test]
fn noop_payload_carries_fingerprint_miss_marker() {
    let out = outcome_from_hits(
        &local(),
        Vec::new(),
        Some("AcoustID 没有匹配结果，已转文本召回".into()),
        true,
    );
    let payload = out.to_payload();
    assert_eq!(payload["fingerprint_miss"], true);
    assert_eq!(proposal_status(&payload), "noop");
}

/// 迭代 8：多源可信一致的候选 → 融合校准 auto → `ok=true` 且 payload 带出校准决策。
///
/// 构造：AcoustID（trust 1.0）与 MusicBrainz（trust 0.9）在 year=2004 上一致
/// （与本地 2003 不同 → 融合 confidence 1.0、支持 2 源、胜出信任 1.0、无冲突），
/// MusicBrainz 时长明显不符使识别分差 > `MIN_MARGIN`（不落入 ambiguous）。
#[test]
fn multi_source_trusted_agreement_is_calibrated_auto_and_ok() {
    let local = local();
    let mut ac = hit("acoustid", "晚风", "陆云舟", false);
    ac.meta.year = Some(2004);
    ac.meta.duration_sec = 0;
    ac.meta.track_no = None;
    ac.meta.source_trust = 1.0;
    ac.proposals = vec![proposal("year", "2003", "2004", "acoustid")];

    let mut mb = hit("musicbrainz", "晚风", "陆云舟", false);
    mb.meta.year = Some(2004);
    mb.meta.duration_sec = 30;
    mb.meta.track_no = None;
    mb.meta.source_trust = 0.9;
    mb.proposals = vec![proposal("year", "2003", "2004", "musicbrainz")];

    let out = outcome_from_hits(&local, vec![ac, mb], None, false);
    let payload = out.to_payload();
    assert_eq!(
        payload["fusion"]["calibrated_decision"], "auto",
        "可信多源一致应校准为 auto：{payload}"
    );
    let year = payload["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields")
        .iter()
        .find(|f| f["field"] == "year")
        .expect("year 融合字段");
    assert_eq!(year["value"], "2004");
    assert_eq!(year["calibrated_decision"], "auto");
    assert_eq!(year["winner_trust"].as_f64(), Some(1.0));
    assert_eq!(year["dissent_trust"], serde_json::Value::Null);
    assert_eq!(year["trust_conflict"], false);
    assert!(
        out.ok,
        "可信多源 + 既有安全条件满足时应允许自动采纳：{payload}"
    );
    assert_eq!(proposal_status(&payload), "pending");
    assert_eq!(out.proposals.len(), 1);
    assert_eq!(out.proposals[0].field, "year");
    assert_eq!(out.proposals[0].to, "2004");
}

/// 迭代 8：单源 AcoustID（support=1）即使 score=1.0、非歧义，也必须降为 review。
///
/// 校准前此形态满足 `ok`（accepted + 非歧义 + AcoustID）；校准后 fusion 为
/// 单源 confidence 0.5、支持 1 < 2 → review，`ok=false` 只进待确认队列。
#[test]
fn single_acoustid_hit_is_downgraded_to_review_by_calibration() {
    let local = local();
    let mut ac = hit("acoustid", "晚风", "陆云舟", false);
    ac.meta.year = Some(2004);
    ac.meta.duration_sec = 0;
    ac.meta.track_no = None;
    ac.meta.source_trust = 1.0;
    ac.proposals = vec![proposal("year", "2003", "2004", "acoustid")];

    let out = outcome_from_hits(&local, vec![ac], None, false);
    let payload = out.to_payload();
    assert_eq!(
        payload["fusion"]["calibrated_decision"], "review",
        "单源支持不得 auto：{payload}"
    );
    assert!(!out.ok, "单源 AcoustID 不得自动采纳：{payload}");
    assert_eq!(
        proposal_status(&payload),
        "pending",
        "降级为 review 的提案仍要进待确认"
    );
    assert_eq!(out.proposals.len(), 1, "提案保留供人工确认");
}

/// 迭代 8：低质源多数（QQ + 网易云 2 票）压过高信任 AcoustID 1 票 → 信任冲突 → review。
///
/// 融合 confidence 0.8、支持 2 源，但胜出源最高信任 0.6 < 0.85，且反对源
/// AcoustID 1.0 严格高于胜出源 → `trust_conflict=true`，不得 auto。
#[test]
fn low_quality_majority_is_downgraded_to_review() {
    let local = local();
    let mut ac = hit("acoustid", "晚风", "陆云舟", false);
    ac.meta.year = Some(2004);
    ac.meta.duration_sec = 0;
    ac.meta.track_no = None;
    ac.meta.source_trust = 1.0;
    ac.proposals = vec![proposal("year", "2003", "2004", "acoustid")];

    let mut qq = hit("qq", "晚风", "陆云舟", false);
    qq.meta.year = Some(2010);
    qq.meta.duration_sec = 30;
    qq.meta.source_trust = 0.7;
    qq.proposals = vec![proposal("year", "2003", "2010", "qq")];

    let mut ne = hit("netease", "晚风", "陆云舟", false);
    ne.meta.year = Some(2010);
    ne.meta.duration_sec = 30;
    ne.meta.source_trust = 0.7;
    ne.proposals = vec![proposal("year", "2003", "2010", "netease")];

    let out = outcome_from_hits(&local, vec![ac, qq, ne], None, false);
    let payload = out.to_payload();
    let year = payload["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields")
        .iter()
        .find(|f| f["field"] == "year")
        .expect("year 融合字段");
    assert_eq!(year["value"], "2010", "低质源 2 票占多数");
    assert_eq!(year["trust_conflict"], true);
    assert_eq!(year["calibrated_decision"], "review");
    assert_eq!(year["dissent_trust"].as_f64(), Some(1.0));
    assert_eq!(
        payload["fusion"]["calibrated_decision"], "review",
        "低质源多数不得 auto：{payload}"
    );
    assert!(!out.ok, "低质源多数不得自动采纳：{payload}");
    assert_eq!(
        out.proposals[0].to, "2004",
        "选中的仍是更高分的 AcoustID 提案（供人工确认）"
    );
}

/// 迭代 8：未知源（生产信任表默认 0.0）即使 2 源一致且胜出，也不得 auto。
#[test]
fn unknown_source_agreement_cannot_pass_trust_calibration() {
    let local = local();
    let mut ac = hit("acoustid", "晚风", "陆云舟", false);
    ac.meta.year = Some(2004);
    ac.meta.duration_sec = 0;
    ac.meta.track_no = None;
    ac.meta.source_trust = 1.0;
    ac.proposals = vec![proposal("year", "2003", "2004", "acoustid")];

    let mut ua = hit("fixture-unknown-a", "晚风", "陆云舟", false);
    ua.meta.year = Some(2010);
    ua.meta.duration_sec = 30;
    ua.meta.source_trust = 0.5;
    ua.proposals = vec![proposal("year", "2003", "2010", "fixture-unknown-a")];

    let mut ub = hit("fixture-unknown-b", "晚风", "陆云舟", false);
    ub.meta.year = Some(2010);
    ub.meta.duration_sec = 30;
    ub.meta.source_trust = 0.5;
    ub.proposals = vec![proposal("year", "2003", "2010", "fixture-unknown-b")];

    let out = outcome_from_hits(&local, vec![ac, ua, ub], None, false);
    let payload = out.to_payload();
    let year = payload["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields")
        .iter()
        .find(|f| f["field"] == "year")
        .expect("year 融合字段");
    assert_eq!(year["winner_trust"].as_f64(), Some(0.0), "未知源默认 0.0");
    assert_eq!(year["trust_conflict"], true, "反对源 AcoustID 1.0 更高");
    assert_eq!(year["calibrated_decision"], "review");
    assert_eq!(payload["fusion"]["calibrated_decision"], "review");
    assert!(!out.ok, "未知源不得自动采纳：{payload}");
}

/// 迭代 8：上游 `source_trust` 非有限时识别层 fail-closed（ambiguous），不得 auto。
#[test]
fn non_finite_source_trust_cannot_auto_adopt() {
    let local = local();
    let mut ac = hit("acoustid", "晚风", "陆云舟", false);
    ac.meta.year = Some(2004);
    ac.meta.duration_sec = 0;
    ac.meta.track_no = None;
    ac.meta.source_trust = 1.0;
    ac.proposals = vec![proposal("year", "2003", "2004", "acoustid")];

    let mut bad = hit("musicbrainz", "晚风", "陆云舟", false);
    bad.meta.year = Some(2004);
    bad.meta.duration_sec = 30;
    bad.meta.track_no = None;
    bad.meta.source_trust = f32::NAN;
    bad.proposals = vec![proposal("year", "2003", "2004", "musicbrainz")];

    let out = outcome_from_hits(&local, vec![ac, bad], None, false);
    let payload = out.to_payload();
    assert_eq!(
        payload["ambiguous"], true,
        "非有限 trust 触发识别层 fail-closed：{payload}"
    );
    assert!(!out.ok, "非有限 trust 不得自动采纳：{payload}");
}

#[test]
fn acoustid_error_kind_separates_faults_from_no_match_and_preconditions() {
    use AcoustidErrorKind::*;
    let quota = acoustid::LookupError::from(acoustid::AcquireError::QuotaExceeded {
        used: 100_000,
        limit: 100_000,
    });
    assert_eq!(acoustid_error_kind(&quota), Fault);
    assert!(quota.is_quota_exceeded());
    assert_eq!(acoustid_error_kind(&"远程证书错误：连接超时".into()), Fault);
    assert_eq!(
        acoustid_error_kind(&"AcoustID 没有匹配结果（已缓存）".into()),
        NoMatch
    );
    assert_eq!(
        acoustid_error_kind(&"AcoustID 返回了空结果".into()),
        NoMatch
    );
    assert_eq!(acoustid_error_kind(&"AcoustID 未启用".into()), Unavailable);
    assert_eq!(
        acoustid_error_kind(&"这首还没有 Chromaprint 指纹".into()),
        Unavailable
    );
}

#[test]
fn reworded_quota_error_still_maps_to_429_at_both_sites() {
    // 文案被改写后不再含「太频繁 / 上限」，但类型位仍是配额耗尽。
    let e = acoustid::LookupError::for_test(
        "AcoustID quota exhausted (wording intentionally reworded)",
        true,
    );
    let msg = e.to_string();
    assert!(e.is_quota_exceeded());
    assert!(!msg.contains("太频繁") && !msg.contains("上限"));

    let (propose_code, propose_reason) = propose_error_status(&e);
    assert_eq!(propose_code, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(propose_reason, "rate_limited");
    assert_eq!(lookup_error_status(&e), StatusCode::TOO_MANY_REQUESTS);
}

#[test]
fn rate_limited_maps_to_429_at_both_sites() {
    // 本地 3 req/s 限流与配额耗尽同属“请求过多”：即使文案未含“上限”，也必须返回 429。
    let e = acoustid::LookupError::from(acoustid::AcquireError::RateLimited);
    assert!(!e.is_quota_exceeded());
    assert_eq!(e.to_string(), "请求太频繁（限 3 次/秒），请稍后再试");

    let (propose_code, propose_reason) = propose_error_status(&e);
    assert_eq!(propose_code, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(propose_reason, "rate_limited");
    assert_eq!(lookup_error_status(&e), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(acoustid_error_kind(&e), AcoustidErrorKind::Fault);
}

#[test]
fn benign_acoustid_condition_still_uses_text_recall() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    // 默认配置未启用 AcoustID：这不是配额/源故障，仍应文本召回而不是记 failed。
    match propose_one_core(&conn, 1, 0.85, false) {
        Ok(out) => assert!(
            out.reason
                .as_deref()
                .is_some_and(|r| r.contains("已转文本召回")),
            "应保留文本召回原因：{:?}",
            out.reason
        ),
        Err(e) => panic!("配置缺失不是源故障，不应抛给 worker：{e}"),
    }
}

#[test]
fn recheck_selects_from_proposal_table_not_legacy_preference() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    for id in 1..=6 {
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
    }
    // 6 号没有 chromaprint 指纹，重查队里不该出现
    for id in 1..=5 {
        conn.execute(
            "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', 'fp')",
            params![id],
        )
        .unwrap();
    }
    // 旧 preference key 说 1/2/5 已经成功过；新表才是当前事实来源
    for id in [1, 2, 5] {
        conn.execute(
            "INSERT INTO preference (key, value) VALUES (?1, '{\"ok\":true}')",
            params![format!("scrape.prop.{id}")],
        )
        .unwrap();
    }
    // 1 已有结论；2 是未重排过的指纹 miss；3 已重排过一次；4 失败待重试；5 无记录
    conn.execute(
        "INSERT INTO scrape_proposal (track_id, status, payload, fp_miss_retried) VALUES
         (1, 'accepted', '{}', 0),
         (2, 'noop', '{\"fingerprint_miss\":true}', 0),
         (3, 'noop', '{\"fingerprint_miss\":true}', 1),
         (4, 'failed', '{}', 0)",
        [],
    )
    .unwrap();

    assert_eq!(
        recheck_todo_ids(&conn).unwrap(),
        vec![2, 4, 5],
        "只按 scrape_proposal 当前状态选队，旧 preference key 不得影响，且指纹 miss 只重排一次"
    );
}

/// F60-1 / #192：源繁忙时 recheck 把曲目留在 pending（payload error=true、空 proposals），
/// 这些曲目必须还能被重查选队捞回来；带真实建议的 pending 已有结论，不能被重查覆盖。
#[test]
fn recheck_includes_busy_pending_but_excludes_pending_with_proposals() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    for id in 1..=4 {
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
    }
    // 4 号无 chromaprint 指纹：新增的 pending 分支也不能绕过指纹 INNER JOIN
    for id in 1..=3 {
        conn.execute(
            "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', 'fp')",
            params![id],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO scrape_proposal (track_id, status, payload, fp_miss_retried) VALUES
          (1, 'pending', '{\"ok\":false,\"error\":true,\"proposals\":[],\"reason\":\"源繁忙\",\"retryable\":true}', 0),
          (2, 'pending', '{\"ok\":false,\"proposals\":[{\"field\":\"title\",\"from\":\"A\",\"to\":\"B\"}]}', 0),
          (3, 'pending', '{\"ok\":false,\"error\":true,\"proposals\":[{\"field\":\"artist\",\"from\":\"A\",\"to\":\"B\"}]}', 0),
          (4, 'pending', '{\"ok\":false,\"error\":true,\"proposals\":[],\"retryable\":true}', 0)",
        [],
    )
    .unwrap();

    assert_eq!(
        recheck_todo_ids(&conn).unwrap(),
        vec![1],
        "繁忙后留下的 pending（error=true + 空 proposals）应进重查队；带建议的 pending 与无指纹曲目不得进队"
    );
}

/// F-60-2 / issue #256：recheck 的 failed 分支必须与刮削 worker 选队同口径
/// （lib.rs：retry_count < 5 AND next_retry_at <= unixepoch()）——退避窗口内
/// 或重试次数已耗尽的 failed 提案不得再派发，否则 recheck 会绕过 worker 的
/// 退避、白耗配额。
#[test]
fn recheck_respects_failed_backoff_window_like_scrape_worker() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    for id in 1..=5 {
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', 'fp')",
            params![id],
        )
        .unwrap();
    }
    // 1 到期失败→进队；2 重试次数耗尽→不进；3 退避窗口未到→不进；
    // 4 次数用满但时间到→不进；5 次数未满且刚过退避时间→进队。
    conn.execute(
        "INSERT INTO scrape_proposal
            (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
         VALUES
            (1, 'failed', 0.0, '{}', 0, 0, 0, unixepoch()),
            (2, 'failed', 0.0, '{}', 5, 0, 0, unixepoch()),
            (3, 'failed', 0.0, '{}', 2, unixepoch() + 3600, 0, unixepoch()),
            (4, 'failed', 0.0, '{}', 6, unixepoch() - 10, 0, unixepoch()),
            (5, 'failed', 0.0, '{}', 4, unixepoch() - 10, 0, unixepoch())",
        [],
    )
    .unwrap();

    assert_eq!(
        recheck_todo_ids(&conn).unwrap(),
        vec![1, 5],
        "只有 retry_count < 5 且 next_retry_at <= unixepoch() 的 failed 提案才进重查队"
    );
}

/// #574 / ADR-0003：`apply_all` 只写库（ADR-0001），只读挂载下**放行**。
///
/// 原来这条用例锁的是「只读下 403」。按 ADR-0003 的判据（不会写音频文件 →
/// 放行），批量接受必须与单首接受同一档，否则就是「同一语义分两档」：
/// 所以这里改成——请求被受理、排 job、提案状态在**库**里变成 accepted，
/// 而音频文件一个字节都没动。
///
/// 库里预置了会被 L1 补空写入的 pending 提案：闸门若还在，断言会真的变红，
/// 而不是因「没有待处理建议」提前返回造成假绿。
#[tokio::test]
async fn apply_all_in_read_only_mode_accepts_in_db_without_touching_files() {
    use axum::body::to_bytes;

    // 先解除外部 MT_NO_WORKERS 抑制，闸门若被移除，后台 worker 必须真的排 job；
    // 守卫随测试结束恢复环境。
    let _no_workers = NoWorkersGuard::install().await;

    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("mt-applyall-readonly-{}-{seq}", std::process::id()));
    let _dir_guard = DirGuard::install(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
        [],
    )
    .unwrap();
    for id in 1..=2i64 {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
             VALUES (?1, 1, ?2, ?2, 1)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
    }
    // 1 号 pending 且 title 为空：没有只读闸门时会被 L1 补空写成 accepted。
    conn.execute(
        "INSERT INTO scrape_proposal
            (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
         VALUES (1, 'pending', 1.0, ?1, 0, 0, 0, unixepoch())",
        params![
            serde_json::json!({
                "ok": false,
                "proposals": [{"field": "title", "from": null, "to": "晚风", "source": "qq"}],
                "score": 1.0,
            })
            .to_string()
        ],
    )
    .unwrap();
    // 2 号已有结论：只读请求不能把任何一行状态改掉。
    conn.execute(
        "INSERT INTO scrape_proposal
            (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
         VALUES (2, 'accepted', 1.0,
                 '{\"ok\":true,\"proposals\":[],\"accepted\":true}', 0, 0, 0, unixepoch())",
        [],
    )
    .unwrap();

    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    let st = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: true,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, true)),
        jobs: crate::jobs::JobHub::new(db.clone()),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };

    fn statuses(db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>) -> Vec<(i64, String)> {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare("SELECT track_id, status FROM scrape_proposal ORDER BY track_id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    let before = statuses(&st.db);
    let res = api_scrape_apply_all(State(st.clone())).await;
    let status = res.status();
    let body = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(body.as_ref()).unwrap();

    assert_eq!(status, StatusCode::OK, "只读挂载下批量接受应被受理");
    assert_eq!(json["queued"], 1, "一条 pending 提案应被排队");

    // 后台 job 必须真的排上并跑完（判据是 job 终态，不是「有没有 job 行」）。
    let mut job_status = String::new();
    for _ in 0..250 {
        job_status = {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT status FROM job WHERE kind='scrape-apply' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default()
        };
        if job_status == "done" || job_status == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(job_status, "done", "scrape-apply job 必须真的排上并跑完");

    let after = statuses(&st.db);
    assert_eq!(
        after
            .iter()
            .find(|(id, _)| *id == 1)
            .map(|(_, s)| s.clone()),
        Some("accepted".to_string()),
        "只读挂载下 pending 提案应被接受（只写库），实际 {after:?}"
    );
    // 2 号已有结论：不该被这次请求改掉。
    assert_eq!(
        after
            .iter()
            .find(|(id, _)| *id == 2)
            .map(|(_, s)| s.clone()),
        before
            .iter()
            .find(|(id, _)| *id == 2)
            .map(|(_, s)| s.clone()),
        "已有结论的行不该被改"
    );
    // 音频文件一个字节都没动：只读挂载唯一做不到的就是让改动落到文件上。
    assert!(!dir.join("t1.mp3").exists(), "只读挂载下不得写音频文件");
}

/// #106 AC2（只读语义）：`api_scrape_batch` 按设计不写库 —— 函数体从不读
/// `st.read_only`，也不落任何表。本用例证明它真正做的事：在 `read_only=true`
/// 的 AppState 下，这条**只读路径**仍能返回提案，且全库（schema 驱动逐表
/// 校验和）与 sidecar 字节都不变。「只读下写路径 403」由
/// `file_writing_handlers_still_forbidden_in_read_only_mode` 锁定，
/// 这里不重复造用例。
///
/// 全程离线：只开本地 `.mt.json`，关掉 AcoustID / MusicBrainz / QQ / 网易云。
#[tokio::test]
async fn batch_propose_writes_nothing_and_still_returns_proposals() {
    use axum::body::to_bytes;

    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mt-scrape-batch-readonly-{}-{seq}",
        std::process::id()
    ));
    let _dir_guard = DirGuard::install(&dir);
    let music = dir.join("music");
    std::fs::create_dir_all(&music).unwrap();
    // 本地 sidecar 是唯一允许的证据源：提案由它生成，不依赖外网。
    let sidecar = music.join(".mt.json");
    std::fs::write(
        &sidecar,
        serde_json::json!({
            "title": "晚风 (Live)",
            "artist": "陆云舟",
            "album": "晨雾岭",
            "year": 2004,
            "track_no": 3,
        })
        .to_string(),
    )
    .unwrap();
    let sidecar_before = std::fs::read(&sidecar).unwrap();

    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    // 关掉所有出网源，只留本地 sidecar。
    let mut sources = crate::sources::defaults();
    for s in &mut sources {
        if s.id == "musicbrainz" {
            s.enabled = false;
        }
    }
    crate::sources::save(&conn, &sources).unwrap();
    for key in ["qq.fallback", "netease.fallback", "acoustid.enabled"] {
        config::save(&conn, key, Some("0")).unwrap();
    }
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', ?1)",
        params![music.to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, 'a.mp3', 'a.mp3')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tag (track_id, title, artist, album) VALUES (1, '晚风', '陆云舟', '晨雾岭')",
        [],
    )
    .unwrap();

    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    let st = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: true,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, true)),
        jobs: crate::jobs::JobHub::new(db.clone()),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };

    let before = full_db_snapshot(&st.db);
    let res = api_scrape_batch(
        State(st.clone()),
        Json(BatchProposeReq {
            track_ids: vec![1],
            min_score: Some(0.85),
        }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "read_only 状态不应误伤这条只读的批量提案路径"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap();
    let items = body["items"].as_array().expect("应返回 items 数组");
    assert_eq!(items.len(), 1, "输入 1 首就要有 1 条结果：{body}");
    let item = &items[0];
    assert_eq!(item["track_id"], 1, "失败/空结果也必须保留输入曲目：{body}");
    let proposals = item["proposals"].as_array().expect("proposals 应为数组");
    assert!(
        proposals
            .iter()
            .any(|p| p["field"] == "title" && p["to"] == "晚风 (Live)"),
        "只读模式仍要产出提案：{item}"
    );

    assert_eq!(
        full_db_snapshot(&st.db),
        before,
        "批量提案不得写任何表（逐表 count+校验和都不许变）"
    );
    assert_eq!(
        std::fs::read(&sidecar).unwrap(),
        sidecar_before,
        "只读刮削不得改动本地 sidecar（前后字节比对）"
    );
}

/// 回归证明（issue #264 / PR234-L1）：在尾部手工清理之前 panic 的 unwind 路径上，
/// 临时目录也必须被删除；否则断言失败会留下目录和未关闭的 DB 句柄，污染后续测试。
/// 本用例只制造 panic 并观察目录，不触碰任何写入闸门语义。
#[test]
fn temp_dir_guard_removes_dir_on_panic_before_tail_cleanup() {
    static PROOF_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = PROOF_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mt-applyall-raii-proof-{}-{seq}",
        std::process::id()
    ));

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 模拟真实用例：目录里持有打开的 DB 句柄，unwind 时先于 guard 析构。
        let _conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        assert!(dir.exists(), "前置条件：临时目录已创建");
        panic!("injected panic before tail cleanup");
    }));
    assert!(result.is_err(), "proof test 必须真的 panic");
    assert!(
        !dir.exists(),
        "panic unwind 必须删除临时目录，实际仍存在: {}",
        dir.display()
    );
}

/// #536 第 4 条：「已处理」只取最新 200 条且没有分页 —— 更早的处理记录在界面上
/// 永远看不到。客户端硬编码 `limit: 200`，而后端把 limit 夹到 200 且**没有 offset**，
/// 所以这不是「前端懒得翻页」，是接口根本翻不动。
///
/// oracle 全走真实 handler + 真实 SQLite：插 250 条已处理记录（`updated_at` = 曲目 id，
/// 于是排序确定），断言
/// (a) 第一页拿不到最早那条（用户当前的真实处境）；
/// (b) `offset` 能真的翻到它（本轮修的东西）；
/// (c) 两页拼起来正好是全量、没有重复（分页不重叠不漏）；
/// (d) `total` 始终是全量计数，与 offset 无关（前端据此算「还有更多」）。
#[tokio::test]
async fn resolved_list_pages_past_the_200_row_window() {
    use crate::api_scrape_resolved;
    use axum::body::to_bytes;

    static PAGING_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    const N: i64 = 250;

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = PAGING_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mt-resolved-paging-{}-{nanos}-{seq}",
        std::process::id()
    ));
    let _dir_guard = DirGuard::install(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
        [],
    )
    .unwrap();
    for id in 1..=N {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
             VALUES (?1, 1, ?2, ?2, 1)",
            params![id, format!("p{id}.mp3")],
        )
        .unwrap();
        // updated_at = id ⇒ `ORDER BY updated_at DESC, track_id DESC` 等价于 id 降序
        conn.execute(
            "INSERT INTO scrape_proposal
                (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
             VALUES (?1, 'dismissed', 0.9, ?2, 0, 0, 0, ?1)",
            params![
                id,
                serde_json::json!({
                    "ok": true,
                    "proposals": [{"field": "title", "from": null, "to": format!("新标题{id}"), "source": "qq"}],
                    "score": 0.9,
                    "reason": "文本召回",
                })
                .to_string()
            ],
        )
        .unwrap();
    }
    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    let st = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };

    /// 打一次真实 handler，返回 (曲目 id 列表, total)
    async fn page(st: &AppState, limit: i64, offset: Option<i64>) -> (Vec<i64>, i64) {
        let res = api_scrape_resolved(
            State(st.clone()),
            Query(ResolvedQuery {
                limit: Some(limit),
                offset,
            }),
        )
        .await;
        let bytes = to_bytes(res.into_body(), 4_000_000).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(bytes.as_ref()).unwrap();
        let ids = v["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|it| it["track_id"].as_i64())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        (ids, v["total"].as_i64().unwrap_or(-1))
    }

    // —— 第一页：最新的 200 条 ——
    let (first, first_total) = page(&st, 200, None).await;
    assert_eq!(first.len(), 200, "limit=200 应取满一页");
    assert_eq!(first_total, N, "total 必须是全量计数");
    assert_eq!(first[0], N, "按 updated_at 降序，第一条应是最新处理的曲目");
    assert!(
        !first.contains(&1),
        "最早那条落在 200 行窗口之外 —— 这正是用户「更早的记录看不到」的处境"
    );

    // —— 第二页：正是本轮新开的 offset 通道 ——
    let (second, second_total) = page(&st, 200, Some(200)).await;
    assert_eq!(
        second.len(),
        (N - 200) as usize,
        "offset=200 应取到剩下的 50 条"
    );
    assert_eq!(
        second_total, N,
        "total 与 offset 无关，否则前端算不出「还有更多」"
    );
    assert!(
        second.contains(&1),
        "offset 必须真的翻过 200 行窗口 —— 最早那条要能被看到"
    );

    // —— 两页拼起来 = 全量，不重叠不遗漏 ——
    let mut seen: Vec<i64> = first.iter().chain(second.iter()).copied().collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen.len(),
        N as usize,
        "两页必须恰好覆盖全量（既不重复也不漏）"
    );
    assert_eq!(seen.first(), Some(&1));
    assert_eq!(seen.last(), Some(&N));
}

/// #493 验收 2 后半：「已处理」里被**忽略**的建议能放回复核队列（可恢复），
/// 已写库 / 已写盘的不能 —— 那类翻回 pending 只会让队列重新显示一条过期的
/// diff（原值已经等于新值），回退必须走单曲页的版本链。
///
/// oracle 全部走真实 handler + 真实 SQLite：
/// - 恢复后 `/api/scrape/proposals` 重新包含它，`/api/scrape/resolved` 不再包含它
///   （用户可见行为：它回到了待确认队列）；
/// - 已接受的照旧 resolved，恢复请求得 409 + `reason=already_resolved`；
/// - 只读挂载下 403 且状态不变（只读闸门不能被这条新路由绕过）。
#[tokio::test]
async fn restore_requeues_dismissed_only_and_never_reopens_written_tags() {
    use crate::{
        api_scrape_dismiss, api_scrape_mark_accepted, api_scrape_proposals, api_scrape_resolved,
        api_scrape_restore,
    };
    use axum::body::to_bytes;

    static RESTORE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct H {
        _dir_guard: DirGuard,
        st: AppState,
    }

    fn harness() -> H {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = RESTORE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("mt-restore-{}-{nanos}-{seq}", std::process::id()));
        let dir_guard = DirGuard::install(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/music')",
            [],
        )
        .unwrap();
        // 3 首曲目各自一条待确认建议（payload 里带 1 条字段提案）
        for id in 1..=3 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, cover_at)
                 VALUES (?1, 1, ?2, ?2, 1)",
                params![id, format!("a{id}.mp3")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_proposal
                    (track_id, status, score, payload, retry_count, next_retry_at, fp_miss_retried, updated_at)
                 VALUES (?1, 'pending', 0.9, ?2, 0, 0, 0, unixepoch())",
                params![
                    id,
                    serde_json::json!({
                        "ok": true,
                        "proposals": [{"field": "title", "from": null, "to": format!("新标题{id}"), "source": "qq"}],
                        "score": 0.9,
                        "reason": "文本召回",
                    })
                    .to_string()
                ],
            )
            .unwrap();
        }
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let st = AppState {
            data_dir: dir.clone(),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        };
        H {
            _dir_guard: dir_guard,
            st,
        }
    }

    async fn body_json(res: axum::response::Response) -> serde_json::Value {
        let bytes = to_bytes(res.into_body(), 1_000_000).await.unwrap();
        serde_json::from_slice(bytes.as_ref()).unwrap()
    }

    fn status(
        db: &std::sync::Arc<std::sync::Mutex<rusqlite::Connection>>,
        track_id: i64,
    ) -> String {
        db.lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT status FROM scrape_proposal WHERE track_id = ?1",
                params![track_id],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// `/api/scrape/proposals` 里出现的曲目 id（= 「待确认队列」这一侧的观察点）
    async fn queued_ids(st: &AppState) -> Vec<i64> {
        let res = api_scrape_proposals(
            State(st.clone()),
            Query(ProposalsQuery {
                limit: Some(50),
                offset: None,
                track_id: None,
                group_by: None,
            }),
        )
        .await;
        body_json(res).await["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|it| it["track_id"].as_i64())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    /// `/api/scrape/resolved` 里出现的曲目 id（= 「已处理」这一侧的观察点）
    async fn resolved_ids(st: &AppState) -> Vec<i64> {
        let res = api_scrape_resolved(
            State(st.clone()),
            Query(ResolvedQuery {
                limit: Some(50),
                offset: None,
            }),
        )
        .await;
        body_json(res).await["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|it| it["track_id"].as_i64())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    let h = harness();

    // —— 前置：曲目 1 被忽略、曲目 2 被接受（都走真实 handler）——
    api_scrape_dismiss(State(h.st.clone()), Json(DismissReq { track_id: 1 })).await;
    api_scrape_mark_accepted(
        State(h.st.clone()),
        Json(serde_json::json!({ "track_id": 2 })),
    )
    .await;
    assert_eq!(status(&h.st.db, 1), "dismissed");
    assert_eq!(status(&h.st.db, 2), "accepted");
    assert!(
        resolved_ids(&h.st).await.contains(&1) && resolved_ids(&h.st).await.contains(&2),
        "处理过的两项都必须能从已处理列表里回看"
    );
    assert!(
        !queued_ids(&h.st).await.contains(&1),
        "前置条件：忽略掉的项已不在待确认队列里"
    );

    // —— 忽略 → 恢复：真的回到待确认队列 ——
    let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 1 })).await;
    let body = body_json(res).await;
    assert_eq!(body["ok"], true);
    assert_eq!(body["restored"], true, "忽略是可逆的，必须真恢复");
    assert_eq!(status(&h.st.db, 1), "pending");
    assert!(
        queued_ids(&h.st).await.contains(&1),
        "恢复后必须重新出现在待确认队列（用户可见行为）"
    );
    assert!(
        !resolved_ids(&h.st).await.contains(&1),
        "恢复后不应继续留在已处理列表"
    );

    // —— 已接受 → 拒绝恢复：不能给一条过期的 diff ——
    let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 2 })).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let body = body_json(res).await;
    assert_eq!(body["ok"], false);
    assert_eq!(body["reason"], "already_resolved");
    assert_eq!(body["resolved_as"], "accepted");
    assert_eq!(status(&h.st.db, 2), "accepted", "被拒绝时状态不能变");
    assert!(resolved_ids(&h.st).await.contains(&2));

    // —— 幂等：本来就在待确认队列里，不算错也不谎报恢复 ——
    let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 3 })).await;
    let body = body_json(res).await;
    assert_eq!(body["ok"], true);
    assert_eq!(
        body["restored"], false,
        "本来就是 pending，不能说「恢复了」"
    );

    // —— 库里没有这条建议：404，不要假装成功 ——
    let res = api_scrape_restore(State(h.st.clone()), Json(DismissReq { track_id: 999 })).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // —— 只读挂载：恢复照样成功（#313 / ADR-0003）——
    // 恢复只把建议行从 dismissed 翻回 pending，标签与音频文件一个都不碰，
    // 所以它不属于「只读只拦文件写入」要拦的那一类。同一页的 dismiss 也没有闸门，
    // 两者口径必须一致：否则只读挂载下能忽略、却不能撤销忽略。
    api_scrape_dismiss(State(h.st.clone()), Json(DismissReq { track_id: 1 })).await;
    assert_eq!(status(&h.st.db, 1), "dismissed");
    let ro = AppState {
        read_only: true,
        ..h.st.clone()
    };
    let res = api_scrape_restore(State(ro), Json(DismissReq { track_id: 1 })).await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "只读挂载下恢复不是文件写入，不得 403"
    );
    assert_eq!(
        status(&h.st.db, 1),
        "pending",
        "只读挂载下恢复必须真的生效（与 dismiss 同口径）"
    );
    assert!(
        queued_ids(&h.st).await.contains(&1),
        "恢复后必须回到待确认队列"
    );

    // —— 只读挂载下的 already_resolved 守卫不能被门闩的移除带偏 ——
    // 去掉 403 之后，这条守卫成了只读路径上唯一还要拦住「已接受/已写盘」的东西：
    // 若只读时放它过去，队列里就会出现一条原值已等于新值的过期 diff。
    let ro2 = AppState {
        read_only: true,
        ..h.st.clone()
    };
    let res = api_scrape_restore(State(ro2), Json(DismissReq { track_id: 2 })).await;
    assert_eq!(
        res.status(),
        StatusCode::CONFLICT,
        "只读挂载下已接受的项同样不能翻回队列"
    );
    let body = body_json(res).await;
    assert_eq!(body["reason"], "already_resolved");
    assert_eq!(status(&h.st.db, 2), "accepted", "被拒绝时状态不能变");
}

/// #839：复核队列的风险分要把 payload 的 `ambiguous` 算进去。
///
/// 两首同 score（0.9）、同一条「qq 填空」建议 —— 风险分的其它三项完全相同，
/// 只有 2 号的 payload 标了 `ambiguous=true`（`from: null` 所以不是覆盖，
/// 没有多源冲突）。判据若还写死 `false`，两者风险相等、队列按 track_id 排，
/// 歧义那条会被排到后面。
#[tokio::test]
async fn proposals_risk_counts_ambiguous_from_payload() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("mt-839-ambig-{}-{nanos}", std::process::id()));
    let _dir_guard = DirGuard::install(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
        [],
    )
    .unwrap();
    for id in 1..=2i64 {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
            rusqlite::params![id, format!("t{id}.flac")],
        )
        .unwrap();
    }
    // 1 号：payload 里根本没有 ambiguous 键（旧 payload）
    conn.execute(
        "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
         VALUES (1, 'pending', 0.9, ?1, 0)",
        rusqlite::params![
            r#"{"ok":true,"proposals":[{"field":"title","from":null,"to":"晚风","source":"qq"}]}"#
        ],
    )
    .unwrap();
    // 2 号：同样的提案，只多了 ambiguous=true
    conn.execute(
        "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
         VALUES (2, 'pending', 0.9, ?1, 0)",
        rusqlite::params![
            r#"{"ok":true,"ambiguous":true,"proposals":[{"field":"title","from":null,"to":"晚风","source":"qq"}]}"#
        ],
    )
    .unwrap();
    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    let st = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };

    let res = api_scrape_proposals(
        State(st),
        Query(ProposalsQuery {
            limit: Some(50),
            offset: None,
            track_id: None,
            group_by: None,
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(bytes.as_ref()).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let item = |id: i64| {
        items
            .iter()
            .find(|it| it["track_id"].as_i64() == Some(id))
            .expect("队列里必须有这一首")
    };
    let plain = item(1)["risk"].as_f64().unwrap();
    let ambiguous = item(2)["risk"].as_f64().unwrap();
    assert!(
        (ambiguous - plain - 0.15).abs() < 1e-9,
        "歧义条目要比同条件的普通条目高 0.15：plain={plain} ambiguous={ambiguous}"
    );
    assert_eq!(item(2)["priority"], "P1", "0.31 应落到 P1：{items:?}");
    assert_eq!(item(1)["priority"], "P2", "0.16 仍是 P2：{items:?}");
    assert_eq!(items[0]["track_id"], 2, "歧义条目必须排在前面：{items:?}");
}

/// #842：复核队列条目要带「建议最后一次产出的时间」。
///
/// 曲目详情页的「识别时间」原来写死 `—`，因为 `/api/scrape/proposals` 只读了
/// `track_id/score/payload/risk`，没读建表就有的 `scrape_proposal.updated_at`。
/// 这条用例用两个**不同**的固定时间戳播种，断言接口逐条原样返回 —— 返回常量、
/// 返回 `now`、或漏掉字段，都会被这里打红。
#[tokio::test]
async fn proposals_expose_updated_at_of_each_row() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("mt-842-rec-at-{}-{nanos}", std::process::id()));
    let _dir_guard = DirGuard::install(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
        [],
    )
    .unwrap();
    // 同一份 payload、同一 score，只有时间戳不同（逼接口逐行取值，而不是抄一个常量）。
    let seeded = [(1i64, 1_700_000_000i64), (2i64, 1_760_000_000i64)];
    for (id, ts) in seeded {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
            rusqlite::params![id, format!("t{id}.flac")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (?1, 'pending', 0.9, ?2, ?3)",
            rusqlite::params![
                id,
                r#"{"ok":true,"proposals":[{"field":"title","from":null,"to":"晚风","source":"qq"}]}"#,
                ts
            ],
        )
        .unwrap();
    }
    let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
    let st = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: std::sync::Arc::new(crate::auth::Auth::new(None, None, false)),
        jobs: crate::jobs::JobHub::new(db),
        cancel: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };

    let res = api_scrape_proposals(
        State(st),
        Query(ProposalsQuery {
            limit: Some(50),
            offset: None,
            track_id: None,
            group_by: None,
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), 1_000_000)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(bytes.as_ref()).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "两首待确认都要在队列里：{items:?}");
    for (id, ts) in seeded {
        let item = items
            .iter()
            .find(|it| it["track_id"].as_i64() == Some(id))
            .expect("队列里必须有这一首");
        assert_eq!(
            item["updated_at"].as_i64(),
            Some(ts),
            "track {id} 的识别时间必须等于行里的 updated_at（epoch 秒）：{item:?}"
        );
    }
}

// ---- issue #105：批量刮削受控并行 ----

/// 造一个「成功」的提议结果（字段多，写一处就够）。
fn ok_outcome(score: f64) -> ProposeOutcome {
    ProposeOutcome {
        ok: true,
        score: Some(score),
        proposals: Vec::new(),
        evidence: Vec::new(),
        reason: None,
        fingerprint_miss: false,
        margin: None,
        ambiguous: None,
        top_score: None,
        second_score: None,
        known: None,
        field_confidence: None,
        fusion: Vec::new(),
    }
}

/// #105 AC1：并发度可配置且有上限。
///
/// 批量并发度复用「刮削线程数」（`scrape.threads`）：它本来就是 1–16 的硬边界，
/// 填 1000 会被夹住——批量路径不能另开一个没有边界的口子。
#[test]
fn batch_concurrency_is_configurable_and_bounded() {
    let n = batch_concurrency();
    assert_eq!(
        n,
        crate::config::scrape_threads().max(1) as usize,
        "批量并发度必须来自配置的刮削线程数"
    );
    assert!(
        (1..=crate::config::SCRAPE_THREADS_MAX as usize).contains(&n),
        "批量并发度必须落在 1–16，实际 {n}"
    );
}

/// #105 AC3：单曲失败被隔离，不拖垮整批；结果按输入顺序。
#[test]
fn batch_parallel_keeps_order_and_isolates_failures() {
    let ids = vec![11i64, 22, 33, 44];
    let items = batch_propose_parallel_with(
        &ids,
        0.85,
        4,
        || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
        |_conn, ok_ids| ok_ids.iter().map(|_| Default::default()).collect(),
        |_conn, id, _min| {
            if id == 22 {
                Err(format!("track {id} 刮削失败"))
            } else {
                Ok(ok_outcome(0.9))
            }
        },
    );
    assert_eq!(items.len(), ids.len(), "每一首都要有一条结果");
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(
            items[i]["track_id"].as_i64(),
            Some(*id),
            "第 {i} 项必须是 id {id}（结果按输入顺序）"
        );
    }
    assert_eq!(items[1]["ok"].as_bool(), Some(false));
    assert_eq!(items[1]["error"].as_bool(), Some(true));
    assert!(
        items[1]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("track 22"),
        "失败项要如实带原因：{}",
        items[1]
    );
    for i in [0usize, 2, 3] {
        assert_eq!(
            items[i]["ok"].as_bool(),
            Some(true),
            "第 {i} 项不该被别人的失败牵连：{}",
            items[i]
        );
    }
}

/// #105 AC1：并发有上限（同时在跑的活不得超过配置值），且上限 > 1 时**真的**并发。
#[test]
fn batch_parallel_respects_the_concurrency_cap() {
    let ids: Vec<i64> = (0..12).collect();
    let live = std::sync::atomic::AtomicUsize::new(0);
    let peak = std::sync::atomic::AtomicUsize::new(0);
    // 确定性同步（替代固定 sleep）：至少 2 个 worker 同时进入 propose 后再放行，
    // 保证 `peak >= 2` 不靠赌机器负载；超时只作兜底防死锁（真只起了 1 路时下面
    // 的 `p >= 2` 会如实变红，而不是永久挂住测试）。
    let gate = std::sync::Mutex::new(0usize);
    let gate_cv = std::sync::Condvar::new();
    let items = batch_propose_parallel_with(
        &ids,
        0.85,
        3,
        || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
        |_conn, ok_ids| ok_ids.iter().map(|_| Default::default()).collect(),
        |_conn, _id, _min| {
            let now = live.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
            let mut entered = gate.lock().unwrap_or_else(|e| e.into_inner());
            *entered += 1;
            gate_cv.notify_all();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while *entered < 2 {
                let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now())
                else {
                    break;
                };
                entered = gate_cv
                    .wait_timeout(entered, remaining)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            drop(entered);
            live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ok_outcome(0.9))
        },
    );
    assert_eq!(items.len(), ids.len(), "每一首都要有一条结果");
    let p = peak.load(std::sync::atomic::Ordering::SeqCst);
    assert!(p <= 3, "并发不得超过上限 3，实测峰值 {p}");
    assert!(
        p >= 2,
        "上限 3 时应当真的并发，实测峰值 {p}（否则上面那条只是「压根没并发」的假绿）"
    );
}

/// #105：并行结果必须与串行逐曲结果**完全一致**。
///
/// 串行路径是这里的独立参照：并发的唯一区别必须是「更快」，不是「不一样」。
/// （「批量与逐曲一致」是 #106 已有的口径，这里把它搬到并行路径上。）
#[test]
fn batch_parallel_results_match_the_serial_path() {
    let ids = vec![1i64, 2, 3, 4, 5];
    let propose =
        |_conn: &rusqlite::Connection, id: i64, _min: f64| -> Result<ProposeOutcome, String> {
            if id == 3 {
                Err(format!("track {id} 刮削失败"))
            } else {
                Ok(ok_outcome(0.5 + id as f64 * 0.01))
            }
        };
    let fetch = |_conn: &rusqlite::Connection, ok_ids: &[i64]| -> Vec<AlbumSources> {
        ok_ids.iter().map(|_| Default::default()).collect()
    };
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    let serial = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
    let parallel = batch_propose_parallel_with(
        &ids,
        0.85,
        4,
        || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
        fetch,
        propose,
    );
    assert_eq!(
        serial, parallel,
        "并行结果必须与串行逐项一致（并发只能更快，不能不一样）"
    );
}

/// #105 / 迭代 10 P2-9：`open_conn` 的工厂语义是「每个 worker 线程开一条连接」，
/// 不是「每首一条」——12 首、并发 3 路时最多 3（worker）+1（合成阶段）次。
/// 同时结果仍必须与串行逐曲一致：复用连接只是少开连接，不改变任何输出。
#[test]
fn batch_parallel_opens_one_connection_per_worker_not_per_track() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let ids: Vec<i64> = (1..=12).collect();
    let opens = AtomicUsize::new(0);
    let propose =
        |_conn: &rusqlite::Connection, id: i64, _min: f64| -> Result<ProposeOutcome, String> {
            if id % 5 == 0 {
                Err(format!("track {id} 刮削失败"))
            } else {
                Ok(ok_outcome(0.5 + id as f64 * 0.01))
            }
        };
    let fetch = |_conn: &rusqlite::Connection, ok_ids: &[i64]| -> Vec<AlbumSources> {
        ok_ids.iter().map(|_| Default::default()).collect()
    };
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    let serial = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
    let parallel = batch_propose_parallel_with(
        &ids,
        0.85,
        3,
        || {
            opens.fetch_add(1, Ordering::SeqCst);
            Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移"))
        },
        fetch,
        propose,
    );
    assert_eq!(serial, parallel, "复用连接后并行结果仍必须与串行逐项一致");
    let n = opens.load(Ordering::SeqCst);
    assert!(
        (2..=4).contains(&n),
        "3 路 worker + 1 条合成连接最多 4 次开连接，实测 {n}（每首一条会是 12+ 次）"
    );
}

/// #105 AC2：并发不得突破 MB 的全局 1 rps 预算（计数器 + 时间断言）。
///
/// 4 路并发各发一次 MB 发行查询，走的是生产用的 `MusicBrainz::default()`——
/// 它用的是**进程级共享**的限流器（MB 按 IP 1 req/s）。桩收到的请求之间必须
/// 仍相隔 ≥1 秒：并发只让 AcoustID 与 MB 两个限流域重叠，
/// 不会把 MB 的请求速率放大。桩只计发给本桩（唯一路径前缀）的请求，
/// 别的用例的残留重试即使因端口回收打进来也不进 `times`（迭代 13）。
#[test]
fn batch_parallel_does_not_break_mb_one_request_per_second() {
    let stub = MbStub::start();
    let shared = MbStub::start();
    let _env = MbBaseEnvGuard::install(&shared.base);
    let _proxy = crate::tests::ProxyOverridesGuard::acquire();
    // 别的用例留下的进程级繁忙冷却会让请求在出网前直接失败 → 桩一个都收不到。
    clear_mb_cooldown();

    let ids = vec![1i64, 2, 3, 4];
    let _ = batch_propose_parallel_with(
        &ids,
        0.85,
        4, // 4 路并发
        || Ok(mt_db::open_migrated(":memory:").expect("内存库应可迁移")),
        |_conn, ok_ids| ok_ids.iter().map(|_| Default::default()).collect(),
        |_conn, id, _min| {
            // 覆盖是**线程局部**的（#422）：必须在本线程装，请求才打到本用例的桩。
            let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&stub.base);
            let q = mt_sources::musicbrainz::ReleaseQuery {
                title: format!("专辑{id}"),
                artist: Some("歌手".into()),
            };
            let _ = mt_sources::MusicBrainz::default().search_release(&q);
            Ok(ok_outcome(0.9))
        },
    );

    let times = stub.times();
    assert_eq!(
        times.len(),
        ids.len(),
        "每一路都要真的发出一次 MB 请求（否则下面的时间断言是真空的）"
    );
    for pair in times.windows(2) {
        let gap = pair[1].duration_since(pair[0]);
        assert!(
            gap >= std::time::Duration::from_millis(950),
            "MB 是按 IP 1 req/s：并发下两次请求只隔了 {gap:?}，速率被放大了"
        );
    }
}

/// 迭代 14 / P2-10：后台刮削多个分片**并发**处理同一张专辑的曲目时，
/// 专辑级 MB 查询（`albumsource`，同一 URL）必须合并成 1 次 HTTP。
///
/// 修复前：每个分片都在限流等待前查缓存、全部 miss，然后各自排 1 rps 的队、
/// 各发一次 HTTP（4 个分片 = 4 次请求，后 3 次纯浪费），耗时随并发数线性拉长。
/// 修复后：进程级 single-flight 让一个 leader 过限流器，其余等待复用结果，
/// 且提案与串行一致（年份 2003 仍由专辑级查询补出）。
///
/// 夹具全离线：文本兜底、QQ、网易云都显式关闭，AcoustID 未配置 key（不出网），
/// Discogs 未配置 token（不出网）→ 唯一会出网的就是专辑级 MB 查询。
/// 每线程独立内存库（各自 preference 缓存 miss），共享的是进程级 MB 缓存 /
/// 限流器 / 合并表——正是生产多分片的形态。
#[test]
fn concurrent_same_album_tracks_share_one_mb_album_request() {
    let stub = MbStub::start();
    let shared = MbStub::start();
    let _env = MbBaseEnvGuard::install(&shared.base);
    // 代理 override 是进程级全局量：持锁避免别的用例整体替换它。
    let _proxy = crate::tests::ProxyOverridesGuard::acquire();
    clear_mb_cooldown();

    let n = 4;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let handles: Vec<_> = (0..n)
        .map(|i| {
            let base = stub.base.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                // 覆盖是线程局部的（#422）：每个分片线程各自装同一个计数桩地址。
                let _own = mt_sources::musicbrainz::BaseOverrideGuard::install(&base);
                let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
                for key in ["scrape.text_fallback", "qq.fallback", "netease.fallback"] {
                    config::save(&conn, key, Some("0")).unwrap();
                }
                conn.execute(
                    "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, 1, ?1, ?1)",
                    params![format!("t{i}.mp3")],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO tag (track_id, album, artist, year, title, track_no)
                     VALUES (1, '晨雾岭', '陆云舟', NULL, ?1, 1)",
                    params![format!("曲{i}")],
                )
                .unwrap();
                barrier.wait();
                let out = propose_one_typed(&conn, 1, 0.85, false).expect("刮削不得硬失败");
                serde_json::to_value(&out.proposals).expect("提案应可序列化")
            })
        })
        .collect();
    let all: Vec<serde_json::Value> = handles
        .into_iter()
        .map(|h| h.join().expect("并发分片线程不得 panic"))
        .collect();
    assert_eq!(
        stub.hits(),
        1,
        "同一张专辑的 4 个并发分片只应发 1 次 MB 专辑查询（否则白烧 3 个 1 rps 配额）"
    );
    for props in &all {
        let arr = props.as_array().expect("提案必须是数组");
        assert!(
            arr.iter()
                .any(|p| p["field"] == "year" && p["to"] == "2003"),
            "专辑级 MB 结果仍要合并出年份提案（与串行一致）：{props}"
        );
        assert_eq!(props, &all[0], "并发合并不得改变任何一首的提案");
    }
}

// ---- #13 选项 1：运行时影子专辑级对齐（只记分歧，不改提案） ----

/// 影子比对的确定性库：3 首同专辑（轨号 1–3）+ 1 首平铺（无专辑名）。
/// 联网源显式关闭（与 `album_source_fixture_db` 同一手法），测试全程离线。
///
/// `mode` 是识别模式（#15 AC1）：影子只在 `shadow` 档跑，
/// 所以每个用例都要显式说清自己跑在哪一档。
///
/// 只播种、不建库：既能喂 `:memory:`（`album_shadow_fixture_db`），
/// 也能喂**文件库**（生产并行路径 `batch_propose_parallel_with` 的
/// `open_conn` 每路各开一条连接，内存库拿不到同一份数据，见 #794）。
fn seed_album_shadow_fixture(conn: &rusqlite::Connection, mode: &str) {
    config::save(conn, "recognize.mode", Some(mode)).unwrap();
    assert_eq!(
        config::recognize_mode(conn),
        mode,
        "识别模式必须按用例声明的档生效"
    );
    for (id, key) in [
        ("text-fallback", "scrape.text_fallback"),
        ("qq", "qq.fallback"),
        ("netease", "netease.fallback"),
    ] {
        config::save(conn, key, Some("0")).unwrap();
        assert_eq!(
            config::source_enabled(conn, id),
            Some(false),
            "{key} 必须显式关闭，测试不得触网"
        );
    }
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
        [],
    )
    .unwrap();
    for id in 1..=3i64 {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
            params![id, format!("t{id}.mp3")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, album, album_artist, artist, year, title, track_no)
             VALUES (?1, '晨雾岭', '陆云舟', '陆云舟', 2003, ?2, ?3)",
            params![id, format!("曲{id}"), id as i32],
        )
        .unwrap();
    }
    // 平铺库：没有专辑名、没有轨号 ⇒ 不参与影子比对。
    conn.execute(
        "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (4, 1, 'flat.mp3', 'flat.mp3')",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO tag (track_id, title) VALUES (4, '散曲')", [])
        .unwrap();
}

/// `:memory:` 版影子夹具（串行 `batch_propose_with` 用）。
fn album_shadow_fixture_db(mode: &str) -> rusqlite::Connection {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    seed_album_shadow_fixture(&conn, mode);
    conn
}

/// 注入用的 Discogs 源结果：只带曲目表（详情里唯一与对齐有关的字段）。
fn discogs_with_titles(titles: &[&str]) -> AlbumSources {
    AlbumSources {
        mb: None,
        dg: Some(discogssource::DiscogsInfo {
            release_id: "dg-1".into(),
            album: "晨雾岭".into(),
            artist: Some("陆云舟".into()),
            year: Some(2003),
            label: None,
            catno: None,
            cover_url: None,
            track_count: Some(titles.len() as u32),
            track_titles: titles.iter().map(|s| s.to_string()).collect(),
            track_positions: (1..=titles.len())
                .map(|i| Some(format!("1-{i:02}")))
                .collect(),
            track_composers: Vec::new(),
            genres: Vec::new(),
            images: Vec::new(),
        }),
    }
}

/// 批量路径把影子报告贴到组内每首的 payload 上；平铺库与
/// 「没有源曲目表」两种情况一律不产出 `album_shadow`。
///
/// 跑在 `shadow` 档：影子只在这一档跑（#15 AC1）。
#[test]
fn batch_attaches_album_shadow_for_structured_group() {
    let conn = album_shadow_fixture_db("shadow");
    let ids = vec![1i64, 2, 3, 4];
    let propose = |conn: &rusqlite::Connection, id: i64, min: f64| {
        propose_one_core(conn, id, min, false).map_err(|e| e.to_string())
    };

    // 对照组：没有源曲目表（Discogs 不可用）⇒ 不该有 album_shadow。
    let plain = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| ok.iter().map(|_| AlbumSources::default()).collect(),
        propose,
    );
    // 实验组：源曲目表把第 1 首排到最后 ⇒ 轨号整体错位。
    let shifted = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                .collect()
        },
        propose,
    );

    assert!(
        plain.iter().all(|v| v.get("album_shadow").is_none()),
        "没有源曲目表时不得凭空产出影子报告：{plain:?}"
    );

    let with_shadow: Vec<&serde_json::Value> = shifted
        .iter()
        .filter(|v| v.get("album_shadow").is_some())
        .collect();
    assert_eq!(
        with_shadow.len(),
        3,
        "同专辑 3 首都要带上本组报告：{shifted:?}"
    );
    let report = &with_shadow[0]["album_shadow"];
    assert_eq!(report["tracks"], 3);
    assert_eq!(report["moved"], 3, "整体错位时三首都变：{report}");
    assert_eq!(report["unmatched"], 0);
    assert_eq!(report["changed"], 3);
    assert_eq!(report["album"], "晨雾岭");
    assert!(
        report["samples"].as_array().is_some_and(|a| !a.is_empty()),
        "报告必须带样例，界面才能说「哪几条变了」：{report}"
    );

    // 平铺库那首（无专辑名）不参与。
    assert!(
        shifted[3].get("album_shadow").is_none(),
        "平铺库条目不得参与影子比对：{shifted:?}"
    );

    // 提案仍由专辑级来源照常合并（影子不是「拿影子报告顶掉提案」）。
    assert!(
        shifted[0]["proposals"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "专辑级提案必须在影子里照常产出：{shifted:?}"
    );
}

/// #792（#13 AC3）：识别模式开关真的决定影子跑不跑，而且**能切回去**。
///
/// 三档的差别只有「跑不跑专辑级对齐」这一条，所以这里用同一批数据、
/// 同一份源曲目表跑三次，只改 `recognize.mode`：
///
/// 1. `legacy` ⇒ 响应里**没有** `album_shadow` 键（新规则不上线）；
/// 2. `shadow` ⇒ 有，且 `moved` / `changed` 与夹具的「轨号整体错位」一致；
/// 3. 切回 `legacy` ⇒ 键**又消失**（保留回退开关，不是单向开关）。
///
/// 变异（任一都会让本用例红）：让 `legacy` 也跑影子、让 `shadow` 不跑影子，
/// 或把模式读成常量（切档不生效）。
#[test]
fn recognize_mode_switch_toggles_album_shadow_and_rolls_back() {
    let conn = album_shadow_fixture_db(recognize_mode::LEGACY);
    let ids = vec![1i64, 2, 3, 4];
    let propose = |conn: &rusqlite::Connection, id: i64, min: f64| {
        propose_one_core(conn, id, min, false).map_err(|e| e.to_string())
    };
    // 同一份源曲目表：第 1 首被排到最后 ⇒ 轨号整体错位 3 首。
    let fetch = |_c: &rusqlite::Connection, ok: &[i64]| {
        ok.iter()
            .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
            .collect::<Vec<_>>()
    };

    let legacy = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
    assert!(
        legacy.iter().all(|v| v.get("album_shadow").is_none()),
        "legacy 档不得产出影子报告（新规则默认不上线）：{legacy:?}"
    );

    config::save(&conn, "recognize.mode", Some(recognize_mode::SHADOW)).unwrap();
    let shadow = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
    let with_shadow: Vec<&serde_json::Value> = shadow
        .iter()
        .filter(|v| v.get("album_shadow").is_some())
        .collect();
    assert_eq!(
        with_shadow.len(),
        3,
        "shadow 档同专辑 3 首都要带上本组报告：{shadow:?}"
    );
    let report = &with_shadow[0]["album_shadow"];
    assert_eq!(report["moved"], 3, "整体错位时三首都变：{report}");
    assert_eq!(report["changed"], 3, "改变条数要按夹具口径：{report}");
    assert_eq!(report["unmatched"], 0);

    config::save(&conn, "recognize.mode", Some(recognize_mode::LEGACY)).unwrap();
    let back = batch_propose_with(&conn, &ids, 0.85, fetch, propose);
    assert!(
        back.iter().all(|v| v.get("album_shadow").is_none()),
        "切回 legacy 后影子必须消失（可回退）：{back:?}"
    );
}
/// 影子注解**只加键**：既有字段（提案 / 采纳结论 / 分数 / 理由）逐项不变。
///
/// 这是「影子不改提案」的行为断言：直接喂一份既有 payload，注解后逐字段比对，
/// 不看实现是不是恰好写在 `to_payload()` 之后。
#[test]
fn annotate_album_shadow_only_adds_key() {
    let mut items = vec![
        serde_json::json!({
            "track_id": 1, "ok": false, "score": 0.42, "reason": "低分转人工",
            "proposals": [{"field": "title", "from": "曲1", "to": "晚风"}],
        }),
        serde_json::json!({
            "track_id": 2, "ok": true, "score": 0.91, "reason": null,
            "proposals": [],
        }),
    ];
    let before = items.clone();
    let entries: Vec<album_shadow::Entry> = [1i64, 2]
        .iter()
        .map(|id| album_shadow::Entry {
            track_id: *id,
            album: "晨雾岭".into(),
            album_artist: "陆云舟".into(),
            local: album_shadow::LocalTrack {
                track_id: *id,
                meta: TrackMeta {
                    title: Some(format!("曲{id}")),
                    artist: Some("陆云舟".into()),
                    album: Some("晨雾岭".into()),
                    duration_sec: 200,
                    track_no: Some(u32::try_from(*id).unwrap_or(1)),
                    year: Some(2003),
                    source_trust: 1.0,
                    album_artist: None,
                    disc_no: None,
                },
            },
            // 源顺序反过来 ⇒ 两首都算「会变」。
            source_tracks: vec![
                album_shadow::SourceTrack {
                    title: "曲2".to_string(),
                    artist: None,
                    album: None,
                    track_no: Some(2),
                    disc_no: None,
                },
                album_shadow::SourceTrack {
                    title: "曲1".to_string(),
                    artist: None,
                    album: None,
                    track_no: Some(1),
                    disc_no: None,
                },
            ],
        })
        .collect();

    annotate_album_shadow(&mut items, entries);

    for (before, after) in before.iter().zip(items.iter()) {
        for key in ["track_id", "ok", "score", "reason", "proposals"] {
            assert_eq!(before[key], after[key], "影子注解不得改既有字段 {key}");
        }
        assert!(
            after["album_shadow"].is_object(),
            "结构化组必须补上 album_shadow 键"
        );
    }
    assert_eq!(items[0]["album_shadow"]["moved"], 2);
    assert_eq!(items[0]["album_shadow"]["changed"], 2);
}

/// #794 / #15 AC4：影子开着不改变正常刮削的任何结论，也不挡它把整批跑完。
///
/// 走**生产并行路径** `batch_propose_parallel_with`（`/api/scrape/batch` 用的就是它，
/// 见 `batch_propose_parallel`），而不是只给测试用的串行 `batch_propose_with` ——
/// 否则只在并行外壳里新增的阻塞 / 丢项变异抓不到（#794 验证会话的 CE1/CE2）。
///
/// 同一批带专辑结构的曲目 + 同一份源曲目表，分别跑 `legacy` 与 `shadow`：
/// - **完成断言**（不是"没报错"）：工作线程发完成信号，两档都把整批 4 首都产出逐曲 payload；
/// - **逐项相等**：剥掉影子专属的 `album_shadow` 键后逐字段完全一致；
/// - 影子确实跑了（否则相等断言是空转）。
///
/// 完成等待不用紧墙钟（迭代 11 稳定化）：全量并行 `cargo test` 时 CPU 饱和会把
/// 一次毫秒级的批量刮削拉长到数秒，原来「5 秒内返回 + 影子档亚秒
/// （`shadow_elapsed < 2s`）」的墙钟断言因此偶发假红（单跑 0.23s、`-j4` 必绿）。
/// 这里改为**由工作线程在整批返回后 send 完成信号**的确定性等待；`recv_timeout`
/// 只作防死锁兜底且给足 120 秒（正常返回几乎瞬间收到，真卡住/死锁仍会红）。
/// 不再对耗时做紧断言：「影子不得阻塞」的意图由完成信号 + 整批 4 首逐曲结论
/// 保住——在返回前阻塞等待的变异永远发不出信号，兜底超时让用例红。
///
/// 变异：让 `shadow` 档的对齐结论泄漏进提案、让影子注解改写既有字段、
/// 让 `shadow` 档提前返回丢掉 item、或在影子路径里阻塞等待 —— 本用例都红。
#[test]
fn shadow_mode_scrape_conclusions_equal_legacy_and_batch_completes() {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("mt-794-shadow-{}-{seq}", std::process::id()));
    let _dir_guard = DirGuard::install(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let ids = vec![1i64, 2, 3, 4];
    // 完成信号之后只做防死锁兜底：给足宽裕时间，不按耗时判完成（见上方注释）。
    const COMPLETION_DEADLOCK_GUARD: std::time::Duration = std::time::Duration::from_secs(120);
    // 生产并行路径每路各开一条连接：夹具必须落文件库，`open_conn` 才拿得到同一份数据。
    let run = |mode: &str| -> Vec<serde_json::Value> {
        let db_path = dir.join(format!("{mode}.db"));
        seed_album_shadow_fixture(&mt_db::open_migrated(&db_path).unwrap(), mode);
        let (tx, rx) = std::sync::mpsc::channel();
        let ids2 = ids.clone();
        let db_path2 = db_path.clone();
        std::thread::spawn(move || {
            let items = batch_propose_parallel_with(
                &ids2,
                0.85,
                2, // 与生产同一受控并行外壳
                || mt_db::open_migrated(&db_path2).map_err(|e| e.to_string()),
                |_c, ok| {
                    ok.iter()
                        .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                        .collect()
                },
                |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
            );
            // 确定性完成信号：整批真的跑完、结果收齐后才发送。
            let _ = tx.send(items);
        });
        rx.recv_timeout(COMPLETION_DEADLOCK_GUARD)
            .expect("批量刮削 120 秒内没返回（被阻塞 / 死锁）")
    };

    let legacy = run(recognize_mode::LEGACY);
    let shadow = run(recognize_mode::SHADOW);

    // 完成断言：影子档必须把整批跑完，每首都落了真正的逐曲 payload。
    assert_eq!(
        shadow.len(),
        ids.len(),
        "影子开着也要把整批跑完，不能半途卡住 / 丢项：{shadow:?}"
    );
    for (i, item) in shadow.iter().enumerate() {
        assert!(
            item.get("proposals").is_some() && item.get("score").is_some(),
            "影子档第 {i} 首没有逐曲结论（卡住或留空位）：{item:?}"
        );
    }

    // 影子确实跑了：有专辑结构的组要带分歧明细，否则下面的相等断言是空转。
    assert!(
        shadow.iter().any(|v| v.get("album_shadow").is_some()),
        "shadow 档必须真的产出影子分歧，本用例才有意义：{shadow:?}"
    );

    // 剥掉影子专属键后，两档逐曲 payload 必须逐字段完全一致。
    let strip = |items: &[serde_json::Value]| -> Vec<serde_json::Value> {
        items
            .iter()
            .map(|v| {
                let mut v = v.clone();
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("album_shadow");
                }
                v
            })
            .collect()
    };
    assert_eq!(
        strip(&shadow),
        strip(&legacy),
        "影子只多一份分歧明细，不得改变提案 / 采纳结论 / 分数 / 理由 / 计数"
    );
}

/// 源曲目表缺一首（缺轨）时，影子报告把那一首记成 unmatched，其余照常配对。
#[test]
fn batch_album_shadow_marks_missing_track_unmatched() {
    let conn = album_shadow_fixture_db("shadow");
    let ids = vec![1i64, 2, 3];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲1", "曲2"]))
                .collect()
        },
        |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
    );
    let report = &items[0]["album_shadow"];
    assert_eq!(report["tracks"], 3);
    assert_eq!(report["paired"], 2, "前两首照常配上：{report}");
    assert_eq!(report["unmatched"], 1, "「曲3」源里没有：{report}");
    assert_eq!(report["moved"], 0);
    assert_eq!(report["changed"], 1);
}

/// #810：`v2` 档下曲名取专辑级对齐的结论 —— 本地曲名是占位符（`Track01`）时，
/// 逐曲路径「标题在源曲目表里唯一命中」一首也给不出，专辑级对齐仍能对上是哪一首。
///
/// 变异（`align_conclusions` 的结果不交给 `album_proposals_from_sources`，
/// 即退回逐曲口径）下每首都拿不到 title 建议：本用例红。
#[test]
fn batch_v2_concludes_title_from_album_alignment() {
    let conn = album_shadow_fixture_db("v2");
    // 占位符曲名：源曲目表里一首也命中不了，逐曲路径给不出曲序/曲名。
    conn.execute("UPDATE tag SET title = 'Track0' || track_no", [])
        .unwrap();
    let ids = vec![1i64, 2, 3];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                .collect()
        },
        |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
    );
    for (i, id) in ids.iter().enumerate() {
        let props = items[i]["proposals"]
            .as_array()
            .unwrap_or_else(|| panic!("第 {id} 首的 proposals 必须是数组：{:?}", items[i]));
        let title = props
            .iter()
            .find(|p| p["field"] == "title")
            .unwrap_or_else(|| panic!("第 {id} 首必须得到对齐后的曲名：{:?}", items[i]));
        assert_eq!(title["to"], format!("曲{id}"), "曲名必须按对齐位置给出");
        assert_eq!(title["source"], "discogs");
    }
}

/// 同一份夹具在 `legacy` 与 `shadow` 档**都不得**出现上面的对齐结论
/// （新识别规则不上线；影子只数分歧、不改提案）。
///
/// 变异（把 `v2` 的结论按「非 legacy 即开」接上，或无条件接上）下本用例红。
#[test]
fn batch_legacy_and_shadow_do_not_conclude_from_album_alignment() {
    let ids = vec![1i64, 2, 3];
    for mode in ["legacy", "shadow"] {
        let conn = album_shadow_fixture_db(mode);
        conn.execute("UPDATE tag SET title = 'Track0' || track_no", [])
            .unwrap();
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        for (i, id) in ids.iter().enumerate() {
            let props = items[i]["proposals"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for field in ["title", "track_no"] {
                assert!(
                    props.iter().all(|p| p["field"] != field),
                    "{mode} 档不得按对齐给出 {field} 结论（第 {id} 首）：{:?}",
                    items[i]
                );
            }
        }
    }
}

/// #812：`v2` 档下 `artist` / `album` 建议取**对齐位置**的源字段。
///
/// 逐曲候选（"逐曲歌手"）本来占着 `artist` 字段：`v2` 档的专辑级对齐结论
/// **接管**它 —— 用户看到的是同一张专辑的发行艺术家（"陆云舟"），而不是
/// 逐曲匹配挑出来的那一个。
///
/// 变异（去掉 `takeover`，或把对齐结论排到多源合并之后）下 `artist` 仍是
/// "逐曲歌手"、且没有 `album` 建议：本用例红。
#[test]
fn batch_v2_takes_over_artist_and_album_from_album_alignment() {
    let conn = album_shadow_fixture_db("v2");
    // 本地专辑名不可用（杂项目录）⇒ 源专辑名才值得采用；
    // 本地艺术家与源发行艺术家不同 ⇒ 逐曲候选与对齐结论会打架。
    conn.execute("UPDATE tag SET album = '未分类', artist = '本地歌手'", [])
        .unwrap();
    let ids = vec![1i64, 2, 3, 4];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                .collect()
        },
        per_track_artist_outcome,
    );
    for (i, id) in ids.iter().enumerate() {
        let props = items[i]["proposals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if *id == 4 {
            // 平铺库（无专辑结构）：任何档位都不得按对齐给出结论。
            assert!(
                props.iter().all(|p| p["field"] != "album"),
                "平铺库不得按对齐给出 album 建议：{:?}",
                items[i]
            );
            assert_eq!(
                props
                    .iter()
                    .find(|p| p["field"] == "artist")
                    .and_then(|p| p["to"].as_str()),
                Some("逐曲歌手"),
                "平铺库没有对齐结论，逐曲候选必须原样保留：{:?}",
                items[i]
            );
            continue;
        }
        let artist = props
            .iter()
            .find(|p| p["field"] == "artist")
            .unwrap_or_else(|| panic!("第 {id} 首必须得到 artist 建议：{:?}", items[i]));
        assert_eq!(
            artist["to"], "陆云舟",
            "artist 必须取对齐位置的源字段（第 {id} 首）：{:?}",
            items[i]
        );
        let album = props
            .iter()
            .find(|p| p["field"] == "album")
            .unwrap_or_else(|| panic!("第 {id} 首必须得到 album 建议：{:?}", items[i]));
        assert_eq!(
            album["to"], "晨雾岭",
            "album 必须取对齐位置的源字段（第 {id} 首）：{:?}",
            items[i]
        );
    }
}

/// #812：`legacy` 档下**不得**出现对齐口径的 `artist` / `album` 建议 ——
/// 逐曲候选照旧占着 `artist`，专辑名也不按对齐结论给。
///
/// 变异（把 `takeover` 对所有档位都打开）下 `artist` 变成 "陆云舟"、
/// 多出 `album` 建议：本用例红。
#[test]
fn batch_legacy_does_not_take_over_artist_and_album_from_album_alignment() {
    let conn = album_shadow_fixture_db("legacy");
    conn.execute("UPDATE tag SET album = '未分类', artist = '本地歌手'", [])
        .unwrap();
    let ids = vec![1i64, 2, 3];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                .collect()
        },
        per_track_artist_outcome,
    );
    for (i, id) in ids.iter().enumerate() {
        let props = items[i]["proposals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let artist = props
            .iter()
            .find(|p| p["field"] == "artist")
            .unwrap_or_else(|| panic!("第 {id} 首必须保留逐曲的 artist 建议：{:?}", items[i]));
        assert_eq!(
            artist["to"], "逐曲歌手",
            "legacy 档不得用对齐结论接管逐曲候选（第 {id} 首）：{:?}",
            items[i]
        );
        assert!(
            props.iter().all(|p| p["field"] != "album"),
            "legacy 档不得按对齐给出 album 建议（第 {id} 首）：{:?}",
            items[i]
        );
    }
}

/// 逐曲路径给出的**错**艺术家建议：用来钉住 #812 的「接管」语义
/// （`v2` 档由对齐结论接管它，`legacy` 档保留它）。
fn per_track_artist_outcome(
    _conn: &rusqlite::Connection,
    _id: i64,
    _min: f64,
) -> Result<ProposeOutcome, String> {
    let mut out = ok_outcome(0.9);
    out.proposals.push(musicbrainz::Proposal {
        script_only: false,
        field: "artist".to_string(),
        from: Some("本地歌手".to_string()),
        to: "逐曲歌手".to_string(),
        source: "qq".to_string(),
        alternatives: Vec::new(),
    });
    Ok(out)
}

/// #810（验证回合阻塞项）：`v2` 档下**没配上**的曲目不得产生曲序结论，也不得退回
/// 旧的「标题唯一命中」口径 —— 否则它会与已配上的那首撞同一个序号（用户确认后
/// 写盘就是重复序号）。
///
/// 变异（`AlbumAlignment::On(None)` 退回 `track_no_proposal`）下第 3 首会拿到
/// `3→1`：本用例红。
#[test]
fn batch_v2_does_not_guess_track_no_for_unmatched_tracks() {
    let conn = album_shadow_fixture_db("v2");
    // 第 1、3 首同名「曲1」，源曲目表只有两首 ⇒ 第 3 首对不上。
    conn.execute("UPDATE tag SET title = '曲1' WHERE track_no IN (1, 3)", [])
        .unwrap();
    conn.execute("UPDATE tag SET title = '曲2' WHERE track_no = 2", [])
        .unwrap();
    let ids = vec![1i64, 2, 3];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲1", "曲2"]))
                .collect()
        },
        |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
    );
    let props = items[2]["proposals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        props.iter().all(|p| p["field"] != "track_no"),
        "没配上的曲目不得猜曲序：{:?}",
        items[2]
    );
    assert!(
        props.iter().all(|p| p["field"] != "title"),
        "没配上的曲目不得猜曲名：{:?}",
        items[2]
    );
}

/// #810（第 2 轮验证 R4）：`v2` 档下**这组根本没比对过**（批次里只选中 1 首 /
/// 平铺库）时必须退回旧的逐曲口径 —— v2 用户不该比 legacy 少拿建议。
///
/// 变异（把「没参与对齐」也当「对齐了但没配上」处理、什么都不产生）下本用例红。
#[test]
fn batch_v2_falls_back_to_legacy_for_single_track_selection() {
    let conn = album_shadow_fixture_db("v2");
    // 只选 1 首 ⇒ 组不满足「≥2 首 + 有轨号」的专辑结构，对齐无从谈起。
    let ids = vec![1i64];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                .collect()
        },
        |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
    );
    let props = items[0]["proposals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let track_no = props
        .iter()
        .find(|p| p["field"] == "track_no")
        .unwrap_or_else(|| panic!("单首批次仍须按旧口径给曲序：{:?}", items[0]));
    assert_eq!(track_no["to"], "3", "「曲1」在源里排第 3：{track_no}");
}

/// 本地曲名带后缀（`曲1 (Live)`）时，逐曲路径「唯一命中」对不上，专辑级对齐
/// 仍能按轨号/专辑配对，并给出规范曲名。
///
/// 变异（`conclusions` 不送到 `album_proposals_from_sources`）下本用例红。
#[test]
fn batch_v2_recovers_title_variant_from_alignment() {
    let conn = album_shadow_fixture_db("v2");
    conn.execute("UPDATE tag SET title = '曲' || track_no || ' (Live)'", [])
        .unwrap();
    let ids = vec![1i64, 2, 3];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲1", "曲2", "曲3"]))
                .collect()
        },
        |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
    );
    let props = items[0]["proposals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let title = props
        .iter()
        .find(|p| p["field"] == "title")
        .unwrap_or_else(|| panic!("第 1 首必须得到规范曲名：{:?}", items[0]));
    assert_eq!(title["to"], "曲1", "后缀不该留在 v2 结论里：{title}");
}

/// #810：对齐结论 → 建议的翻译规则：**变了才给**（不产生噪音）。
///
/// 变异（track_no 分支恒不产出，或相同值也产出）下本用例红。
#[test]
fn alignment_proposals_only_when_values_differ() {
    let shifted = album_shadow::Alignment {
        source_track_no: 3,
        source_disc_no: None,
        source_title: "曲1".into(),
        source_artist: None,
        source_album: None,
    };
    let props = alignment_proposals(&shifted, Some("Track01"), Some(1), None, None, None);
    let title = props
        .iter()
        .find(|p| p.field == "title")
        .unwrap_or_else(|| panic!("曲名变了必须给建议：{props:?}"));
    assert_eq!(title.to, "曲1");
    assert_eq!(
        title.from.as_deref(),
        Some("Track01"),
        "提案必须带上改前的值，复核界面才显示得出来"
    );
    let track_no = props
        .iter()
        .find(|p| p.field == "track_no")
        .unwrap_or_else(|| panic!("曲序变了必须给建议：{props:?}"));
    assert_eq!(track_no.to, "3");
    assert_eq!(
        track_no.from.as_deref(),
        Some("1"),
        "曲序提案同样要带改前的值"
    );

    let same = album_shadow::Alignment {
        source_track_no: 1,
        source_disc_no: None,
        source_title: "曲1".into(),
        source_artist: None,
        source_album: None,
    };
    assert!(
        alignment_proposals(&same, Some("曲1"), Some(1), None, None, None).is_empty(),
        "值与本地相同时不产生建议"
    );
}

/// 多碟：对齐结论里的源碟号也要翻译成 `disc_no` 建议（变了才给）。
#[test]
fn alignment_proposals_emit_disc_no_only_when_it_differs() {
    let aligned = album_shadow::Alignment {
        source_track_no: 1,
        source_disc_no: Some(2),
        source_title: "曲1".into(),
        source_artist: None,
        source_album: None,
    };
    let props = alignment_proposals(&aligned, Some("曲1"), Some(1), Some(1), None, None);
    let disc = props
        .iter()
        .find(|p| p.field == "disc_no")
        .unwrap_or_else(|| panic!("碟号变了必须给建议：{props:?}"));
    assert_eq!(disc.to, "2");
    assert_eq!(disc.from.as_deref(), Some("1"));
    assert!(
        alignment_proposals(&aligned, Some("曲1"), Some(1), Some(2), None, None)
            .iter()
            .all(|p| p.field != "disc_no"),
        "碟号相同时不产生建议"
    );
}

/// #812：艺术家 / 专辑名的翻译规则 —— **变了才给**（与曲名同一口径）。
///
/// 变异（艺术家分支恒不产出，或相同值也产出）下本用例红。
#[test]
fn alignment_proposals_give_artist_and_album_only_when_values_differ() {
    let aligned = album_shadow::Alignment {
        source_track_no: 1,
        source_disc_no: None,
        source_title: "曲1".into(),
        source_artist: Some("陆云舟".into()),
        source_album: Some("晨雾岭".into()),
    };
    let props = alignment_proposals(
        &aligned,
        Some("曲1"),
        Some(1),
        None,
        Some("本地歌手"),
        Some("未分类"),
    );
    let artist = props
        .iter()
        .find(|p| p.field == "artist")
        .unwrap_or_else(|| panic!("艺术家变了必须给建议：{props:?}"));
    assert_eq!(artist.to, "陆云舟");
    assert_eq!(artist.from.as_deref(), Some("本地歌手"));
    let album = props
        .iter()
        .find(|p| p.field == "album")
        .unwrap_or_else(|| panic!("专辑名变了必须给建议：{props:?}"));
    assert_eq!(album.to, "晨雾岭");
    assert_eq!(album.from.as_deref(), Some("未分类"));

    // 值与本地相同 ⇒ 不产生建议（与曲名同一口径）。
    let same = alignment_proposals(
        &aligned,
        Some("曲1"),
        Some(1),
        None,
        Some("陆云舟"),
        Some("晨雾岭"),
    );
    assert!(same.is_empty(), "值与本地相同时不产生建议：{same:?}");
}

/// #812：本地专辑名可用时**不**按对齐结论改专辑名 ——
/// 现场/合辑/自建整理目录的目录名就是权威（`album_needs_source` 这条规矩）。
///
/// 变异（去掉 `album_needs_source` 这道闸）下本用例红。
#[test]
fn alignment_proposals_keep_local_album_when_it_is_usable() {
    let aligned = album_shadow::Alignment {
        source_track_no: 1,
        source_disc_no: None,
        source_title: "曲1".into(),
        source_artist: None,
        source_album: Some("四季新作".into()),
    };
    let props = alignment_proposals(
        &aligned,
        Some("曲1"),
        Some(1),
        None,
        None,
        Some("远航演唱会"),
    );
    assert!(
        props.iter().all(|p| p.field != "album"),
        "本地专辑名可用时不得按对齐改专辑名：{props:?}"
    );
}

/// #812：不给「信息变少」的建议 —— `陆云舟 许知夏` → `陆云舟` 会抹掉合作者。
///
/// 变异（去掉 `loses_artist_info` 这道闸）下本用例红。
#[test]
fn alignment_proposals_do_not_lose_artist_info() {
    let aligned = album_shadow::Alignment {
        source_track_no: 1,
        source_disc_no: None,
        source_title: "曲1".into(),
        source_artist: Some("陆云舟".into()),
        source_album: None,
    };
    let props = alignment_proposals(
        &aligned,
        Some("曲1"),
        Some(1),
        None,
        Some("陆云舟 许知夏"),
        None,
    );
    assert!(
        props.iter().all(|p| p.field != "artist"),
        "信息变少不得作为建议：{props:?}"
    );
}

/// `legacy`（默认档）**不跑**专辑级对齐：新识别规则不上线（#15 AC1 / #1 §13）。
///
/// 影子只在 `shadow` 档跑；默认档下批量响应里不得出现 `album_shadow` 键。
/// 结论（逐曲独立识别）在两档下完全一样——这里只断言影子缺席。
#[test]
fn batch_skips_album_shadow_in_legacy_mode() {
    let conn = album_shadow_fixture_db("legacy");
    let ids = vec![1i64, 2, 3, 4];
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_c, ok| {
            ok.iter()
                .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                .collect()
        },
        |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
    );
    assert!(
        items.iter().all(|v| v.get("album_shadow").is_none()),
        "legacy 档不得产出影子报告（新识别规则不上线）：{items:?}"
    );
}

/// #802 / #15 AC2：`shadow` 档的批量**响应体**带跨组汇总（组数 / 总改变条数 /
/// 总未匹配），且同组多首只算一次；`legacy` 档响应体形状**完全不变**。
///
/// 变异（把 `summarize_payloads` 的去重删掉、改成逐首相加）下 `changed=9`：本用例红。
#[test]
fn batch_response_body_only_adds_shadow_summary_in_shadow_mode() {
    let ids = vec![1i64, 2, 3, 4];
    let run = |mode: &str| {
        let conn = album_shadow_fixture_db(mode);
        let items = batch_propose_with(
            &conn,
            &ids,
            0.85,
            |_c, ok| {
                ok.iter()
                    .map(|_| discogs_with_titles(&["曲2", "曲3", "曲1"]))
                    .collect()
            },
            |conn, id, min| propose_one_core(conn, id, min, false).map_err(|e| e.to_string()),
        );
        batch_response_body(items, 10)
    };

    let shadow = run("shadow");
    let summary = &shadow["album_shadow"];
    assert_eq!(summary["groups"], 1, "同一张专辑 3 首只算一组：{shadow}");
    assert_eq!(summary["tracks"], 3);
    assert_eq!(
        summary["changed"], 3,
        "同组的 changed 不得被乘 3：{summary}"
    );
    assert_eq!(summary["unmatched"], 0);
    assert_eq!(shadow["limit"], 10, "既有字段必须原样保留：{shadow}");
    assert_eq!(
        shadow["items"].as_array().map(Vec::len),
        Some(4),
        "items 必须原样保留：{shadow}"
    );

    let legacy = run("legacy");
    assert!(
        legacy.get("album_shadow").is_none(),
        "legacy 档不得出现汇总键（响应体形状不变）：{legacy}"
    );
    assert_eq!(legacy["items"].as_array().map(Vec::len), Some(4));
}

/// 未设置过 `recognize.mode` 的库也按 `legacy` 走（默认档是代码默认值）。
#[test]
fn recognize_mode_defaults_to_legacy_without_any_stored_value() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    assert_eq!(config::recognize_mode(&conn), "legacy");
}

/// 存了非法值也回落 `legacy`（读侧兜底，写侧另有 400 校验）。
#[test]
fn recognize_mode_falls_back_to_legacy_on_invalid_stored_value() {
    let conn = mt_db::open_migrated(":memory:").expect("内存库应可迁移");
    config::save(&conn, "recognize.mode", Some("v3")).unwrap();
    assert_eq!(config::recognize_mode(&conn), "legacy");
}
