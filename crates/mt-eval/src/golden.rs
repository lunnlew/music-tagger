//! golden v1 的加载、校验与 holdout 划分（T43）。
//!
//! 格式：JSONL，每行一张专辑：
//! {
//!   "id": "known-rez-zcyfaica",            // 稳定 id
//!   "fidelity": "known-good",              // known-good | registry
//!   "artist": "諐鯋龃", "album": "濑莄墆", "year": 2003,
//!   "tracks": [{ "title": "瓍覌薶廒", "duration_sec": 342 }],   // duration 可缺省
//!   "expected": { "decision": "auto", "release": { "artist": "諐鯋龃", "album": "濑莄墆", "year": 2003, "source_trust": 0.9 } }
//! }
//!
//! holdout：按 id 稳定哈希取 30% 作为测试集（门禁只用训练子集跑，防过拟合）。

use std::collections::HashSet;
use std::path::Path;

use mt_core::{TrackMeta, stable_fnv1a};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct GoldenTrack {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub duration_sec: u32,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct GoldenRelease {
    pub artist: String,
    pub album: String,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub source_trust: f32,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct Expected {
    /// auto | review | none（与 mt_core::Decision 对齐）
    pub decision: String,
    #[serde(default)]
    pub release: Option<GoldenRelease>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct GoldenAlbum {
    pub id: String,
    #[serde(default = "default_fidelity")]
    pub fidelity: String,
    pub artist: String,
    pub album: String,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub tracks: Vec<GoldenTrack>,
    pub expected: Expected,
}

fn default_fidelity() -> String {
    "known-good".to_string()
}

#[derive(Debug, thiserror::Error)]
pub enum GoldenError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json line {line}: {err}")]
    Json { line: usize, err: serde_json::Error },
    #[error("{0}")]
    Validate(String),
}

/// 加载 JSONL 并做基本校验。
pub fn load(path: &Path) -> Result<Vec<GoldenAlbum>, GoldenError> {
    let text = std::fs::read_to_string(path)?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let album: GoldenAlbum =
            serde_json::from_str(line).map_err(|err| GoldenError::Json { line: i + 1, err })?;
        if album.id.is_empty() {
            return Err(GoldenError::Validate(format!("line {}: 缺 id", i + 1)));
        }
        if album.tracks.is_empty() {
            return Err(GoldenError::Validate(format!("line {}: 空 tracks", i + 1)));
        }
        out.push(album);
    }
    Ok(out)
}

/// 该 id 是否属于 holdout（稳定哈希 30%）。
///
/// 独立成 id 版：候选级夹具（`tests/golden/candidates/v1`）与 golden v1 共用同一
/// 划分口径，避免两套「哪些算测试集」的定义漂移。
pub fn is_holdout_id(id: &str) -> bool {
    // stable_fnv1a 返回 16 位十六进制串，取前 8 位转 u32
    let h = stable_fnv1a(id);
    let n = u32::from_str_radix(h.get(..8).unwrap_or("0"), 16).unwrap_or(0);
    n % 100 < 30
}

/// 该 album 是否属于 holdout（稳定哈希 30%）。
pub fn is_holdout(album: &GoldenAlbum) -> bool {
    is_holdout_id(&album.id)
}

/// 本地曲目 → TrackMeta（golden 的 tracks）。
pub fn to_local_meta(album: &GoldenAlbum) -> Vec<TrackMeta> {
    album
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| TrackMeta {
            title: t.title.clone(),
            artist: Some(album.artist.clone()),
            album: Some(album.album.clone()),
            duration_sec: t.duration_sec,
            track_no: Some(i as u32 + 1),
            year: album.year,
            source_trust: 0.0,
            album_artist: None,
            disc_no: None,
        })
        .collect()
}

/// 训练/测试划分统计。
pub fn split_stats(albums: &[GoldenAlbum]) -> (usize, usize, HashSet<String>) {
    let holdout: HashSet<String> = albums
        .iter()
        .filter(|a| is_holdout(a))
        .map(|a| a.id.clone())
        .collect();
    let train = albums.iter().filter(|a| !is_holdout(a)).count();
    (train, holdout.len(), holdout)
}
