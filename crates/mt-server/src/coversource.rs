//! 封面来源编排：iTunes（覆盖中文）+ Cover Art Archive（跟着 MB 发行走）。
//!
//! 流程：
//! 1. 用曲目的 album/artist 分别查 iTunes 与 CAA（CAA 需要 MB 发行 id，
//!    复用 `albumsource` 的缓存查询，查不到就只给 iTunes 结果）；
//! 2. 候选按「专辑名相似度」过滤（iTunes 检索很模糊，实测 `叶惠美 周杰伦`
//!    会返回无关的古典专辑），阈值 0.6；
//! 3. 用户选中后下载到 `{data_dir}/covers/{track_id}.{ext}`，
//!    再走既有的 `POST /cover/embed` 或本接口的 `embed=true` 写入音频。

use std::path::{Path, PathBuf};

/// 一个可选的封面。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CoverCandidate {
    /// `itunes` / `coverartarchive`
    pub source: String,
    /// 大图（用于下载）
    pub url: String,
    /// 缩略图（列表展示）
    pub thumb: Option<String>,
    pub album: Option<String>,
    pub artist: Option<String>,
    pub year: Option<i32>,
    /// 是否正面封面
    pub front: bool,
}

/// 专辑名相似度阈值：低于这个值的结果不展示（噪声太多）。
const MIN_ALBUM_SIM: f32 = 0.6;
/// 艺术家相似度阈值（艺术家未知时不做限制）。
const MIN_ARTIST_SIM: f32 = 0.5;

/// 把 iTunes 命中过滤成候选。`artist` 为 None 时只按专辑名判断。
pub fn candidates_from_itunes(
    album: &str,
    artist: Option<&str>,
    hits: &[mt_sources::AlbumHit],
) -> Vec<CoverCandidate> {
    let album = album.trim();
    if album.is_empty() {
        return Vec::new();
    }
    hits.iter()
        .filter(|h| {
            if mt_core::score::text_similarity(album, &h.album) < MIN_ALBUM_SIM {
                return false;
            }
            match artist.map(str::trim).filter(|a| !a.is_empty()) {
                Some(want) if !h.artist.trim().is_empty() => {
                    mt_core::score::text_similarity(want, &h.artist) >= MIN_ARTIST_SIM
                }
                // 艺术家未知（任一侧）：不因为艺术家拒绝
                _ => true,
            }
        })
        .filter_map(|h| {
            let url = h.artwork_600.clone().or_else(|| h.artwork_100.clone())?;
            Some(CoverCandidate {
                source: "itunes".to_string(),
                url,
                thumb: h.artwork_100.clone(),
                album: Some(h.album.clone()),
                artist: Some(h.artist.clone()).filter(|a| !a.trim().is_empty()),
                year: h.year,
                front: true,
            })
        })
        .collect()
}

/// 把 CAA 图片转成候选（正面优先）。
pub fn candidates_from_caa(
    images: &[mt_sources::CoverImage],
    album: Option<&str>,
    artist: Option<&str>,
    year: Option<i32>,
) -> Vec<CoverCandidate> {
    let mut ranked: Vec<&mt_sources::CoverImage> = images.iter().collect();
    ranked.sort_by_key(|i| (!i.front, !i.approved));
    ranked
        .into_iter()
        .map(|img| CoverCandidate {
            source: "coverartarchive".to_string(),
            // CAA 返回的 image 常是 http://（archive.org 同时支持 https），统一升级
            url: upgrade_https(&img.image),
            thumb: img.thumb.as_deref().map(upgrade_https),
            album: album.map(str::to_string),
            artist: artist.map(str::to_string),
            year,
            front: img.front,
        })
        .collect()
}

/// 合并两组候选：CAA 在前（跟着 MB 发行，最准），iTunes 补在后面；
/// 同一个 URL 只保留一次。
pub fn merge_candidates(
    mut primary: Vec<CoverCandidate>,
    secondary: Vec<CoverCandidate>,
) -> Vec<CoverCandidate> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    primary.retain(|c| seen.insert(c.url.clone()));
    let mut out = primary;
    for c in secondary {
        if seen.insert(c.url.clone()) {
            out.push(c);
        }
    }
    out
}

