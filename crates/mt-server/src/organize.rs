//! 整理归档（SC6）：模板渲染 → 预演 → 原子移动 → 一键反向。
//!
//! 规则：
//! - 目标必须落在库根之内（模板产出的相对路径 join root）；
//! - 目标已存在 → 跳过（不覆盖，除非冲突策略显式允许，当前仅 skip）；
//! - 移动单文件原子（同卷 rename），失败不中断整批；反向清单记在 data_dir。

use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use mt_core::{Template, TrackId};

pub const DEFAULT_TEMPLATE: &str = "{album_artist}/{year} - {album}/{disc:02}-{track:02} {title}";

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlanRow {
    pub track_id: i64,
    pub old_rel: String,
    pub new_rel: String,
    pub status: String, // ok | skip-exists | skip-missing-field | skip-locked
}

#[derive(Debug, Default, serde::Serialize)]
pub struct ApplyReport {
    pub moved: usize,
    pub failed: usize,
    pub failures: Vec<String>,
    pub journal: String,
}

#[derive(Debug, thiserror::Error)]
pub enum OrganizeError {
    #[error("数据库: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("模板: {0}")]
    Template(#[from] mt_core::TemplateError),
    #[error("版本链: {0}")]
    Repo(#[from] mt_db::RepoError),
}

fn root_of(conn: &Connection, track_id: i64) -> Result<Option<PathBuf>, OrganizeError> {
    let library_id: i64 = conn.query_row(
        "SELECT library_id FROM track WHERE id=?1",
        params![track_id],
        |r| r.get(0),
    )?;
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
            params![library_id],
            |r| r.get(0),
        )
        .ok();
    Ok(root.map(PathBuf::from))
}

/// 预演：为每首（含标题/艺术家/专辑字段的）曲目渲染目标路径。
pub fn plan_organize(conn: &Connection, template: &str) -> Result<Vec<PlanRow>, OrganizeError> {
    let tpl = Template::parse(template)?;
    let tracks: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("SELECT id, rel_path FROM track WHERE status != 'trashed' ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut out = Vec::new();
    for (tid, rel) in tracks {
        let Some(mut tags) = mt_db::current_tags(conn, TrackId(tid))? else {
            continue;
        };
        // 标签惯例：单艺人专辑的 album_artist 常缺省，回退用 artist
        if tags.album_artist.is_none() {
            tags.album_artist = tags.artist.clone();
        }
        let missing = tags.title.is_none() || tags.album_artist.is_none() || tags.album.is_none();
        let ext = Path::new(&rel).extension().and_then(|e| e.to_str());
        let mut rendered = tpl.render_file(&tags, ext);
        // render_file 不追加扩展名（设计模板里文件名部分不带 .ext），由组织层补上
        if let Some(e) = ext {
            let with_ext = format!(".{e}");
            if !rendered.ends_with(&with_ext) {
                rendered.push_str(&with_ext);
            }
        }
        let new_rel = rendered;
        let locked = crate::locks::blocked_for_track(
            conn,
            tid,
            crate::locks::library_of(conn, tid).unwrap_or(0),
            false,
            crate::locks::Op::Move,
            None,
            false,
        )
        .unwrap_or(None)
        .is_some();
        let status = if locked {
            "skip-locked".to_string()
        } else if missing {
            "skip-missing-field".to_string()
        } else if let Some(root) = root_of(conn, tid)? {
            if root.join(&new_rel).exists() {
                "skip-exists".to_string()
            } else {
                "ok".to_string()
            }
        } else {
            "skip-exists".to_string()
        };
        out.push(PlanRow {
            track_id: tid,
            old_rel: rel,
            new_rel,
            status,
        });
    }
    Ok(out)
}

fn journal_path(data_dir: &Path) -> PathBuf {
    data_dir.join("organize-journal.jsonl")
}

/// 执行（只移动 status=ok 的行）；每动一步先记反向清单再 rename。
pub fn apply_organize(
    conn: &Connection,
    data_dir: &Path,
    rows: &[PlanRow],
) -> Result<ApplyReport, OrganizeError> {
    let jp = journal_path(data_dir);
    let mut rep = ApplyReport {
        journal: jp.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut jout = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&jp)?;
    for row in rows {
        if row.status != "ok" {
            continue;
        }
        let root = match root_of(conn, row.track_id)? {
            Some(r) => r,
            None => {
                rep.failed += 1;
                rep.failures.push(format!("{}: 无库根", row.old_rel));
                continue;
            }
        };
        let library_id = match crate::locks::library_of(conn, row.track_id) {
            Some(id) => id,
            None => {
                rep.failed += 1;
                rep.failures.push(format!("{}: 无所属库", row.old_rel));
                continue;
            }
        };
        // nomove（以及 readonly / engine / selfprotect）拦整理归档的移动。
        match crate::locks::blocked_for_track(
            conn,
            row.track_id,
            library_id,
            false,
            crate::locks::Op::Move,
            None,
            false,
        ) {
            Ok(Some(reason)) => {
                rep.failed += 1;
                rep.failures.push(format!("{}: {reason}", row.old_rel));
                continue;
            }
            Err(e) => {
                rep.failed += 1;
                rep.failures
                    .push(format!("{}: 锁查询失败 {e}", row.old_rel));
                continue;
            }
            Ok(None) => {}
        }
        let src = root.join(&row.old_rel);
        let dst = root.join(&row.new_rel);
        if !src.exists() {
            rep.failed += 1;
            rep.failures.push(format!("{}: 源不存在", row.old_rel));
            continue;
        }
        if dst.exists() {
            rep.failed += 1;
            rep.failures.push(format!("{}: 目标已存在", row.new_rel));
            continue;
        }
        if let Some(parent) = dst.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            rep.failed += 1;
            rep.failures.push(format!("{}: {e}", row.new_rel));
            continue;
        }
        // 先记反向清单（旧 → 新），保证故障时也能反向
        let line =
            serde_json::json!({"old": row.old_rel, "new": row.new_rel, "track": row.track_id});
        if jout
            .write_all(line.to_string().as_bytes())
            .and_then(|_| jout.write_all(b"\n"))
            .is_err()
        {
            rep.failed += 1;
            rep.failures
                .push(format!("{}: 记反向清单失败", row.old_rel));
            continue;
        }
        match std::fs::rename(&src, &dst) {
            Ok(()) => {
                conn.execute(
                    "UPDATE track SET rel_path=?2, path_key=?3 WHERE id=?1",
                    params![
                        row.track_id,
                        row.new_rel.replace('\\', "/"),
                        row.new_rel.to_lowercase()
                    ],
                )?;
                rep.moved += 1;
            }
            Err(e) => {
                rep.failed += 1;
                rep.failures.push(format!("{}: {e}", row.old_rel));
            }
        }
    }
    Ok(rep)
}

/// 一键反向：按清单把文件移回旧路径（目标已不存在则跳过，不覆盖）。
pub fn reverse_organize(conn: &Connection, data_dir: &Path) -> Result<ApplyReport, OrganizeError> {
    let jp = journal_path(data_dir);
    let mut rep = ApplyReport {
        journal: jp.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let text = std::fs::read_to_string(&jp).unwrap_or_default();
    let mut lines: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    // 新 → 旧，倒序执行
    lines.reverse();
    for line in &lines {
        let old = line["old"].as_str().unwrap_or("").to_string();
        let new = line["new"].as_str().unwrap_or("").to_string();
        let track = line["track"].as_i64().unwrap_or(0);
        let root = match root_of(conn, track) {
            Ok(Some(r)) => r,
            _ => {
                rep.failed += 1;
                continue;
            }
        };
        let src = root.join(&new);
        let dst = root.join(&old);
        if !src.exists() {
            continue; // 已不在原位，跳过（不破坏现状）
        }
        if dst.exists() {
            rep.failed += 1;
            rep.failures.push(format!("{old}: 目标已存在"));
            continue;
        }
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::rename(&src, &dst) {
            Ok(()) => {
                let _ = conn.execute(
                    "UPDATE track SET rel_path=?2, path_key=?3 WHERE id=?1",
                    params![track, old.replace('\\', "/"), old.to_lowercase()],
                );
                rep.moved += 1;
            }
            Err(e) => {
                rep.failed += 1;
                rep.failures.push(format!("{old}: {e}"));
            }
        }
    }
    let _ = std::fs::remove_file(&jp);
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        dir: PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-org-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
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
        Env { dir, conn }
    }

    fn seed_track(
        conn: &Connection,
        rel: &str,
        title: &str,
        artist: &str,
        album: &str,
        year: i32,
    ) -> i64 {
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
            params![rel.to_lowercase(), rel],
        )
        .unwrap();
        let tid = conn.last_insert_rowid();
        let commit = mt_db::create_commit(conn, Some(1), "test", Some("seed")).unwrap();
        let tags = mt_core::TagSet {
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album_artist: Some(artist.to_string()),
            album: Some(album.to_string()),
            track_no: Some(1),
            disc_no: Some(1),
            year: Some(year),
            ..Default::default()
        };
        mt_db::save_version(conn, TrackId(tid), commit, &tags).unwrap();
        tid
    }

