//! 从 `infra.rs` 拆出的内联测试模块 `tests`（#1036，纯搬迁，行为零变更）。

use super::*;

fn tmp_db(tag: &str) -> (rusqlite::Connection, std::path::PathBuf) {
    let base = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test")
        .join(tag);
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let conn = mt_db::open_migrated(":memory:").unwrap();
    (conn, base)
}

/// 单根库：一条 SQL 绑完，**不探测**文件是否存在（库根离线也能收敛）。
#[test]
fn backfill_binds_single_root_without_probing() {
    let (conn, base) = tmp_db("root-backfill-single");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (id, library_id, path) VALUES (7, 1, ?1)",
        params![base.join("offline-root").to_string_lossy().to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, root_id, path_key, rel_path)
         VALUES (1, 1, NULL, 'k1', 'a/1.wma'), (2, 1, NULL, 'k2', 'a/2.wma')",
        [],
    )
    .unwrap();

    let fixed = backfill_track_roots(&conn);
    assert_eq!(fixed, 2, "两行都该绑定到唯一的活跃根");
    let roots: Vec<Option<i64>> = conn
        .prepare("SELECT root_id FROM track ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(roots, vec![Some(7), Some(7)]);

    let _ = std::fs::remove_dir_all(base);
}

/// 多根库：按「哪个根下真的有这个文件」绑定；已绑过的行不动。
#[test]
fn backfill_multi_root_binds_existing_and_keeps_bound() {
    let (conn, base) = tmp_db("root-backfill-multi");
    std::fs::create_dir_all(base.join("r1/a")).unwrap();
    std::fs::create_dir_all(base.join("r2/a")).unwrap();
    std::fs::write(base.join("r2/a/song.flac"), b"x").unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (id, library_id, path) VALUES (1, 1, ?1), (2, 1, ?2)",
        params![
            base.join("r1").to_string_lossy().to_string(),
            base.join("r2").to_string_lossy().to_string()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, root_id, path_key, rel_path)
         VALUES (1, 1, NULL, 'k1', 'a/song.flac'), (2, 1, 1, 'k2', 'a/song.flac')",
        [],
    )
    .unwrap();

    let fixed = backfill_track_roots(&conn);
    assert_eq!(fixed, 1, "只补 NULL 那行");
    let r1: Option<i64> = conn
        .query_row("SELECT root_id FROM track WHERE id=1", [], |r| r.get(0))
        .unwrap();
    let r2: Option<i64> = conn
        .query_row("SELECT root_id FROM track WHERE id=2", [], |r| r.get(0))
        .unwrap();
    assert_eq!(r1, Some(2), "文件在 r2 下，应绑 r2");
    assert_eq!(r2, Some(1), "已有绑定不得改写");

    let _ = std::fs::remove_dir_all(base);
}
