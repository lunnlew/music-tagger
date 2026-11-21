//! 路径模板：`{field}`、`{field:02}`、`[条件段]`（§9.1）。
//! 渲染结果再做文件系统安全化（§9.2）。

use std::fmt;

use crate::model::TagSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateError {
    UnclosedField(usize),
    UnclosedSegment(usize),
    EmptyField(usize),
    UnknownField(String),
    BadWidth(String),
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TemplateError::UnclosedField(p) => write!(f, "位置 {p}: `{{` 未闭合"),
            TemplateError::UnclosedSegment(p) => write!(f, "位置 {p}: `[` 未闭合"),
            TemplateError::EmptyField(p) => write!(f, "位置 {p}: 空字段 `{{}}`"),
            TemplateError::UnknownField(s) => write!(f, "未知字段 `{s}`"),
            TemplateError::BadWidth(s) => write!(f, "字段宽度不合法 `{s}`（1..=3）"),
        }
    }
}

impl std::error::Error for TemplateError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Lit(String),
    Field { name: String, width: Option<usize> },
    Cond(Vec<Segment>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    segments: Vec<Segment>,
}

impl Template {
    pub fn parse(src: &str) -> Result<Self, TemplateError> {
        let chars: Vec<char> = src.chars().collect();
        let (segments, pos) = parse_segments(&chars, 0, false)?;
        if pos < chars.len() {
            return Err(TemplateError::UnclosedField(pos));
        }
        Ok(Self { segments })
    }

    /// 渲染；条件段内部为空时整段丢弃。
    pub fn render(&self, tags: &TagSet, ext: Option<&str>) -> String {
        let mut out = String::new();
        render_segments(&self.segments, tags, ext, &mut out);
        out
    }

