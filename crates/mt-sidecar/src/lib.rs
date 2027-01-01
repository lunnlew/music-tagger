//! mt-sidecar: nfo / cover.jpg / .lrc / .mt.json（§6.5 / T25）。
//!
//! 规则：
//! - sidecar 是**派生数据**，写失败绝不影响标签与版本链（失败隔离）。
//! - 所有权哈希：文件当前内容 ≠ 我方上次写入 → 视为用户改过，跳过。
//! - 同一 album 目录的防抖由调用方（server）控制，这里只保证单次幂等。

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use atomicwrites::{AllowOverwrite, AtomicFile};
use mt_core::TagSet;

pub const COVER_NAME: &str = "cover.jpg";

#[derive(Debug, Clone, Default)]
pub struct AlbumTrack {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_no: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub lyrics: Option<String>,
}

impl From<&TagSet> for AlbumTrack {
    fn from(t: &TagSet) -> Self {
        Self {
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            track_no: t.track_no,
            year: t.year,
            genre: t.genre.clone(),
            lyrics: t.lyrics.clone(),
        }
    }
}

/// album.nfo（Kodi/Emby 风格）。
pub fn render_nfo(album: &AlbumTrack, tracks: &[AlbumTrack]) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<album>\n");
    if let Some(t) = &album.title {
        out.push_str(&format!("  <title>{}</title>\n", xml_escape(t)));
    }
    if let Some(a) = &album.artist {
        out.push_str(&format!("  <artist>{}</artist>\n", xml_escape(a)));
    }
    if let Some(y) = album.year {
        out.push_str(&format!("  <year>{y}</year>\n"));
    }
    if let Some(g) = &album.genre {
        out.push_str(&format!("  <genre>{}</genre>\n", xml_escape(g)));
    }
    for (i, t) in tracks.iter().enumerate() {
        if let Some(title) = &t.title {
            out.push_str(&format!(
                "  <track><num>{}</num><title>{}</title></track>\n",
                t.track_no.unwrap_or((i + 1) as u32),
                xml_escape(title)
            ));
        }
    }
    out.push_str("</album>\n");
    out
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// .mt.json：我方无损格式（TagSet 原样）。
pub fn render_mtjson(t: &TagSet) -> String {
    serde_json::to_string_pretty(t).unwrap_or_default()
}