/// CAA / archive.org 会给出 http:// 链接；统一升级成 https，避免明文下载。
fn upgrade_https(url: &str) -> String {
    match url.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => url.to_string(),
    }
}

/// 把图片字节存成 `{data_dir}/covers/{track_id}.{ext}`。
///
/// 会先删掉同名但其它扩展名的旧文件，避免 `/cover` 读到过期图。
/// 返回最终写入的路径。
pub fn store_bytes(
    data_dir: &Path,
    track_id: i64,
    bytes: &[u8],
    mime: &str,
) -> std::io::Result<PathBuf> {
    let ext = match mime {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "jpg",
    };
    let dir = data_dir.join("covers");
    std::fs::create_dir_all(&dir)?;
    for other in ["jpg", "png", "webp", "gif"] {
        if other != ext {
            let _ = std::fs::remove_file(dir.join(track_id.to_string()).with_extension(other));
        }
    }
    let path = dir.join(track_id.to_string()).with_extension(ext);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// 取曲目的 album / artist（任一可能为空）。
pub fn track_album_artist(
    conn: &rusqlite::Connection,
    track_id: i64,
) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT album, artist FROM tag WHERE track_id = ?1",
        rusqlite::params![track_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((None, None))
}

/// 走真实网络拉候选：iTunes 总是查；CAA 需要有 MB 发行 id。
pub fn lookup(conn: &rusqlite::Connection, track_id: i64) -> Result<Vec<CoverCandidate>, String> {
    let (album, artist) = track_album_artist(conn, track_id);
    let Some(album) = album.filter(|a| !a.trim().is_empty()) else {
        return Err("曲目没有专辑名，无法找封面；先刮削或手动填写专辑".to_string());
    };
    let mut out: Vec<CoverCandidate> = Vec::new();

    // CAA：先拿 MB 发行（走上游 30 天缓存），再取图片
    if let Ok(Some(info)) = crate::albumsource::lookup(conn, &album, artist.as_deref()) {
        let caa = mt_sources::CoverArtArchive::default();
        match caa.release_images(&info.release_id) {
            Ok(images) => {
                out = candidates_from_caa(&images, Some(&info.album), artist.as_deref(), info.year);
            }
            Err(e) => tracing::debug!(track_id, error = %e, "CAA 取图失败（忽略）"),
        }
    }

    // iTunes：不依赖 MB，覆盖中文
    let it = mt_sources::ITunes::default();
    let term = match artist.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => format!("{album} {a}"),
        None => album.clone(),
    };
    match it.search_albums(&term, 10) {
        Ok(hits) => {
            let it_cands = candidates_from_itunes(&album, artist.as_deref(), &hits);
            out = merge_candidates(out, it_cands);
        }
        Err(e) => tracing::debug!(track_id, error = %e, "iTunes 查询失败（忽略）"),
    }

    Ok(out)
}

