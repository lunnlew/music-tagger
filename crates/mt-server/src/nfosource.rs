//! 本地 sidecar 候选：album.nfo / .mt.json。
//!
//! 这是最高可信的数据源之一（用户自己维护），但以前只有解析器、没有调用方。
//! 这里把它接进统一召回链：AcoustID 没命中时也会看曲目同目录的 sidecar。
//!
//! #1031 迭代 9：sidecar 读取已统一为 `mt_sources::NfoSource`（注册在
//! `source_registry` 的 `nfo` 文件源），本模块保留「读到的候选 → 相对当前
//! 标签的提案/统一候选」这一宿主侧语义，并通过 `source_registry::search_all_with_context`
//! 派发（宿主注入曲目路径上下文）。对外 `maybe` 行为与既有版本一致。

use mt_core::TrackMeta;
use rusqlite::{Connection, params};

use crate::musicbrainz::Proposal;
use crate::qqsource::{
    album_needs_source, looks_live_or_compilation, loses_artist_info, same_artist,
};
use crate::textsource::{Fallback, UnifiedHit};

struct Current<'a> {
    title: Option<&'a str>,
    artist: Option<&'a str>,
    album: Option<&'a str>,
    year: Option<i32>,
    rel_path: &'a str,
}

fn current_tags<'a>(
    row: &'a (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        String,
    ),
) -> Current<'a> {
    Current {
        title: row.0.as_deref(),
        artist: row.1.as_deref(),
        album: row.2.as_deref(),
        year: row.3,
        rel_path: row.4.as_str(),
    }
}

fn push_proposal(out: &mut Vec<Proposal>, field: &str, from: Option<&str>, to: &str, source: &str) {
    let to = to.trim();
    if to.is_empty() || from.map(str::trim) == Some(to) {
        return;
    }
    out.push(Proposal {
        field: field.to_string(),
        from: from.map(str::to_string),
        to: to.to_string(),
        source: source.to_string(),
        script_only: crate::qqsource::is_script_only(from, to),
        alternatives: Vec::new(),
    });
}

/// 读取曲目同目录的 sidecar，命中则返回统一候选。
///
/// 经 `SourceRegistry` 的本地文件源（`nfo`）派发：宿主在此注入曲目路径上下文，
/// 文件源据路径读 `album.nfo` / `.mt.json` 产出 `SourceCandidate`。配置开关
/// `config::source_enabled(conn, "nfo")` 仍在这里把关（关闭时直接 `Disabled`，
/// 不派发、不读文件）。
pub fn maybe(conn: &Connection, track_id: i64) -> Fallback {
    // issue #102：`/api/sources` 里的「本地 NFO / mt.json」就是本模块的两个 sidecar，
    // 用户关闭后不得再读它们（与 MB / QQ / 网易云的门闩同一语义）。
    // 判定读活配置，界面一改立即生效；未知 id 一律 fail-closed。
    if !crate::config::source_enabled(conn, "nfo").unwrap_or(false) {
        tracing::debug!(
            track_id,
            "本地 NFO / mt.json 数据源已关闭，跳过 sidecar 召回"
        );
        return Fallback::Disabled;
    }
    let Some(file) = crate::acoustid::track_file(conn, track_id) else {
        return Fallback::NoHit;
    };
    let ctx = mt_sources::SourceContext::from_track_file(file);
    // 文件源不依赖查询文本（侧车内容由路径上下文定位）；仍走统一派发 seam，
    // 只派发 nfo 本地源，不重复请求文本源。
    let query = mt_sources::SearchQuery::default();
    let outcomes = crate::source_registry::search_all_with_context(
        conn,
        &query,
        &[mt_sources::NFO_SOURCE_ID],
        Some(&ctx),
    );
    let Some((_, result)) = outcomes
        .into_iter()
        .find(|(id, _)| id == mt_sources::NFO_SOURCE_ID)
    else {
        return Fallback::NoHit;
    };
    let candidates = match result {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!(track_id, error = %e, "本地 sidecar 派发失败，跳过");
            return Fallback::NoHit;
        }
    };
    let Some(cand) = candidates.into_iter().next() else {
        return Fallback::NoHit;
    };

    let row: (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        String,
    ) = conn
        .query_row(
            "SELECT g.title, g.artist, g.album, g.year, t.rel_path
             FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap_or((None, None, None, None, String::new()));
    hit_from_candidate(&row, cand)
}

