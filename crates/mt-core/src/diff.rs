//! 标签 diff 与 apply：所有比较都在 `TagSet` 层进行。

use crate::model::{Field, FieldChange, TagPatch, TagSet};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ApplyError {
    #[error("字段 {0} 不是合法数字: {1}")]
    BadNumber(String, String),
}

fn push_str(
    changes: &mut Vec<FieldChange>,
    field: Field,
    from: &Option<String>,
    to: &Option<String>,
) {
    if from != to {
        changes.push(FieldChange {
            field,
            from: from.clone(),
            to: to.clone(),
        });
    }
}

fn push_num<T: ToString + PartialEq>(
    changes: &mut Vec<FieldChange>,
    field: Field,
    from: &Option<T>,
    to: &Option<T>,
) {
    if from != to {
        changes.push(FieldChange {
            field,
            from: from.as_ref().map(ToString::to_string),
            to: to.as_ref().map(ToString::to_string),
        });
    }
}

/// 计算把 `before` 变成 `after` 所需的最小补丁。
pub fn diff(before: &TagSet, after: &TagSet) -> TagPatch {
    let mut changes = Vec::new();
    push_str(&mut changes, Field::Title, &before.title, &after.title);
    push_str(&mut changes, Field::Artist, &before.artist, &after.artist);
    push_str(
        &mut changes,
        Field::AlbumArtist,
        &before.album_artist,
        &after.album_artist,
    );
    push_str(&mut changes, Field::Album, &before.album, &after.album);
    push_num(
        &mut changes,
        Field::TrackNo,
        &before.track_no,
        &after.track_no,
    );
    push_num(&mut changes, Field::DiscNo, &before.disc_no, &after.disc_no);
    push_num(&mut changes, Field::Year, &before.year, &after.year);
    push_str(&mut changes, Field::Genre, &before.genre, &after.genre);
    push_str(
        &mut changes,
        Field::Composer,
        &before.composer,
        &after.composer,
    );
    push_str(
        &mut changes,
        Field::Lyricist,
        &before.lyricist,
        &after.lyricist,
    );
    push_str(
        &mut changes,
        Field::Comment,
        &before.comment,
        &after.comment,
    );
    push_str(&mut changes, Field::Lyrics, &before.lyrics, &after.lyrics);

    // extras：并集比较，缺失视为 None
    let mut keys: Vec<&String> = before.extras.keys().chain(after.extras.keys()).collect();
    keys.sort();
    keys.dedup();
    for k in keys {
        let from = before.extras.get(k);
        let to = after.extras.get(k);
        if from != to {
            changes.push(FieldChange {
                field: Field::Extra(k.clone()),
                from: from.cloned(),
                to: to.cloned(),
            });
        }
    }

    TagPatch { changes }
}

/// 应用补丁；`to == None` 表示清除该字段。
pub fn apply(before: &TagSet, patch: &TagPatch) -> Result<TagSet, ApplyError> {
    let mut out = before.clone();
    for ch in &patch.changes {
        match &ch.field {
            Field::Title => out.title = ch.to.clone(),
            Field::Artist => out.artist = ch.to.clone(),
            Field::AlbumArtist => out.album_artist = ch.to.clone(),
            Field::Album => out.album = ch.to.clone(),
            Field::TrackNo => out.track_no = parse_num(&ch.field, &ch.to)?,
            Field::DiscNo => out.disc_no = parse_num(&ch.field, &ch.to)?,
            Field::Year => out.year = parse_num(&ch.field, &ch.to)?,
            Field::Genre => out.genre = ch.to.clone(),
            Field::Composer => out.composer = ch.to.clone(),
            Field::Lyricist => out.lyricist = ch.to.clone(),
            Field::Comment => out.comment = ch.to.clone(),
            Field::Lyrics => out.lyrics = ch.to.clone(),
            Field::Extra(k) => match &ch.to {
                Some(v) => {
                    out.extras.insert(k.clone(), v.clone());
                }
                None => {
                    out.extras.remove(k);
                }
            },
        }
    }
    Ok(out)
}

fn parse_num<T: std::str::FromStr>(
    field: &Field,
    to: &Option<String>,
) -> Result<Option<T>, ApplyError> {
    match to {
        None => Ok(None),
        Some(s) => s
            .parse::<T>()
            .map(Some)
            .map_err(|_| ApplyError::BadNumber(field.key(), s.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TagSet {
        TagSet {
            title: Some("晴天".into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            track_no: Some(3),
            year: Some(2003),
            ..Default::default()
        }
    }

    #[test]
    fn diff_apply_roundtrip() {
        let before = sample();
        let mut after = sample();
        after.title = Some("晴天 (Live)".into());
        after.track_no = Some(4);
        after.genre = Some("Pop".into());
        after.extras.insert("MOOD".into(), "warm".into());

        let patch = diff(&before, &after);
        assert_eq!(patch.changes.len(), 4);
        assert_eq!(apply(&before, &patch).unwrap(), after);
    }

    #[test]
    fn noop_when_equal() {
        let a = sample();
        assert!(diff(&a, &a).is_empty());
    }

    #[test]
    fn clear_field() {
        let before = sample();
        let mut after = sample();
        after.artist = None;
        let patch = diff(&before, &after);
        let applied = apply(&before, &patch).unwrap();
        assert_eq!(applied.artist, None);
    }

    #[test]
    fn remove_extra() {
        let mut before = sample();
        before.extras.insert("MOOD".into(), "warm".into());
        let after = sample();
        let patch = diff(&before, &after);
        assert_eq!(patch.changes.len(), 1);
        let applied = apply(&before, &patch).unwrap();
        assert!(applied.extras.is_empty());
    }

    #[test]
    fn bad_number_is_error() {
        let before = sample();
        let patch = TagPatch {
            changes: vec![FieldChange {
                field: Field::TrackNo,
                from: Some("3".into()),
                to: Some("three".into()),
            }],
        };
        assert!(matches!(
            apply(&before, &patch),
            Err(ApplyError::BadNumber(_, _))
        ));
    }
}
