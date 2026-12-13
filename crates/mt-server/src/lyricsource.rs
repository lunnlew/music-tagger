//! 在线歌词候选（LRCLIB；#1029）。
//!
//! 只做「查候选」——写库仍走 ConfirmedPatch / 版本链；歌词正文由用户显式选中。

use std::time::Duration;

use mt_api::LyricsCandidateDto;
use serde::Deserialize;

const API: &str = "https://lrclib.net/api/search";
const UA: &str = "music-shelf/0.2 (+https://github.com/lunnlew/music-tagger)";

#[derive(Debug, Deserialize)]
struct Raw {
    id: i64,
    #[serde(rename = "trackName")]
    track_name: Option<String>,
    #[serde(rename = "artistName")]
    artist_name: Option<String>,
    #[serde(rename = "albumName")]
    album_name: Option<String>,
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    #[serde(rename = "plainLyrics")]
    plain_lyrics: Option<String>,
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 按艺术家 / 曲名 / 专辑 / 时长查 LRCLIB，返回有歌词正文的候选。
pub fn search(
    artist: Option<&str>,
    title: &str,
    album: Option<&str>,
    duration: Option<f64>,
) -> Result<Vec<LyricsCandidateDto>, String> {
    let title = title.trim();
    if title.is_empty() {
        return Ok(Vec::new());
    }
    let mut url = format!("{API}?track_name={}", encode(title));
    if let Some(a) = artist.map(str::trim).filter(|a| !a.is_empty()) {
        url.push_str("&artist_name=");
        url.push_str(&encode(a));
    }
    if let Some(a) = album.map(str::trim).filter(|a| !a.is_empty()) {
        url.push_str("&album_name=");
        url.push_str(&encode(a));
    }
    if let Some(d) = duration.filter(|d| *d > 0.0) {
        url.push_str(&format!("&duration={}", d.round() as i64));
    }
    let resp = ureq::get(&url)
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("LRCLIB 请求失败：{e}"))?;
    let rows: Vec<Raw> = resp
        .into_json()
        .map_err(|e| format!("LRCLIB 响应解析失败：{e}"))?;
    let mut out = Vec::new();
    for r in rows {
        let synced = r
            .synced_lyrics
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let plain = r
            .plain_lyrics
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if synced.is_none() && plain.is_none() {
            continue;
        }
        out.push(LyricsCandidateDto {
            id: r.id,
            track_name: r.track_name.unwrap_or_default(),
            artist_name: r.artist_name.unwrap_or_default(),
            album_name: r.album_name.filter(|a| !a.trim().is_empty()),
            duration: r.duration,
            instrumental: r.instrumental,
            synced_lyrics: synced,
            plain_lyrics: plain,
        });
        if out.len() >= 5 {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_handles_cjk_and_spaces() {
        assert_eq!(encode("晴天"), "%E6%99%B4%E5%A4%A9");
        assert_eq!(encode("Jay Chou"), "Jay%20Chou");
    }
}
