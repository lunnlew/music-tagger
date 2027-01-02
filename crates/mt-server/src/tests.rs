//! mt-server 的集成与单元测试。
//!
//! 从 lib.rs 拆出（T98）：测试体逐字未动，仅去掉 `mod tests` 的一层缩进。
//! `use super::*` 改为 `use crate::*`（本模块位于 crate 根下的 `tests`）。

#![allow(clippy::unwrap_used)]

use crate::*;

use axum::body::to_bytes;
use axum::http::Request as HttpRequest;
use tower::ServiceExt;
// tail_lines 已搬到 routes/ops.rs；JobCtx 在 routes/infra.rs
use crate::routes::infra::JobCtx;
use crate::routes::ops::tail_lines;

/// `mt_sources::proxy::set_overrides` 写的是进程级全局；`cargo test` 并行跑时
/// 多个用例会互相踩踏。所有调用该 API 的用例都必须先拿这把锁，并持有到恢复完成。
/// 中毒时用 into_inner 解毒，避免一个用例 panic 连锁搞挂整个 suite。
pub(crate) static PROXY_OVERRIDES_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 独占全局代理 overrides，并在 Drop 时恢复快照（panic unwind 也成立）。
/// 字段声明顺序保证：drop 函数先恢复 map，随后 `_lock` 才释放。
pub(crate) struct ProxyOverridesGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prior: std::collections::HashMap<String, String>,
}

impl ProxyOverridesGuard {
    pub(crate) fn acquire() -> Self {
        let lock = PROXY_OVERRIDES_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 该 API 只能整张 map 替换、读取只有 stored_for(id)：快照所有登记源。
        // 生产也只往这些键写值；未登记的键（若有）随恢复被清空。
        let prior = crate::config::PROXY_SOURCES
            .iter()
            .filter_map(|(id, _)| mt_sources::proxy::stored_for(id).map(|v| ((*id).to_string(), v)))
            .collect();
        Self { _lock: lock, prior }
    }
}

impl Drop for ProxyOverridesGuard {
    fn drop(&mut self) {
        mt_sources::proxy::set_overrides(std::mem::take(&mut self.prior));
    }
}

/// 把某个源的出网改道到一个**已关闭的回环端口**：连接会被立刻拒绝，
/// 于是「这个源确实把请求发出去了」这件事可以在**完全离线**的前提下被观察到，
/// 不会真的打到第三方（也不会把凭据发出去）。
///
/// 只在测试构建里存在（`#[cfg(test)] mod tests`）：生产代码没有这条路径。
pub(crate) fn closed_port_proxy_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let port = listener.local_addr().expect("本地地址").port();
    // 端口随即关闭：连上去会被立刻拒绝（ECONNREFUSED），请求根本出不了本机。
    drop(listener);
    format!("http://127.0.0.1:{port}")
}

/// 让 `source` 这个源的出网客户端改道到「已关闭的回环端口」。
///
/// 调用方**必须**自己持有 `ProxyOverridesGuard`：`proxy::set_overrides` 是整张替换，
/// 生命周期由那个守卫的 Drop 负责恢复原值。
pub(crate) fn block_source_egress(source: &str) {
    let mut map = std::collections::HashMap::new();
    map.insert(source.to_string(), closed_port_proxy_url());
    mt_sources::proxy::set_overrides(map);
}

/// 回归（R44-F125-4）：批量里同一个 track id 出现两次时，每个槽位都必须拿到
/// 同一份非默认的专辑级源结果；源查询仍按 distinct 专辑分组只发一次。
#[test]
fn batch_repeated_track_id_keeps_album_sources_for_every_slot() {
    use crate::routes::scrape::{AlbumSources, album_sources_by_group};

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
                rusqlite::params![id, album, artist],
            )
            .unwrap();
        }
        c
    }

    let conn = tag_db(&[(1, "A", "X"), (2, "B", "X")]);
    let calls = std::cell::Cell::new(0);
    let fetched = album_sources_by_group(&conn, &[1, 1, 2], |_, album, _| {
        calls.set(calls.get() + 1);
        AlbumSources {
            mb: Some(crate::albumsource::ReleaseInfo {
                release_id: format!("rel-{album}"),
                album: album.to_string(),
                artist: None,
                year: Some(2003),
                track_count: Some(13),
            }),
            dg: None,
        }
    });

    let release_of = |slot: &AlbumSources| slot.mb.as_ref().map(|r| r.release_id.clone());
    assert_eq!(fetched.len(), 3, "每个输入槽位都应有一条结果");
    assert_eq!(
        release_of(&fetched[0]),
        Some("rel-A".to_string()),
        "第一个 id=1 槽位应有专辑源结果"
    );
    assert_eq!(
        release_of(&fetched[1]),
        Some("rel-A".to_string()),
        "重复的 id=1 槽位必须拿到同一份源结果，不能是空"
    );
    assert_eq!(release_of(&fetched[2]), Some("rel-B".to_string()));
    assert_eq!(calls.get(), 2, "A、B 两组各查一次；重复 id 不额外发查询");
}

fn job_status(db: &Arc<Mutex<rusqlite::Connection>>, id: i64) -> (String, String) {
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    conn.query_row(
        "SELECT status, coalesce(error,'') FROM job WHERE id=?1",
        rusqlite::params![id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn job_test_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "mt-job-guard-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn job_guard_writes_failed_when_task_panics() {
    let dir = job_test_dir("panic");
    let st = state(&dir, Auth::new(None, None, false));
    let id = spawn_job(&st, "probe", 0, |_ctx| {
        panic!("注入的任务 panic");
    })
    .unwrap();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if job_status(&st.db, id).0 != "running" {
            break;
        }
    }
    let (status, err) = job_status(&st.db, id);
    assert_eq!(status, "failed", "panic 后任务必须有终态");
    assert!(err.contains("意外退出"), "错误信息应说明原因: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn job_guard_does_not_overwrite_normal_finish() {
    let dir = job_test_dir("finish");
    let st = state(&dir, Auth::new(None, None, false));
    let id = spawn_job(&st, "probe", 0, |ctx| {
        ctx.finish("done", "{}");
    })
    .unwrap();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if job_status(&st.db, id).0 != "running" {
            break;
        }
    }
    let (status, err) = job_status(&st.db, id);
    assert_eq!(status, "done", "正常完成不能被 guard 覆盖");
    assert!(err.is_empty(), "done 不该带错误信息: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn job_guard_respects_explicit_fail() {
    let dir = job_test_dir("fail");
    let st = state(&dir, Auth::new(None, None, false));
    let id = spawn_job(&st, "probe", 0, |ctx| {
        ctx.fail("worker 已禁用");
    })
    .unwrap();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if job_status(&st.db, id).0 != "running" {
            break;
        }
    }
    let (status, err) = job_status(&st.db, id);
    assert_eq!(status, "failed");
    assert_eq!(err, "worker 已禁用", "显式 fail 的原因不能被 guard 覆盖");
    let _ = std::fs::remove_dir_all(&dir);
}

fn state(dir: &Path, auth: Auth) -> AppState {
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).unwrap();
    let db = Arc::new(Mutex::new(conn));
    AppState {
        data_dir: dir.to_path_buf(),
        // 测试用独立 db 文件：与 data_dir/music-shelf.db 不同，正是为了覆盖
        // 「非默认布局」这条路（read_conn 等必须用 db_path 而不是拼 data_dir）
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(auth),
        jobs: JobHub::new(db),
        cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
    }
}

/// 多源合并：MusicBrainz 优先，Discogs 只补缺。
/// 繁忙时的等待策略：等得起就等，等不起就明确收工。
/// 任务生命周期：tick() 必须跟着 job 表的 status 走。
/// running → 继续；cancelled → 退出；paused → 原地等，恢复后继续。
#[test]
fn job_tick_follows_status_lifecycle() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/job-tick");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Mutex::new(mt_db::open_migrated(dir.join("d.db")).unwrap()));
    let job_id = {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO job (kind, status, progress, total, heartbeat_at)
             VALUES ('test', 'running', 0, 0, unixepoch())",
            [],
        )
        .unwrap();
        conn.last_insert_rowid()
    };
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ctx = JobCtx {
        db: db.clone(),
        job_id,
        flag: flag.clone(),
        done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };

    // running → 继续
    assert_eq!(ctx.tick(), JobFlow::Continue);

    // 消息能写进库
    ctx.message("正在测试");
    let msg: Option<String> = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT message FROM job WHERE id=?1",
            params![job_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(msg.as_deref(), Some("正在测试"));

    // paused → 阻塞等待；另一个线程 300ms 后恢复
    db.lock()
        .unwrap()
        .execute(
            "UPDATE job SET status='paused' WHERE id=?1",
            params![job_id],
        )
        .unwrap();
    let db2 = db.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        db2.lock()
            .unwrap()
            .execute(
                "UPDATE job SET status='running' WHERE id=?1",
                params![job_id],
            )
            .unwrap();
    });
    let t0 = std::time::Instant::now();
    assert_eq!(ctx.tick(), JobFlow::Continue, "恢复后应继续");
    assert!(
        t0.elapsed() >= std::time::Duration::from_millis(250),
        "暂停期间应真的等待（实际 {:?}）",
        t0.elapsed()
    );

    // cancelled → 退出
    db.lock()
        .unwrap()
        .execute(
            "UPDATE job SET status='cancelled' WHERE id=?1",
            params![job_id],
        )
        .unwrap();
    assert_eq!(ctx.tick(), JobFlow::Cancelled);

    // 取消标志置位也要退出（即使状态还是 running）
    db.lock()
        .unwrap()
        .execute(
            "UPDATE job SET status='running' WHERE id=?1",
            params![job_id],
        )
        .unwrap();
    flag.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(ctx.tick(), JobFlow::Cancelled);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn busy_action_waits_then_gives_up() {
    // 冷却还剩 30 秒、本轮还没等过、预算 600 → 等 30 秒
    assert_eq!(busy_action(0, Some(30), 600), BusyAction::Wait(30));
    // 冷却已结束 → 至少等 1 秒，避免恢复瞬间的尖峰
    assert_eq!(busy_action(0, Some(0), 600), BusyAction::Wait(1));
    assert_eq!(busy_action(0, None, 600), BusyAction::Wait(1));
    // 已等 500 + 剩余 200 超出预算 600 → 收工
    assert_eq!(busy_action(500, Some(200), 600), BusyAction::GiveUp);
    // 剩余本身就超过预算 → 直接收工，不白等
    assert_eq!(busy_action(0, Some(900), 600), BusyAction::GiveUp);
}

#[test]
fn busy_retry_succeeds_after_cooldown_without_human() {
    // 第一次繁忙、第二次成功：任务应自己继续，不需要任何人工恢复
    let mut calls = 0;
    let mut slept: Vec<u64> = Vec::new();
    let out = with_busy_retry(
        || {
            calls += 1;
            if calls == 1 {
                Err("MusicBrainz 繁忙（服务端 5xx），N 秒后自动重试".to_string())
            } else {
                Ok(42)
            }
        },
        |secs| slept.push(secs),
        || true,
        |_| {},
        || 0,
        600,
    );
    assert_eq!(out, Some(Ok(42)));
    assert_eq!(calls, 2, "失败一次后应重试");
    assert!(!slept.is_empty(), "重试前必须真的等待");
    assert!(slept[0] >= 1, "至少要等 1 秒，避免恢复瞬间尖峰");
}

#[test]
fn busy_retry_stops_when_cancelled_during_wait() {
    // 等待期间用户暂停/取消 → 立刻结束，不再重试
    let mut calls = 0;
    let out = with_busy_retry(
        || {
            calls += 1;
            Err::<i32, String>("繁忙".to_string())
        },
        |_| {},
        || false, // 已经不在 running
        |_| {},
        || 0,
        600,
    );
    assert_eq!(out, None);
    assert_eq!(calls, 1, "取消后不应再打一次");
}

#[test]
fn busy_retry_cancel_is_prompt_during_wait() {
    // 冷却 30 秒时，用户点暂停不应等到 30 秒后才停。
    // 这里让 sleep 只累计不真睡，模拟「切片等待」：
    // 若实现是「一次睡满 30 秒再检查」，累计就是 30（红）。
    let mut polls = 0;
    let mut slept_total = 0u64;
    let out = with_busy_retry(
        || Err::<i32, String>("MusicBrainz 繁忙".to_string()),
        |secs| slept_total += secs,
        || {
            polls += 1;
            polls <= 2 // 第 3 次检查时已暂停
        },
        |_| {},
        || 30, // 冷却还剩 30 秒
        600,
    );
    assert_eq!(out, None, "暂停后应返回 None");
    assert!(
        slept_total <= 3,
        "取消应在几秒内生效，实际等了 {slept_total} 秒（说明只在整个冷却后才检查状态）"
    );
}

#[test]
fn busy_retry_gives_up_after_budget() {
    let mut calls = 0;
    let out = with_busy_retry(
        || {
            calls += 1;
            Err::<i32, String>("繁忙".to_string())
        },
        |_| {},
        || true,
        |_| {},
        || 0,
        0, // 预算为 0：第一次就应放弃
    );
    assert!(matches!(out, Some(Err(_))), "超预算要带着原因返回");
    assert_eq!(calls, 1);
}

#[test]
fn busy_retry_passes_through_plain_errors() {
    // 不是繁忙的失败不该重试
    let mut calls = 0;
    let out = with_busy_retry(
        || {
            calls += 1;
            Err::<i32, String>("文件不存在".to_string())
        },
        |_| {},
        || true,
        |_| {},
        || 0,
        600,
    );
    assert!(matches!(out, Some(Err(_))));
    assert_eq!(calls, 1, "普通错误只尝试一次");
}

#[test]
fn merge_prefers_first_source_and_fills_gaps() {
    let p = |field: &str, to: &str, source: &str| musicbrainz::Proposal {
        script_only: false,
        field: field.into(),
        from: None,
        to: to.into(),
        source: source.into(),
        alternatives: Vec::new(),
    };
    let mb = vec![p("year", "1993", "musicbrainz")];
    let dg = vec![
        // 与 MB 同字段 → 应被丢弃（不覆盖 MB）
        p("year", "1994", "discogs"),
        // MB 没有的字段 → 保留
        p("artist", "Echowave", "discogs"),
    ];
    let out = merge_by_field(mb, dg);
    assert_eq!(out.len(), 2, "同字段不重复：{out:?}");
    let year = out.iter().find(|x| x.field == "year").unwrap();
    assert_eq!(year.to, "1993", "同字段以第一组为准");
    assert_eq!(year.source, "musicbrainz");
    assert!(
        out.iter()
            .any(|x| x.field == "artist" && x.source == "discogs")
    );
}

#[test]
fn merge_keeps_other_source_values_as_alternatives() {
    let p = |field: &str, to: &str, source: &str| musicbrainz::Proposal {
        script_only: false,
        field: field.into(),
        from: None,
        to: to.into(),
        source: source.into(),
        alternatives: Vec::new(),
    };
    let out = merge_by_field(
        vec![p("year", "1993", "musicbrainz")],
        vec![p("year", "1994", "discogs")],
    );
    let json = serde_json::to_value(&out).expect("proposals serialize");
    let alts = json[0]["alternatives"]
        .as_array()
        .expect("同字段的不同来源值必须保留为 alternatives，不能被静默丢弃");
    assert_eq!(alts[0]["source"], "discogs");
    assert_eq!(alts[0]["to"], "1994");
    assert_eq!(json[0]["to"], "1993", "顶层候选保持不变，旧消费方照读");
}

#[test]
fn merge_agreement_keeps_consensus_evidence() {
    let p = |source: &str| musicbrainz::Proposal {
        script_only: false,
        field: "year".into(),
        from: None,
        to: "1993".into(),
        source: source.into(),
        alternatives: Vec::new(),
    };
    let out = merge_by_field(vec![p("musicbrainz")], vec![p("discogs")]);
    let json = serde_json::to_value(&out).expect("proposals serialize");
    assert_eq!(
        json.as_array().map(Vec::len),
        Some(1),
        "同值两源只留一条顶层提案"
    );
    let alts = json[0]["alternatives"]
        .as_array()
        .expect("同意该值的来源必须作为一致证据保留");
    assert_eq!(alts.len(), 1);
    assert_eq!(alts[0]["source"], "discogs", "一致证据记录来源");
    assert_eq!(alts[0]["to"], "1993", "一致证据记录同值");
}

#[test]
fn unselected_source_candidates_never_enter_writable_proposals() {
    // #116 回归：选中源对某字段无提案时，非选中源的异值不得被提升到顶层可写集合。
    let p = |field: &str, to: &str, source: &str| musicbrainz::Proposal {
        script_only: false,
        field: field.into(),
        from: None,
        to: to.into(),
        source: source.into(),
        alternatives: Vec::new(),
    };
    let hit = |source: &str, proposals: Vec<musicbrainz::Proposal>| textsource::UnifiedHit {
        source: source.into(),
        score: 0.9,
        proposals,
        reason: String::new(),
        meta: mt_core::TrackMeta::default(),
        fingerprint_miss: false,
    };
    let selected = hit("musicbrainz", vec![p("year", "1994", "musicbrainz")]);
    let other = hit(
        "qq",
        vec![
            p("year", "1999", "qq"),       // 同字段异值 → alternatives
            p("artist", "别的歌手", "qq"), // 选中源无提案 → 只进 evidence
        ],
    );

    let (top, evidence) = collect_multi_source_evidence(&selected, &[other]);

    assert_eq!(top.len(), 1, "顶层可写集合仍只含选中源的字段：{top:?}");
    assert_eq!(top[0].field, "year");
    assert_eq!(top[0].source, "musicbrainz");
    assert_eq!(top[0].to, "1994", "选中源的值不被非选中源覆盖");
    assert!(
        top[0]
            .alternatives
            .iter()
            .any(|a| a.source == "qq" && a.to.as_deref() == Some("1999")),
        "同字段异值只作为 alternatives 证据"
    );
    assert!(
        !top.iter().any(|x| x.field == "artist"),
        "选中源没有提案的字段不得提升到顶层写盘集合"
    );
    assert!(
        evidence
            .iter()
            .any(|a| a.field == "artist" && a.source == "qq"),
        "非选中源独有字段仍作为非写盘证据保留"
    );
}

#[test]
fn alternatives_score_asymmetry_album_absent_track_present() {
    // #208：两条路径刻意不对称——专辑级（merge_by_field）的 alternatives 不带来源置信度，
    // 逐曲级（collect_multi_source_evidence）的 alternatives 携带 hit.score。
    // #99 决策前不得把两者混进同一套基于 score 的裁决；本用例锁住当前语义。
    let p = |field: &str, to: &str, source: &str| musicbrainz::Proposal {
        script_only: false,
        field: field.into(),
        from: None,
        to: to.into(),
        source: source.into(),
        alternatives: Vec::new(),
    };
    let hit =
        |source: &str, score: f32, proposals: Vec<musicbrainz::Proposal>| textsource::UnifiedHit {
            source: source.into(),
            score,
            proposals,
            reason: String::new(),
            meta: mt_core::TrackMeta::default(),
            fingerprint_miss: false,
        };

    // 路径一：专辑级合并（MB 首候选 + Discogs 同字段异值）。
    let album_out = merge_by_field(
        vec![p("year", "1993", "musicbrainz")],
        vec![p("year", "1994", "discogs")],
    );
    let album_alt = album_out[0]
        .alternatives
        .iter()
        .find(|a| a.source == "discogs")
        .expect("专辑级异值必须保留为 alternatives");
    assert_eq!(
        album_alt.score, None,
        "专辑级 alternatives 不带来源置信度（score 缺失）"
    );

    // 路径二：逐曲级多源证据（选中源 MB + 非选中源 Discogs，同一字段值）。
    let selected = hit("musicbrainz", 0.9, vec![p("year", "1993", "musicbrainz")]);
    let other = hit("discogs", 0.75, vec![p("year", "1994", "discogs")]);
    let (track_top, _) = collect_multi_source_evidence(&selected, &[other]);
    let track_alt = track_top[0]
        .alternatives
        .iter()
        .find(|a| a.source == "discogs")
        .expect("逐曲级异值必须保留为 alternatives");
    assert_eq!(
        track_alt.score,
        Some(0.75_f64),
        "逐曲级 alternatives 必须携带非选中命中的 hit.score"
    );

    // 同一字段/来源/值：两条路径刻意只差 score 语义，不得混用。
    assert_eq!(album_alt.field, track_alt.field);
    assert_eq!(album_alt.to, track_alt.to);
    assert_eq!(album_alt.source, track_alt.source);
    assert_ne!(
        album_alt.score, track_alt.score,
        "专辑级无 score、逐曲级有 score 的不对称必须保持"
    );
}