/// 下载并保存封面；`mime` 由响应头或魔数决定。
pub fn download_to_covers(data_dir: &Path, track_id: i64, url: &str) -> Result<PathBuf, String> {
    let (bytes, mime) = mt_sources::http::fetch_bytes(url, mt_sources::ITUNES_USER_AGENT, 8 << 20)
        .map_err(|e| e.to_string())?;
    if bytes.len() < 1024 {
        return Err(format!("图片太小（{} 字节），可能不是封面", bytes.len()));
    }
    store_bytes(data_dir, track_id, &bytes, &mime).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(album: &str, artist: &str, art: Option<&str>) -> mt_sources::AlbumHit {
        mt_sources::AlbumHit {
            collection_id: Some(1),
            album: album.into(),
            artist: artist.into(),
            artwork_600: art.map(|a| a.replace("100x100bb", "600x600bb")),
            artwork_100: art.map(str::to_string),
            track_count: Some(17),
            year: Some(1969),
        }
    }

    #[test]
    fn itunes_filters_unrelated_album() {
        let hits = vec![
            hit(
                "Peter Warlock: English Songs",
                "Jennifer Partridge",
                Some("https://i/a/100x100bb.jpg"),
            ),
            hit("叶惠美", "周杰伦", Some("https://i/b/100x100bb.jpg")),
        ];
        let c = candidates_from_itunes("叶惠美", Some("周杰伦"), &hits);
        assert_eq!(c.len(), 1, "无关的古典专辑应被过滤");
        assert_eq!(c[0].album.as_deref(), Some("叶惠美"));
        assert!(c[0].url.contains("600x600bb"));
        assert_eq!(c[0].source, "itunes");
    }

    #[test]
    fn itunes_accepts_when_artist_unknown() {
        let hits = vec![hit(
            "Abbey Road (Remastered)",
            "The Beatles",
            Some("https://i/c/100x100bb.jpg"),
        )];
        // 艺术家未知：不该因为「艺术家不像」被丢掉
        let c = candidates_from_itunes("Abbey Road", None, &hits);
        assert_eq!(c.len(), 1);
        // 专辑名差太多仍然拒绝
        assert!(candidates_from_itunes("完全不同", None, &hits).is_empty());
    }

    #[test]
    fn itunes_rejects_artist_mismatch() {
        let hits = vec![hit("乐与怒", "Sprites", Some("https://i/d/100x100bb.jpg"))];
        assert!(
            candidates_from_itunes("乐与怒", Some("Beyond"), &hits).is_empty(),
            "同名不同艺术家应被拒绝"
        );
    }

    #[test]
    fn caa_puts_front_first() {
        let images = vec![
            mt_sources::CoverImage {
                front: false,
                types: vec!["Back".into()],
                image: "https://img/back.jpg".into(),
                thumb: None,
                approved: true,
            },
            mt_sources::CoverImage {
                front: true,
                types: vec!["Front".into()],
                image: "https://img/front.jpg".into(),
                thumb: Some("https://img/front-250.jpg".into()),
                approved: true,
            },
        ];
        let c = candidates_from_caa(&images, Some("Abbey Road"), Some("The Beatles"), Some(1969));
        assert_eq!(c[0].url, "https://img/front.jpg");
        assert!(c[0].front);
        assert_eq!(c[1].url, "https://img/back.jpg");
    }

    /// CAA 真实返回 http:// 链接（archive.org 两种都支持），必须升级成 https。
    #[test]
    fn caa_upgrades_http_to_https() {
        let images = vec![mt_sources::CoverImage {
            front: true,
            types: vec!["Front".into()],
            image: "http://coverartarchive.org/release/x/1.jpg".into(),
            thumb: Some("http://coverartarchive.org/release/x/1-250.jpg".into()),
            approved: true,
        }];
        let c = candidates_from_caa(&images, None, None, None);
        assert_eq!(c[0].url, "https://coverartarchive.org/release/x/1.jpg");
        assert_eq!(
            c[0].thumb.as_deref(),
            Some("https://coverartarchive.org/release/x/1-250.jpg")
        );
    }

    #[test]
    fn merge_dedupes_by_url_and_keeps_primary_first() {
        let caa = candidates_from_caa(
            &[mt_sources::CoverImage {
                front: true,
                types: vec!["Front".into()],
                image: "https://img/same.jpg".into(),
                thumb: None,
                approved: true,
            }],
            None,
            None,
            None,
        );
        let it = vec![CoverCandidate {
            source: "itunes".into(),
            url: "https://img/same.jpg".into(),
            thumb: None,
            album: None,
            artist: None,
            year: None,
            front: true,
        }];
        let merged = merge_candidates(caa, it);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, "coverartarchive", "CAA 优先");
    }

    #[test]
    fn store_bytes_writes_and_clears_stale_extensions() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 先存一张 png
        let p1 = store_bytes(&dir, 7, b"\x89PNG\r\n\x1a\nxxxx", "image/png").unwrap();
        assert!(p1.ends_with("7.png"), "{p1:?}");
        // 再存 jpg：旧 png 应被清掉
        let p2 = store_bytes(&dir, 7, &[0xFF, 0xD8, 0xFF, 0xE0], "image/jpeg").unwrap();
        assert!(p2.ends_with("7.jpg"), "{p2:?}");
        assert!(!p1.exists(), "旧的 7.png 应被删除");
        assert_eq!(std::fs::read(&p2).unwrap().len(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn store_bytes_defaults_to_jpg_for_unknown_mime() {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join("cover-store2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = store_bytes(&dir, 8, &[0xFF, 0xD8, 0xFF], "application/octet-stream").unwrap();
        assert!(p.ends_with("8.jpg"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
