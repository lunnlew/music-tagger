//! 本地源：`album.nfo`（Kodi/Emby）与 `.mt.json`（我方无损格式，回灌时 source_trust=1.0）。

use std::path::Path;

use mt_core::TagSet;
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::SourceError;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumNfo {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub genre: Option<String>,
}

impl AlbumNfo {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.artist.is_none() && self.year.is_none() && self.genre.is_none()
    }
}

/// 解析 album.nfo（只取 album 层常用字段，未知标签忽略）。
pub fn parse_nfo(xml: &str) -> Result<AlbumNfo, SourceError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut cur = String::new();
    let mut out = AlbumNfo::default();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name: &str = qname.as_ref();
                cur = name.to_lowercase();
            }
            Ok(Event::Text(t)) => {
                let raw: &str = t.as_ref();
                let text = quick_xml::escape::unescape(raw)
                    .map_err(|e| SourceError::Xml(e.to_string()))?;
                let v = text.trim();
                if v.is_empty() {
                    continue;
                }
                match cur.as_str() {
                    "title" => out.title = Some(v.to_string()),
                    "artist" => out.artist = Some(v.to_string()),
                    "year" => out.year = v.parse().ok(),
                    "genre" => out.genre = Some(v.to_string()),
                    _ => {}
                }
            }
            Ok(Event::End(_)) => cur.clear(),
            Ok(Event::Eof) => break,
            Err(e) => return Err(SourceError::Xml(e.to_string())),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// 从磁盘读取 album.nfo。
pub fn read_nfo(path: impl AsRef<Path>) -> Result<AlbumNfo, SourceError> {
    let xml = std::fs::read_to_string(path).map_err(SourceError::Io)?;
    parse_nfo(&xml)
}

/// `.mt.json`：我们自己的无损导出，直接反序列化成 TagSet。
pub fn parse_mt_json(json: &str) -> Result<TagSet, SourceError> {
    serde_json::from_str(json).map_err(SourceError::Json)
}

pub fn read_mt_json(path: impl AsRef<Path>) -> Result<TagSet, SourceError> {
    let s = std::fs::read_to_string(path).map_err(SourceError::Io)?;
    parse_mt_json(&s)
}

/// sidecar 的可信度（§6.5）：.mt.json 最高，nfo 次之。
pub const TRUST_MT_JSON: f32 = 1.0;
pub const TRUST_NFO: f32 = 0.9;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kodi_style_nfo() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<album>
  <title>叶惠美</title>
  <artist>周杰伦</artist>
  <year>2003</year>
  <genre>Pop</genre>
  <review>ignored</review>
</album>"#;
        let nfo = parse_nfo(xml).unwrap();
        assert_eq!(nfo.title.as_deref(), Some("叶惠美"));
        assert_eq!(nfo.artist.as_deref(), Some("周杰伦"));
        assert_eq!(nfo.year, Some(2003));
        assert_eq!(nfo.genre.as_deref(), Some("Pop"));
    }

    #[test]
    fn tolerates_missing_fields_and_empty_doc() {
        let nfo = parse_nfo("<album></album>").unwrap();
        assert!(nfo.is_empty());
        assert!(parse_nfo("not xml").is_ok(), "非 XML 文本不应 panic");
    }

    #[test]
    fn parses_mt_json_roundtrip() {
        let tags = TagSet {
            title: Some("晴天".into()),
            track_no: Some(3),
            ..Default::default()
        };
        let json = serde_json::to_string(&tags).unwrap();
        let back = parse_mt_json(&json).unwrap();
        assert_eq!(back, tags);
    }

    #[test]
    fn invalid_json_is_error() {
        assert!(matches!(parse_mt_json("{"), Err(SourceError::Json(_))));
    }
}