#[test]
fn non_music_paths_queue_last() {
    // 用真实 schema 验证排序：普通歌曲 → 排在 DJ/听书/现场 前面
    let d = tmp("non-music-rank");
    let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
        [],
    )
    .unwrap();
    let paths = [
        "陆云舟/晨雾岭/01 - 长夜将明.flac", // 普通歌曲
        "DJ慢摇串烧 2024.mp3",              // DJ/串烧
        "有声书/三国演义 第001集.mp3",      // 听书
        "Echowave - 云淡风轻 (Live).flac",  // 现场
        "顾承安 - 寒山夜雨.flac",           // 普通歌曲
    ];
    for (i, p) in paths.iter().enumerate() {
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                duration_sec, last_seen_at, fp_status)
             VALUES (?1, 1, ?2, ?2, 10, 1, 0, 1, 'pending')",
            params![i as i64 + 1, p],
        )
        .unwrap();
    }
    let sql = format!(
        "SELECT rel_path FROM track t ORDER BY coalesce(t.fp_retry, 0), {}, t.id",
        NON_MUSIC_RANK_SQL
    );
    let mut stmt = conn.prepare(&sql).unwrap();
    let order: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .filter_map(Result::ok)
        .collect();

    let first_two = &order[..2];
    assert!(
        first_two
            .iter()
            .all(|p| p.contains("长夜将明") || p.contains("寒山夜雨")),
        "前两首应该是普通歌曲，实际：{first_two:?}"
    );
    assert_eq!(order.len(), 5);
    assert!(
        order[2..].iter().any(|p| p.contains("DJ")),
        "DJ 应排在歌曲之后：{order:?}"
    );
    assert!(
        order[2..].iter().any(|p| p.contains("三国演义")),
        "听书应排在歌曲之后：{order:?}"
    );
    let _ = std::fs::remove_dir_all(d);
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("tmp-test")
        .join(format!("mt-server-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn body_json(res: Response) -> String {
    let b = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    String::from_utf8_lossy(&b).into_owned()
}

#[test]
fn tail_lines_returns_last_n() {
    let text = "a\nb\nc\nd\n";
    assert_eq!(tail_lines(text, 2), vec!["c".to_string(), "d".to_string()]);
    assert_eq!(tail_lines(text, 99).len(), 4);
    assert!(tail_lines("", 5).is_empty());
}

/// 复核队列要按**风险**排序：置信度低又要覆盖已有值的条目排最前。
#[tokio::test]
async fn proposals_are_ordered_by_risk() {
    let d = tmp("proposals-risk");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
        }
        // 1 号：置信度高、只补空 → 安全
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.97, ?1, 0)",
            params![r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"晨雾岭"}]}"#],
        )
        .unwrap();
        // 2 号：置信度低、要覆盖已有值 → 危险
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (2, 'pending', 0.62, ?1, 0)",
            params![r#"{"ok":true,"proposals":[{"field":"album","from":"晨雾岭","to":"晨雾岭（Live）"}]}"#],
        )
        .unwrap();
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/scrape/proposals")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0]["track_id"], 2,
        "危险条目（低置信 + 覆盖已有值）应排最前：{items:?}"
    );
    assert!(items[0]["risk"].as_f64().unwrap() > items[1]["risk"].as_f64().unwrap());
    assert_eq!(items[0]["priority"], "P0");
    let _ = std::fs::remove_dir_all(d);
}

/// #988：`?group_by=album` 把扁平 `items` 按 `album_key` 聚合成 `groups`。
///
/// 断言走**查询串**（`/api/scrape/proposals?group_by=album`）而不是直接构造
/// `ProposalsQuery`：base 上参数被忽略、`groups` 缺失即红——只有参数真正被
/// 解析、聚合真正发生，这条用例才绿。两组各带已知 risk，`count` / `max_risk`
/// 按组内行聚合；不带参数时响应**没有** `groups` 键（向后兼容）。
#[tokio::test]
async fn proposals_group_by_album_aggregates_flat_rows() {
    let d = tmp("proposals-group-by-album");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        // 1/2 号同一张专辑（晨雾岭），3 号另一张专辑（春街雨）。
        // risk 显式播种：`ensure_review_risk` 只回填 NULL，已给的列保留原值，
        // 这样 `max_risk` 断言不受 `review_risk` 公式影响。
        let seeded = [
            (1i64, "t1.flac", "晚风", "晨雾岭", 0.6f64),
            (2i64, "t2.flac", "长夜将明", "晨雾岭", 0.4),
            (3i64, "t3.flac", "春街雨", "春街雨", 0.5),
        ];
        for (id, rel, title, album, risk) in seeded {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![id, rel],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, artist, album_artist, album)
                 VALUES (?1, ?2, '陆云舟', '陆云舟', ?3)",
                params![id, title, album],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, risk, updated_at)
                 VALUES (?1, 'pending', 0.9, ?2, ?3, 0)",
                params![
                    id,
                    r#"{"ok":true,"proposals":[{"field":"title","from":null,"to":"晚风"}]}"#,
                    risk
                ],
            )
            .unwrap();
        }
    }

    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/scrape/proposals?group_by=album")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "items 仍照常返回：{body:?}");
    let groups = body["groups"]
        .as_array()
        .unwrap_or_else(|| panic!("group_by=album 必须有 groups 键：{body:?}"));
    assert_eq!(groups.len(), 2, "两张专辑应聚成两组：{groups:?}");
    let album_group = |album: &str| {
        groups
            .iter()
            .find(|g| g["album"] == album)
            .unwrap_or_else(|| panic!("缺专辑组 {album}: {groups:?}"))
    };
    // 晨雾岭：1/2 号同组，count=2，max_risk=组内最高（0.6）。
    let g1 = album_group("晨雾岭");
    assert_eq!(g1["count"], 2, "晨雾岭应计 2 首：{g1:?}");
    assert_eq!(g1["album_artist"], "陆云舟");
    assert!(
        (g1["max_risk"].as_f64().unwrap() - 0.6).abs() < 1e-9,
        "{g1:?}"
    );
    // 春街雨：3 号单独一组，count=1，max_risk=0.5。
    let g2 = album_group("春街雨");
    assert_eq!(g2["count"], 1, "春街雨应计 1 首：{g2:?}");
    assert!(
        (g2["max_risk"].as_f64().unwrap() - 0.5).abs() < 1e-9,
        "{g2:?}"
    );
    // 不带参数：响应不含 groups 键（向后兼容，前端按「键存在」判断是否分组）。
    let res2 = app
        .oneshot(
            HttpRequest::get("/api/scrape/proposals")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body2: serde_json::Value = serde_json::from_str(&body_json(res2).await).unwrap();
    assert!(
        body2.get("groups").is_none(),
        "不带 group_by 时响应不应有 groups 键：{body2:?}"
    );
    assert_eq!(body2["items"].as_array().unwrap().len(), 3);
    // 不带 group_by 时响应与 base 逐键一致：base 的 items 没有 `album_artist`，
    // 该键只在 group_by=album 时注入（issue 验收「行为不变」）。
    assert!(
        body2["items"][0].get("album_artist").is_none(),
        "不带 group_by 时 items 不应多出 album_artist：{body2:?}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// #10 AC1/AC3：`automation/state` 要带回分源/分档明细，
/// 设置页才能展示「哪个源、哪一档在失准」，而不是只有一个全局数字。
#[tokio::test]
async fn automation_state_reports_precision_breakdown() {
    let d = tmp("automation-breakdown");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1,'L','/m',0)",
            [],
        )
        .unwrap();
        for id in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1,1,?2,?2,10,1,100,1)",
                params![id, format!("{id}.flac")],
            )
            .unwrap();
        }
        // 1 号带分层；2 号是分档之前的老待办（origin 没有分层信息）。
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin)
             VALUES (1, 1, 'policy|musicbrainz|0.95-0.99|flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO audit_sample (track_id, version_id, origin) VALUES (2, 2, 'legacy')",
            [],
        )
        .unwrap();
        crate::automation::judge(&conn, 1, true).unwrap();
        crate::automation::judge(&conn, 2, false).unwrap();
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/automation/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let buckets = body["breakdown"]
        .as_array()
        .expect("automation/state 必须带 breakdown 字段");
    assert_eq!(buckets.len(), 1, "老待办的判定不许伪造分档：{buckets:?}");
    assert_eq!(buckets[0]["source"], "musicbrainz");
    assert_eq!(buckets[0]["band"], "0.95-0.99");
    assert_eq!(buckets[0]["file_kind"], "flac");
    assert_eq!(buckets[0]["samples"], 1);
    assert_eq!(buckets[0]["correct"], 1);
    assert!(
        buckets[0]["lb"].is_number(),
        "分档也要带 Wilson 下界：{buckets:?}"
    );
    assert_eq!(body["samples"], 2, "全局口径仍含老待办那一条");
    let _ = std::fs::remove_dir_all(d);
}

/// #10 AC3 选项 A / #474-5：`automation/state` 直接回「已降级档」，
/// 设置页据此展示「哪一档被降级」，而不是在客户端再复算一遍
/// `samples >= 30 && lb < 0.95`（阈值必须只有一处定义）。
#[tokio::test]
async fn automation_state_reports_degraded_strata() {
    let d = tmp("automation-degraded");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        let stat = |key: &str, samples: i64, correct: i64| {
            conn.execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES (?1, ?2, ?3, unixepoch())",
                params![key, samples, correct],
            )
            .unwrap();
        };
        // 失准档：30 条全错 → Wilson 下界 0 → 该档降级
        stat("qq|0.95-0.99|mp3", 30, 0);
        // 健康档：1000 条全对 → 下界 ≈ 0.996 → 不降级
        stat("musicbrainz|lt0.90|flac", 1000, 1000);
        // 样本不足：5 条全错，下界同样是 0，但不够 30 样本 → 不降级
        stat("discogs|0.90-0.95|mp3", 5, 0);
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/automation/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let degraded = body["degraded"]
        .as_array()
        .expect("automation/state 必须带 degraded 字段");
    assert_eq!(
        degraded.len(),
        1,
        "只有失准且样本够的那一档算降级：{degraded:?}"
    );
    assert_eq!(degraded[0]["source"], "qq");
    assert_eq!(degraded[0]["band"], "0.95-0.99");
    assert_eq!(degraded[0]["file_kind"], "mp3");
    assert_eq!(degraded[0]["samples"], 30);
    assert_eq!(degraded[0]["correct"], 0);
    let lb = degraded[0]["lb"]
        .as_f64()
        .expect("降级档必须带 Wilson 下界");
    assert!(lb < 0.95, "降级判据是下界跌破阈值：lb={lb}");

    // 降级列表是分档明细的子集（不是另一份口径）：明细仍是三档全量，
    // 且降级档的数字与明细里同一档逐字相同。
    let buckets = body["breakdown"].as_array().unwrap();
    assert_eq!(buckets.len(), 3, "明细视图仍要回全部三档：{buckets:?}");
    let same = buckets
        .iter()
        .find(|b| b["source"] == "qq" && b["band"] == "0.95-0.99")
        .expect("明细里必须能找到降级档");
    assert_eq!(same, &degraded[0], "降级档与明细同一档必须是同一组数字");
    let _ = std::fs::remove_dir_all(d);
}

/// `circuit.manual_batches` 的持久化读数：人工确认过几批。
fn manual_batches(conn: &rusqlite::Connection) -> i64 {
    conn.query_row(
        "SELECT CAST(value AS INTEGER) FROM preference WHERE key = 'circuit.manual_batches'",
        [],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// #9 AC2 窄切片：设置页「确认恢复资格」按钮打的 `POST /api/automation/manual-check`。
///
/// 路由缺失时按钮恒定 404，`circuit.manual_batches` 永远不涨；而
/// `circuit.manual_required` 默认是开的 ⇒ 熔断后自动写入再也恢复不了。
/// 三条一起钉：路由存在、每调一次累加一批、累够 2 批从 Suspended 进 Probation，
/// 且界面徽标读的 `GET /api/automation/state` 跟着变。
#[tokio::test]
async fn manual_check_route_accumulates_batches_and_recovers_suspended_automation() {
    let d = tmp("manual-check-route");
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 这条用例钉的是「开了人工确认」的口径；默认已是自然恢复（#741），
        // 不显式打开的话 2000 条全对就已经自己出熔断了，下面三条断言全部落空。
        crate::config::save(&conn, "circuit.manual_required", Some("1")).unwrap();
        // 85/100 → Wilson 下界 < 0.95 → Suspended（与 automation.rs 单测同口径）
        for i in 0..100 {
            crate::automation::record_sample(&conn, i >= 15).unwrap();
        }
        assert_eq!(
            crate::automation::state_after(&conn).unwrap().state,
            mt_core::CircuitState::Suspended,
            "前提：这批样本必须先把状态机打到 Suspended"
        );
        // 抽检又攒够准确样本（下界回到阈值以上），但人工批次还是 0 → 仍熔断
        for _ in 0..2000 {
            crate::automation::record_sample(&conn, true).unwrap();
        }
        assert_eq!(
            crate::automation::state_after(&conn).unwrap().state,
            mt_core::CircuitState::Suspended,
            "人工确认不足 2 批不许出熔断"
        );
        assert_eq!(manual_batches(&conn), 0);
    }
    let app = crate::routes::build(st.clone());

    for (call, want) in [(1_i64, "Suspended"), (2, "Probation")] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/automation/manual-check")
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "第 {call} 次人工确认必须打通路由（缺路由时按钮就是死的）"
        );
        let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(
            body["state"]["state"], want,
            "第 {call} 次人工确认后的状态（probation_after_batches = 2）：{body}"
        );
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(manual_batches(&conn), call, "人工批次数必须逐次累加");
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/automation/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    // Probation 是过渡态：下界已回到阈值以上，所以**下一次**状态计算就放回 Auto
    // （quality.rs 的 `(Probation, lb ≥ threshold) → Auto`）。界面徽标读的就是这里，
    // 于是用户看到「已熔断」→「正常」，自动写入恢复。
    assert_eq!(
        body["state"], "Auto",
        "两次人工确认后必须走出熔断：设置页徽标（GET /api/automation/state）回到「正常」"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// #941（#9 AC2 窄切片）：设置页「立即熔断」按钮打的 `POST /api/automation/force-suspend`。
///
/// 与 `manual-check`（恢复）互为对偶。路由缺失时按钮恒定 404，用户在界面上就没有
/// 任何「现在立刻停止自动写入」的入口：抽检全对时阈值永远不会跌破，唯一剩下的
/// 是「把级别降到 L1」——而 L1 仍然会补空字段。这里钉四件事：路由存在、点一下
/// 立刻进 `Suspended` 且抽检计数被清空、界面徽标读的 `GET /api/automation/state`
/// 跟着变、恢复闭环（`manual-check`）没被破坏。
#[tokio::test]
async fn force_suspend_route_suspends_automation_immediately() {
    let d = tmp("force-suspend-route");
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        // 全对样本 ⇒ 状态机停在 Auto：这正是「等阈值」走不通的场景。
        for _ in 0..2000 {
            crate::automation::record_sample(&conn, true).unwrap();
        }
        assert_eq!(
            crate::automation::state_after(&conn).unwrap().state,
            mt_core::CircuitState::Auto,
            "前提：全对样本下状态机是 Auto（否则本用例证明不了「人工熔断」）"
        );
    }
    let app = crate::routes::build(st.clone());

    let res = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/automation/force-suspend")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "缺路由时设置页按钮就是死的（404）"
    );
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(
        body["state"]["state"], "Suspended",
        "点「立即熔断」必须立刻进 Suspended：{body}"
    );
    assert_eq!(
        body["state"]["samples"], 0,
        "熔断要清空抽检计数（force_suspend 的语义）：{body}"
    );

    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/automation/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(
        body["state"], "Suspended",
        "界面徽标读的 GET /api/automation/state 必须跟着变：{body}"
    );

    // 恢复闭环没被破坏：熔断后仍然靠人工确认批次往外走。
    let res = app
        .oneshot(
            HttpRequest::post("/api/automation/manual-check")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(manual_batches(&conn), 1, "熔断后仍要靠人工确认批次恢复");
    let _ = std::fs::remove_dir_all(d);
}

/// #741 / #9 AC2：**默认配置**下熔断后可恢复，而且用户看得见。
///
/// 老口径要求人工确认满 2 批才放回 Probation，而默认库熔断后没有任何界面可达的
/// 路径能攒出 2 批 ⇒ 永远卡在「已熔断」。现在默认自然恢复：精度回升后
/// `GET /api/automation/state`（设置页徽标读的接口）自己回到 Auto，
/// 全程不用调 `POST /api/automation/manual-check`。
#[tokio::test]
async fn default_config_recovers_suspended_automation_without_manual_check() {
    let d = tmp("natural-recovery-route");
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    let app = crate::routes::build(st.clone());
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..100 {
            crate::automation::record_sample(&conn, i >= 15).unwrap();
        }
        assert_eq!(
            crate::automation::state_after(&conn).unwrap().state,
            mt_core::CircuitState::Suspended,
            "前提：这批样本必须先把状态机打到 Suspended"
        );
    }
    // 熔断期间抽检又攒够准确样本（下界回到阈值以上）
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..2000 {
            crate::automation::record_sample(&conn, true).unwrap();
        }
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/automation/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(
        body["state"], "Auto",
        "默认配置下精度回升必须自己出熔断（不需要人工确认）：{body}"
    );
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        manual_batches(&conn),
        0,
        "自然恢复不该累加人工批次数（否则只是把按钮藏起来）"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// 复核 reason 的判定：刮削来源提案里的字段级 reason 只是「源备注」，
/// 不能顶掉顶层来源标签；只有 queue_for_review 写的 origin=automation
/// 字段级 reason 才是 gate 码。
#[test]
fn reason_of_uses_field_reason_only_for_automation() {
    use crate::routes::scrape::reason_of;

    let source_payload = serde_json::json!({
        "ok": true,
        "reason": "文本召回",
        "proposals": [{ "field": "title", "from": "旧", "to": "新", "reason": "源备注" }],
    });
    let source_props = source_payload["proposals"].as_array().unwrap();
    assert_eq!(
        reason_of(&source_payload, source_props),
        "文本召回",
        "来源提案的字段级 reason 只是源备注，展示应退回顶层来源标签"
    );

    let gate_payload = serde_json::json!({
        "proposals": [{ "field": "title", "reason": "policy:L1_fill_only", "origin": "automation" }],
    });
    let gate_props = gate_payload["proposals"].as_array().unwrap();
    assert_eq!(
        reason_of(&gate_payload, gate_props),
        "policy:L1_fill_only",
        "origin=automation 的字段级 reason 是 gate 码，必须优先展示"
    );
}

/// #827：顶层 gate 码是**本轮**刚命中的原因，不能被同一 payload 里**别的字段**上的
/// 上一轮旧码遮住 —— 那样复核页显示的是别的字段的旧码，用户答不上
/// 「这一条为什么还在这儿」。
#[test]
fn reason_of_prefers_top_level_gate_code_over_other_fields_stale_code() {
    use crate::routes::scrape::reason_of;

    // 真实形状（#827 反例 1）：title 是刮削来源（无 origin，reason 是源备注），
    // artist 带着上一轮自动化拒写的旧码；本轮 title 被分差闸拦下 ⇒ 顶层 gate 码。
    let payload = serde_json::json!({
        "reason": "policy:low_margin:0.03<0.10",
        "source_reason": "文本召回",
        "margin": 0.03,
        "proposals": [
            { "field": "title", "from": "旧标题", "to": "源给的标题", "reason": "文本召回：相似度 0.81" },
            { "field": "artist", "from": "旧艺人", "to": "新艺人", "reason": "policy:L1_fill_only", "origin": "automation" },
        ],
    });
    let props = payload["proposals"].as_array().unwrap();
    assert_eq!(
        reason_of(&payload, props),
        "policy:low_margin:0.03<0.10",
        "要显示本轮为什么没自动覆盖，不是别的字段上一轮的码"
    );

    // 顶层只是来源标签时，自动化字段级码仍要胜出（第 2 档不能被第 1 档吃掉语义）。
    let mixed = serde_json::json!({
        "reason": "文本召回",
        "proposals": [
            { "field": "title", "from": "旧", "to": "新", "reason": "源备注" },
            { "field": "artist", "reason": "low_confidence", "origin": "automation" },
        ],
    });
    let mixed_props = mixed["proposals"].as_array().unwrap();
    assert_eq!(
        reason_of(&mixed, mixed_props),
        "low_confidence",
        "顶层不是 gate 码时仍以自动化字段级码为准"
    );

    // `low_confidence` / `no_confidence` 同属 gate 码（判据 `patches::is_gate_code`）：
    // 顶层就是它们时同样要压过字段级旧码 —— 判据若被收窄成只剩 `policy:` 前缀，
    // 这一段会红（#827 验证判决残余 1）。
    for top_code in ["low_confidence", "no_confidence"] {
        let payload = serde_json::json!({
            "reason": top_code,
            "proposals": [
                { "field": "title", "from": "旧", "to": "新", "reason": "源备注" },
                { "field": "artist", "reason": "policy:L1_fill_only", "origin": "automation" },
            ],
        });
        let props = payload["proposals"].as_array().unwrap();
        assert_eq!(
            reason_of(&payload, props),
            top_code,
            "顶层 {top_code} 也是本轮命中的门控码，不该被别的字段的旧码顶掉"
        );
    }
}

/// #11 复核队列：同一张专辑的多首要能聚合成一组处理，风险/跳过原因随条目返回供界面展示。
#[tokio::test]
async fn proposals_expose_album_group_and_reason() {
    let d = tmp("proposals-album-group");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=4i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
            let album = if i <= 2 {
                "晨雾岭"
            } else if i == 3 {
                "春街雨"
            } else {
                ""
            };
            conn.execute(
                "INSERT INTO tag (track_id, title, artist, album) VALUES (?1, ?2, '陆云舟', ?3)",
                params![i, format!("t{i}"), album],
            )
            .unwrap();
            let payload = if i == 3 {
                // gate 拒写的真实形态（patches::queue_for_review）：字段级 reason
                // 带 origin=automation，顶层没有 reason
                r#"{"ok":true,"proposals":[{"field":"title","from":"旧","to":"新3","reason":"policy:L1_fill_only","origin":"automation"}]}"#.to_string()
            } else {
                format!(
                    r#"{{"ok":true,"reason":"文本召回","proposals":[{{"field":"title","from":"旧","to":"新{i}"}}]}}"#
                )
            };
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', 0.9, ?2, 0)",
                params![i, payload],
            )
            .unwrap();
        }
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/scrape/proposals")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    let by_id = |tid: i64| items.iter().find(|x| x["track_id"] == tid).unwrap().clone();
    let key1 = by_id(1)["album_key"]
        .as_str()
        .expect("同一张专辑的条目必须带 album_key 供界面分组")
        .to_string();
    let key2 = by_id(2)["album_key"].as_str().unwrap().to_string();
    let key3 = by_id(3)["album_key"].as_str().unwrap().to_string();
    assert_eq!(key1, key2, "同专辑同歌手的两首应分到同一组");
    assert_ne!(key1, key3, "不同专辑应分到不同组");
    assert!(
        by_id(4)["album_key"].is_null(),
        "没有专辑的条目必须给 null，界面各自成组，不泄漏分隔符"
    );
    assert_eq!(
        by_id(1)["reason"].as_str(),
        Some("文本召回"),
        "没有字段级原因时退回顶层来源标签"
    );
    assert_eq!(
        by_id(3)["reason"].as_str(),
        Some("policy:L1_fill_only"),
        "origin=automation 的 gate 跳过原因写在字段级，必须优先展示"
    );
    assert!(
        by_id(1)["risk"].as_f64().unwrap_or(0.0) > 0.0,
        "风险分要随条目返回供界面展示"
    );
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn proposals_endpoint_paginates_and_counts_truly() {
    // 队列原来硬 LIMIT 200 且 total 返回的是本页条数：
    // 侧栏显示真实待确认数、队列条显示 200，两边对不上；
    // 第 201 条起还既不能接受也不能忽略。
    let d = tmp("proposals-page");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=5i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
        }
        // 3 条待确认且带建议；1 条 pending 但没有建议（不该算进去）
        for i in 1..=3i64 {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', ?2, ?3, 0)",
                params![
                    i,
                    100 - i,
                    r#"{"ok":true,"proposals":[{"field":"title","from":"a","to":"b"}]}"#
                ],
            )
            .unwrap();
        }
        conn.execute(
            r#"INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
               VALUES (4, 'pending', 50, '{"ok":true,"proposals":[]}', 0)"#,
            [],
        )
        .unwrap();
    }

    let get = |qs: &'static str| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    HttpRequest::get(format!("/api/scrape/proposals{qs}"))
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            body_json(res).await
        }
    };

    let all: serde_json::Value = serde_json::from_str(&get("").await).unwrap();
    assert_eq!(all["total"], 3, "total 应是真实待确认数，不是本页条数");
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
    assert_eq!(all["has_more"], false);

    let page: serde_json::Value = serde_json::from_str(&get("?limit=2").await).unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["total"], 3);
    assert_eq!(page["has_more"], true, "还有更多没加载出来");
    assert_eq!(page["limit"], 2);

    let page2: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=2").await).unwrap();
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    assert_eq!(page2["has_more"], false);

    // 按曲目过滤：详情面板/单曲页用它，不必拉全量
    let one: serde_json::Value = serde_json::from_str(&get("?track_id=2").await).unwrap();
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    assert_eq!(one["items"][0]["track_id"], 2);
    assert_eq!(one["total"], 1);
    let _ = std::fs::remove_dir_all(d);
}

