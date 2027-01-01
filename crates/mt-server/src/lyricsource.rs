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

/// 拼 LRCLIB 搜索 URL；曲名为空返回 None。
pub fn build_url(
    artist: Option<&str>,
    title: &str,
    album: Option<&str>,
    duration: Option<f64>,
) -> Option<String> {
    let title = title.trim();
    if title.is_empty() {
        return None;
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
    Some(url)
}

/// 取原始 JSON 正文（缓存层用；超时 10s）。
pub fn fetch(url: &str) -> Result<String, String> {
    let resp = ureq::get(url)
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("LRCLIB 请求失败：{e}"))?;
    resp.into_string()
        .map_err(|e| format!("LRCLIB 响应读取失败：{e}"))
}

/// 解析 LRCLIB JSON，只保留有歌词正文的候选（最多 5 条）。
pub fn parse(body: &str) -> Result<Vec<LyricsCandidateDto>, String> {
    let rows: Vec<Raw> =
        serde_json::from_str(body).map_err(|e| format!("LRCLIB 响应解析失败：{e}"))?;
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
        assert_eq!(encode("晚风"), "%E6%99%9A%E9%A3%8E");
        assert_eq!(encode("Lu Yunzhou"), "Lu%20Yunzhou");
    }

    #[test]
    fn parse_keeps_only_candidates_with_lyrics() {
        let body = r#"[
          {"id":1,"trackName":"晚风","artistName":"陆云舟","albumName":"晨雾岭","duration":269,
           "instrumental":false,"syncedLyrics":"[00:01]故事","plainLyrics":"故事"},
          {"id":2,"trackName":"无歌词","artistName":"x","duration":1,"instrumental":true,
           "syncedLyrics":null,"plainLyrics":null}
        ]"#;
        let got = parse(body).unwrap();
        assert_eq!(got.len(), 1, "没有歌词正文的候选应丢弃：{got:?}");
        assert_eq!(got[0].synced_lyrics.as_deref(), Some("[00:01]故事"));
    }
}
