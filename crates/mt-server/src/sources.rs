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
            trust: 0.65,
            enabled: true,
        },
        SourceInfo {
            id: "nfo".into(),
            name: "本地 NFO / mt.json".into(),
            kind: "file".into(),
            trust: 0.95,
            enabled: true,
        },
    ]
}

const KEY: &str = "sources";

pub fn load(conn: &Connection) -> Vec<SourceInfo> {
    if let Ok(v) = conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![KEY],
        |r| r.get::<_, String>(0),
    ) && let Ok(list) = serde_json::from_str::<Vec<SourceInfo>>(&v)
    {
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
        list[0].enabled = false;
        save(&conn, &list).unwrap();
        let back = load(&conn);
        assert!(!back[0].enabled, "开关持久化");
        let _ = std::fs::remove_dir_all(dir);
    }
}