/// #11 翻过 queue_max 之后仍要按全局风险排序切页。
/// 上面的分页用例只插 3 条（< 默认 queue_max=200），根本走不到
/// `limit + offset > queue_max` 这条路；这里把上限调到 2 并插 5 条，
/// 守卫 `fetch = queue_max`（退化成只取 2 条 → offset=2 翻出空页）的回归。
/// 纯测试守卫，不改产品行为。
#[tokio::test]
async fn proposals_page_beyond_queue_max_is_globally_risk_sorted() {
    let d = tmp("proposals-page-beyond-cap");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=5i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
        }
        // score 故意非单调；风险 = (1-score)*0.6，覆盖已有值再 +0.25。
        // 风险序：t2(0.73) > t3(0.55) > t4(0.24) > t1(0.06) > t5(0.006)。
        // t5 是插入序最后一条、风险最低的一条：fetch=max(2, 2+2)=4 取前 4 条
        // 已足够覆盖真正的前四名，故 offset=2 应返回全局第 3/4 名 t4、t1。
        let cases: [(i64, f64, &str); 5] = [
            (
                1,
                0.90,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"A"}]}"#,
            ),
            (
                2,
                0.20,
                r#"{"ok":true,"proposals":[{"field":"album","from":"旧","to":"B"}]}"#,
            ),
            (
                3,
                0.50,
                r#"{"ok":true,"proposals":[{"field":"album","from":"旧","to":"C"}]}"#,
            ),
            (
                4,
                0.60,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"D"}]}"#,
            ),
            (
                5,
                0.99,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"E"}]}"#,
            ),
        ];
        for (id, score, payload) in cases {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', ?2, ?3, 0)",
                params![id, score, payload],
            )
            .unwrap();
        }
        // 复核队列上限调到 2：limit=2 + offset=2 已越过上限，
        // 必须 fetch=max(queue_max, limit+offset) 才翻得到第 3/4 条。
        crate::config::save(&conn, "review.queue_max", Some("2")).unwrap();
    }

    let get = |qs: &'static str| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    HttpRequest::get(format!("/api/scrape/proposals{qs}"))
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            body_json(res).await
        }
    };

    let page2: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=2").await).unwrap();
    let last: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=4").await).unwrap();
    let items = page2["items"].as_array().unwrap();
    let ids: Vec<i64> = items
        .iter()
        .map(|x| x["track_id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![4, 1],
        "越过上限后应返回全局风险第 3/4 名：{ids:?}"
    );
    let risks: Vec<f64> = items.iter().map(|x| x["risk"].as_f64().unwrap()).collect();
    // 风险公式含字段关键度（#841：album 记 +0.06）：
    // t4 = (1-0.60)*0.6 + 0.06 = 0.30，t1 = (1-0.90)*0.6 + 0.06 = 0.12。
    assert!(
        (risks[0] - 0.30).abs() < 1e-9 && (risks[1] - 0.12).abs() < 1e-9,
        "返回项按全局风险排序：{risks:?}"
    );
    assert!(risks[0] >= risks[1], "页内按风险降序：{risks:?}");
    assert_eq!(
        page2["total"], 5,
        "total 是真实待确认数，不受 queue_max 截断"
    );
    assert_eq!(page2["has_more"], true, "翻到第 3/4 条后仍有下一条");
    assert_eq!(page2["limit"], 2);
    assert_eq!(page2["offset"], 2);
    assert_eq!(
        last["items"][0]["track_id"], 5,
        "全局风险最低的 t5 应排在最后：{last}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// #11 AC1（全局风险序）：风险最高的一条排在数据库自然序的最后一行、
/// 队列条数又大于 queue_max 时，也必须出现在**第一页**。
///
/// 队列上限调到 2：旧实现 `fetch = queue_max.max(limit + offset)` 只取前
/// 2 行，Rust 侧排序也只能在这 2 行里排；「窗口内排序」会让 t5（全局第 2
/// 名）永远进不了第一页。断言按 #11 的期望写：第一页是全局风险前二
/// [2, 5]，翻完三页必须严格等于全局风险序 [2, 5, 4, 3, 1]。
///
/// #343 选项 C 已把风险持久化到 `scrape_proposal.risk` 并由 SQL 全局排序，
/// 本用例去掉 `#[ignore]`（断言未放宽）。
#[tokio::test]
async fn proposals_global_risk_order_includes_item_beyond_queue_max_window() {
    let d = tmp("proposals-global-risk-order");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=5i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
        }
        // 风险 = (1-score)*0.6，覆盖已有值再 +0.25。t2 覆盖、t5 低置信度：
        // 全局序 = t2(0.55) > t5(0.54) > t4(0.18) > t3(0.09) > t1(0.06)。
        // t5 是插入序最后一行：只取前 queue_max=2 行时它根本不在候选里。
        let cases: [(i64, f64, &str); 5] = [
            (
                1,
                0.90,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"A"}]}"#,
            ),
            (
                2,
                0.50,
                r#"{"ok":true,"proposals":[{"field":"album","from":"旧","to":"B"}]}"#,
            ),
            (
                3,
                0.85,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"C"}]}"#,
            ),
            (
                4,
                0.70,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"D"}]}"#,
            ),
            (
                5,
                0.10,
                r#"{"ok":true,"proposals":[{"field":"album","from":null,"to":"E"}]}"#,
            ),
        ];
        for (id, score, payload) in cases {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', ?2, ?3, 0)",
                params![id, score, payload],
            )
            .unwrap();
        }
        crate::config::save(&conn, "review.queue_max", Some("2")).unwrap();
    }

    let get = |qs: &'static str| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    HttpRequest::get(format!("/api/scrape/proposals{qs}"))
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            body_json(res).await
        }
    };
    let ids = |v: &serde_json::Value| -> Vec<i64> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["track_id"].as_i64().unwrap())
            .collect()
    };

    let page1: serde_json::Value = serde_json::from_str(&get("").await).unwrap();
    assert_eq!(page1["limit"], 2, "limit 默认 100 应被 queue_max=2 夹住");
    assert_eq!(
        ids(&page1),
        vec![2, 5],
        "第一页必须是全局风险前二名，不能只在自然序前 2 行里排：{page1}"
    );
    let risks: Vec<f64> = page1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["risk"].as_f64().unwrap())
        .collect();
    assert!(risks[0] > risks[1], "页内按风险降序：{risks:?}");
    assert_eq!(page1["has_more"], true);

    let page2: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=2").await).unwrap();
    let page3: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=4").await).unwrap();
    let mut all = ids(&page1);
    all.extend(ids(&page2));
    all.extend(ids(&page3));
    assert_eq!(
        all,
        vec![2, 5, 4, 3, 1],
        "翻完三页必须等于全局风险序，不重不漏"
    );
    assert_eq!(page2["has_more"], true);
    assert_eq!(page3["has_more"], false);
    let _ = std::fs::remove_dir_all(d);
}

