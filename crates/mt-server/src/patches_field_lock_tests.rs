//! 从 `patches.rs` 拆出的内联测试模块 `field_lock_tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use mt_api::{ConfirmSourceDto, FieldChangeDto};

/// 测试兼容垫片：见 tests 模块的同名函数（接受建议 = 只写库，ADR-0001）。
fn accept_for_test(
    conn: &Connection,
    _data_dir: &Path,
    _music_dir: Option<&Path>,
    req: &PatchRequest,
) -> Result<WriteResultDto, PatchError> {
    accept_proposal(conn, req, None)
}

/// 与其它测试模块同款的 wav 生成（各模块独立一份，避免跨模块耦合）。
fn silence_wav(path: &Path) {
    use std::io::Write;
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

struct Env {
    dir: PathBuf,
    conn: Connection,
}

fn env(name: &str) -> Env {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test")
        .join(format!("mt-fieldlock-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    silence_wav(&dir.join("root/a.wav"));
    let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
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
    conn.execute(
        "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
        [],
    )
    .unwrap();
    Env { dir, conn }
}

fn lock_field(conn: &rusqlite::Connection, field: &str) {
    let key = crate::locks::field_key(1, field);
    conn.execute(
        "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business','field',?1,'u')",
        params![key],
    )
    .unwrap();
}

fn manual(title: &str, album: Option<&str>) -> PatchRequest {
    let mut changes = vec![FieldChangeDto {
        field: "title".into(),
        from: None,
        to: Some(title.into()),
    }];
    if let Some(a) = album {
        changes.push(FieldChangeDto {
            field: "album".into(),
            from: None,
            to: Some(a.into()),
        });
    }
    PatchRequest {
        track_id: 1,
        changes,
        source: ConfirmSourceDto::User,
        request_id: None,
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    }
}

/// Q14：业务字段锁**不挡手动**——用户自己改标题照常写库；
/// 同批的 album 也照写，文件仍不被接受动作触碰（ADR-0001）。
#[test]
fn business_field_lock_allows_manual_write() {
    let e = env("manual");
    lock_field(&e.conn, "title");
    // 留底：文件一个字节都不能变（接受建议不碰音频文件，ADR-0001）
    let bytes_before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        None,
        &manual("新标题", Some("新专辑")),
    )
    .unwrap();

    assert_eq!(r.outcome, "written");
    assert_eq!(r.fields, 2, "业务锁不挡手动，两字段都写入");
    assert!(r.skipped.is_empty(), "实际 {:?}", r.skipped);

    let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
        .unwrap()
        .unwrap();
    assert_eq!(db.title.as_deref(), Some("新标题"));
    assert_eq!(db.album.as_deref(), Some("新专辑"));
    assert_eq!(
        std::fs::read(e.dir.join("root/a.wav")).unwrap(),
        bytes_before,
        "文件不应被改动"
    );
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// Q14：engine / selfprotect 的字段锁**挡手动**，业务锁不挡。
#[test]
fn engine_and_selfprotect_field_locks_block_manual_write() {
    for kind in ["engine", "selfprotect"] {
        let e = env(&format!("manual-{kind}"));
        e.conn
            .execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES (?1,'readonly','field',?2,'sys')",
                params![kind, crate::locks::field_key(1, "title")],
            )
            .unwrap();
        let r =
            accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("新标题", None)).unwrap();
        assert_eq!(r.outcome, "skipped", "{kind} 锁必须挡手动");
        assert!(r.skipped.iter().any(|s| s.reason == "locked:field"));
        let _ = std::fs::remove_dir_all(&e.dir);
    }
}

/// 锁住 title：自动写回同样被跳过。
#[test]
fn field_lock_blocks_automatic_write() {
    let e = env("auto");
    lock_field(&e.conn, "title");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("机器给的标题".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 2 },
        request_id: None,
        confidence: Some(0.99),
        margin: None,
        origin: None,
        batch_id: None,
    };
    let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &req).unwrap();
    assert_eq!(r.outcome, "skipped");
    assert!(r.skipped.iter().any(|s| s.reason == "locked:field"));

    // 字段锁**不进**复核队列（用户说不要改就是不要改）
    let n: i64 = e
        .conn
        .query_row(
            "SELECT count(*) FROM scrape_proposal WHERE track_id=1 AND status='pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0, "字段锁不该产生复核提案");
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 两个字段各锁一次 → 两条独立记录，互不影响。
#[test]
fn multiple_field_locks_are_independent() {
    let e = env("multi");
    lock_field(&e.conn, "title");
    lock_field(&e.conn, "album");

    let got = crate::locks::field_locks(&e.conn, 1).unwrap();
    assert_eq!(got.len(), 2, "应有两条字段锁，实际 {got:?}");
    let fields: Vec<&str> = got.iter().map(|(_, f)| f.as_str()).collect();
    assert!(fields.contains(&"title"));
    assert!(fields.contains(&"album"));
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 字段锁只属于这一首：别的曲目同名位置不受影响。
#[test]
fn field_lock_is_scoped_to_one_track() {
    let e = env("scope");
    e.conn
        .execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (2,1,'b.wav','b.wav')",
            [],
        )
        .unwrap();
    lock_field(&e.conn, "title");

    assert_eq!(crate::locks::field_locks(&e.conn, 1).unwrap().len(), 1);
    assert_eq!(crate::locks::field_locks(&e.conn, 2).unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 解锁后立刻能写（engine 字段锁挡手动，解开后放行）。
#[test]
fn unlocking_restores_write() {
    let e = env("unlock");
    e.conn
        .execute(
            "INSERT INTO lock (kind, effect, scope, target_key, owner)
             VALUES ('engine','readonly','field',?1,'sys')",
            params![crate::locks::field_key(1, "title")],
        )
        .unwrap();
    let r1 = accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("想写的", None)).unwrap();
    assert_eq!(r1.outcome, "skipped");

    e.conn
        .execute("DELETE FROM lock WHERE scope='field'", [])
        .unwrap();

    let r2 = accept_for_test(&e.conn, &e.dir.join("data"), None, &manual("想写的", None)).unwrap();
    assert_eq!(r2.outcome, "written");
    let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
        .unwrap()
        .unwrap();
    assert_eq!(db.title.as_deref(), Some("想写的"), "解锁后库应能写入");
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 曲目被彻底删除时，字段锁与曲目锁一并清掉（避免 id 复用误锁）。
#[test]
fn deleting_track_purges_its_locks() {
    let e = env("purge");
    lock_field(&e.conn, "title");
    e.conn
        .execute(
            "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business','track','1','u')",
            [],
        )
        .unwrap();

    let n = crate::locks::purge_for_track(&e.conn, 1).unwrap();
    assert_eq!(n, 2, "应清掉曲目锁与字段锁各一条");

    let left: i64 = e
        .conn
        .query_row("SELECT count(*) FROM lock", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 回归：Policy 写流派必须真的落盘并能通过回读校验。
///
/// 之前必失败——apply 只更新了 genre，而读侧会把 GENRE 帧拆成
/// genre + genres，两者对不上，写后回读校验永远报「回读校验失败」。
/// 结果就是**自动补流派一次都没成功过**。
#[test]
fn policy_write_fills_empty_genre() {
    let e = env("policy-write");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "genre".into(),
            from: None,
            to: Some("摇滚".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 1 },
        request_id: None,
        confidence: Some(0.95),
        margin: None,
        origin: None,
        batch_id: None,
    };
    let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &req).unwrap();
    assert_eq!(
        r.outcome, "written",
        "Policy 高置信度写空字段应成功：{:?}",
        r.skipped
    );
    // ADR-0001：断言点是库值（文件由「写入文件」动作刷）
    let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
        .unwrap()
        .unwrap();
    assert_eq!(db.genre.as_deref(), Some("摇滚"));
    assert!(
        mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
        "自动接受同样要置待写盘"
    );
    let _ = std::fs::remove_dir_all(&e.dir);
}
