//! 从 `writefile.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use rusqlite::params;

/// 预演：待写盘曲目列出将要写的字段；库与文件一致时为空。
#[test]
fn preview_lists_changes_for_pending_track() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-writefile-preview");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).unwrap();
    // 无标签的 wav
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
    std::fs::write(dir.join("root/a.wav"), &b).unwrap();

    let conn = mt_db::open_migrated(dir.join("d.db")).unwrap();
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

    // 库里先有值（模拟接受过建议）
    conn.execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
        .unwrap();
    let item = preview_one(&conn, 1, Some(&dir.join("root")));
    assert_eq!(
        item["status"], "ok",
        "预演应能读到文件：{:?}",
        item["error"]
    );
    let changes = item["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["field"], "title");
    assert_eq!(changes[0]["to"], "新标题");
    let _ = std::fs::remove_dir_all(dir);
}

/// 预演与执行必须**同一套锁判定**：曲目标了业务锁时，
/// 预演要报「锁住跳过」，执行也要真的跳过（不写文件）。
#[test]
fn preview_reports_locked_track() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/mt-writefile-locked");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).unwrap();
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
    std::fs::write(dir.join("root/a.wav"), &b).unwrap();

    let conn = mt_db::open_migrated(dir.join("d.db")).unwrap();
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
    conn.execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
        .unwrap();
    // 业务锁：用户自己加的「别动这首」
    conn.execute(
        "INSERT INTO lock (kind, effect, scope, target_key, owner)
         VALUES ('business','readonly','track','1','u')",
        [],
    )
    .unwrap();

    let item = preview_one(&conn, 1, Some(&dir.join("root")));
    assert_eq!(item["status"], "ok");
    assert_eq!(item["locked_reason"], "locked:track");
    assert!(
        item["changes"].as_array().unwrap().is_empty(),
        "被锁的曲目不该有要写的字段"
    );
    let _ = std::fs::remove_dir_all(dir);
}