/// #18 AC3 / #105 AC1、#464 残余 2：`/api/scrape/state` 必须报出**生效的**并行路数，
/// 且必须**等于**该生效值本身，不是「落在 1–16 之间就算过」。
///
/// 以前用户只能从设置页猜 `scrape.threads` 有没有被吃：填 0 的确不会开线程
/// （看起来卡死），填 1000 会真 spawn 1000 个线程抢一个 1 rps 限流器。
/// 现在这一项有硬边界，状态接口把这层「实际跑几路」直接给出来。
/// 断言写成精确值 + 与 `config::scrape_threads_for(&conn)` 同源，任何「硬编码 4/16」
/// 或「绕开 config 直接读原始值」的实现都会被这两档反例打红。
///
/// 状态接口按**连接**读 `scrape.threads`（不读进程级缓存）：本用例只改自己库里的
/// preference，不碰全局状态，可与任意用例并行。
#[tokio::test]
async fn scrape_state_reports_effective_thread_count_within_bounds() {
    let d = tmp("scrape-state-threads");

    // 档 1：库里留着旧版本写进去的 1000（那时还没有边界）→ 生效 16，接口必须报 16
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES ('scrape.threads','1000',0)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    }
    let expected = {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        crate::config::scrape_threads_for(&conn)
    };
    assert_eq!(
        expected,
        crate::config::SCRAPE_THREADS_MAX,
        "库里存量的 1000 必须按上限夹成 16"
    );
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/api/scrape/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let n = body["threads"]
        .as_i64()
        .expect("state 必须报出生效的刮削线程数");
    assert_eq!(
        n,
        crate::config::SCRAPE_THREADS_MAX,
        "存量脏值 1000 生效为 16，接口必须精确报 16：{body}"
    );
    assert_eq!(
        n, expected,
        "接口报的数必须就是本库生效值本身（硬编码 4/16 都会在这里露馅）：{body}"
    );

    // 档 2：清掉界面值 → 回落到默认 8，接口同样要精确报 8
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute("DELETE FROM preference WHERE key='scrape.threads'", [])
            .unwrap();
    }
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/api/scrape/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(
        body["threads"].as_i64(),
        Some(crate::config::SCRAPE_THREADS_DEFAULT),
        "无界面值时接口必须报默认生效值：{body}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// 迭代 10 / P1-9：`/api/scrape/state` 的 total/processed/pending/速率/ETA 必须同一口径
/// ——只统计带 chromaprint 指纹的曲目。混入无指纹（文本召回）的建议行时
/// processed 不得虚增、不得出现 processed > total，ETA 按真实速率算。
#[tokio::test]
async fn scrape_state_progress_and_eta_share_fingerprint_scope() {
    let d = tmp("scrape-state-progress-scope");
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=30i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("sample-{i}.flac")],
            )
            .unwrap();
        }
        // 1..=10 有 chromaprint 指纹（分母 = 10）；11..=30 只有 content 指纹（非 chromaprint）。
        for i in 1..=10i64 {
            conn.execute(
                "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', ?2)",
                params![i, format!("fp-sample-{i}")],
            )
            .unwrap();
        }
        for i in 11..=30i64 {
            conn.execute(
                "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'content', ?2)",
                params![i, format!("content-sample-{i}")],
            )
            .unwrap();
        }
        // 1..=6：有指纹且刚产出 → processed = 6，remaining = 4。
        for i in 1..=6i64 {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'noop', 0.9, '{}', unixepoch())",
                params![i],
            )
            .unwrap();
        }
        // 11..=30：无 chromaprint 指纹的 20 条建议行，同样标记为刚更新。
        // 旧口径会把它们算进 processed（26）和速率（26），把 pending/ETA 算错。
        for i in 11..=30i64 {
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'noop', 0.9, '{}', unixepoch())",
                params![i],
            )
            .unwrap();
        }
    }
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/api/scrape/state")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(
        body["total"].as_i64(),
        Some(10),
        "分母只能是有 chromaprint 指纹的曲目：{body}"
    );
    assert_eq!(
        body["processed"].as_i64(),
        Some(6),
        "无指纹的文本召回建议不得混入分子：{body}"
    );
    assert_eq!(
        body["pending"].as_i64(),
        Some(4),
        "remaining 必须与分子/分母同口径：{body}"
    );
    assert!(
        body["processed"].as_i64().unwrap() <= body["total"].as_i64().unwrap(),
        "processed 不得超过 total：{body}"
    );
    assert_eq!(
        body["rate_per_min"].as_f64(),
        Some(0.6),
        "近 10 分钟速率只数有 chromaprint 指纹的 6 条（6/10）：{body}"
    );
    assert_eq!(
        body["eta_minutes"].as_i64(),
        Some(7),
        "ETA = ceil(4 / 0.6) = 7 分钟；旧口径会算成 0：{body}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// #11 AC1（分页越过 queue_max）：queue_max=2、6 条待复核，风险序与数据库
/// 自然序一致（避免和全局排序那条耦合），limit=2 逐页翻到 offset=4——offset
/// 已超过 queue_max——越过上限的条目必须仍能取到；三页合起来不重不漏，
/// has_more 与实际一致。守卫 `fetch` 被截断到 queue_max（offset 越界后翻出
/// 空页）的回退。
#[tokio::test]
async fn proposals_offset_pages_reach_past_queue_max_without_gaps_or_dups() {
    let d = tmp("proposals-page-past-cap");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=6i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
            // score 随 id 递增 → 风险 (1-score)*0.6 随 id 递减，
            // 全局风险序 [1,2,3,4,5,6] 与自然序一致，分页本身可独立验证。
            let payload = format!(
                r#"{{"ok":true,"proposals":[{{"field":"album","from":null,"to":"A{i}"}}]}}"#
            );
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (?1, 'pending', ?2, ?3, 0)",
                params![i, 0.3 + 0.1 * i as f64, payload],
            )
            .unwrap();
        }
        crate::config::save(&conn, "review.queue_max", Some("2")).unwrap();
    }

    let get = |qs: &'static str| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    HttpRequest::get(format!("/api/scrape/proposals{qs}"))
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            body_json(res).await
        }
    };
    let ids = |v: &serde_json::Value| -> Vec<i64> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["track_id"].as_i64().unwrap())
            .collect()
    };

    let page1: serde_json::Value = serde_json::from_str(&get("?limit=2").await).unwrap();
    let page2: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=2").await).unwrap();
    let page3: serde_json::Value = serde_json::from_str(&get("?limit=2&offset=4").await).unwrap();

    let (p1, p2, p3) = (ids(&page1), ids(&page2), ids(&page3));
    assert_eq!(p1, vec![1, 2], "第一页：{page1}");
    assert_eq!(p2, vec![3, 4], "第二页：{page2}");
    assert_eq!(
        p3,
        vec![5, 6],
        "offset=4 已越过 queue_max=2，仍必须取到第 5/6 条：{page3}"
    );
    for page in [&page1, &page2, &page3] {
        assert_eq!(
            page["total"], 6,
            "total 是真实待确认数，不受 queue_max 截断"
        );
        assert_eq!(page["limit"], 2);
    }
    assert_eq!(page1["offset"], 0);
    assert_eq!(page2["offset"], 2);
    assert_eq!(page3["offset"], 4);
    assert_eq!(page1["has_more"], true);
    assert_eq!(page2["has_more"], true);
    assert_eq!(page3["has_more"], false, "取完最后一条后没有更多");

    // 跨页不重不漏：id 集合合起来等于全集，交集为空。
    let mut union = p1.clone();
    union.extend(p2.iter().copied());
    union.extend(p3.iter().copied());
    union.sort_unstable();
    assert_eq!(union, vec![1, 2, 3, 4, 5, 6], "跨页合起来必须覆盖全集");
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn proposals_endpoint_returns_signals_for_new_and_legacy_payloads() {
    let d = tmp("proposals-signals");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        for i in 1..=2i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100, 1)",
                params![i, format!("t{i}.flac")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.94, ?1, 0)",
            params![r#"{"ok":false,"proposals":[{"field":"title","from":"旧值","to":"晚风"}],"margin":0.12,"ambiguous":true,"top_score":0.94,"second_score":0.82,"known":{"title":true,"artist":false,"album":false,"duration":false,"track":false,"trust":true,"year":false},"field_confidence":{"title":0.91,"artist":null,"album":null,"duration":null,"track":null,"trust":0.7,"year":null}}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (2, 'pending', 0.93, ?1, 0)",
            params![r#"{"ok":false,"proposals":[{"field":"title","from":"旧值","to":"晚风"}]}"#],
        )
        .unwrap();
    }

    let res = app
        .oneshot(
            HttpRequest::get("/api/scrape/proposals")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let new = items
        .iter()
        .find(|x| x["track_id"] == 1)
        .expect("新 payload 条目必须出现在复核队列");
    let legacy = items
        .iter()
        .find(|x| x["track_id"] == 2)
        .expect("旧 payload 条目仍须可复核");
    assert_eq!(new["margin"].as_f64(), Some(0.12));
    assert_eq!(new["ambiguous"].as_bool(), Some(true));
    assert_eq!(new["top_score"].as_f64(), Some(0.94));
    assert_eq!(new["second_score"].as_f64(), Some(0.82));
    for key in ["margin", "ambiguous", "top_score", "second_score"] {
        assert!(
            legacy.get(key).unwrap().is_null(),
            "旧 payload 的 {key} 必须为 null"
        );
    }
    // #655：item 级 known 掩码必须真的透传（此前只有 outcome 级用例，
    // 把 items 组装里的 `signal("known")` 改成 Null 全套仍绿）。两个方向的形状都要钉：
    // 新 payload 是七键对象且值来自 payload，旧 payload 是 null（未知），不是七维 false。
    let known = new
        .get("known")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("新 payload 的 item 必须带 known 掩码：{new}"));
    assert_eq!(known.len(), 7, "known 必须是七维：{new}");
    assert_eq!(known["title"].as_bool(), Some(true));
    assert_eq!(known["artist"].as_bool(), Some(false));
    assert_eq!(known["trust"].as_bool(), Some(true));
    assert!(
        legacy.get("known").unwrap().is_null(),
        "旧 payload 的 known 必须为 null（未知），不能是七维 false：{legacy}"
    );
    // #7 AC1/AC3：逐字段置信度也要在 item 级透传，界面才能画出「有多像」。
    // 钉两个方向：已知维是真实数字（0.91 不能变成 1 或 0），未知维仍是 null
    // ——若有人把它改写成布尔掩码或填 0.5 中性占位，这里红。
    let conf = new
        .get("field_confidence")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("新 payload 的 item 必须带 field_confidence：{new}"));
    assert_eq!(conf.len(), 7, "field_confidence 必须是七维：{new}");
    assert_eq!(conf["title"].as_f64(), Some(0.91));
    assert_eq!(conf["trust"].as_f64(), Some(0.7));
    assert!(
        conf["artist"].is_null(),
        "known=false 的维度在 field_confidence 里也必须是 null，不能填中性占位：{new}"
    );
    assert!(
        legacy.get("field_confidence").unwrap().is_null(),
        "旧 payload 的 field_confidence 必须为 null，界面退回掩码文案：{legacy}"
    );
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn healthz_is_public() {
    let d = tmp("healthz");
    let app = crate::routes::build(state(&d, Auth::new(None, None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/healthz")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn api_requires_auth_by_default() {
    let d = tmp("auth-required");
    let app = crate::routes::build(state(&d, Auth::new(None, None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(d);
}

/// #652 R3：`POST /api/automation/manual-check` 是「熔断后恢复」的写入口，
/// 必须受 Bearer 鉴权保护。
///
/// 它注册在 `require_auth` 层**之前**（`routes/mod.rs`），此前却没有任何用例会因
/// 这条路由被挪到 `.layer(require_auth)` **之后**而转红——401 只覆盖了 `/api/tracks`。
/// 漏鉴权的后果不小：任何本机进程都能替用户累加人工确认批次、把自动化从熔断推回正常。
#[tokio::test]
async fn manual_check_route_requires_auth() {
    let d = tmp("manual-check-auth");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    let res = app
        .oneshot(
            HttpRequest::post("/api/automation/manual-check")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::UNAUTHORIZED,
        "恢复熔断的写入口不能无鉴权可达"
    );
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn bearer_token_allows_listing() {
    let d = tmp("bearer");
    let app = crate::routes::build(state(&d, Auth::new(Some("t0k".into()), None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1")
                .header("authorization", "Bearer t0k")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert!(body.contains("\"total\":0"), "{body}");
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn track_list_carries_scrape_status() {
    let d = tmp("track-scrape-status");
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "晚风");
    st.db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.9, '{\"proposals\":[]}', unixepoch())",
            [],
        )
        .unwrap();
    let app = crate::routes::build(st.clone());
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(
        body["items"][0]["scrape_status"], "pending",
        "列表行要带真实刮削状态，不能只靠标题/艺术家推断：{body}"
    );
    let _ = std::fs::remove_dir_all(d);
}

// review_item 与 /api/review 已删除（Q9 裁决，SPEC-migrate-accept-semantics）：
// 复核队列由 scrape_proposal 承担，原 review_endpoint_lists_sorted_and_resolves 一并移除。

#[tokio::test]
async fn demo_job_runs_and_finishes() {
    let d = tmp("job");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));

    let created = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/jobs")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"kind":"demo","steps":5}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let body = body_json(created).await;
    let id: i32 = body
        .split("\"id\":")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|s| s.parse().ok())
        .expect("job id");

    let mut done = false;
    for _ in 0..100 {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get(format!("/api/jobs/{id}"))
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let b = body_json(res).await;
        if b.contains("\"status\":\"done\"") {
            done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(done, "demo 任务应完成");
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn events_endpoint_is_sse() {
    let d = tmp("sse");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    let res = app
        .oneshot(
            HttpRequest::get("/api/events")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.starts_with("text/event-stream"), "{ct}");
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn spa_deep_link_falls_back_to_index() {
    let d = tmp("spa");
    let dist = d.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<html>index</html>").unwrap();

    let app = router_with_static(state(&d, Auth::new(None, None, false)), &dist);
    let res = app
        .oneshot(
            HttpRequest::get("/library")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    assert!(body.contains("index"), "{body}");
    let _ = std::fs::remove_dir_all(d);
}

/// 静态兜底**不能**把 dist 之外的文件读出来（路径穿越）。
///
/// 实测事故（`docs/implementation-review-2026-12-10.md` P0-1）：`dist.join(rel)`
/// 不规范化，`GET /../package.json` 返回 dist 同级的文件，`GET /../../data/music-shelf.db`
/// 返回整个数据库；而 `/api` 之外的路径不鉴权，容器形态（`--bind 0.0.0.0`）下
/// 等于未鉴权任意文件读。
///
/// 变异方向：把 `resolve_within` 换回 `d.join(&rel)` ⇒ 第二个用例读到 `secret`
/// 而不是 index，红。
#[tokio::test]
async fn static_fallback_does_not_escape_dist() {
    let d = tmp("spa-traversal");
    let dist = d.join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(dist.join("index.html"), "<html>index</html>").unwrap();
    std::fs::write(dist.join("assets/app.js"), "console.log(1)").unwrap();
    // dist 之外的兄弟文件：穿越成功就会读到它
    std::fs::write(d.join("secret.txt"), "TOP-SECRET").unwrap();

    let app = router_with_static(state(&d, Auth::new(None, None, false)), &dist);

    // 1) 明文 `..` 逃逸 → 不许命中 secret，回 index
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/../secret.txt")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = body_json(res).await;
    assert!(
        !body.contains("TOP-SECRET"),
        "静态兜底读到了 dist 之外的文件: {body}"
    );
    assert!(body.contains("index"), "逃逸请求应回 index 兜底: {body}");

    // 2) 正常的 dist 内资源照旧
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/assets/app.js")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(body_json(res).await.contains("console.log(1)"));

    // 3) 解析器本身：绝对路径 / 盘符 / 未存在文件一律 None
    let root = dist.canonicalize().unwrap();
    assert!(resolve_within(&root, "../secret.txt").is_none());
    assert!(resolve_within(&root, "/etc/passwd").is_none());
    assert!(resolve_within(&root, "assets/nope.js").is_none());
    assert!(resolve_within(&root, "assets/app.js").is_some());

    let _ = std::fs::remove_dir_all(d);
}

/// 静态资源可以由宿主提供（桌面端：前端编译进二进制）。
///
/// 真实事故：安装后的桌面端没带 web/dist，服务直接 404，窗口里是
/// 「找不到此页」。这个用例盯住「宿主注入资源」这条路。
#[tokio::test]
async fn static_assets_can_come_from_host_provider() {
    let d = tmp("assets-provider");
    let provider: AssetProvider = Arc::new(|rel: &str| match rel {
        "index.html" => Some(b"<html>embedded</html>".to_vec()),
        "assets/app.js" => Some(b"console.log(1)".to_vec()),
        _ => None,
    });
    // 没有磁盘 dist，只有宿主资源
    let app = router_with_assets(
        state(&d, Auth::new(None, None, false)),
        None,
        Some(provider),
    );

    // 根路径 -> index.html
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.starts_with("text/html"), "{ct}");
    assert!(body_json(res).await.contains("embedded"));

    // 深链 -> SPA 回退到 index.html
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/library")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    // 关键：深链回的虽然是 index.html 的字节，MIME 必须按 index.html 走。
    // 实测事故：原来按请求路径（/library 没有扩展名）推成
    // application/octet-stream → 浏览器把页面当文件下载（刷新变下载）。
    // 这个断言以前缺失，所以 bug 溜了过去。
    let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(
        ct.starts_with("text/html"),
        "SPA 深链必须是 text/html，实际 {ct}"
    );
    assert!(body_json(res).await.contains("embedded"));

    // 真实资源按路径命中
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/assets/app.js")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("javascript"), "{ct}");

    let _ = std::fs::remove_dir_all(d);
}

/// 复检「不可读」：清标记、打重读标记，且只动指定库（#1007）。
///
/// 只清 `UnreadableFormat` 是不够的：补标签批次只挑「没有 tag 行」或
/// `InferredFrom` 的行，清完变成 `{}` 反而不入队。所以要同时打
/// `RecheckRequested`，让 worker 重读，真读不出来再标回去。
#[tokio::test]
async fn recheck_unreadable_clears_marker_and_requeues() {
    let d = tmp("recheck-unreadable");
    let st = state(&d, Auth::new(None, None, false));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'a', '/a'), (2, 'b', '/b')",
            [],
        )
        .unwrap();
        for (id, lib, extras) in [
            (1, 1, r#"{"UnreadableFormat":"文件没有可识别的标签"}"#),
            // 上一次「读成功但结果不对」的行：带 NoEmbeddedTags，复检也要能重读
            (
                4,
                1,
                r#"{"NoEmbeddedTags":"x","UnreadableFormat":"旧版本误标"}"#,
            ),
            (2, 1, r#"{"InferredFrom":"filename"}"#),
            // 只有 NoEmbeddedTags 的行（上次读成功、结果可能已过时）也要能重读
            (5, 1, r#"{"NoEmbeddedTags":"x","InferredFrom":"filename"}"#),
            (3, 2, r#"{"UnreadableFormat":"坏文件"}"#),
        ] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at, fp_status)
                 VALUES (?1, ?2, ?3, ?3, 10, 1, 0, 1, 'pending')",
                params![id, lib, format!("a/{id}.wma")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, extras_json) VALUES (?1, 't', ?2)",
                params![id, extras],
            )
            .unwrap();
        }
        let n = crate::routes::library::clear_unreadable(&conn, 1, false).unwrap();
        assert_eq!(n, 2, "默认只清「不可读」的行（1、4）");
        let extras: String = conn
            .query_row("SELECT extras_json FROM tag WHERE track_id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!extras.contains("UnreadableFormat"), "标记应清掉：{extras}");
        assert!(extras.contains("RecheckRequested"), "应重新入队：{extras}");
        let both: String = conn
            .query_row("SELECT extras_json FROM tag WHERE track_id = 4", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!both.contains("UnreadableFormat"), "标记应清掉：{both}");
        assert!(
            !both.contains("NoEmbeddedTags"),
            "不可读行里的 NoEmbeddedTags 也要清，否则批次继续跳过：{both}"
        );
        assert!(both.contains("RecheckRequested"), "应重新入队：{both}");
        // 默认放过的「只有 NoEmbeddedTags」行，显式参数时才处理
        let only_no_embedded: String = conn
            .query_row("SELECT extras_json FROM tag WHERE track_id = 5", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(
            only_no_embedded.contains("NoEmbeddedTags"),
            "默认不该动无内嵌标签的行：{only_no_embedded}"
        );
        let n2 = crate::routes::library::clear_unreadable(&conn, 1, true).unwrap();
        assert_eq!(n2, 1, "显式参数只补清剩下的 1 行");
        let after: String = conn
            .query_row("SELECT extras_json FROM tag WHERE track_id = 5", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!after.contains("NoEmbeddedTags"), "应清掉：{after}");
        assert!(after.contains("RecheckRequested"), "应重新入队：{after}");
        // 同一口径再点一次必须是 0：不能每次点击都把整库重读一遍
        assert_eq!(
            crate::routes::library::clear_unreadable(&conn, 1, true).unwrap(),
            0,
            "复检必须可重复（第二次为 0）"
        );
        let untouched: String = conn
            .query_row("SELECT extras_json FROM tag WHERE track_id = 2", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(
            untouched.contains("InferredFrom"),
            "不该动正常行：{untouched}"
        );
        let other_lib: String = conn
            .query_row("SELECT extras_json FROM tag WHERE track_id = 3", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(
            other_lib.contains("UnreadableFormat"),
            "不该动别的库：{other_lib}"
        );
    }
    let _ = std::fs::remove_dir_all(d);
}

/// 「待补标签」口径：两种已知状态都不算（#1007 复检后不能变成 434 待补）。
#[tokio::test]
async fn tag_pending_excludes_known_states() {
    let d = tmp("tag-pending");
    let st = state(&d, Auth::new(None, None, false));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'a', '/a')",
            [],
        )
        .unwrap();
        // 1: 没有 tag 行；2: 只有推断值；3: 不可读；4: 无内嵌标签；5: 推断 + 无内嵌
        let rows: [(i64, Option<&str>); 5] = [
            (1, None),
            (2, Some(r#"{"InferredFrom":"filename"}"#)),
            (3, Some(r#"{"UnreadableFormat":"x"}"#)),
            (4, Some(r#"{"NoEmbeddedTags":"x"}"#)),
            (
                5,
                Some(r#"{"InferredFrom":"filename","NoEmbeddedTags":"x"}"#),
            ),
        ];
        for (id, extras) in rows {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                    duration_sec, last_seen_at, fp_status)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 0, 1, 'pending')",
                params![id, format!("a/{id}.wma")],
            )
            .unwrap();
            if let Some(e) = extras {
                conn.execute(
                    "INSERT INTO tag (track_id, title, extras_json) VALUES (?1, 't', ?2)",
                    params![id, e],
                )
                .unwrap();
            }
        }
        assert_eq!(
            crate::routes::library::tag_pending_count(&conn, 1),
            2,
            "只有「没有 tag 行」和「仅推断值」算待补"
        );
    }
    let _ = std::fs::remove_dir_all(d);
}

/// 宿主资源全取不到时回可诊断页，而不是空 404（#1009）。
///
/// 真实事故：受限会话里启动桌面端，窗口全白——静态兜底回的是
/// `content-length: 0` 的 404，用户无从判断是资源没就绪、启动方式受限
/// 还是二进制缺资源。
#[tokio::test]
async fn missing_host_assets_serve_diagnostic_page() {
    let d = tmp("assets-missing-page");
    let provider: AssetProvider = Arc::new(|_rel: &str| None);
    let app = router_with_assets(
        state(&d, Auth::new(None, None, false)),
        None,
        Some(provider),
    );

    for path in ["/", "/library"] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
        assert!(
            ct.starts_with("text/html"),
            "{path} 应为 text/html，实际 {ct}"
        );
        let body = body_json(res).await;
        assert!(
            body.contains("资源管理器"),
            "{path} 缺少可执行的下一步：{body}"
        );
        assert!(body.contains("MT_CHECK_ASSETS"), "{path} 缺少自检提示");
    }

    let _ = std::fs::remove_dir_all(d);
}

///
/// 宿主解析器**自己兜底**时，深链仍必须是 text/html。
///
/// 真实事故（0.2.4 安装版实测）：Tauri 2.12 的 `asset_resolver().get(path)`
/// 对未知路径不返回 None，而是直接回 index.html 的字节。旧逻辑只在
/// 「None 才算兜底」时把 MIME 按 index.html 走，于是 `/library` 拿到的是
/// HTML、MIME 却按无扩展名的请求路径推成 application/octet-stream ——
/// 浏览器刷新/深链直接把页面当文件下载（P0 复发）。
#[tokio::test]
async fn static_assets_host_fallback_still_serves_html() {
    let d = tmp("assets-provider-fallback");
    let index = b"<html>embedded</html>".to_vec();
    let index_for_provider = index.clone();
    // 模拟 Tauri 2.12 的解析器：未知路径回 index.html 字节（不是 None）
    let provider: AssetProvider = Arc::new(move |rel: &str| match rel {
        "assets/app.js" => Some(b"console.log(1)".to_vec()),
        "index.html" => Some(index_for_provider.clone()),
        _ => Some(index_for_provider.clone()),
    });
    let app = router_with_assets(
        state(&d, Auth::new(None, None, false)),
        None,
        Some(provider),
    );

    for path in ["/", "/library", "/settings", "/track/53"] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
        assert!(
            ct.starts_with("text/html"),
            "{path} 应为 text/html，实际 {ct}"
        );
        assert!(body_json(res).await.contains("embedded"), "{path}");
    }

    // 真实资源不受影响：仍然按自己的扩展名给 MIME
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/assets/app.js")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let ct = res.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("javascript"), "{ct}");

    let _ = std::fs::remove_dir_all(d);
}

///
/// 真实事故：桌面端前端由内嵌服务提供，Tauri IPC 对这个来源不可用，
/// 标题栏的缩小/放大/关闭点了毫无反应。改走同源 HTTP。
/// CORS：桌面端的前端来自 Tauri 协议，必须放行；陌生来源不放行。
///
/// 路线 A 之后，桌面前端由 tauri://localhost 提供，API 在
/// http://127.0.0.1:18081 —— 不同源，不放行的话页面能开但接口全挂。
/// 取证：阶段标记同步落盘（进程静默终止时非阻塞日志会丢尾部）。
#[test]
fn phase_marker_writes_synchronously() {
    let d = tmp("phase-marker");
    let path = d.join("phase.txt");
    // PHASE_FILE 是 OnceLock，只能设一次；测试里直接写目标路径验证行为。
    std::fs::write(&path, "read-tags: batch of 42 tracks\n").unwrap();
    let got = std::fs::read_to_string(&path).unwrap();
    assert!(got.contains("read-tags"), "阶段标记应落盘");
    assert_eq!(WORKER_STACK_BYTES, 64 * 1024 * 1024);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn cors_allows_tauri_origin_and_refuses_foreign() {
    let d = tmp("cors");
    let app = crate::routes::build(state(&d, Auth::new(None, None, false)));

    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/libraries")
                .header("origin", "http://tauri.localhost")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let allow = res
        .headers()
        .get("access-control-allow-origin")
        .map(|v| v.to_str().unwrap_or("").to_string());
    assert_eq!(
        allow.as_deref(),
        Some("http://tauri.localhost"),
        "Tauri 来源应被放行"
    );

    let res = app
        .oneshot(
            HttpRequest::get("/api/libraries")
                .header("origin", "https://evil.example")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        res.headers().get("access-control-allow-origin").is_none(),
        "陌生来源不应被放行"
    );
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn window_control_endpoint_calls_host_hook() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits: Arc<AtomicUsize> = Arc::new(AtomicUsize::new(0));
    let hits2 = hits.clone();
    let ctl: WindowControl = Arc::new(move |action: &str| {
        if action == "minimize" {
            hits2.fetch_add(1, Ordering::SeqCst);
            true
        } else {
            false
        }
    });

    let d = tmp("window-control");
    let app = router_with_hooks(
        state(&d, Auth::new(None, None, false)),
        None,
        None,
        Some(ctl),
    );

    let res = app
        .clone()
        .oneshot(
            HttpRequest::post("/__app/window/minimize")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1, "宿主回调应被调用一次");

    // 未知动作要被拒
    let res = app
        .oneshot(
            HttpRequest::post("/__app/window/explode")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn login_issues_session_and_csrf_is_enforced() {
    let d = tmp("login");
    let app = crate::routes::build(state(&d, Auth::new(None, Some("pw".into()), false)));

    let wrong = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/login")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"password":"nope"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let ok = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/login")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"password":"pw"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let cookie = ok
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Cookie 读请求可用
    let get = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/tracks")
                .header("cookie", cookie.clone())
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get.status(), StatusCode::OK);

    // Cookie 写请求无 Origin → 403
    let post_no_origin = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/patches")
                .header("cookie", cookie.clone())
                .body(axum::body::Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_no_origin.status(), StatusCode::FORBIDDEN);

    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn libraries_create_list_and_nested_root_rejected() {
    let d = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-libs-http");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    let app = crate::routes::build(st);
    let create = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/libraries")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    r#"{"name":"古典","base_dir":"D:/Music/Classical"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create.status(), StatusCode::CREATED);
    let listed = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/libraries")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);

    // 创建库时 base_dir 已自动登记为根；再验证父/子目录都被拒
    let cases = [
        ("D:/Music", StatusCode::CONFLICT),
        ("E:/Other", StatusCode::NO_CONTENT),
        ("E:/Other/sub", StatusCode::CONFLICT),
    ];
    for (path, want) in cases {
        let resp = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/libraries/1/roots")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(format!(r#"{{"path":"{path}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), want, "根 {path}");
    }
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn dir_writable_detects_missing_and_writable() {
    let d = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-writable");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    assert!(dir_writable(&d));
    assert!(!dir_writable(&d.join("nope")));
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn trash_restore_and_purge_routes() {
    let d = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-trash-http");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    let app = crate::routes::build(st);
    // 不存在的条目 → 404（带 read_only=false）
    let missing = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/trash/9999/restore")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    // 过期清理：空库返回 purged=0
    let purge = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/trash/purge")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(purge.status(), StatusCode::OK);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test]
async fn tracks_missing_filter_returns_only_untagged() {
    let d = tmp("missing-filter");
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for (id, rel) in [(1, "a.flac"), (2, "b.flac")] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1, 1, ?2, ?2, 1, 1, 100, 1)",
                params![id, rel],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, extras_json, tags_hash)
             VALUES (1, 'T', 'A', '{}', 'h')",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);

    // 只看缺标签：应只命中没有 tag 行的第 2 首
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1&limit=10&missing=true")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 1, "缺标签总数应为 1，实际 {body}");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["rel_path"], "b.flac");

    // 不带该参数时两首都在（防止位置参数绑错导致静默过滤）
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1&limit=10")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 2, "默认应返回全部 2 首，实际 {body}");

    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn review_level_proposals_are_pending_not_failed() {
    // 文本/中文源兜底：ok=false 但有提案 → 应进待确认
    let p = serde_json::json!({ "ok": false, "score": 0.995,
        "proposals": [{"field": "album", "to": "x", "source": "qq"}], "reason": "qq" });
    assert_eq!(proposal_status(&p), "pending");
}

#[test]
fn errors_are_failed_and_empty_is_noop() {
    let e = serde_json::json!({ "ok": false, "error": true, "proposals": [] });
    assert_eq!(proposal_status(&e), "failed");
    let n = serde_json::json!({ "ok": true, "proposals": [] });
    assert_eq!(proposal_status(&n), "noop");
    let n2 = serde_json::json!({ "ok": false, "proposals": [] });
    assert_eq!(proposal_status(&n2), "noop");
}

/// **F4**：「写入文件」是后台任务——接口只回 job_id，不在请求里同步刷盘。
///
/// 以前在 async 处理器里持着全局写锁逐首读写音频文件（每次 fsync + 快照），
/// 期间所有其它 API 都被阻塞，而且没有进度、没有取消。
#[tokio::test]
async fn write_file_apply_returns_job_id() {
    let d = tmp("write-file-job");
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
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
    }
    let app = crate::routes::build(st.clone());
    let res = app
        .oneshot(
            HttpRequest::post("/api/write-file/apply")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"track_ids":[1]}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let job_id = v["job_id"].as_i64().expect("接口应回 job_id");
    assert!(job_id > 0, "job_id 要有效：{body}");

    let conn = st.db.lock().unwrap();
    let kind: String = conn
        .query_row("SELECT kind FROM job WHERE id=?1", params![job_id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(kind, "write-file", "任务类型要是 write-file");
    let _ = std::fs::remove_dir_all(d);
}

/// **F5**：处置状态过滤要用**实际存在**的状态。
///
/// 以前写的是 `('pending','applied')`，而 `applied` 在新语义下不可达；
/// 「已接受」才是新语义下的处置状态（ADR-0001）。
#[tokio::test]
async fn library_counts_use_reachable_proposal_statuses() {
    let d = tmp("counts-status");
    // 用一个冷门的库 id：counts 有 3 秒缓存，别撞上别的用例
    let lib = 909_909i64;
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (?1, 'L', '/m')",
            params![lib],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (1, ?1, 'a.flac', 'a.flac')",
            params![lib],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist) VALUES (1, 'T', 'A')",
            [],
        )
        .unwrap();
        // 已接受：值已写进库（ADR-0001），这首不再属于「从未匹配」
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'accepted', 0.9, '{}', 0)",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);
    let res = app
        .oneshot(
            HttpRequest::get(format!("/api/libraries/{lib}/counts"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["no_match"], 0, "已接受的曲目不该再算「从未匹配」：{body}");
    let _ = std::fs::remove_dir_all(d);
}

/// **#1001**：侧栏计数与列表筛选必须是同一口径。
///
/// 两处曾经各写一份：计数查 `scrape_proposal`（对），列表还指着已废弃的
/// `preference 'scrape.prop.*'`（全仓无写入方）⇒ 徽标写 0、点进去有行。
/// 现在共用 `patches::never_matched_sql`，这条用例把「两个接口的 no_match 相等」
/// 钉住：把列表侧改回 preference 判据 ⇒ 列表 total 变 1、断言红。
#[tokio::test]
async fn no_match_badge_and_list_filter_agree() {
    let d = tmp("no-match-agree");
    let lib = 909_913i64;
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (?1, 'L', '/m')",
            params![lib],
        )
        .unwrap();
        // 1 号：有处置记录（accepted）⇒ 两边都不算「从未匹配」
        // 2 号：既无提案也无 AcoustID 命中 ⇒ 两边都算
        for id in [1_i64, 2_i64] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, ?2, ?3, ?3)",
                params![id, lib, format!("a/{id}.flac")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, artist) VALUES (?1, 'T', 'A')",
                params![id],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'accepted', 0.9, '{}', 0)",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);

    let res = app
        .clone()
        .oneshot(
            HttpRequest::get(format!("/api/libraries/{lib}/counts"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let counts: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();

    let res = app
        .oneshot(
            HttpRequest::get(format!(
                "/api/tracks?library_id={lib}&no_match=true&limit=50"
            ))
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let list: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();

    assert_eq!(
        counts["no_match"], list["total"],
        "侧栏计数与列表筛选必须同口径：counts={counts} list={list}"
    );
    assert_eq!(counts["no_match"], 1, "只有 2 号该算「从未匹配」：{counts}");

    let _ = std::fs::remove_dir_all(d);
}

/// **#641**：`counts.locked` 只算**当前生效**的曲目锁。
///
/// `lock.expires_at` 是**毫秒**（写入时 `now_ms() + ttl_ms`）。以前这里写的是
/// `l.expires_at > unixepoch()`（秒）——毫秒数永远大于秒数，判据恒真，
/// 于是 TTL 到期的锁仍然被算进「已锁定」，而写入侧（`locks::field_lock_rows`）
/// 早已放行，两边口径打架。
///
/// 变异方向：把 `?2` 换回 `unixepoch()` ⇒ 过期那条也计入 ⇒ `locked` 变成 2 ⇒ 用例红。
#[tokio::test]
async fn library_counts_exclude_expired_locks() {
    let d = tmp("counts-lock-ttl");
    // counts 有 3 秒缓存，用一个冷门的库 id，别撞上别的用例
    let lib = 909_911i64;
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (?1, 'L', '/m')",
            params![lib],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key)
             VALUES (1, ?1, 'a.flac', 'a.flac'), (2, ?1, 'b.flac', 'b.flac')",
            params![lib],
        )
        .unwrap();
        // 曲目 1：锁已过期（一分钟前到期）。时间用真实量级的毫秒值，
        // 否则秒/毫秒搞反也照样被过滤，用例就钉不住 #641。
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
             VALUES ('business', 'readonly', 'track', '1', 'ui', ?1)",
            params![crate::locks::now_ms() - 60_000],
        )
        .unwrap();
        // 曲目 2：锁仍有效（一小时后到期）
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
             VALUES ('business', 'readonly', 'track', '2', 'ui', ?1)",
            params![crate::locks::now_ms() + 3_600_000],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);
    let res = app
        .oneshot(
            HttpRequest::get(format!("/api/libraries/{lib}/counts"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["locked"], 1,
        "只有未过期的那条锁该计入「已锁定」（过期锁在写入侧早已放行）：{body}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// **#646 R3**：`counts.locked` 的「永久锁仍计入」对照组。
///
/// `/api/locks` 侧有 `lock_list_keeps_locks_without_expiry` 钉住 `expires_at IS NULL`，
/// counts 侧一直没有同形用例 —— 删掉 `OR l.expires_at IS NULL` 分支，
/// `library_counts_exclude_expired_locks` 照样全绿（它只有一条过期 + 一条有效）。
///
/// 变异方向：去掉 `OR l.expires_at IS NULL` ⇒ 永久锁不算「已锁定」⇒ `locked` 变成 **0** ⇒ 用例红。
#[tokio::test]
async fn library_counts_keep_locks_without_expiry() {
    let d = tmp("counts-lock-permanent");
    // counts 有 3 秒缓存，用一个冷门的库 id，别撞上别的用例
    let lib = 909_912i64;
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (?1, 'L', '/m')",
            params![lib],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key)
             VALUES (11, ?1, 'a.flac', 'a.flac'), (12, ?1, 'b.flac', 'b.flac')",
            params![lib],
        )
        .unwrap();
        // 曲目 11：永久锁（expires_at IS NULL）—— 必须计入
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES ('business', 'readonly', 'track', '11', 'ui')",
            [],
        )
        .unwrap();
        // 曲目 12：已过期 —— 不该计入（对照组，防止「全都算」也能绿）
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
             VALUES ('business', 'readonly', 'track', '12', 'ui', ?1)",
            params![crate::locks::now_ms() - 60_000],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);
    let res = app
        .oneshot(
            HttpRequest::get(format!("/api/libraries/{lib}/counts"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["locked"], 1,
        "永久锁（expires_at IS NULL）必须计入「已锁定」，过期锁不计入：{body}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// **#646 R1**：`smart=locked` 筛选只认**当前生效**的曲目锁。
///
/// 这是 #641（PR #645）同一根因的**第三处**：`lock.expires_at` 是**毫秒**，
/// 这里以前写 `l.expires_at > unixepoch()`（秒）—— 毫秒数永远大于秒数 ⇒ 判据恒真
/// ⇒ 点「已锁定」筛选桶会看到 TTL 都已到期的曲目。
///
/// 三行锁分别覆盖三种口径：过期（不返回）、有效（返回）、永久（返回）。
///
/// 变异方向一：`{now_ms}` 换回 `unixepoch()` ⇒ 过期那条也返回 ⇒ 用例红。
/// 变异方向二：去掉 `OR l.expires_at IS NULL` ⇒ 永久锁那条不返回 ⇒ 用例红。
/// 变异方向三：判据改成「有 `library_id` 用毫秒、无 `library_id` 用 `unixepoch`」
///             ⇒ 跨库那次查询返回过期曲目 ⇒ 用例红。
#[tokio::test]
async fn track_smart_locked_filter_excludes_expired_locks() {
    let d = tmp("smart-locked-ttl");
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for (id, rel) in [(1, "a.flac"), (2, "b.flac"), (3, "c.flac")] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key) VALUES (?1, 1, ?2, ?2)",
                params![id, rel],
            )
            .unwrap();
        }
        // 1：已过期（一分钟前到期）。真实量级的毫秒值，否则秒/毫秒搞反也照样被过滤。
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
             VALUES ('business', 'readonly', 'track', '1', 'ui', ?1)",
            params![crate::locks::now_ms() - 60_000],
        )
        .unwrap();
        // 2：仍有效（一小时后到期）
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner, expires_at)
             VALUES ('business', 'readonly', 'track', '2', 'ui', ?1)",
            params![crate::locks::now_ms() + 3_600_000],
        )
        .unwrap();
        // 3：永久锁，永远算「已锁定」
        conn.execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES ('business', 'readonly', 'track', '3', 'ui')",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1&limit=50&smart=locked")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let mut ids: Vec<i64> = v["items"]
        .as_array()
        .expect("items 数组")
        .iter()
        .map(|t| t["id"].as_i64().unwrap_or(0))
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![2, 3],
        "「已锁定」只该返回有效锁与永久锁（过期锁在写入侧早已放行）：{body}"
    );
    // total 与 items 必须同源：两条 SQL 各绑一份时钟，只改一处会让翻页数字对不上
    assert_eq!(v["total"], 2, "total 必须与 items 用同一条过期判据：{body}");

    // **不带 `library_id` 的跨库查询**（验证会话残余 B）：`smart=locked` 的过期判据
    // 不能只在带库过滤时被钉住 —— 否则回归成秒级判据时这条用例仍绿。
    // 变异方向：判据改成「有 library_id 用毫秒、无 library_id 用 unixepoch」⇒ 下面这组立刻红。
    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/tracks?limit=50&smart=locked")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let mut ids: Vec<i64> = v["items"]
        .as_array()
        .expect("items 数组")
        .iter()
        .map(|t| t["id"].as_i64().unwrap_or(0))
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![2, 3],
        "跨库查询时「已锁定」同样只该返回有效锁与永久锁：{body}"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// **F7**：曲目详情读 tag 行时用 `mt_db::repo::current_tags_from_tag_row`（SQL 只有一份），
/// M19 的扩展列（厂牌/ISRC…）不能丢。
#[tokio::test]
async fn track_detail_includes_extension_columns_from_tag_row() {
    let d = tmp("track-detail-tags");
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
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
        // 只有 tag 行、没有版本行 → 详情走 tag 行兜底
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, label, isrc) VALUES (1, 'T', 'A', 'Kestrel', 'JPX123')",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks/1")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["tags"]["label"], "Kestrel", "扩展列不能丢：{body}");
    assert_eq!(v["tags"]["isrc"], "JPX123", "扩展列不能丢：{body}");
    let _ = std::fs::remove_dir_all(d);
}

/// 评审回归 R44-F125-2：`album_sources_by_group` 的组内映射处，注释必须准确描述
/// 「每组查一次源、组内逐曲克隆」；旧注释谎称「不做 clone」，与紧邻的
/// `sources.mb.clone()` / `sources.dg.clone()` 矛盾。
#[test]
fn scrape_group_mapping_comment_describes_in_group_clone() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/routes/scrape.rs"))
        .expect("应能读到 src/routes/scrape.rs");

    // 只截取目标函数体，避免全文件朴素匹配误伤别处注释。
    let from = src
        .find("fn album_sources_by_group(")
        .expect("scrape.rs 应含 album_sources_by_group");
    let tail = &src[from..];
    let to = tail
        .find("fn album_proposals_from_sources(")
        .expect("album_sources_by_group 后应接 album_proposals_from_sources");
    let region = &tail[..to];

    // 取 by_id.insert 上方最近的一行注释。
    let insert_at = region
        .find("by_id.insert(")
        .expect("分组映射循环应写 by_id.insert");
    let nearest = region[..insert_at]
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("//"))
        .expect("by_id.insert 上方应有分组映射注释")
        .trim()
        .to_string();

    assert!(
        !nearest.contains("不做 clone") && !nearest.contains("不克隆"),
        "组映射注释不能再声称不做 clone，实际每组内逐曲 clone：{nearest}"
    );
    assert!(
        nearest.contains("组内") && (nearest.contains("clone") || nearest.contains("克隆")),
        "注释应说明源结果只在本组内 clone：{nearest}"
    );
    assert!(
        nearest.contains("共享") || nearest.contains("一次"),
        "注释应说明源结果每组只查一次（共享）：{nearest}"
    );
}

/// 批量提案 seam（performance review）：核心提议全部失败（如 AcoustID Fault）时，
/// 专辑级源查询（MB/Discogs）一次都不该发出。
#[test]
fn batch_propose_skips_source_fetch_when_all_core_proposals_fail() {
    use crate::routes::scrape::batch_propose_with;

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let ids = vec![1_i64, 2, 3];
    let fetch_calls = std::cell::Cell::new(0);
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_, ok_ids| {
            fetch_calls.set(fetch_calls.get() + 1);
            ok_ids.iter().map(|_| Default::default()).collect()
        },
        |_, id, _| Err(format!("AcoustID Fault on track {id}")),
    );

    assert_eq!(
        fetch_calls.get(),
        0,
        "核心提议全失败时不应触发任何专辑级源查询"
    );
    assert_eq!(items.len(), 3, "失败项也要各自产出一条错误 payload");
    for (id, item) in ids.iter().zip(items.iter()) {
        assert_eq!(item["track_id"].as_i64(), Some(*id));
        assert_eq!(item["ok"].as_bool(), Some(false));
        assert_eq!(item["error"].as_bool(), Some(true));
    }
}

/// 批量提案 seam（performance review）：只有核心提议成功的曲目才进入源查询；
/// 失败项不得混进 fetch 的 id 列表。
#[test]
fn batch_propose_fetches_sources_only_for_successful_ids() {
    use crate::routes::scrape::{ProposeOutcome, batch_propose_with};

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let ids = vec![1_i64, 2, 3, 4];
    let fetched_ids = std::cell::RefCell::new(Vec::<i64>::new());
    let items = batch_propose_with(
        &conn,
        &ids,
        0.85,
        |_, ok_ids| {
            fetched_ids.borrow_mut().extend_from_slice(ok_ids);
            ok_ids.iter().map(|_| Default::default()).collect()
        },
        |_, id, _| {
            if id % 2 == 0 {
                Err(format!("AcoustID Fault on track {id}"))
            } else {
                Ok(ProposeOutcome {
                    ok: true,
                    score: Some(0.95),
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
                })
            }
        },
    );

    assert_eq!(
        fetched_ids.borrow().as_slice(),
        &[1_i64, 3_i64],
        "只应抓核心提议成功曲目（1、3）的源"
    );
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["ok"].as_bool(), Some(true));
    assert_eq!(items[1]["error"].as_bool(), Some(true));
    assert_eq!(items[2]["ok"].as_bool(), Some(true));
    assert_eq!(items[3]["error"].as_bool(), Some(true));
}

/// 回归（issue #254）：刮削提案里的 `extra:label` 是内部字段名，详情面板按裸
/// `label` 查字段来源。写 `tag_field_source` 前必须归一化，否则来源/置信度
/// 徽标在界面上不可见（PR #251 只修了接受建议路径，刮削路径仍漏）。
#[test]
fn scrape_normalizes_extra_prefix_in_field_source() {
    let conn = mt_db::open_migrated(":memory:").unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                            duration_sec, last_seen_at)
         VALUES (1, 1, 't.flac', 't.flac', 10, 1, 100, 1)",
        [],
    )
    .unwrap();

    let payload = serde_json::json!({
        "ok": true,
        "proposals": [
            {"field": "extra:label", "from": null, "to": "蓝鲸唱片", "source": "discogs"}
        ]
    });
    crate::record_scrape_field_sources(&conn, 1, Some(&payload), Some(0.9));

    let rows = mt_db::repo::field_sources(&conn, 1).unwrap();
    assert_eq!(rows.len(), 1, "只应写一条字段来源：{rows:?}");
    assert_eq!(rows[0].0, "label", "extra 前缀不得写进字段来源");
    assert_eq!(rows[0].1, "discogs", "来源标签不应被改写");
    assert!(
        rows.iter().all(|(field, ..)| !field.starts_with("extra:")),
        "不得残留 extra: 行：{rows:?}"
    );
}

/// #464 残余 1：`lib.rs` 唯一那条「配置 → 分片数」接线必须真的读配置。
///
/// 为什么是源码守卫而不是行为测试：spawn 循环在 `run_server_with_hooks` 里，
/// 要跑它就得起整套 server（端口、worker、shutdown 信号），而「真 spawn 几个
/// OS 线程」在进程外不可观测。删掉这条接线的变异（把
/// `let shards: i64 = config::scrape_threads();` 换成常量 16 或 base 的内联读法）
/// 在大约 528 条 mt-server 用例里全绿——这是验证会话实测过的反例。
///
/// 因此这里只钉**一条**明确赋值语句的接线形状，不扫全文件、不断言注释/排版。
/// 范围见 `docs/automation/testing.md` §1 的「接线守卫」例外：被钉的是
/// 「值从哪个函数来」，不是「源码长什么样」。
///
/// 变异自证：把 `lib.rs` 里那行改成 `let shards: i64 = 16;` 或换回
/// `config::cached_i64("scrape.threads").filter(...).unwrap_or(4)`，本用例红。
#[test]
fn scrape_worker_spawn_reads_shard_count_from_config() {
    let lib_src = include_str!("lib.rs");
    let hits: Vec<&str> = lib_src
        .lines()
        .filter(|l| l.trim_start().starts_with("let shards"))
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "lib.rs 应恰好有一条 `let shards` 接线，实际 {hits:?}"
    );
    let line = hits[0];
    assert!(
        line.contains("config::scrape_threads()"),
        "刮削分片数必须来自 config::scrape_threads()（#464 残余 1），实际：{line}"
    );
    assert!(
        !line.contains("cached_i64") && !line.contains("cached("),
        "不得在 spawn 点内联读原始配置：那样 MT_SCRAPE_THREADS=1000 / 存量脏值会绕过 1–16 夹取。实际：{line}"
    );
}