/// 把本地文件源产出的 [`mt_sources::SourceCandidate`] 还原成统一候选
/// （提案按当前标签差量计算，规则与拆分前逐字一致）。
fn hit_from_candidate(
    row: &(
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        String,
    ),
    cand: mt_sources::SourceCandidate,
) -> Fallback {
    let cur = current_tags(row);
    let skip_album = looks_live_or_compilation(cur.rel_path, cur.title.unwrap_or(""));
    let album_ok = !skip_album && album_needs_source(cur.album);
    let is_mt_json = cand.source_id == mt_sources::MT_JSON_SOURCE_ID;
    let source = if is_mt_json { "mt.json" } else { "nfo" };

    let mut props = Vec::new();
    if is_mt_json {
        push_proposal(
            &mut props,
            "title",
            cur.title,
            cand.title.as_deref().unwrap_or(""),
            source,
        );
    }
    if let Some(a) = cand.artist.as_deref()
        && cur
            .artist
            .is_some_and(|known| !same_artist(known, a) || loses_artist_info(known, a))
    {
        // 与已知歌手矛盾：不覆盖，避免把对唱写成其中一位
    } else if let Some(a) = cand.artist.as_deref() {
        push_proposal(&mut props, "artist", cur.artist, a, source);
    }
    if album_ok {
        push_proposal(
            &mut props,
            "album",
            cur.album,
            cand.album.as_deref().unwrap_or(""),
            source,
        );
    }
    if let Some(y) = cand.year {
        push_proposal(
            &mut props,
            "year",
            cur.year.map(|v| v.to_string()).as_deref(),
            &y.to_string(),
            source,
        );
    }

    // 即使没有字段差异也要参与排序：本地 sidecar 与现有标签一致时，
    // 它是最强的「不要信在线源」信号，不能因为没有提案就缺席。
    let (meta, reason) = if is_mt_json {
        let track_no = cand
            .raw
            .get("track_no")
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok());
        (
            TrackMeta {
                title: cand.title,
                artist: cand.artist,
                album: if album_ok { cand.album } else { None },
                duration_sec: 0,
                track_no,
                year: cand.year,
                // §6.5：两者的可信度只在一处申明，运行时接回常量避免漂移。
                source_trust: mt_sources::nfo::TRUST_MT_JSON,
                album_artist: None,
                disc_no: None,
            },
            "本地 .mt.json（用户维护，最高可信）",
        )
    } else {
        (
            TrackMeta {
                // album.nfo 没有曲目标题：留空，让该维度按未知处理。
                title: None,
                artist: cand.artist,
                album: if album_ok { cand.album } else { None },
                duration_sec: 0,
                track_no: None,
                year: cand.year,
                source_trust: mt_sources::nfo::TRUST_NFO,
                album_artist: None,
                disc_no: None,
            },
            // §6.5：album.nfo 可信度低于 .mt.json，不能再声称「同可信」。
            "本地 album.nfo（用户维护，可信度低于 .mt.json）",
        )
    };

    Fallback::Hit(UnifiedHit {
        source: cand.source_id,
        score: 1.0,
        proposals: props,
        reason: reason.into(),
        meta,
        fingerprint_miss: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn is_script_only_is_shared_with_text_sources() {
        assert!(crate::qqsource::is_script_only(Some("晨雾岭"), "晨霧嶺"));
        assert!(!crate::qqsource::is_script_only(Some("晚风"), "晚雨"));
    }

    #[test]
    fn mt_json_sidecar_is_recalled() {
        let dir = std::env::temp_dir().join(format!("mt-sidecar-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".mt.json"),
            serde_json::json!({
                "title": "晚风",
                "artist": "陆云舟",
                "album": "晨雾岭",
                "year": 2003,
                "track_no": 3,
            })
            .to_string(),
        )
        .unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE library(id INTEGER PRIMARY KEY, base_dir TEXT NOT NULL);
             CREATE TABLE track(id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, rel_path TEXT NOT NULL);
             CREATE TABLE tag(track_id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT, year INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library(id, base_dir) VALUES(1, ?1)",
            params![dir.to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track(id, library_id, rel_path) VALUES(1, 1, '晚风.flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag(track_id, title, artist, album, year) VALUES(1, '晚风', '陆云舟', '晨雾岭', NULL)",
            [],
        )
        .unwrap();

        let Fallback::Hit(hit) = maybe(&conn, 1) else {
            panic!("本地 sidecar 应被召回");
        };
        assert_eq!(hit.source, "mt.json");
        assert!(hit.meta.source_trust >= 1.0);
        assert!(
            hit.proposals
                .iter()
                .any(|p| p.field == "year" && p.to == "2003")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// §6.5 / #46：album.nfo 的可信度必须采用共享信任表的 TRUST_NFO (0.95)，
    /// 不能与 .mt.json 同为 1.0——否则两者同时参与融合时 nfo 会压过更高可信的 .mt.json。
    #[test]
    fn album_nfo_uses_declared_trust_below_mt_json() {
        use mt_sources::nfo::TRUST_NFO;

        let dir = std::env::temp_dir().join(format!("mt-nfo-trust-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 只写 album.nfo（不写 .mt.json），确保走 nfo 分支
        std::fs::write(
            dir.join("album.nfo"),
            "<album><title>晨雾岭</title><artist>陆云舟</artist><year>2003</year></album>",
        )
        .unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE library(id INTEGER PRIMARY KEY, base_dir TEXT NOT NULL);
             CREATE TABLE track(id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, rel_path TEXT NOT NULL);
             CREATE TABLE tag(track_id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT, year INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library(id, base_dir) VALUES(1, ?1)",
            params![dir.to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track(id, library_id, rel_path) VALUES(1, 1, '晚风.flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag(track_id, title, artist, album, year) VALUES(1, '晚风', '陆云舟', '晨雾岭', NULL)",
            [],
        )
        .unwrap();

        let Fallback::Hit(hit) = maybe(&conn, 1) else {
            panic!("本地 album.nfo 应被召回");
        };
        assert_eq!(hit.source, "nfo");
        assert_eq!(
            hit.meta.source_trust, TRUST_NFO,
            "album.nfo 必须采用申明的 TRUST_NFO={TRUST_NFO}，而不是与 .mt.json 同为 1.0"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nfo_disabled_skips_local_sidecars() {
        let dir =
            std::env::temp_dir().join(format!("mt-sidecar-disabled-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".mt.json"),
            serde_json::json!({
                "title": "晚风",
                "artist": "陆云舟",
                "album": "晨雾岭",
                "year": 2003,
                "track_no": 3,
            })
            .to_string(),
        )
        .unwrap();
        // 两个 sidecar 都写上有差异的值：门闩必须在任何读取之前生效。
        std::fs::write(
            dir.join("album.nfo"),
            "<album><title>晨雾岭</title><artist>陆云舟</artist><year>2003</year></album>",
        )
        .unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE library(id INTEGER PRIMARY KEY, base_dir TEXT NOT NULL);
             CREATE TABLE track(id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, rel_path TEXT NOT NULL);
             CREATE TABLE tag(track_id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT, year INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library(id, base_dir) VALUES(1, ?1)",
            params![dir.to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track(id, library_id, rel_path) VALUES(1, 1, '晚风.flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag(track_id, title, artist, album, year) VALUES(1, '晚风', '陆云舟', '晨雾岭', NULL)",
            [],
        )
        .unwrap();
        // 用户在 /api/sources 里关闭「本地 NFO / mt.json」，运行时必须立即不再读 sidecar。
        let mut sources = crate::sources::defaults();
        sources.iter_mut().find(|s| s.id == "nfo").unwrap().enabled = false;
        crate::sources::save(&conn, &sources).unwrap();

        let out = maybe(&conn, 1);
        assert!(
            matches!(out, Fallback::Disabled),
            "关闭本地 NFO 后不应再读 sidecar，实际={out:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// issue #14 AC1：「本地 NFO / mt.json」开关（统一判定里的 `nfo` 源 id）
    /// 真的控制「要不要读本地 sidecar」。
    ///
    /// 与既有的 `nfo_disabled_skips_local_sidecars` 分工：那条只钉关闭侧；
    /// 这里把开/关两臂放进**同一个夹具**，于是「关闭侧没读到 sidecar」
    /// 有了同夹具的对照组——证明 sidecar 本来是能被读到的，
    /// 关闭侧的 `Disabled` 不是「这个夹具本来就没有 sidecar」。
    #[test]
    fn nfo_switch_controls_local_sidecar_recall() {
        let dir =
            std::env::temp_dir().join(format!("mt-sidecar-switch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".mt.json"),
            serde_json::json!({
                "title": "晚风",
                "artist": "陆云舟",
                "album": "晨雾岭",
                "year": 2003,
                "track_no": 3,
            })
            .to_string(),
        )
        .unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE library(id INTEGER PRIMARY KEY, base_dir TEXT NOT NULL);
             CREATE TABLE track(id INTEGER PRIMARY KEY, library_id INTEGER NOT NULL, rel_path TEXT NOT NULL);
             CREATE TABLE tag(track_id INTEGER PRIMARY KEY, title TEXT, artist TEXT, album TEXT, year INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library(id, base_dir) VALUES(1, ?1)",
            params![dir.to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track(id, library_id, rel_path) VALUES(1, 1, '晚风.flac')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag(track_id, title, artist, album, year) VALUES(1, '晚风', '陆云舟', '晨雾岭', NULL)",
            [],
        )
        .unwrap();

        // 关闭：不得读 sidecar。
        let mut sources = crate::sources::defaults();
        sources
            .iter_mut()
            .find(|s| s.id == "nfo")
            .expect("defaults 含本地 NFO")
            .enabled = false;
        crate::sources::save(&conn, &sources).unwrap();
        assert_eq!(
            crate::config::source_enabled(&conn, "nfo"),
            Some(false),
            "统一判定必须读到界面刚写入的关闭值"
        );
        let off = maybe(&conn, 1);
        assert!(
            matches!(off, Fallback::Disabled),
            "开关关闭后不得读任何 sidecar，实际={off:?}"
        );

        // 对照组：打开 → 同一个 sidecar 必须真的被读到。
        let mut sources = crate::sources::defaults();
        sources
            .iter_mut()
            .find(|s| s.id == "nfo")
            .expect("defaults 含本地 NFO")
            .enabled = true;
        crate::sources::save(&conn, &sources).unwrap();
        assert_eq!(
            crate::config::source_enabled(&conn, "nfo"),
            Some(true),
            "重新打开后统一判定必须立刻恢复"
        );
        let Fallback::Hit(hit) = maybe(&conn, 1) else {
            panic!("开关打开后必须读到本地 sidecar（证明上面的 Disabled 是开关造成的）");
        };
        assert_eq!(hit.source, "mt.json");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
