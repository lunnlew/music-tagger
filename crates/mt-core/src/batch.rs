//! 批量文本动作（SPEC-batch-edit / T78）。
//!
//! 动作定义在**服务端**，不是前端循环：前端循环调用单曲接口是 N 次往返，
//! 而且「替换规则」写在前端就会前后端各维护一份，迟早对不上。
//!
//! 这里只算「该改什么」（返回 `FieldChange`），不写文件也不写库——
//! 写由服务端的两条写入路径（接受建议只写库 / 写入文件）负责（I10）。

use serde::{Deserialize, Serialize};

use crate::model::{Field, FieldChange, TagSet};

/// 大小写模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseMode {
    Lower,
    Upper,
    /// 每个词首字母大写，其余保持原样（对 `Echowave` 这种专名更安全）
    Title,
    /// 整串首字母大写，其余保持原样
    Sentence,
}

/// 一个动作。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BatchOp {
    /// 字面替换（V1 不支持正则：要引入依赖并考虑 ReDoS，先不做）
    Replace {
        from: String,
        to: String,
    },
    Case {
        mode: CaseMode,
    },
    /// 去首尾空白；`collapse_spaces` 时把连续空白折成一个空格
    Trim {
        #[serde(default)]
        collapse_spaces: bool,
    },
    /// 设为固定值
    Set {
        value: String,
    },
    /// 清空
    Clear,
    /// 按文件名重新解析（只补空字段）
    Reparse,
}