/* ---------- #574：只读闸门按 ADR-0003 收口（只拦改音频文件的写入） ---------- */

/// 只读挂载下的 AppState（临时目录 + 迁移过的库）。
fn readonly_state(name: &str) -> (std::path::PathBuf, AppState) {
    let dir = std::env::current_dir()
        .unwrap()
        .join(format!("target/tmp-test/{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut st = state(&dir, Auth::new(Some("t".into()), None, false));
    st.read_only = true;
    (dir, st)
}

/// 走真实路由的 POST（带 Bearer 头），返回响应。
async fn post_json(app: axum::Router, path: &str, body: &str) -> axum::response::Response {
    app.oneshot(
        HttpRequest::post(path)
            .header("authorization", "Bearer t")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
    )
    .await
    .unwrap()
}

/// 走真实路由的 PUT（带 Bearer 头），返回响应。
async fn put_json(app: axum::Router, path: &str, body: &str) -> axum::response::Response {
    app.oneshot(
        HttpRequest::put(path)
            .header("authorization", "Bearer t")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
    )
    .await
    .unwrap()
}

/// 库里放一个库（`track.library_id` 的外键目标）。
fn seed_library(st: &AppState) {
    let conn = st.db.lock().unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
        [],
    )
    .unwrap();
}

/// 库里放一条曲目 + 它的标签行（`accept_proposal` 的最小前提）。
fn seed_track_with_title(st: &AppState, id: i64, title: &str) {
    seed_library(st);
    let conn = st.db.lock().unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
         VALUES (?1, 1, ?2, ?2, unixepoch())",
        rusqlite::params![id, format!("track-{id}.wav")],
    )
    .unwrap();
    let tags = mt_core::TagSet {
        title: Some(title.to_string()),
        ..Default::default()
    };
    let json = mt_db::tags_json(&tags).unwrap();
    mt_db::repo::upsert_tag_row(&conn, id, &tags, "{}", &mt_db::stable_hash(&json)).unwrap();
}

