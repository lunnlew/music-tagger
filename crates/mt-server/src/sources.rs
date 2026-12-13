//! 数据源配置（/api/sources）：存 preference，默认 MusicBrainz + 本地 NFO。

use rusqlite::{Connection, params};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SourceInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub trust: f64,
    pub enabled: bool,
}

pub fn defaults() -> Vec<SourceInfo> {
    vec![
        SourceInfo {
            id: "musicbrainz".into(),
            name: "MusicBrainz".into(),
            kind: "api".into(),
            // 与识别引擎实际使用的 trust 对齐（matcher 的 MB 候选是 0.9）。
            // 这里只用于展示与配置，不参与打分；展示值不能再是 0.65。
            trust: 0.9,
            enabled: true,
        },
        SourceInfo {
            id: "nfo".into(),
            name: "本地 NFO / mt.json".into(),
            kind: "file".into(),
            // 引擎：album.nfo 0.9 / .mt.json 1.0；列表合并展示取保守值 0.9。
            trust: 0.9,
            enabled: true,
        },
    ]
}

const KEY: &str = "sources";

/// 允许通过 `/api/sources` 配置的源 id（白名单唯一来源）。
///
/// 以前 `save` 原样落库任意列表：提交一个 `id:"nope"` 就会把默认的
/// MusicBrainz 整表覆盖掉，之后所有匹配返回 409「源已在设置里禁用」，
/// 界面上却看不出是哪一步弄坏的（NAS 全量只读测试 D6）。
pub fn known_ids() -> &'static [&'static str] {
    &["musicbrainz", "nfo"]
}

pub fn load(conn: &Connection) -> Vec<SourceInfo> {
    if let Ok(v) = conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![KEY],
        |r| r.get::<_, String>(0),
    ) && let Ok(mut list) = serde_json::from_str::<Vec<SourceInfo>>(&v)
    {
        // 旧默认值（MB 0.65 / NFO 0.95）只用于展示，且与引擎实际 trust 脱钩。
        // 只迁移「仍然是旧默认值」的行；用户/旧版本改过的其它值原样保留。
        for s in &mut list {
            match s.id.as_str() {
                "musicbrainz" if (s.trust - 0.65).abs() < 1e-9 => s.trust = 0.9,
                "nfo" if (s.trust - 0.95).abs() < 1e-9 => s.trust = 0.9,
                _ => {}
            }
        }
        return list;
    }
    defaults()
}

pub fn save(conn: &Connection, list: &[SourceInfo]) -> rusqlite::Result<()> {
    let json = serde_json::to_string(list).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        params![KEY, json],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_roundtrip() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-sources");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        let mut list = load(&conn);
        assert_eq!(list.len(), 2, "默认两个源");
        assert_eq!(list[0].trust, 0.9, "MB 展示值要与引擎 0.9 对齐");
        assert_eq!(list[1].trust, 0.9, "NFO 展示值要与引擎 0.9 对齐");
        list[0].enabled = false;
        save(&conn, &list).unwrap();
        let back = load(&conn);
        assert!(!back[0].enabled, "开关持久化");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_display_trust_is_migrated() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test/mt-sources-legacy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = mt_db::open_migrated(dir.join("t.db")).unwrap();
        let mut legacy = defaults();
        legacy[0].trust = 0.65;
        legacy[1].trust = 0.95;
        save(&conn, &legacy).unwrap();
        let migrated = load(&conn);
        assert_eq!(migrated[0].trust, 0.9);
        assert_eq!(migrated[1].trust, 0.9);
        let _ = std::fs::remove_dir_all(dir);
    }
}