    #[test]
    fn plan_renders_and_skips_conflicts() {
        let e = env("plan");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        seed_track(&e.conn, "a.flac", "以父之名", "周杰伦", "叶惠美", 2003);
        // 占住目标
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(
            e.dir.join("root/周杰伦/2003 - 叶惠美/01-01 以父之名.flac"),
            b"y",
        )
        .unwrap();
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_rel, "周杰伦/2003 - 叶惠美/01-01 以父之名.flac");
        assert_eq!(rows[0].status, "skip-exists");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// nomove（business 也算）拦整理归档：预演标 skip-locked，执行不动文件。
    #[test]
    fn nomove_lock_blocks_organize() {
        let e = env("nomove");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        e.conn
            .execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('business','nomove','track',?1,'u')",
                params![tid.to_string()],
            )
            .unwrap();

        let mut rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows[0].status, "skip-locked");
        // 即使调用方绕过预演强行传 ok，执行层也要再拦一次
        rows[0].status = "ok".to_string();
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 0, "nomove 必须拦住移动");
        assert!(
            std::fs::metadata(e.dir.join("root/a.flac")).is_ok(),
            "源文件不能被移走"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    #[test]
    fn apply_moves_and_reverse_restores() {
        let e = env("apply");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows[0].status, "ok");
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 1);
        assert!(
            e.dir
                .join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac")
                .exists()
        );
        assert!(!e.dir.join("root/a.flac").exists());

        let rel: String = e
            .conn
            .query_row("SELECT rel_path FROM track WHERE id=?1", [tid], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(rel.contains("晴天"));

        let back = reverse_organize(&e.conn, &e.dir.join("data")).unwrap();
        assert_eq!(back.moved, 1);
        assert!(e.dir.join("root/a.flac").exists());
        assert!(
            !e.dir
                .join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac")
                .exists()
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }
}