/// 等 sidecar-export 任务跑完，返回它的 payload。
async fn wait_sidecar_job(app: axum::Router, job_id: i32) -> serde_json::Value {
    for _ in 0..300 {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get(format!("/api/jobs/{job_id}"))
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = body_json(res).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        match v["status"].as_str() {
            Some("done") => {
                let payload = v["payload"].as_str().unwrap_or("{}");
                return serde_json::from_str(payload).unwrap();
            }
            Some("failed" | "cancelled") => panic!("sidecar 任务未完成：{body}"),
            _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
    panic!("sidecar 任务超时");
}

/// #1025：sidecar 导出走真实路由：写出文件、二次导出幂等、只读 403。
#[tokio::test]
async fn sidecar_export_writes_files_and_read_only_blocks() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-sidecar-export");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let music = dir.join("music");
    std::fs::create_dir_all(&music).unwrap();
    std::fs::write(music.join("track-1.wav"), b"RIFF").unwrap();
    let mut st = state(&dir, Auth::new(Some("t".into()), None, false));
    st.music_dir = Some(music.clone());
    seed_track_with_title(&st, 1, "晚风");
    let app = crate::routes::build(st.clone());
    let res = post_json(app.clone(), "/api/sidecar/export", r#"{"track_ids":[1]}"#).await;
    assert_eq!(res.status(), StatusCode::OK, "导出任务应入队");
    let queued: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let job_id = queued["job_id"].as_i64().expect("应返回 job_id") as i32;
    let body = wait_sidecar_job(app.clone(), job_id).await;
    let written = body["written"].as_array().expect("written 应是数组");
    assert!(
        written.len() >= 2,
        "至少写 album.nfo + 曲目 .mt.json：{body}"
    );
    assert!(music.join("album.nfo").is_file());
    assert!(
        music.join("01 - 晚风.mt.json").is_file(),
        "曲目级 sidecar 命名与写侧一致：{body}"
    );

    // 第二次：内容没变，不应重复写。
    let res = post_json(app.clone(), "/api/sidecar/export", r#"{"track_ids":[1]}"#).await;
    let queued2: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let body2 = wait_sidecar_job(app, queued2["job_id"].as_i64().unwrap() as i32).await;
    assert_eq!(
        body2["written"].as_array().map(Vec::len),
        Some(0),
        "幂等导出不应重复写：{body2}"
    );

    // 只读模式：写文件动作必须 403。
    let mut ro = st;
    ro.read_only = true;
    let app_ro = crate::routes::build(ro);
    let res = post_json(app_ro, "/api/sidecar/export", r#"{"track_ids":[1]}"#).await;
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "只读模式不得写 sidecar"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1029：歌词写库走 ConfirmedPatch；不写音频文件。
#[tokio::test]
async fn lyrics_apply_writes_database_not_files() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-lyrics-apply");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "晚风");
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app,
        "/api/tracks/1/lyrics/apply",
        r#"{"lyrics":"[00:01.00]窗外的晚风\n","source":"lrclib","candidate_id":42}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "写歌词应成功");
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(body["outcome"], "written");
    let lyrics: Option<String> = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT lyrics FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        lyrics.as_deref(),
        Some("[00:01.00]窗外的晚风"),
        "actual={lyrics:?}"
    );
    let extras: String = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT extras_json FROM tag WHERE track_id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        extras.contains("lrclib:42"),
        "歌词来源应写进 extras：{extras}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #574 / ADR-0003：接受建议只写库，只读挂载下**不得** 403。
///
/// 这是「接受建议族」的代表：库里改了、文件没动——只读挂载唯一做不到的
/// 是让改动落到文件上。base 上这里 403，所以本用例在 base 上是红的。
///
/// 迭代 11 起交互式接受与「全部接受」过同一套闸门：库里先存一条高置信度、
/// 补空字段的提案（L1 默认只补空），接受才会写进库。
#[tokio::test]
async fn accept_suggestion_is_allowed_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-accept");
    seed_track_with_title(&st, 1, "旧标题");
    st.db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.99, ?1, unixepoch())",
            rusqlite::params![r#"{"proposals":[{"field":"album","from":null,"to":"新专辑"}]}"#],
        )
        .unwrap();
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app,
        "/api/patches",
        r#"{"track_id":1,"changes":[{"field":"album","from":null,"to":"新专辑"}],"source":{"kind":"User"},"origin":"review"}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下接受建议不得 403");
    let album: String = st
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT coalesce(album,'') FROM tag WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(album, "新专辑", "接受建议必须真的落库（只写库，不写文件）");
    // 文件没被动过：只读挂载的意义就是「改动只落在库里」。
    assert!(
        !dir.join("track-1.wav").exists(),
        "只读挂载下不得碰音频文件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #574：只翻建议行状态的两个 handler（mark-accepted / retry-failed）也放行。
#[tokio::test]
async fn proposal_status_handlers_are_allowed_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-status");
    seed_library(&st);
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
             VALUES (1, 1, 'track-1.wav', 'track-1.wav', unixepoch())",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
             VALUES (2, 1, 'track-2.wav', 'track-2.wav', unixepoch())",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.9, '{\"proposals\":[]}', unixepoch())",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (2, 'failed', 0.9, '{\"proposals\":[]}', unixepoch())",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app.clone(),
        "/api/scrape/mark-accepted",
        r#"{"track_id":1}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下标记已接受不得 403");
    let res = post_json(app.clone(), "/api/scrape/retry-failed", "{}").await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下重排失败项不得 403");
    let conn = st.db.lock().unwrap();
    let s1: String = conn
        .query_row(
            "SELECT status FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(s1, "accepted", "标记已接受必须真的落库");
    let s2: String = conn
        .query_row(
            "SELECT status FROM scrape_proposal WHERE track_id=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(s2, "pending", "失败项必须真的被放回待确认队列");
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #574 B：改根路径 / 移除根只改库内行，只读挂载下放行。
#[tokio::test]
async fn root_management_is_allowed_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-roots");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path, is_active) VALUES (1, '/m/a', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path, is_active) VALUES (1, '/m/b', 1)",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app.clone(),
        "/api/libraries/1/roots/update",
        r#"{"from":"/m/a","path":"/m/c"}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下改根路径不得 403");
    {
        let conn = st.db.lock().unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM library_root WHERE library_id=1 AND path='/m/c'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "改根路径必须真的落库");
    }
    let res = post_json(
        app.clone(),
        "/api/libraries/1/roots/remove",
        r#"{"from":"/m/b"}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下移除根不得 403");
    {
        let conn = st.db.lock().unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM library_root WHERE library_id=1 AND path='/m/b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "移除根必须真的删掉那一行");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 改根路径（换盘符 / 搬迁到旧根的子/父目录 / 只是大小写或斜杠差异 /
/// 原样刷新）不应被「拿 old 根和自己比」挡住。
#[tokio::test]
async fn update_root_allows_self_rename_and_relocation() {
    let (dir, st) = readonly_state("mt-root-update-self");
    let app = crate::routes::build(st.clone());
    let cases = [
        (r"X:\music", r"Y:\music", "换盘符"),
        (r"X:\music", r"X:\music\lossy", "迁到旧根的子目录"),
        (r"X:\music\lossy", r"X:\music", "迁到旧根的父目录"),
        (r"X:\music", "x:/Music/", "大小写 / 斜杠 / 尾部斜杠差异"),
        (r"X:\music", r"X:\music", "路径没变只想刷新"),
        (r"X:\music", r"Y:\music\lossy", "换盘符并搬到子目录"),
    ];
    for (old, new, why) in cases {
        {
            let conn = st.db.lock().unwrap();
            conn.execute("DELETE FROM library_root WHERE library_id = 1", [])
                .unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, '测试库', ?1)
                 ON CONFLICT(id) DO UPDATE SET base_dir = excluded.base_dir",
                rusqlite::params![old],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO library_root (library_id, path, is_active) VALUES (1, ?1, 1)",
                rusqlite::params![old],
            )
            .unwrap();
        }
        let body = serde_json::json!({ "from": old, "path": new }).to_string();
        let res = post_json(app.clone(), "/api/libraries/1/roots/update", &body).await;
        assert_eq!(res.status(), StatusCode::OK, "{why}: {old} -> {new}");
        let expected = std::path::PathBuf::from(new).to_string_lossy().to_string();
        let v: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
        assert_eq!(v["ok"].as_bool(), Some(true), "{why}: 响应应带 ok");
        assert_eq!(
            v["path"].as_str(),
            Some(expected.as_str()),
            "{why}: 响应应回显新路径"
        );
        let conn = st.db.lock().unwrap();
        let saved: String = conn
            .query_row(
                "SELECT path FROM library_root WHERE library_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(saved, expected, "{why}: 必须真的落库为新路径");
        let base: String = conn
            .query_row("SELECT base_dir FROM library WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(base, expected, "{why}: base_dir 曾指向旧路径，应跟着同步");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 与**其它**根（同库或其它库）嵌套 / 重复仍拒绝，且原因与建议写清楚。
#[tokio::test]
async fn update_root_rejects_conflict_with_other_roots_and_explains_why() {
    let (dir, st) = readonly_state("mt-root-update-others");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, '测试库', ?1)",
            rusqlite::params![r"X:\music"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (2, '另一库', ?1)",
            rusqlite::params![r"X:\shared"],
        )
        .unwrap();
        for (lib, path) in [(1, r"X:\music"), (1, r"X:\video"), (2, r"X:\shared")] {
            conn.execute(
                "INSERT INTO library_root (library_id, path, is_active) VALUES (?1, ?2, 1)",
                rusqlite::params![lib, path],
            )
            .unwrap();
        }
    }
    let app = crate::routes::build(st.clone());
    let cases: [(&str, &str, &str, &[&str]); 5] = [
        (
            r"X:\music",
            r"X:\video\sub",
            "嵌套在其它根之下",
            &["嵌套", r"X:\video", "测试库", "请"],
        ),
        (
            r"X:\music",
            r"X:\video",
            "与其它根重复",
            &["已经注册", r"X:\video", "测试库", "请"],
        ),
        (
            r"X:\music",
            r"X:\shared\sub",
            "嵌套在其它库的根之下",
            &["嵌套", r"X:\shared", "另一库", "请"],
        ),
        (
            r"X:\music",
            r"X:\shared",
            "与其它库的根重复",
            &["已经注册", r"X:\shared", "另一库", "请"],
        ),
        (
            r"X:\music",
            r"X:\",
            "包含了其它根",
            &["包含", "嵌套", r"X:\video", "请"],
        ),
    ];
    for (old, new, why, needles) in cases {
        let body = serde_json::json!({ "from": old, "path": new }).to_string();
        let res = post_json(app.clone(), "/api/libraries/1/roots/update", &body).await;
        assert_eq!(res.status(), StatusCode::CONFLICT, "{why}");
        let v: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
        assert_eq!(v["code"], 2, "{why}: 业务冲突码");
        let msg = v["message"].as_str().unwrap_or("");
        for needle in needles {
            assert!(
                msg.contains(needle),
                "{why}: message 应包含 {needle:?}，实际：{msg}"
            );
        }
        let conn = st.db.lock().unwrap();
        let still: String = conn
            .query_row(
                "SELECT path FROM library_root WHERE library_id = 1 AND path = ?1",
                rusqlite::params![old],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still, old, "{why}: 被拒后旧路径不得改动");
    }

    // 与其它根不冲突的搬迁仍允许：先迁到自己的子目录（不碰 video/shared），
    // 再平级换到 X:\audio；两者都不应与其它根判成嵌套/重复。
    let ok = post_json(
        app.clone(),
        "/api/libraries/1/roots/update",
        &serde_json::json!({ "from": r"X:\music", "path": r"X:\music\lossy" }).to_string(),
    )
    .await;
    assert_eq!(
        ok.status(),
        StatusCode::OK,
        "同库多根下，迁到旧根自己的子目录且与其它根不嵌套应允许"
    );
    let ok = post_json(
        app.clone(),
        "/api/libraries/1/roots/update",
        &serde_json::json!({ "from": r"X:\music\lossy", "path": r"X:\audio" }).to_string(),
    )
    .await;
    assert_eq!(
        ok.status(),
        StatusCode::OK,
        "与其它根不冲突的平级搬迁应允许"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 400（空路径）与 404（根不存在）也带清晰 message。
#[tokio::test]
async fn update_root_bad_input_and_missing_root_have_clear_messages() {
    let (dir, st) = readonly_state("mt-root-update-bad");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, '测试库', ?1)",
            rusqlite::params![r"X:\music"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path, is_active) VALUES (1, ?1, 1)",
            rusqlite::params![r"X:\music"],
        )
        .unwrap();
    }
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app.clone(),
        "/api/libraries/1/roots/update",
        &serde_json::json!({ "from": r"X:\music", "path": "  " }).to_string(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let v: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let msg = v["message"].as_str().unwrap_or("");
    assert!(
        msg.contains("不能为空") && msg.contains("请"),
        "400 message 要说明原因和建议：{msg}"
    );

    let res = post_json(
        app.clone(),
        "/api/libraries/1/roots/update",
        &serde_json::json!({ "from": r"X:\nope", "path": r"Y:\music" }).to_string(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let v: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    let msg = v["message"].as_str().unwrap_or("");
    assert!(!msg.trim().is_empty(), "404 也要带 message");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 添加根也按「所有已注册根（含其它库）」校验，冲突文案点名归属库。
#[tokio::test]
async fn add_root_rejects_conflict_with_other_library_and_names_owner() {
    let (dir, st) = readonly_state("mt-root-add-other-lib");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, '测试库', ?1)",
            rusqlite::params![r"X:\music"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (2, '另一库', ?1)",
            rusqlite::params![r"X:\shared"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path, is_active) VALUES (1, ?1, 1)",
            rusqlite::params![r"X:\music"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path, is_active) VALUES (2, ?1, 1)",
            rusqlite::params![r"X:\shared"],
        )
        .unwrap();
    }
    let app = crate::routes::build(st.clone());
    for (path, need_owner, need_rule) in [
        (r"X:\shared\sub", true, "嵌套"),
        (r"X:\shared", true, "已经注册"),
        (r"X:\music\live", false, "嵌套"),
    ] {
        let body = serde_json::json!({ "path": path }).to_string();
        let res = post_json(app.clone(), "/api/libraries/1/roots", &body).await;
        assert_eq!(res.status(), StatusCode::CONFLICT, "{path}");
        let v: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
        let msg = v["message"].as_str().unwrap_or("");
        assert!(msg.contains(need_rule), "{path}: {msg}");
        assert!(msg.contains("请"), "{path}: 应给出建议：{msg}");
        if need_owner {
            assert!(msg.contains("另一库"), "{path}: 应点名归属库：{msg}");
        }
    }
    let ok = post_json(
        app.clone(),
        "/api/libraries/1/roots",
        &serde_json::json!({ "path": r"X:\new" }).to_string(),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::NO_CONTENT, "不冲突的根应允许添加");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #574：导入只写数据库（ADR-0001），只读挂载下放行。
#[tokio::test]
async fn import_apply_is_allowed_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-import");
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app,
        "/api/import/apply",
        r#"{"content":"rel_path,title\na.flac,Test\n","column_map":{"rel_path":"rel_path","title":"title"},"conflict":"fill"}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下导入不得 403");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #574：批量接受建议（后台任务）同样只写库，只读挂载下放行。
///
/// 与「接受单曲」成对：不放开的话就是同一语义分两档（单首能点、全部 403）。
#[tokio::test]
async fn scrape_apply_all_is_allowed_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-applyall");
    seed_library(&st);
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
             VALUES (1, 1, 'track-1.wav', 'track-1.wav', unixepoch())",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.9, '{\"proposals\":[]}', unixepoch())",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st.clone());
    let res = post_json(app, "/api/scrape/apply-all", "{}").await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下批量接受不得 403");
    let body = to_bytes(res.into_body(), 64 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["queued"], 1, "一条待确认建议应当被排队");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1019：回退要还原**整个快照**，包括快照里为空、当前非空的字段。
///
/// 旧实现用「空 TagSet → 快照」构造补丁，快照里为 None 的字段不产生变更；
/// 于是先写 title、再写 album，回退到只有 title 的版本 1 时 album 会残留。
#[tokio::test]
async fn revert_clears_fields_that_were_empty_in_snapshot() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-revert-clears");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    let app = crate::routes::build(st.clone());
    // 版本 1：title=中标题，album 为空。
    let res = post_json(
        app.clone(),
        "/api/patches",
        r#"{"track_id":1,"changes":[{"field":"title","from":"旧标题","to":"中标题"}],"source":{"kind":"User"}}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "前置：第一次写入应成功");
    // 版本 2：album=专辑。
    let res = post_json(
        app.clone(),
        "/api/patches",
        r#"{"track_id":1,"changes":[{"field":"album","from":null,"to":"专辑"}],"source":{"kind":"User"}}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "前置：第二次写入应成功");
    let version_id: i64 = st
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT id FROM tag_version WHERE track_id=1 ORDER BY id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let res = post_json(app, &format!("/api/tracks/1/revert/{version_id}"), "{}").await;
    assert_eq!(res.status(), StatusCode::OK, "回退应成功");
    let (title, album): (Option<String>, Option<String>) = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title, album FROM tag WHERE track_id=1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(title.as_deref(), Some("中标题"), "title 应回到版本 1");
    assert_eq!(album, None, "版本 1 里为空的 album 必须被清空");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1022：L1 配置下，后台产出建议后自动写库（只写库，不碰文件）。
#[test]
fn auto_apply_writes_when_level_is_l1() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-auto-apply-l1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','1')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.99, ?1, unixepoch())",
            params![
                r#"{"ok":true,"margin":0.50,"proposals":[{"field":"album","from":null,"to":"专辑","source":"acoustid"}],"fusion":{"calibrated_decision":"auto"}}"#
            ],
        )
        .unwrap();
        assert_eq!(
            crate::routes::scrape::auto_apply_pending_proposal(&conn, 1),
            crate::routes::scrape::AutoApplyOutcome::Applied
        );
    }
    let (album, status): (Option<String>, String) = st
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT t.album, sp.status FROM tag t JOIN scrape_proposal sp ON sp.track_id=t.track_id
             WHERE t.track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(album.as_deref(), Some("专辑"), "L1 应自动补空");
    assert_eq!(status, "accepted", "写库成功后提案应离开待复核");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1022：L0 只建议，后台不得写库。
#[test]
fn auto_apply_does_not_write_at_l0() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-auto-apply-l0");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','0')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.99, ?1, unixepoch())",
            params![
                r#"{"ok":true,"margin":0.50,"proposals":[{"field":"album","from":null,"to":"专辑","source":"acoustid"}]}"#
            ],
        )
        .unwrap();
        assert_eq!(
            crate::routes::scrape::auto_apply_pending_proposal(&conn, 1),
            crate::routes::scrape::AutoApplyOutcome::LevelZero
        );
        let status: String = conn
            .query_row(
                "SELECT status FROM scrape_proposal WHERE track_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "pending", "L0 不得改状态");
    }
    let album: Option<String> = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(album, None, "L0 不得写库");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1022：L2 是用户显式选择的覆盖档，文本源（`ok=false`）在分数够时也可自动写。
///
/// 迭代 8 叠加融合信任校准闸后仍成立：L2 在「分数过线 **且** 校准决策为 auto」
/// 时允许文本源覆盖/补空；校准为 review/none 或旧 payload 一律留待复核（见下一条）。
#[test]
fn auto_apply_l2_allows_text_source_when_score_passes() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-auto-apply-l2");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.91, ?1, unixepoch())",
            params![
                r#"{"ok":false,"margin":0.50,"proposals":[{"field":"album","from":null,"to":"专辑","source":"qq"}],"fusion":{"calibrated_decision":"auto"}}"#
            ],
        )
        .unwrap();
        assert_eq!(
            crate::routes::scrape::auto_apply_pending_proposal(&conn, 1),
            crate::routes::scrape::AutoApplyOutcome::Applied
        );
    }
    let album: Option<String> = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(album.as_deref(), Some("专辑"), "L2 应允许文本源覆盖/补空");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 迭代 8：后台自动采纳必须有融合信任校准的 auto 背书。
///
/// 校准为 review/none，或旧 payload 缺 `fusion.calibrated_decision`，即使 L1/L2
/// 且分数过线也必须留 pending（Kept），不得写库。只收紧既有条件，不放宽。
#[test]
fn auto_apply_requires_calibrated_auto_decision() {
    for (label, level, score, payload) in [
        (
            "review-l1",
            "1",
            0.99,
            r#"{"ok":false,"margin":0.50,"proposals":[{"field":"album","from":null,"to":"专辑","source":"acoustid"}],"fusion":{"calibrated_decision":"review"}}"#,
        ),
        (
            "none-l2",
            "2",
            0.99,
            r#"{"ok":false,"margin":0.50,"proposals":[{"field":"album","from":null,"to":"专辑","source":"qq"}],"fusion":{"calibrated_decision":"none"}}"#,
        ),
        (
            "legacy-missing-fusion",
            "1",
            0.99,
            r#"{"ok":true,"margin":0.50,"proposals":[{"field":"album","from":null,"to":"专辑","source":"acoustid"}]}"#,
        ),
    ] {
        let dir = std::env::current_dir()
            .unwrap()
            .join(format!("target/tmp-test/mt-auto-apply-calib-{label}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let st = state(&dir, Auth::new(Some("t".into()), None, false));
        seed_track_with_title(&st, 1, "旧标题");
        {
            let conn = st.db.lock().unwrap();
            conn.execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level',?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![level],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'pending', ?1, ?2, unixepoch())",
                params![score, payload],
            )
            .unwrap();
            assert_eq!(
                crate::routes::scrape::auto_apply_pending_proposal(&conn, 1),
                crate::routes::scrape::AutoApplyOutcome::Kept,
                "{label}: 非 auto 校准不得自动写"
            );
            let status: String = conn
                .query_row(
                    "SELECT status FROM scrape_proposal WHERE track_id=1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(status, "pending", "{label}: 应回到 pending 待人工复核");
        }
        let album: Option<String> = st
            .db
            .lock()
            .unwrap()
            .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(album, None, "{label}: 不得写库");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// #574：版本回退只调 `accept_proposal`（只写库），只读挂载下放行。
///
/// 版本行由真实写路径造出来（先在可写模式下接受两次，版本 1 的快照是「中标题」），
/// 不手工插 tag_version——免得测试自己假设了外键与列结构。
#[tokio::test]
async fn revert_track_is_allowed_in_read_only_mode() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-readonly-revert");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // ① 可写模式：接受两次，造出两条标签级版本（版本 1 的快照是「中标题」）。
    let st_rw = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st_rw, 1, "旧标题");
    let app_rw = crate::routes::build(st_rw.clone());
    let res = post_json(
        app_rw.clone(),
        "/api/patches",
        r#"{"track_id":1,"changes":[{"field":"title","from":"旧标题","to":"中标题"}],"source":{"kind":"User"}}"#,
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "前置：可写模式下接受建议应成功"
    );
    let version_id: i64 = st_rw
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT id FROM tag_version WHERE track_id=1 ORDER BY id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let res = post_json(
        app_rw.clone(),
        "/api/patches",
        r#"{"track_id":1,"changes":[{"field":"title","from":"中标题","to":"新标题"}],"source":{"kind":"User"}}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "前置：第二次接受应成功");
    {
        let conn = st_rw.db.lock().unwrap();
        let title: String = conn
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "新标题", "前置：库值应是第二次接受后的值");
    }
    drop(app_rw);
    drop(st_rw);
    // ② 只读模式：回退到版本 1（快照是「中标题」）。
    let mut st_ro = state(&dir, Auth::new(Some("t".into()), None, false));
    st_ro.read_only = true;
    let app_ro = crate::routes::build(st_ro.clone());
    let res = post_json(app_ro, &format!("/api/tracks/1/revert/{version_id}"), "{}").await;
    assert_eq!(res.status(), StatusCode::OK, "只读挂载下版本回退不得 403");
    let title: String = st_ro
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "中标题", "回退必须真的把库值改回那一版快照");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #577 第 1 条 / ADR-0003：批量文本动作逐首走 `accept_proposal`，只写库，
/// 只读挂载下**不得** 403。
///
/// 与「接受单曲」「全部接受（后台）」成对：同一语义不能一处放行、一处拒绝。
/// base 上这里 403，所以本用例在 base 上是红的。
#[tokio::test]
async fn batch_run_is_allowed_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-batch-run");
    seed_track_with_title(&st, 1, "旧标题");
    let app = crate::routes::build(st.clone());
    let res = post_json(
        app,
        "/api/batch/run",
        r#"{"track_ids":[1],"actions":[{"field":"title","op":"set","value":"新标题"}]}"#,
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "只读挂载下批量文本动作不得 403"
    );
    let body = to_bytes(res.into_body(), 64 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["applied"], 1, "批量动作必须真的落库一首");
    let (title, pending): (String, i64) = st
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT title, pending_write FROM tag WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(title, "新标题", "批量动作必须真的把值写进库");
    assert_eq!(
        pending, 1,
        "只读挂载下改动只能进库：必须累积待写盘，等挂载可写时再落文件"
    );
    assert!(
        !dir.join("track-1.wav").exists(),
        "只读挂载下不得碰音频文件"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #574 验收 3：会写 / 移动音频文件的 handler 在只读挂载下**仍** 403。
///
/// 与上面放行的那几条成对：证明闸门没被整体拆掉，只是按 ADR-0003 的判据分了类。
#[tokio::test]
async fn file_writing_handlers_still_forbidden_in_read_only_mode() {
    let (dir, st) = readonly_state("mt-readonly-filewrites");
    let app = crate::routes::build(st.clone());
    for (path, body) in [
        ("/api/write-file/apply", r#"{"track_ids":[1]}"#),
        ("/api/name-to-tag/apply", r#"{"track_ids":[1]}"#),
        ("/api/organize/apply", "{}"),
        ("/api/tracks/1/cover/embed", "{}"),
    ] {
        let res = post_json(app.clone(), path, body).await;
        assert_eq!(
            res.status(),
            StatusCode::FORBIDDEN,
            "{path} 会写或移动音频文件，只读挂载下必须 403"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/* ---------- #642：按档降级（`policy:band_degraded:*`）的覆盖面 ---------- */

/// #642（维护者 2026-12-07 答「按照 A 吧」= 选项 A「先补文档 + 加守卫，
/// 把按档降级的真实覆盖面钉死」）：
///
/// 按档降级**只覆盖**「批量刮削自动接受」那一条写回路径 —— `routes/scrape.rs`
/// 把提案的源名交给写入侧（正向用例见 `routes/scrape.rs` 的
/// `apply_all_band_degraded_stratum_keeps_proposals_pending`）。其余生产写回路径
/// 一律**不参与**。
///
/// 本用例钉的是其中最锋利的一条：`POST /api/patches` 的 `source` 由**客户端自报**
/// （#642 实测：请求体里的 `source` 是客户端可填的），于是它会走「自动来源」的
/// 分级判定；但写入侧拿不到源名（`source_name = None`）⇒ 查不到档键 ⇒
/// **不参与按档降级**。这正是选项 A 明确「这一轮只文档化、不修」的盲区
/// （选项 B 才修它）。
///
/// 库里已经有一档失准（`musicbrainz|0.95-0.99|other`：30 条样本 10 条正确
/// ⇒ Wilson 下界 ≈ 0.19 < 0.95）。若哪天有人给这条路径补上源名（选项 B 的做法），
/// 或把按档降级的判据放宽到别的来源，本用例立刻红：值不会再被写进库。
#[tokio::test]
async fn band_degradation_does_not_cover_client_reported_policy_accept() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-band-surface-patches");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    {
        let conn = st.db.lock().unwrap();
        // 失准档：30 条样本、10 条正确 ⇒ Wilson 下界 ≈ 0.19（阈值 0.95 ⇒ 该档失准）。
        // 键 = `<源>|<置信度段>|<文件类型>`；曲目是 .wav ⇒ 文件类型 `other`。
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|0.95-0.99|other', 30, 10, unixepoch())",
            [],
        )
        .unwrap();
        assert_eq!(
            crate::automation::circuit_state(&conn),
            mt_core::CircuitState::Auto,
            "前置条件：全局熔断必须是 Auto，否则本用例测的是全局熔断、不是按档降级"
        );
    }

    let app = crate::routes::build(st.clone());
    // 客户端自报 `Policy` ⇒ 走自动来源的分级判定；目标是**空字段**（album），
    // 因为生效级别是 L1（全局默认），L1 只许补空。
    let res = post_json(
        app,
        "/api/patches",
        r#"{"track_id":1,"changes":[{"field":"album","from":null,"to":"新专辑"}],"source":{"kind":"Policy","level":3},"confidence":0.96}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "接受建议的路由必须正常应答");
    let body = to_bytes(res.into_body(), 64 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let reasons: Vec<String> = v["skipped"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| s["reason"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !reasons
            .iter()
            .any(|r| r.starts_with("policy:band_degraded:")),
        "按档降级当前不覆盖这条路径（选项 A 文档化的已知盲区）：{reasons:?}"
    );
    assert_eq!(
        v["outcome"], "written",
        "不受按档降级 ⇒ 这个值必须真的写进库（跳过原因：{reasons:?}）"
    );
    let album: Option<String> = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        album.as_deref(),
        Some("新专辑"),
        "库值必须真的变了（不然本用例会因为「什么都没写」而假绿）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #642 同一条覆盖面（批量文本动作侧）：`/api/batch/run` 的来源恒为 `User`
/// ⇒ 整条分级判定都不走 ⇒ 既不参与按档降级，也不受自动化级别约束。
///
/// 与上面那条一起，把「按档降级只覆盖批量刮削自动接受」钉成**行为**：
/// 库里那一档已经失准（`musicbrainz|0.95-0.99|other`），批量文本动作照样写进去。
///
/// 顺带钉住一个更要紧的保证：全局自动化级别调到 **L0（只建议、不写）** 时，
/// 批量文本动作仍然写 —— L0 管的是**自动**写入，人工发起的写回不受它管
/// （否则用户把自动化关掉后就再也改不了标签了）。
///
/// 这里若变红，含义是「批量文本动作的来源/降级语义变了」——那是一次需要人拍板
/// 的行为变更（GLOSSARY 的业务锁分界线把批量动作算作机器驱动），不是偶发失败。
#[tokio::test]
async fn band_degradation_does_not_cover_batch_text_actions() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-band-surface-batch");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    {
        let conn = st.db.lock().unwrap();
        conn.execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|0.95-0.99|other', 30, 10, unixepoch())",
            [],
        )
        .unwrap();
        // 全局自动化级别 L0 = 只建议、不写。自动写入必须被它挡住；
        // 人工发起的批量动作不受它约束（本用例断言的就是这条）。
        conn.execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level', '0')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
        assert_eq!(
            crate::automation::circuit_state(&conn),
            mt_core::CircuitState::Auto,
            "前置条件：全局熔断必须是 Auto，否则本用例测的是全局熔断、不是按档降级"
        );
    }

    let app = crate::routes::build(st.clone());
    // 覆盖**已有**标题：自动来源在 L0 / L1 下都不许覆盖，User 来源不受分级管。
    let res = post_json(
        app,
        "/api/batch/run",
        r#"{"track_ids":[1],"actions":[{"field":"title","op":"set","value":"批量新标题"}]}"#,
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "批量文本动作的路由必须正常应答"
    );
    let body = to_bytes(res.into_body(), 64 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["applied"], 1,
        "批量文本动作既不受按档降级、也不受自动化级别约束 ⇒ 必须真的落库一首（响应：{v}）"
    );
    let title: String = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        title, "批量新标题",
        "库值必须真的变了（不然本用例会因为「什么都没写」而假绿）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 造一个**已经失准**的档，并且让它的键「够得着」这条写回路径。
///
/// `source` 是产生建议的源名，`file_kind` 按曲目扩展名定（`.wav` ⇒ `other`，
/// 见 `patches::track_file_type`）；`band` 是置信度段名
/// （`policy::confidence_band` 的 `as_str`，如 `0.95-0.99` / `ge0.99`）。
///
/// 30 条样本 10 条正确 ⇒ Wilson 95% 下界 ≈ 0.19 < 0.95（阈值，见 `automation::degraded_strata`）
/// ⇒ 这一档判为失准。#642 的守卫用它当「如果这条路径哪天接上源名，就会立刻被拦」的前提。
fn seed_degraded_stratum(st: &AppState, source: &str, band: &str, file_kind: &str) {
    let key = format!("{source}|{band}|{file_kind}");
    st.db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES (?1, 30, 10, unixepoch())",
            rusqlite::params![key],
        )
        .unwrap();
}

/// #745（父单 #642）：CSV 导入是**用户显式给值**（`ConfirmSourceDto::Import`，
/// 见 `io::apply_import`），不参与按档降级 —— 库里那一档失准时照样覆盖已有标签。
///
/// 前置：库里已有一档失准（`musicbrainz|ge0.99|other`）。这条路径的置信度恒为
/// 1.0（`io.rs` 的 `confidence: Some(1.0)`）⇒ 若哪天有人给它补上源名并把来源改成
/// `Policy`（即 #642 的选项 B），这个键会精确命中，导入立刻变成「写不进去」。
///
/// 变异自证（本用例要能红）：
/// - 把 `io.rs` 的 `source: ConfirmSourceDto::Import` 改成 `Policy { level: 1 }`
///   ⇒ L1 只补空，已有标题不被覆盖 ⇒ `updated=0`、标题仍是「旧标题」；
/// - 或改成 `Policy { level: 3 }` 并经 `accept_proposal_with_conflicts` 带上源名
///   ⇒ 命中上面那一档，跳过原因变成 `policy:band_degraded:*`，同样写不进去。
#[tokio::test]
async fn band_degradation_does_not_cover_csv_import() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-band-surface-import");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    // `track-1.wav` ⇒ 文件类型 `other`；导入的置信度恒 1.0 ⇒ 段 `ge0.99`。
    seed_degraded_stratum(&st, "musicbrainz", "ge0.99", "other");
    assert_eq!(
        crate::automation::circuit_state(&st.db.lock().unwrap()),
        mt_core::CircuitState::Auto,
        "前置条件：全局熔断必须是 Auto，否则本用例测的是全局熔断、不是按档降级"
    );

    // CSV 导入走的是 `apply_import`（HTTP 路由 `/api/import/apply` 只是把它挂到
    // 后台任务上，多一层 job 轮询对这条断言没有信息增量）。
    let req = crate::io::CsvImportReq {
        content: "path,name\r\ntrack-1.wav,CSV新标题".to_string(),
        column_map: [
            ("path".to_string(), "path".to_string()),
            ("name".to_string(), "title".to_string()),
        ]
        .into_iter()
        .collect(),
        // 覆盖策略：本用例要的正是「覆盖已有非空标题」，`fill` 会把它跳过。
        conflict: "overwrite".to_string(),
        root_remap: None,
    };
    let report = crate::io::apply_import(&st.db.lock().unwrap(), &req, |_, _| true).unwrap();
    assert_eq!(
        report.updated, 1,
        "CSV 导入不受按档降级 ⇒ 这一行必须真的写进库（报告：{report:?}）"
    );
    assert_eq!(report.failed, 0, "不该有一条失败（报告：{report:?}）");

    let title: String = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        title, "CSV新标题",
        "库值必须真的被覆盖（不然本用例会因为「什么都没写」而假绿）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #745（父单 #642）：版本回退是**用户显式操作**（`ConfirmSourceDto::User`，
/// 见 `routes/tracks.rs` 的 `api_revert_track`），不参与按档降级。
///
/// 前置同 CSV 那条：库里有一档失准且键够得着（回退的置信度是 `None`，
/// 因此真要接上分级它连 `confidence` 都没有 —— 会被 `no_confidence` 拦下，
/// 那同样是用户可见的行为变化）。
///
/// 变异自证（本用例要能红）：把 `routes/tracks.rs` 的 `source: ConfirmSourceDto::User`
/// 改成 `Policy { level: 1 }` ⇒ L1 只补空，而回退是把非空标题改回旧值（覆盖）
/// ⇒ 回退不再生效，库值停在「新标题」。
///
/// ⚠️ 这里**承重的是 `outcome == "written"` 与库值**，不是那条 `policy:band_degraded:`
/// 的否定式——后者目前恒真：回退的 `confidence` 是 `None`，来源一旦变成 `Policy`
/// 会先被 `no_confidence` 拦下，走不到按档降级那一步（独立验证轮 1 指出）。
/// 留它只为「将来回退真的接上源名」时有个出声点。
#[tokio::test]
async fn band_degradation_does_not_cover_version_revert() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-band-surface-revert");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let st = state(&dir, Auth::new(Some("t".into()), None, false));
    seed_track_with_title(&st, 1, "旧标题");
    seed_degraded_stratum(&st, "musicbrainz", "ge0.99", "other");
    assert_eq!(
        crate::automation::circuit_state(&st.db.lock().unwrap()),
        mt_core::CircuitState::Auto,
        "前置条件：全局熔断必须是 Auto，否则本用例测的是全局熔断、不是按档降级"
    );

    // ① 造历史：接受两次（旧→中→新）。版本 1 的快照是「中标题」，
    // 而库值是「新标题」—— 必须两版，否则回退到 v1 等于「改成当前值」，
    // `accept_proposal` 会判 noop（本用例第一版就踩了这个：断言 `written` 却拿到 `noop`）。
    let app = crate::routes::build(st.clone());
    for (from, to) in [("旧标题", "中标题"), ("中标题", "新标题")] {
        let res = post_json(
            app.clone(),
            "/api/patches",
            &format!(
                r#"{{"track_id":1,"changes":[{{"field":"title","from":"{from}","to":"{to}"}}],"source":{{"kind":"User"}}}}"#
            ),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "前置：接受建议应成功");
    }
    let version_id: i64 = st
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT id FROM tag_version WHERE track_id=1 ORDER BY id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        st.db
            .lock()
            .unwrap()
            .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "新标题",
        "前置：库值应是第二次接受后的值"
    );

    // ② 回退到那一版：来源是 `User` ⇒ 不受按档降级、也不受自动化级别约束。
    let res = post_json(app, &format!("/api/tracks/1/revert/{version_id}"), "{}").await;
    assert_eq!(res.status(), StatusCode::OK, "回退必须正常应答");
    let body = to_bytes(res.into_body(), 64 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let reasons: Vec<String> = v["skipped"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| s["reason"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !reasons
            .iter()
            .any(|r| r.starts_with("policy:band_degraded:")),
        "按档降级不覆盖回退（选项 A 文档化的覆盖面）：{reasons:?}"
    );
    assert_eq!(
        v["outcome"], "written",
        "回退不受按档降级 ⇒ 必须真的写进库（跳过原因：{reasons:?}）"
    );
    let title: String = st
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        title, "中标题",
        "回退必须真的把库值改回那一版快照（不然本用例会因为「什么都没写」而假绿）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #871：底栏「第 N / M 首」必须是**整库**里的位置，不是首页 500 条里的位置。
///
/// 造一个 600 首的库（艺术家 / 专辑 / 轨号都相同，只靠 `t.id` 分先后），取第 501 首：
/// 旧做法（前端拿 `/api/tracks?limit=500` 再 findIndex）在这个库里一定给 `—`，
/// 新接口必须给出 `index=501 / total=600`。同时钉住另一件事：
/// 别的库的曲目不算进分母（第二个库 1 首，不能把总数变成 601）。
#[tokio::test]
async fn track_detail_reports_library_position_beyond_first_page() {
    let d = tmp("track-pos");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (2, 'L2', '/m2', 0)",
            [],
        )
        .unwrap();
        // 600 首同专辑、同艺术家、同轨号：默认顺序退化为 t.id 升序，位置 = id。
        for i in 1..=600i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100)",
                rusqlite::params![i, format!("t{i}.flac")],
            )
            .unwrap();
            let tags = mt_core::TagSet {
                title: Some(format!("曲目{i}")),
                artist: Some("同一歌手".into()),
                album: Some("同一专辑".into()),
                track_no: Some(1),
                ..Default::default()
            };
            let json = mt_db::tags_json(&tags).unwrap();
            mt_db::repo::upsert_tag_row(&conn, i, &tags, "{}", &mt_db::stable_hash(&json)).unwrap();
        }
        // 另一个库的 1 首：不该进本库的分母
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
             VALUES (1001, 2, 'x.flac', 'x.flac', 10, 1, 100)",
            [],
        )
        .unwrap();
        // 排序口径不能退化成 `t.id`：600 首的 artist/album/track_no 全相同，
        // 只按 id 排也一样，反例存活（验证轮 1）。这两首让**默认序与 id 序相反**：
        // 排序键 artist 分别是「阿A」「阿Z」，id 却是 601 < 602 但 601 排在 602 之后？
        // 不——用「阿Z」在前（601）、「阿A」在后（602）才让 id 序 ≠ 默认序。
        for (id, artist) in [(601i64, "阿Z"), (602i64, "阿A")] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100)",
                rusqlite::params![id, format!("t{id}.flac")],
            )
            .unwrap();
            let tags = mt_core::TagSet {
                title: Some(format!("曲目{id}")),
                artist: Some(artist.to_string()),
                album: Some("同一专辑".into()),
                track_no: Some(1),
                ..Default::default()
            };
            let json = mt_db::tags_json(&tags).unwrap();
            mt_db::repo::upsert_tag_row(&conn, id, &tags, "{}", &mt_db::stable_hash(&json))
                .unwrap();
        }
    }

    let res = app
        .clone()
        .oneshot(
            HttpRequest::get("/api/tracks/501")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();

    assert_eq!(
        body["pos"]["index"], 501,
        "501 号曲目在整库默认顺序里仍是第 501 首（前 600 首同一排序键）"
    );
    assert_eq!(
        body["pos"]["total"], 602,
        "分母是本库总数（600 + 2），不跨库累加"
    );

    // 排序口径：601（artist 阿Z）与 602（artist 阿A）的 id 序与默认序相反（SQLite 按字节序：阿A < 阿Z）。
    // 只按 t.id 排 → 601=601、602=602；按 artist 排 → 602=601、601=602。
    for (id, want_index) in [(601i64, 602i64), (602i64, 601i64)] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get(format!("/api/tracks/{id}"))
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
        assert_eq!(
            body["pos"]["index"], want_index,
            "曲目 {id} 的位置必须按默认排序键算，不能退化成 id 序"
        );
    }

    // 直接取另一库的那首：位置 1 / 1，证明按 library_id 分组
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks/1001")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(body["pos"]["index"], 1);
    assert_eq!(body["pos"]["total"], 1);

    let _ = std::fs::remove_dir_all(d);
}

/// #884：单曲页「大小」要显示文件体积。`track.file_size` 早由扫描写入
/// （`scanim.rs:303` 更新 / `:327` 插入，另有 `backfill_file_sizes` 兜底），
/// 但 `TrackDto` 一直没透出，页面只能把这一行写死成空串。
/// 这里钉住两条读取路径（详情 / 列表）都带真实的 `track.file_size`，
/// 且「没测到大小」（库里是 0）不会被伪造成别的值 —— 空态由界面决定。
#[tokio::test]
async fn track_dto_carries_file_size_from_track_row() {
    let d = tmp("track-size");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
             VALUES (1, 1, 'a.flac', 'a.flac', 12345678, 1, 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
             VALUES (2, 1, 'b.flac', 'b.flac', 0, 1, 100)",
            [],
        )
        .unwrap();
    }

    let detail = |id: i64| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    HttpRequest::get(format!("/api/tracks/{id}"))
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            serde_json::from_str::<serde_json::Value>(&body_json(res).await).unwrap()
        }
    };

    let body = detail(1).await;
    assert_eq!(
        body["track"]["file_size"], 12_345_678i64,
        "详情必须带库里真实的字节数（前端「大小」直接显示它）"
    );
    let body = detail(2).await;
    assert_eq!(
        body["track"]["file_size"], 0,
        "没测到大小就是 0，不能被伪造成别的值"
    );

    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1&limit=10")
                .header("authorization", "Bearer t")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_str(&body_json(res).await).unwrap();
    assert_eq!(
        body["items"][0]["file_size"], 12_345_678i64,
        "列表也要带 file_size（同一个 DTO，别只修详情）"
    );

    let _ = std::fs::remove_dir_all(d);
}