/// .lrc：无时间戳歌词写成简单头 + 行。
pub fn render_lrc(t: &AlbumTrack, lyrics: &str) -> String {
    let mut out = String::new();
    if let Some(ti) = &t.title {
        out.push_str(&format!("[ti:{}]\n", xml_escape(ti)));
    }
    if let Some(ar) = &t.artist {
        out.push_str(&format!("[ar:{}]\n", xml_escape(ar)));
    }
    if let Some(al) = &t.album {
        out.push_str(&format!("[al:{}]\n", xml_escape(al)));
    }
    out.push('\n');
    for line in lyrics.lines() {
        if !line.trim().is_empty() {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// 按轨生成稳定文件名：`03 - 晚风.lrc`（非法字符安全化）。
pub fn track_stem(t: &AlbumTrack, index: usize) -> String {
    let no = t.track_no.unwrap_or((index + 1) as u32);
    let title = mt_core::sanitize_component(t.title.as_deref().unwrap_or("track"));
    format!("{no:02} - {title}")
}

#[derive(Debug, Clone, PartialEq)]
pub enum SkipReason {
    /// 用户改过（文件内容 ≠ 我方上次写的哈希）
    UserModified,
    /// 无内容可写（如空歌词、无封面）
    NoContent,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SidecarReport {
    pub written: Vec<PathBuf>,
    pub skipped: Vec<(PathBuf, SkipReason)>,
}

fn hash_of(bytes: &[u8]) -> String {
    mt_core::stable_fnv1a_bytes(bytes)
}

/// 同步产物。`previous` = 我方上次写的 路径→哈希，`cover_dst` = 写在哪里。
pub fn sync_sidecars(
    dir: &Path,
    album: &AlbumTrack,
    tracks: &[TagSet],
    cover: Option<(&str, &[u8])>, // (文件名, 字节)
    previous: &HashMap<String, String>,
) -> (SidecarReport, HashMap<String, String>) {
    let mut report = SidecarReport::default();
    let mut next = previous.clone();

    let nfo = render_nfo(
        album,
        &tracks.iter().map(AlbumTrack::from).collect::<Vec<_>>(),
    );
    put_artifact(
        dir,
        "album.nfo",
        nfo.as_bytes(),
        previous,
        &mut next,
        &mut report,
    );

    if let Some((name, bytes)) = cover {
        put_artifact(dir, name, bytes, previous, &mut next, &mut report);
    }

    for (i, t) in tracks.iter().enumerate() {
        let at: AlbumTrack = t.into();
        if let Some(lyrics) = at.lyrics.as_deref()
            && !lyrics.trim().is_empty()
        {
            let lrc = render_lrc(&at, lyrics);
            let name = format!("{}.lrc", track_stem(&at, i));
            put_artifact(dir, &name, lrc.as_bytes(), previous, &mut next, &mut report);
        }
        let mt = render_mtjson(t);
        let name = format!("{}.mt.json", track_stem(&at, i));
        put_artifact(dir, &name, mt.as_bytes(), previous, &mut next, &mut report);
    }

    (report, next)
}

/// 原子写一个产物：内容相同跳过；内容不同且非我方哈希 → 用户改过，跳过。
fn put_artifact(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    previous: &HashMap<String, String>,
    next: &mut HashMap<String, String>,
    report: &mut SidecarReport,
) {
    let path = dir.join(name);
    let key = path.to_string_lossy().into_owned();
    let new_hash = hash_of(bytes);

    if let Some(prev) = previous.get(&key) {
        // 先查所有权：文件内容与我方上次写的不一致 → 用户改过，跳过
        if path.exists()
            && let Ok(cur) = std::fs::read(&path)
            && hash_of(&cur) != *prev
        {
            report.skipped.push((path, SkipReason::UserModified));
            return;
        }
        // 再判幂等：内容没变，不写
        if *prev == new_hash {
            next.insert(key, new_hash);
            return;
        }
    }

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let af = AtomicFile::new(&path, AllowOverwrite);
    let result = af.write(|f: &mut std::fs::File| -> io::Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    });
    // 失败隔离：写失败绝不影响标签，仅跳过
    if result.is_ok() {
        next.insert(key, new_hash);
        report.written.push(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(title: &str, lyrics: Option<&str>) -> TagSet {
        TagSet {
            title: Some(title.into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            track_no: Some(1),
            lyrics: lyrics.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn nfo_contains_fields_and_escapes() {
        let a = AlbumTrack {
            title: Some("晨雾岭".into()),
            artist: Some("陆云舟 & 白露".into()),
            year: Some(2003),
            genre: Some("Pop/Rock".into()),
            ..Default::default()
        };
        let tracks = vec![AlbumTrack::from(&tags("晚风", None))];
        let nfo = render_nfo(&a, &tracks);
        assert!(nfo.contains("<title>晨雾岭</title>"));
        assert!(nfo.contains("<artist>陆云舟 &amp; 白露</artist>"));
        assert!(nfo.contains("<year>2003</year>"));
        assert!(nfo.contains("<track><num>1</num><title>晚风</title></track>"));
    }

    #[test]
    fn mtjson_roundtrips_via_parse() {
        let t = tags("晚风", Some("行1"));
        let back: TagSet = serde_json::from_str(&render_mtjson(&t)).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn lrc_has_header_and_lines() {
        let at = AlbumTrack::from(&tags("晚风", Some("第一行\n\n第二行\n")));
        let lrc = render_lrc(&at, "第一行\n\n第二行\n");
        assert!(lrc.starts_with("[ti:晚风]"));
        assert!(lrc.contains("第一行"));
        assert!(lrc.contains("第二行"));
    }

    #[test]
    fn track_stem_zero_pads_and_sanitizes() {
        let at = AlbumTrack::from(&tags("A/B:C", None));
        assert_eq!(track_stem(&at, 2), "01 - A_B_C"); // track_no=1 已填，不用 index
    }

    fn test_dir(name: &str) -> PathBuf {
        let d = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-sidecar-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sync_writes_then_is_idempotent_and_protects_user_edits() {
        let dir = test_dir("sync");
        let album = AlbumTrack::from(&tags("晨雾岭专辑", None));
        let tracks = vec![tags("晚风", Some("行1")), tags("长夜将明", None)];
        let cover = vec![0u8, 1, 2, 3, 4];

        let (r1, h1) = sync_sidecars(
            &dir,
            &album,
            &tracks,
            Some(("cover.jpg", &cover)),
            &HashMap::new(),
        );
        assert!(r1.written.iter().any(|p| p.ends_with("album.nfo")));
        assert!(r1.written.iter().any(|p| p.ends_with("cover.jpg")));
        assert!(r1.written.iter().any(|p| p.ends_with("01 - 晚风.lrc")));
        assert!(
            r1.written
                .iter()
                .any(|p| p.ends_with("01 - 长夜将明.mt.json"))
        );

        // 第二次：全部命中，不写
        let (r2, h2) = sync_sidecars(&dir, &album, &tracks, Some(("cover.jpg", &cover)), &h1);
        assert!(r2.written.is_empty(), "幂等：无变化不写");
        assert_eq!(h1, h2);

        // 用户改了 nfo → 跳过且报 UserModified
        std::fs::write(dir.join("album.nfo"), "<!-- 用户自己写的 -->").unwrap();
        let (r3, _) = sync_sidecars(&dir, &album, &tracks, Some(("cover.jpg", &cover)), &h2);
        assert!(
            r3.skipped
                .iter()
                .any(|(p, why)| p.ends_with("album.nfo") && *why == SkipReason::UserModified)
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