/// 动作 + 目标字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchAction {
    /// 目标字段 key（`title` / `album_artist` …）。
    /// `None` 表示「所有非空文本字段」，只对 `trim`/`case` 有意义。
    pub field: Option<String>,
    #[serde(flatten)]
    pub op: BatchOp,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BatchError {
    #[error("未知字段：{0}")]
    UnknownField(String),
    #[error("{op} 必须指定字段")]
    FieldRequired { op: &'static str },
    #[error("{op} 不支持数值字段 {field}")]
    NotText { op: &'static str, field: String },
    #[error("替换的 from 不能为空（会匹配任意位置）")]
    EmptyFrom,
}

/// 可以整体施加文本动作的字段。故意**不含** `lyrics`
/// （正文太长，批量改大小写/去空格没有意义还可能破坏时间轴）与数值字段。
const TEXT_FIELDS: [Field; 8] = [
    Field::Title,
    Field::Artist,
    Field::AlbumArtist,
    Field::Album,
    Field::Genre,
    Field::Composer,
    Field::Lyricist,
    Field::Comment,
];

fn is_text(f: &Field) -> bool {
    TEXT_FIELDS.contains(f)
}

fn get(tags: &TagSet, f: &Field) -> Option<String> {
    match f {
        Field::Title => tags.title.clone(),
        Field::Artist => tags.artist.clone(),
        Field::AlbumArtist => tags.album_artist.clone(),
        Field::Album => tags.album.clone(),
        Field::TrackNo => tags.track_no.map(|v| v.to_string()),
        Field::DiscNo => tags.disc_no.map(|v| v.to_string()),
        Field::Year => tags.year.map(|v| v.to_string()),
        Field::Genre => tags.genre.clone(),
        Field::Composer => tags.composer.clone(),
        Field::Lyricist => tags.lyricist.clone(),
        Field::Comment => tags.comment.clone(),
        Field::Lyrics => tags.lyrics.clone(),
        Field::Extra(k) => tags.extras.get(k).cloned(),
    }
}

fn transform_text(s: &str, op: &BatchOp) -> Option<String> {
    match op {
        BatchOp::Replace { from, to } => {
            if from.is_empty() {
                return None;
            }
            s.contains(from).then(|| s.replace(from, to))
        }
        BatchOp::Case { mode } => {
            let out = match mode {
                CaseMode::Lower => s.to_lowercase(),
                CaseMode::Upper => s.to_uppercase(),
                CaseMode::Title => s
                    .split(' ')
                    .map(|w| {
                        let mut cs = w.chars();
                        match cs.next() {
                            Some(c) => c.to_uppercase().collect::<String>() + cs.as_str(),
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
                CaseMode::Sentence => {
                    let mut cs = s.chars();
                    match cs.next() {
                        Some(c) => c.to_uppercase().collect::<String>() + cs.as_str(),
                        None => String::new(),
                    }
                }
            };
            (out != s).then_some(out)
        }
        BatchOp::Trim { collapse_spaces } => {
            let mut out = s.trim().to_string();
            if *collapse_spaces {
                out = out.split_whitespace().collect::<Vec<_>>().join(" ");
            }
            (out != s).then_some(out)
        }
        BatchOp::Set { value } => (s != value).then(|| value.clone()),
        BatchOp::Clear => Some(String::new()),
        BatchOp::Reparse => None,
    }
}

/// 算出这批动作在这首曲目上产生的字段变更。
///
/// `rel_path` 只给 `Reparse` 用。返回值里**只包含真的会变的字段**——
/// 没变的字段不该进补丁，否则每首都建版本，历史里全是噪音。
pub fn apply_actions(
    rel_path: &str,
    tags: &TagSet,
    actions: &[BatchAction],
) -> Result<Vec<FieldChange>, BatchError> {
    // 按字段聚合最终目标值，后一个动作覆盖前一个（动作组按顺序作用）
    let mut desired: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();

    for a in actions {
        match &a.op {
            // 需要明确目标的动作
            BatchOp::Replace { from, .. } => {
                if from.is_empty() {
                    return Err(BatchError::EmptyFrom);
                }
                let Some(key) = &a.field else {
                    return Err(BatchError::FieldRequired { op: "replace" });
                };
                let f =
                    Field::from_key(key).ok_or_else(|| BatchError::UnknownField(key.clone()))?;
                let cur = desired
                    .get(key)
                    .cloned()
                    .flatten()
                    .or_else(|| get(tags, &f));
                if let Some(cur) = cur
                    && let Some(next) = transform_text(&cur, &a.op)
                {
                    desired.insert(key.clone(), Some(next));
                }
            }
            BatchOp::Set { .. } | BatchOp::Clear => {
                let Some(key) = &a.field else {
                    return Err(BatchError::FieldRequired {
                        op: if matches!(a.op, BatchOp::Clear) {
                            "clear"
                        } else {
                            "set"
                        },
                    });
                };
                let f =
                    Field::from_key(key).ok_or_else(|| BatchError::UnknownField(key.clone()))?;
                if !is_text(&f) {
                    return Err(BatchError::NotText {
                        op: "set/clear",
                        field: key.clone(),
                    });
                }
                match a.op {
                    BatchOp::Clear => desired.insert(key.clone(), None),
                    BatchOp::Set { ref value } => desired.insert(key.clone(), Some(value.clone())),
                    _ => unreachable!(),
                };
            }
            BatchOp::Case { .. } | BatchOp::Trim { .. } => {
                // 指定字段就只改它；不指定就作用于所有非空文本字段
                let targets: Vec<(String, Field)> = match &a.field {
                    Some(key) => {
                        let f = Field::from_key(key)
                            .ok_or_else(|| BatchError::UnknownField(key.clone()))?;
                        if !is_text(&f) {
                            return Err(BatchError::NotText {
                                op: "case/trim",
                                field: key.clone(),
                            });
                        }
                        vec![(key.clone(), f)]
                    }
                    None => TEXT_FIELDS.iter().map(|f| (f.key(), f.clone())).collect(),
                };
                for (key, f) in targets {
                    let cur = desired
                        .get(&key)
                        .cloned()
                        .flatten()
                        .or_else(|| get(tags, &f));
                    let Some(cur) = cur.filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    if let Some(next) = transform_text(&cur, &a.op) {
                        desired.insert(key, Some(next));
                    }
                }
            }
            BatchOp::Reparse => {
                let parsed = crate::nametag::parse(rel_path);
                for (key, val, cur) in [
                    ("artist", parsed.artist, tags.artist.clone()),
                    ("album", parsed.album, tags.album.clone()),
                    ("title", parsed.title, tags.title.clone()),
                    (
                        "track_no",
                        parsed.track_no.map(|n| n.to_string()),
                        tags.track_no.map(|n| n.to_string()),
                    ),
                ] {
                    // 只补空：低可信来源不覆盖已有值
                    if cur.is_none()
                        && let Some(v) = val
                    {
                        desired.insert(key.to_string(), Some(v));
                    }
                }
            }
        }
    }

    // 汇总成 FieldChange（只保留真的变了的）
    let mut out = Vec::new();
    for (key, to) in desired {
        let Some(f) = Field::from_key(&key) else {
            continue;
        };
        let from = get(tags, &f);
        // 清空用 None 表达；空串也归为 None
        let to = to.filter(|s| !s.is_empty());
        if from != to {
            out.push(FieldChange { field: f, from, to });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags_with(title: &str, artist: &str, album: Option<&str>) -> TagSet {
        TagSet {
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: album.map(|s| s.into()),
            ..Default::default()
        }
    }

    fn act(field: Option<&str>, op: BatchOp) -> BatchAction {
        BatchAction {
            field: field.map(|s| s.to_string()),
            op,
        }
    }

    #[test]
    fn replace_is_literal_and_only_when_present() {
        let t = tags_with("A feat. B", "A", None);
        let changes = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("title"),
                BatchOp::Replace {
                    from: " feat. ".into(),
                    to: " × ".into(),
                },
            )],
        )
        .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].to.as_deref(), Some("A × B"));

        // 不存在就不产生变更（不能凭空建版本）
        let none = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("title"),
                BatchOp::Replace {
                    from: "zzz".into(),
                    to: "y".into(),
                },
            )],
        )
        .unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn empty_from_is_rejected() {
        let t = tags_with("A", "B", None);
        let e = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("title"),
                BatchOp::Replace {
                    from: String::new(),
                    to: "y".into(),
                },
            )],
        )
        .unwrap_err();
        assert_eq!(e, BatchError::EmptyFrom);
    }

    #[test]
    fn case_modes() {
        let t = tags_with("echowave live", "ECHOWAVE", None);
        let lower = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("artist"),
                BatchOp::Case {
                    mode: CaseMode::Lower,
                },
            )],
        )
        .unwrap();
        assert_eq!(lower[0].to.as_deref(), Some("echowave"));

        let title = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("title"),
                BatchOp::Case {
                    mode: CaseMode::Title,
                },
            )],
        )
        .unwrap();
        assert_eq!(title[0].to.as_deref(), Some("Echowave Live"));

        let sentence = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("title"),
                BatchOp::Case {
                    mode: CaseMode::Sentence,
                },
            )],
        )
        .unwrap();
        assert_eq!(sentence[0].to.as_deref(), Some("Echowave live"));
    }

    #[test]
    fn trim_and_collapse() {
        let t = tags_with("  划破   长夜  ", "Echowave", None);
        let changes = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("title"),
                BatchOp::Trim {
                    collapse_spaces: true,
                },
            )],
        )
        .unwrap();
        assert_eq!(changes[0].to.as_deref(), Some("划破 长夜"));
    }

    #[test]
    fn trim_without_field_touches_all_text_fields_that_need_it() {
        let t = TagSet {
            title: Some(" A ".into()),
            artist: Some("B".into()), // 不需要改
            album: Some(" C ".into()),
            ..Default::default()
        };
        let changes = apply_actions(
            "x.flac",
            &t,
            &[act(
                None,
                BatchOp::Trim {
                    collapse_spaces: false,
                },
            )],
        )
        .unwrap();
        let fields: Vec<String> = changes.iter().map(|c| c.field.key()).collect();
        assert_eq!(fields, vec!["album".to_string(), "title".to_string()]);
    }

    #[test]
    fn set_and_clear() {
        let t = tags_with("A", "B", Some("C"));
        let set = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("album"),
                BatchOp::Set {
                    value: "新专辑".into(),
                },
            )],
        )
        .unwrap();
        assert_eq!(set[0].to.as_deref(), Some("新专辑"));

        let clr = apply_actions("x.flac", &t, &[act(Some("album"), BatchOp::Clear)]).unwrap();
        assert_eq!(clr[0].to, None);
        assert_eq!(clr[0].from.as_deref(), Some("C"));
    }

    #[test]
    fn numeric_field_rejects_text_ops() {
        let t = TagSet {
            track_no: Some(3),
            ..Default::default()
        };
        let e = apply_actions(
            "x.flac",
            &t,
            &[act(
                Some("track_no"),
                BatchOp::Trim {
                    collapse_spaces: false,
                },
            )],
        )
        .unwrap_err();
        assert!(matches!(e, BatchError::NotText { .. }));
    }

    #[test]
    fn actions_apply_in_order() {
        // 先去空格再把首字母大写：顺序不同结果不同
        let t = tags_with("  echowave  ", "B", None);
        let changes = apply_actions(
            "x.flac",
            &t,
            &[
                act(
                    Some("title"),
                    BatchOp::Trim {
                        collapse_spaces: true,
                    },
                ),
                act(
                    Some("title"),
                    BatchOp::Case {
                        mode: CaseMode::Title,
                    },
                ),
            ],
        )
        .unwrap();
        assert_eq!(changes[0].to.as_deref(), Some("Echowave"));
    }

    #[test]
    fn reparse_only_fills_empty() {
        let t = TagSet {
            title: Some("已有标题".into()),
            ..Default::default()
        };
        let changes = apply_actions(
            "Echowave - 划破长夜.flac",
            &t,
            &[act(None, BatchOp::Reparse)],
        )
        .unwrap();
        let keys: Vec<String> = changes.iter().map(|c| c.field.key()).collect();
        assert!(keys.contains(&"artist".to_string()), "空 artist 应被补");
        assert!(!keys.contains(&"title".to_string()), "已有标题不该被覆盖");
    }

    #[test]
    fn unknown_field_is_an_error() {
        let t = TagSet::default();
        let e = apply_actions(
            "x.flac",
            &t,
            &[act(Some("nope"), BatchOp::Set { value: "x".into() })],
        )
        .unwrap_err();
        assert_eq!(e, BatchError::UnknownField("nope".into()));
    }
}