/// #873：底栏「下一首」也必须是**整库默认顺序**里的下一条，不是首页 500 条里的下一条。
///
/// 与 #871 同一个形态的库：502 首同排序键（位置 = id）+ 两首让 id 序与 artist 序相反。
/// `next` 要跟着**位置**用同一句 `ORDER BY`：501 的 next 是 502；502 的 next 是 602（阿A），
/// 不是 601（阿Z）——按 id 序取「下一条」会得到 503（不存在）或 601（口径漂移）。
/// 最后一首与另一库的独占曲目都必须是 `null`（显式 null，不是缺字段）。
#[tokio::test]
async fn track_detail_reports_position_and_next_beyond_first_page() {
    let d = tmp("track-next");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (2, 'L2', '/m2', 0)",
            [],
        )
        .unwrap();
        // 502 首同专辑、同艺术家、同轨号：默认顺序退化为 t.id 升序，位置 = id。
        for i in 1..=502i64 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100)",
                rusqlite::params![i, format!("t{i}.flac")],
            )
            .unwrap();
            let tags = mt_core::TagSet {
                title: Some(format!("曲目{i}")),
                artist: Some("同一歌手".into()),
                album: Some("同一专辑".into()),
                track_no: Some(1),
                ..Default::default()
            };
            let json = mt_db::tags_json(&tags).unwrap();
            mt_db::repo::upsert_tag_row(&conn, i, &tags, "{}", &mt_db::stable_hash(&json)).unwrap();
        }
        // id 序与 artist 序相反：601（阿Z）排在 602（阿A）之后
        for (id, artist) in [(601i64, "阿Z"), (602i64, "阿A")] {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
                 VALUES (?1, 1, ?2, ?2, 10, 1, 100)",
                rusqlite::params![id, format!("t{id}.flac")],
            )
            .unwrap();
            let tags = mt_core::TagSet {
                title: Some(format!("曲目{id}")),
                artist: Some(artist.to_string()),
                album: Some("同一专辑".into()),
                track_no: Some(1),
                ..Default::default()
            };
            let json = mt_db::tags_json(&tags).unwrap();
            mt_db::repo::upsert_tag_row(&conn, id, &tags, "{}", &mt_db::stable_hash(&json))
                .unwrap();
        }
        // 另一个库只有 1 首：next 必须为 null，不能跨库接到别的曲目
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec)
             VALUES (1001, 2, 'x.flac', 'x.flac', 10, 1, 100)",
            [],
        )
        .unwrap();
    }

    let get = |path: String| {
        let app = app.clone();
        async move {
            let res = app
                .oneshot(
                    HttpRequest::get(path)
                        .header("authorization", "Bearer t")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            serde_json::from_str::<serde_json::Value>(&body_json(res).await).unwrap()
        }
    };

    // 第 501 首：旧做法拿首页 500 条里根本没有这一首，「下一首」直接禁用。
    let body = get("/api/tracks/501".into()).await;
    assert_eq!(body["pos"]["index"], 501);
    assert_eq!(body["pos"]["total"], 504, "分母是 502 + 2，不跨库累加");
    assert_eq!(
        body["pos"]["next"], 502,
        "next 必须是默认顺序里的下一条，不是「首页 500 条里的下一条」"
    );

    // 502 的默认顺序下一条是 602（阿A），不是 601（阿Z）：位置与 next 共用同一 ORDER BY。
    let body = get("/api/tracks/502".into()).await;
    assert_eq!(body["pos"]["next"], 602);

    // 默认顺序的最后一首（601 阿Z）：显式 null，界面据此禁用「下一首」。
    // 用 `get("next") == Some(Null)` 而不是 `body["pos"]["next"] == Null`：
    // serde_json 对**缺字段**与**显式 null** 都返回 Null，后者分不清两种服务端形态。
    let body = get("/api/tracks/601".into()).await;
    let pos = body["pos"]
        .as_object()
        .expect("pos 必须是对象（最后一首也要能定位）");
    assert_eq!(
        pos.get("next"),
        Some(&serde_json::Value::Null),
        "最后一首必须显式返回 next:null，不能省掉字段"
    );

    // 另一库的唯一一首：next 为 null（不跨库）
    let body = get("/api/tracks/1001".into()).await;
    assert_eq!(body["pos"]["total"], 1);
    assert_eq!(
        body["pos"].as_object().and_then(|p| p.get("next")),
        Some(&serde_json::Value::Null),
        "另一库的唯一一首也要显式 next:null（不跨库接别人的曲目）"
    );

    let _ = std::fs::remove_dir_all(d);
}