    /// 渲染 + 组装为相对路径（字段值已在渲染时安全化，字面量 `/` 定义层级）。
    pub fn render_path(&self, tags: &TagSet, ext: Option<&str>) -> String {
        let raw = self.render(tags, ext);
        raw.split('/')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// 文件名安全化（字段值已安全化，这里只负责组装）。
    pub fn render_file(&self, tags: &TagSet, ext: Option<&str>) -> String {
        self.render_path(tags, ext)
    }
}

fn parse_segments(
    chars: &[char],
    mut i: usize,
    in_cond: bool,
) -> Result<(Vec<Segment>, usize), TemplateError> {
    let mut out: Vec<Segment> = Vec::new();
    let mut lit = String::new();

    while i < chars.len() {
        match chars[i] {
            '{' => {
                if !lit.is_empty() {
                    out.push(Segment::Lit(std::mem::take(&mut lit)));
                }
                let start = i;
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '}' {
                    j += 1;
                }
                if j >= chars.len() {
                    return Err(TemplateError::UnclosedField(start));
                }
                let expr: String = chars[start + 1..j].iter().collect();
                out.push(parse_field(&expr, start)?);
                i = j + 1;
            }
            '[' => {
                if !lit.is_empty() {
                    out.push(Segment::Lit(std::mem::take(&mut lit)));
                }
                let (inner, next) = parse_segments(chars, i + 1, true)?;
                out.push(Segment::Cond(inner));
                i = next;
            }
            ']' => {
                if in_cond {
                    if !lit.is_empty() {
                        out.push(Segment::Lit(lit));
                    }
                    return Ok((out, i + 1));
                }
                lit.push(']');
                i += 1;
            }
            '}' => {
                if in_cond {
                    if !lit.is_empty() {
                        out.push(Segment::Lit(lit));
                    }
                    return Ok((out, i + 1));
                }
                lit.push('}');
                i += 1;
            }
            c => {
                lit.push(c);
                i += 1;
            }
        }
    }

    if in_cond {
        return Err(TemplateError::UnclosedSegment(chars.len()));
    }
    if !lit.is_empty() {
        out.push(Segment::Lit(lit));
    }
    Ok((out, i))
}

fn parse_field(expr: &str, pos: usize) -> Result<Segment, TemplateError> {
    if expr.is_empty() {
        return Err(TemplateError::EmptyField(pos));
    }
    let (name, width) = match expr.split_once(':') {
        Some((n, w)) => {
            let width: usize = w
                .parse()
                .map_err(|_| TemplateError::BadWidth(expr.to_string()))?;
            if !(1..=3).contains(&width) {
                return Err(TemplateError::BadWidth(expr.to_string()));
            }
            (n.to_string(), Some(width))
        }
        None => (expr.to_string(), None),
    };
    if !matches!(
        name.as_str(),
        "artist"
            | "album_artist"
            | "album"
            | "title"
            | "track"
            | "disc"
            | "year"
            | "genre"
            | "composer"
            | "lyricist"
            | "ext"
    ) {
        return Err(TemplateError::UnknownField(name));
    }
    Ok(Segment::Field { name, width })
}

fn render_segments(segments: &[Segment], tags: &TagSet, ext: Option<&str>, out: &mut String) {
    for seg in segments {
        match seg {
            Segment::Lit(s) => out.push_str(s),
            Segment::Field { name, width } => {
                // 字段值先做文件系统安全化：字段内容不能引入路径分隔符，
                // 分隔符只能来自模板字面量（§9.2）。
                let v = field_value(name, tags, ext).map(|s| sanitize_component(&s));
                match (v, width) {
                    (Some(v), Some(w)) => out.push_str(&format!("{v:0>w$}")),
                    (Some(v), None) => out.push_str(&v),
                    (None, _) => {}
                }
            }
            Segment::Cond(inner) => {
                let mut tmp = String::new();
                render_segments(inner, tags, ext, &mut tmp);
                // 条件段要求内部每个字段都有值：含空字段则整段丢弃
                if !tmp.trim().is_empty() && !inner_has_empty_field(inner, tags, ext) {
                    out.push_str(&tmp);
                }
            }
        }
    }
}

fn inner_has_empty_field(segments: &[Segment], tags: &TagSet, ext: Option<&str>) -> bool {
    segments.iter().any(|s| match s {
        Segment::Field { name, .. } => field_value(name, tags, ext).is_none(),
        Segment::Cond(inner) => inner_has_empty_field(inner, tags, ext),
        Segment::Lit(_) => false,
    })
}

fn field_value(name: &str, tags: &TagSet, ext: Option<&str>) -> Option<String> {
    let v = match name {
        "artist" => tags.artist.clone(),
        "album_artist" => tags.album_artist.clone(),
        "album" => tags.album.clone(),
        "title" => tags.title.clone(),
        "track" => tags.track_no.map(|n| n.to_string()),
        "disc" => tags.disc_no.map(|n| n.to_string()),
        "year" => tags.year.map(|n| n.to_string()),
        "genre" => tags.genre.clone(),
        "composer" => tags.composer.clone(),
        "lyricist" => tags.lyricist.clone(),
        "ext" => ext.map(str::to_string),
        _ => None,
    };
    v.filter(|s| !s.trim().is_empty())
}
/// 段内非法字符替换为 `_`；`allow_dot` 为文件名段保留扩展名 `.`。
pub fn sanitize_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let bad =
            matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') || c.is_control();
        out.push(if bad { '_' } else { c });
    }
    let trimmed = out.trim_matches(|c: char| c == ' ' || c == '.').to_string();
    if trimmed.is_empty() {
        "_".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags() -> TagSet {
        TagSet {
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            title: Some("晴天".into()),
            track_no: Some(3),
            year: Some(2003),
            ..Default::default()
        }
    }

    #[test]
    fn basic_render() {
        let t = Template::parse("{artist}/{album}/{track:02} - {title}").unwrap();
        assert_eq!(t.render(&tags(), None), "周杰伦/叶惠美/03 - 晴天");
    }

    #[test]
    fn conditional_segment_dropped_when_missing() {
        let t = Template::parse("{album}[ ({year})]/{track:02} {title}").unwrap();
        let mut no_year = tags();
        no_year.year = None;
        assert_eq!(t.render(&tags(), None), "叶惠美 (2003)/03 晴天");
        assert_eq!(t.render(&no_year, None), "叶惠美/03 晴天");
    }

    #[test]
    fn conditional_requires_all_fields() {
        let t = Template::parse("{album}[ / {genre}]").unwrap();
        let mut no_genre = tags();
        no_genre.genre = None;
        assert_eq!(t.render(&no_genre, None), "叶惠美");
    }

    #[test]
    fn sanitizes_illegal_chars() {
        let t = Template::parse("{artist}/{title}").unwrap();
        let mut bad = tags();
        bad.title = Some("A/B:C*?".into());
        assert_eq!(t.render_path(&bad, None), "周杰伦/A_B_C__");
    }

    #[test]
    fn unknown_field_is_error() {
        assert_eq!(
            Template::parse("{nope}"),
            Err(TemplateError::UnknownField("nope".into()))
        );
        assert!(matches!(
            Template::parse("{track:09}"),
            Err(TemplateError::BadWidth(_))
        ));
        assert!(matches!(
            Template::parse("{title"),
            Err(TemplateError::UnclosedField(_))
        ));
    }
}