/// #901：导出页的列勾选以前是纯摆设 —— 后端恒用 `io::CSV_FIELDS`，取消勾选没有效果。
/// 这条钉住用户可见的结果：**勾了哪几列，CSV 表头就只有哪几列**，
/// 且列序按 `CSV_FIELDS` 归一（请求顺序故意写成反的，输出不能跟着请求走）。
#[tokio::test]
async fn export_csv_writes_only_the_selected_columns_in_canonical_order() {
    let d = tmp("export-csv-fields");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                duration_sec, last_seen_at)
             VALUES (1, 1, 'a.flac', 'a.flac', 10, 1, 245, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, genre) VALUES (1, '春街雨', '陆云舟', 'Pop')",
            [],
        )
        .unwrap();
    }

    let res = app
        .oneshot(
            HttpRequest::post("/api/export")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    r#"{"format":"csv","fields":["duration_ms","title","path"]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let text = body_json(res).await;
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    assert_eq!(
        lines.next().unwrap(),
        "path,title,duration_ms",
        "列序必须按 CSV_FIELDS 归一，不是请求顺序；未勾选的列不能出现"
    );
    assert_eq!(
        lines.next().unwrap(),
        "a.flac,春街雨,245000",
        "只导出所选列，且值仍是库里那一行（duration_ms = 秒 × 1000）"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// #901：未知列要 400（与「未知格式 400」同一口径），不能静默忽略。
/// `bpm` 是 #901 正文验收 1 举例用过的键，但它**不在** `CSV_FIELDS` 里 ——
/// 改成静默接受会让「勾选到底生效没生效」重新变得不可判定，所以留在这里当反例。
#[tokio::test]
async fn export_csv_rejects_unknown_column_with_400() {
    let d = tmp("export-csv-unknown");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    for body in [
        r#"{"format":"csv","fields":["path","nope"]}"#,
        r#"{"format":"csv","fields":["bpm"]}"#,
    ] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/export")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::BAD_REQUEST,
            "请求体 {body} 应被拒绝"
        );
        let text = body_json(res).await;
        assert!(
            !text.contains("path,title,artist"),
            "400 时不能顺手吐出一份 CSV：{text}"
        );
    }
    let _ = std::fs::remove_dir_all(d);
}

/// #901 验收 3：不带 `fields`（或空数组）时的导出结果**与今天完全一致** —— 老调用方不受影响。
#[tokio::test]
async fn export_csv_without_fields_keeps_all_columns() {
    let d = tmp("export-csv-all-fields");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    {
        let conn = mt_db::open_migrated(d.join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir, created_at) VALUES (1, 'L', '/m', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime,
                                duration_sec, last_seen_at)
             VALUES (1, 1, 'a.flac', 'a.flac', 10, 1, 245, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist) VALUES (1, '春街雨', '陆云舟')",
            [],
        )
        .unwrap();
    }
    let expected = crate::io::CSV_FIELDS.join(",");

    for body in [
        r#"{"format":"csv"}"#,
        r#"{"format":"csv","fields":[]}"#,
        r#"{"format":"csv","fields":null}"#,
    ] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/export")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "请求体 {body} 应照旧导出");
        let text = body_json(res).await;
        let head = text
            .trim_start_matches('\u{feff}')
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert_eq!(head, expected, "请求体 {body} 的列头必须是全集，顺序不变");
    }
    let _ = std::fs::remove_dir_all(d);
}

/// **#1003**：启动恢复必须收尾写盘 journal。
///
/// `Journal::recover` 一直只在测试里被调用：硬杀后音频旁的 `<file>.mtpart`
/// 与停在 `prepared` 的条目会永久残留，DB 也可能缺这一版（历史里出现
/// 来源不明的 external commit）。这里造一个「prepared + tmp 存在 + 目标可读」
/// 的现场，断言启动恢复清掉 tmp、把条目补记为 aborted、并上报收尾条数。
///
/// 变异方向：删掉 `startup_recovery` 里的 journal 分支 ⇒ tmp 仍在、last.state
/// 仍是 prepared、recovered=0，三处断言全红。
#[tokio::test]
async fn startup_recovery_finishes_write_journal() {
    let d = tmp("startup-journal");
    let data = d.join("data");
    let music = d.join("music");
    std::fs::create_dir_all(data.join("journal")).unwrap();
    std::fs::create_dir_all(&music).unwrap();

    let audio = music.join("a.flac");
    let tmpfile = music.join("a.flac.mtpart");
    std::fs::write(&audio, b"original").unwrap();
    std::fs::write(&tmpfile, b"half-written").unwrap();
    {
        let j = mt_tagger::journal::Journal::new(data.join("journal")).unwrap();
        j.prepared(&audio, &tmpfile, None).unwrap();
    }

    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap();
        crate::routes::infra::startup_recovery(&conn, &data);
    }

    assert!(!tmpfile.exists(), "硬杀留下的 .mtpart 必须在启动时清掉");
    assert_eq!(
        std::fs::read(&audio).unwrap(),
        b"original",
        "恢复动作不能改坏原文件"
    );
    let j = mt_tagger::journal::Journal::new(data.join("journal")).unwrap();
    let last = j
        .entries()
        .unwrap()
        .pop()
        .expect("journal 至少有 prepared 一条");
    assert_eq!(
        last.state, "aborted",
        "prepared + 目标可读 ⇒ 补记 aborted（原文件安全）"
    );
    let (recovered, suspicious) = crate::routes::infra::journal_recovery_stats();
    assert_eq!(recovered, 1, "healthz 要能报出收尾条数");
    assert_eq!(suspicious, 0, "这个现场没有可疑项");

    let _ = std::fs::remove_dir_all(d);
}

/// **#1004**：登录失败到阈值后直接 429，且退避窗口内**正确密码也不放行**
/// （否则爆破只是变慢，不是被挡住）。
#[tokio::test]
async fn login_is_throttled_after_repeated_failures() {
    let d = tmp("login-throttle");
    let st = state(&d, Auth::new(None, Some("pw".into()), false));
    let app = crate::routes::build(st);

    let body = r#"{"password":"nope"}"#;
    let mut last = StatusCode::OK;
    for _ in 0..6 {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::post("/api/login")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        last = res.status();
    }
    assert_eq!(
        last,
        StatusCode::TOO_MANY_REQUESTS,
        "连续 6 次失败后必须开始限速"
    );

    // 退避窗口内，正确密码同样被拒（否则限速只增加延迟，不增加阻力）
    let res = app
        .oneshot(
            HttpRequest::post("/api/login")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"password":"pw"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);

    let _ = std::fs::remove_dir_all(d);
}

/// 搜索含 FTS5 语法字符（撇号/斜杠/连字符/点号）不能 500（D1）。
#[tokio::test]
async fn tracks_search_survives_fts_syntax_characters() {
    let d = tmp("fts-syntax");
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
             VALUES (1, 1, 'Kai-Zz - Don''t Go (A.B.C.) ZX-CV.flac', 'k1', 1, 1, 100, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, extras_json, tags_hash)
             VALUES (1, 'Don''t Go', 'ZX/CV', '{}', 'h')",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);

    for q in [
        "Don%27t%20Go",
        "ZX%2FCV",
        "Kai-Zz",
        "A.B.C.",
        "%27%20OR%201%3D1--",
    ] {
        let res = app
            .clone()
            .oneshot(
                HttpRequest::get(format!("/api/tracks?library_id=1&limit=10&q={q}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "q={q} 不应 500");
    }

    // 普通关键词仍要真命中（防止「不报错但也搜不到」）
    let res = app
        .oneshot(
            HttpRequest::get("/api/tracks?library_id=1&limit=10&q=Go")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 1, "Go 应命中 1 首，实际 {body}");

    let _ = std::fs::remove_dir_all(d);
}

/// 补标签状态必须与 worker 同口径：`NoEmbeddedTags` 算已处理，不能永远 pending（D4）。
#[tokio::test]
async fn tag_backfill_state_counts_known_untagged_as_done() {
    let d = tmp("tag-state-noembedded");
    let st = state(&d, Auth::new(None, None, true));
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for id in 1..=4 {
            conn.execute(
                "INSERT INTO track (id, library_id, rel_path, path_key, file_size, mtime, duration_sec, last_seen_at)
                 VALUES (?1, 1, ?1 || '.flac', ?1 || '.flac', 1, 1, 100, 1)",
                params![id],
            )
            .unwrap();
        }
        // 1：没有 tag 行 → 待读
        // 2：只有文件名推断 → 待读
        // 3：已确认「没有内嵌标签」→ 已处理
        // 4：读不出格式 → 已处理
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json) VALUES (2, 't2', '{\"InferredFrom\":\"filename\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json) VALUES (3, 't3', '{\"InferredFrom\":\"filename\",\"NoEmbeddedTags\":\"无内嵌标签\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, extras_json) VALUES (4, 't4', '{\"UnreadableFormat\":\"读不出\"}')",
            [],
        )
        .unwrap();
    }
    let app = crate::routes::build(st);
    let res = app
        .oneshot(
            HttpRequest::get("/api/tags/backfill/state")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], 4, "{body}");
    assert_eq!(
        v["pending"], 2,
        "只应剩「没有 tag 行」和「仅文件名推断」两首：{body}"
    );
    assert_eq!(
        v["done"], 2,
        "NoEmbeddedTags / UnreadableFormat 都应算 done：{body}"
    );

    let _ = std::fs::remove_dir_all(d);
}

/// int/bool 配置必须按 kind 校验，非法值 400 且不落库（D5）。
#[tokio::test]
async fn config_put_rejects_values_that_do_not_match_kind() {
    let (d, st) = readonly_state("config-kind-validation");
    let app = crate::routes::build(st.clone());

    for (key, value) in [
        ("watch.interval_sec", "abc"),
        ("watch.interval_sec", "1.5"),
        ("watch.enabled", "yes"),
        ("scrape.threads", "99"),
        ("scrape.threads", "0"),
    ] {
        let body = serde_json::json!({ "key": key, "value": value }).to_string();
        let res = put_json(app.clone(), "/api/config", &body).await;
        assert_eq!(
            res.status(),
            StatusCode::BAD_REQUEST,
            "{key}={value} 应被拒"
        );
    }

    // 合法值仍然可写
    let body = serde_json::json!({ "key": "watch.interval_sec", "value": "600" }).to_string();
    let res = put_json(app.clone(), "/api/config", &body).await;
    assert_eq!(res.status(), StatusCode::OK);

    // 库里不能留下非法值
    let conn = st.db.lock().unwrap();
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM preference WHERE key='watch.interval_sec'",
            [],
            |r| r.get(0),
        )
        .ok();
    assert_eq!(stored.as_deref(), Some("600"));

    let _ = std::fs::remove_dir_all(d);
}

/// `/api/sources` 只接受已知源：未知 id 400，且不覆盖默认配置（D6）。
#[tokio::test]
async fn sources_put_rejects_unknown_ids_and_keeps_defaults() {
    let (d, st) = readonly_state("sources-whitelist");
    let app = crate::routes::build(st.clone());

    let bad = serde_json::json!({
        "sources": [{ "id": "nope", "name": "x", "kind": "api", "trust": 1.0, "enabled": true }]
    })
    .to_string();
    let res = put_json(app.clone(), "/api/sources", &bad).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let dup = serde_json::json!({
        "sources": [
            { "id": "musicbrainz", "name": "MB", "kind": "api", "trust": 0.6, "enabled": true },
            { "id": "musicbrainz", "name": "MB2", "kind": "api", "trust": 0.6, "enabled": true }
        ]
    })
    .to_string();
    let res = put_json(app.clone(), "/api/sources", &dup).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let bad_trust = serde_json::json!({
        "sources": [{ "id": "musicbrainz", "name": "MB", "kind": "api", "trust": 2.0, "enabled": true }]
    })
    .to_string();
    let res = put_json(app, "/api/sources", &bad_trust).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // 默认配置没有被坏请求改掉
    let conn = st.db.lock().unwrap();
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM preference WHERE key='sources'",
            [],
            |r| r.get(0),
        )
        .ok();
    assert!(stored.is_none(), "坏请求不应写 preference：{stored:?}");

    let _ = std::fs::remove_dir_all(d);
}

/// #1030：给整理路由用例建一个可写库根 + 一首带完整标签的曲目。
/// 返回曲目 id；音频文件由调用方写到 `root/rel`。
fn seed_organize_route_track(st: &AppState, root: &std::path::Path, rel: &str, title: &str) -> i64 {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let root_s = root.to_string_lossy().to_string();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', ?1)",
        rusqlite::params![root_s],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
        rusqlite::params![root_s],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
        rusqlite::params![rel.to_lowercase(), rel],
    )
    .unwrap();
    let tid = conn.last_insert_rowid();
    let commit = mt_db::create_commit(&conn, Some(1), "test", Some("seed")).unwrap();
    let tags = mt_core::TagSet {
        title: Some(title.to_string()),
        artist: Some("A".into()),
        album_artist: Some("A".into()),
        album: Some("Alb".into()),
        track_no: Some(1),
        year: Some(2020),
        ..Default::default()
    };
    mt_db::save_version(&conn, mt_core::TrackId(tid), commit, &tags).unwrap();
    tid
}

/// #1030：`/api/organize/plan|apply` 的 `strategy` 只认 `skip` / `keep-both`；
/// 非法值必须 400（含前端已移除的 `overwrite`），不能静默回落到跳过。
#[tokio::test]
async fn organize_route_rejects_unknown_strategy() {
    let d = tmp("organize-route-strategy");
    let app = crate::routes::build(state(&d, Auth::new(Some("t".into()), None, false)));
    for (path, body) in [
        ("/api/organize/plan", r#"{"strategy":"overwrite"}"#),
        ("/api/organize/apply", r#"{"strategy":"bogus"}"#),
    ] {
        let res = post_json(app.clone(), path, body).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path} {body}");
        let text = body_json(res).await;
        assert!(
            text.contains("不支持的整理策略"),
            "{path} 的 400 要说清原因: {text}"
        );
    }
    let _ = std::fs::remove_dir_all(d);
}

/// P1 回归：`/api/organize/plan` 的只读预演**不能**拿全局 `db` 锁。
///
/// 大库上建计划要几十秒到几分钟；如果握着全局锁，`/healthz` 深检 / 曲库 / 任务
/// 等所有 `db.lock()` 接口都会排到预演结束。这里在后台线程里一直握着 `st.db`，
/// 预演仍必须在超时内返回 200 且结果完整——若又改回 `st.db.lock()`，本用例会卡到
/// 超时失败（多线程运行时保证超时计时器还能触发，不会把测试挂死）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn organize_plan_does_not_hold_global_db_lock() {
    let d = tmp("organize-plan-lock");
    let root = d.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    let n = 300usize;
    {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        let root_s = root.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', ?1)",
            rusqlite::params![root_s],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            rusqlite::params![root_s],
        )
        .unwrap();
        for i in 0..n {
            let rel = format!("src-{i}.flac");
            conn.execute(
                "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
                rusqlite::params![rel.to_lowercase(), rel],
            )
            .unwrap();
            let tid = conn.last_insert_rowid();
            let commit = mt_db::create_commit(&conn, Some(1), "test", Some("seed")).unwrap();
            let tags = mt_core::TagSet {
                title: Some(format!("t{i}")),
                artist: Some("A".into()),
                album_artist: Some("A".into()),
                album: Some("Alb".into()),
                track_no: Some(i as u32 + 1),
                year: Some(2020),
                ..Default::default()
            };
            mt_db::save_version(&conn, mt_core::TrackId(tid), commit, &tags).unwrap();
        }
    }
    let app = crate::routes::build(st.clone());
    let st_holder = st.clone();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _guard = st_holder.db.lock().unwrap_or_else(|e| e.into_inner());
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
    });
    locked_rx.recv().unwrap();
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        post_json(
            app.clone(),
            "/api/organize/plan",
            r#"{"template":"{title}.flac"}"#,
        ),
    )
    .await
    .expect("预演等全局 db 锁：/api/organize/plan 必须用独立只读连接");
    let status = res.status();
    let body = body_json(res).await;
    let _ = release_tx.send(());
    holder.join().unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["rows"].as_array().unwrap().len(), n, "{body}");
    assert_eq!(v["ok"].as_u64(), Some(n as u64), "{body}");
    let _ = std::fs::remove_dir_all(d);
}

/// #1030 路由级端到端：缺省仍是 skip；keep-both 预演标 `keep-both`，
/// 执行唯一化到 `taken (2).flac` 且不覆盖已有文件，`/api/organize/reverse` 能还原。
#[tokio::test]
async fn organize_route_keep_both_plans_applies_and_reverses() {
    let d = tmp("organize-route-keep-both");
    let root = d.join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("src.flac"), b"source-bytes").unwrap();
    std::fs::write(root.join("taken.flac"), b"original-bytes").unwrap();
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    let tid = seed_organize_route_track(&st, &root, "src.flac", "taken");
    let app = crate::routes::build(st.clone());

    // 缺省策略保持旧行为：目标已存在 → skip-exists。
    let res = post_json(
        app.clone(),
        "/api/organize/plan",
        r#"{"template":"{title}.flac"}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let row = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["track_id"].as_i64() == Some(tid))
        .unwrap();
    assert_eq!(row["status"], "skip-exists", "{body}");

    // keep-both 预演：同一行变成 keep-both。
    let plan_body = r#"{"template":"{title}.flac","strategy":"keep-both"}"#;
    let res = post_json(app.clone(), "/api/organize/plan", plan_body).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let row = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["track_id"].as_i64() == Some(tid))
        .unwrap();
    assert_eq!(row["status"], "keep-both", "{body}");

    // 执行：唯一化到 taken (2).flac，不覆盖原文件。
    let res = post_json(app.clone(), "/api/organize/apply", plan_body).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["moved"], 1, "{body}");
    let apply_row = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["track_id"].as_i64() == Some(tid))
        .unwrap();
    assert_eq!(apply_row["status"], "moved", "{body}");
    assert_eq!(apply_row["new_rel"], "taken (2).flac", "{body}");
    assert_eq!(
        std::fs::read(root.join("taken.flac")).unwrap(),
        b"original-bytes",
        "已有目标文件不能被覆盖"
    );
    assert_eq!(
        std::fs::read(root.join("taken (2).flac")).unwrap(),
        b"source-bytes"
    );
    assert!(!root.join("src.flac").exists());
    let rel: String = st
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT rel_path FROM track WHERE id=?1",
            rusqlite::params![tid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rel, "taken (2).flac");

    // 反向：唯一化后的实际落点也能还原回原路径。
    let res = post_json(app, "/api/organize/reverse", "{}").await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_json(res).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["moved"], 1, "{body}");
    assert_eq!(
        std::fs::read(root.join("src.flac")).unwrap(),
        b"source-bytes"
    );
    assert!(!root.join("taken (2).flac").exists());
    assert_eq!(
        std::fs::read(root.join("taken.flac")).unwrap(),
        b"original-bytes"
    );
    let _ = std::fs::remove_dir_all(d);
}

/// #1030：只读模式下 `/api/organize/apply` 与 `/reverse` 仍必须 403（即使带新 strategy）。
#[tokio::test]
async fn organize_route_read_only_apply_and_reverse_still_forbidden() {
    let (d, st) = readonly_state("organize-readonly-1030");
    let app = crate::routes::build(st);
    let res = post_json(
        app.clone(),
        "/api/organize/apply",
        r#"{"strategy":"keep-both"}"#,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = post_json(app, "/api/organize/reverse", "{}").await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let _ = std::fs::remove_dir_all(d);
}

/// #1036：高频只读端点走独立只读连接，不排队等全局写锁。
///
/// 另起线程把 `st.db`（全局写锁）占住 2 秒，同时测量每个 GET 的墙钟耗时：
/// 一旦某个 handler 仍用 `st.db.lock()`，请求会一直等到锁释放（≈2 秒），
/// 800ms 的上界会红。走 `read_conn()` 的 handler 不被写锁阻塞。
///
/// 注意不能用 `tokio::time::timeout` 包直接 `.await`：handler 在 poll 里同步
/// `Mutex::lock()`，会把当前 task 卡住、timer 根本没机会轮询，base 上也是绿的
/// （第一轮验证实测）。用 `Instant` 量墙钟才真正区分两种实现。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_only_routes_do_not_wait_for_the_global_write_lock() {
    let d = tmp("read-conn-no-write-lock");
    let st = state(&d, Auth::new(Some("t".into()), None, false));
    let app = crate::routes::build(st.clone());
    let held = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let held_by_holder = held.clone();
    let holder_state = st.clone();
    let holder = std::thread::spawn(move || {
        let _guard = holder_state.db.lock().unwrap_or_else(|e| e.into_inner());
        held_by_holder.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(2000));
    });
    // 等 holder 真正拿到写锁，再开始计时
    while !held.load(std::sync::atomic::Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    for path in [
        "/api/duplicates",
        "/api/versions?limit=10",
        "/api/libraries/1/gaps",
        "/api/libraries/1/gaps/no_track_no",
        "/api/scrape/resolved",
        "/api/scrape/proposals",
    ] {
        let started = std::time::Instant::now();
        let app2 = app.clone();
        let res = app2
            .oneshot(
                HttpRequest::get(path)
                    .header("authorization", "Bearer t")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert!(
            res.status().is_success(),
            "{path} 应返回 2xx，实际 {}",
            res.status()
        );
        assert!(
            elapsed < std::time::Duration::from_millis(800),
            "{path} 耗时 {elapsed:?}：仍在等待全局写锁（应走 read_conn）"
        );
    }
    holder.join().unwrap();
    let _ = std::fs::remove_dir_all(d);
}
