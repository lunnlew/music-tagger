//! 增量索引对比（T12 / §21.3）：
//! 把上一轮索引与新一轮扫描结果做 diff，输出每类变化，
//! 其中 `External` 意味着内容被外部改动，必须留痕（I9）。

use std::collections::HashMap;

use mt_core::stable_fnv1a;

use crate::scan::ScanEntry;

/// 上一轮索引：`path_key -> (size, mtime, tags_hash)`。
pub type PrevIndex = HashMap<String, (u64, i64, Option<String>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// 新文件
    New,
    /// 元数据变化但内容哈希相同（更新时间戳即可，无需 commit）
    Modified,
    /// 内容被外部改动（哈希不同）→ 需要 external commit + 复核
    External,
    /// 文件消失
    Gone,
    /// size+mtime 未变，跳过
    Unchanged,
}

#[derive(Debug, Clone)]
pub struct IndexChange {
    pub key: String,
    pub kind: ChangeKind,
    pub prev_hash: Option<String>,
    pub new_hash: Option<String>,
}

fn entry_hash(e: &ScanEntry) -> Option<String> {
    e.tags
        .as_ref()
        .map(|t| stable_fnv1a(&serde_json::to_string(t).unwrap_or_default()))
}

/// 对比：`previous` 是上次索引，`current` 是本次扫描条目。
pub fn detect(previous: &PrevIndex, current: &[ScanEntry]) -> Vec<IndexChange> {
    let cur: HashMap<&str, &ScanEntry> = current.iter().map(|e| (e.path_key.as_str(), e)).collect();

    let mut out = Vec::new();

    for (key, entry) in &cur {
        match previous.get(*key) {
            None => out.push(IndexChange {
                key: key.to_string(),
                kind: ChangeKind::New,
                prev_hash: None,
                new_hash: entry_hash(entry),
            }),
            Some((psize, pmtime, prev_hash)) => {
                if *psize == entry.size && *pmtime == entry.mtime {
                    out.push(IndexChange {
                        key: key.to_string(),
                        kind: ChangeKind::Unchanged,
                        prev_hash: prev_hash.clone(),
                        new_hash: entry_hash(entry),
                    });
                } else if let Some(prev_h) = prev_hash {
                    let new_h = entry_hash(entry);
                    let kind = if new_h.is_some() && new_h != Some(prev_h.clone()) {
                        ChangeKind::External
                    } else if new_h.is_none() && entry.read_error.is_some() {
                        // 读失败且内容似乎变了 → 交给复核，不静默
                        ChangeKind::External
                    } else {
                        ChangeKind::Modified
                    };
                    out.push(IndexChange {
                        key: key.to_string(),
                        kind,
                        prev_hash: Some(prev_h.clone()),
                        new_hash: new_h,
                    });
                } else {
                    // 上一轮没有哈希（如首次导入失败），以 Modified 保守处理
                    out.push(IndexChange {
                        key: key.to_string(),
                        kind: ChangeKind::Modified,
                        prev_hash: None,
                        new_hash: entry_hash(entry),
                    });
                }
            }
        }
    }

    // 消失的文件
    for key in previous.keys() {
        if !cur.contains_key(key.as_str()) {
            out.push(IndexChange {
                key: key.clone(),
                kind: ChangeKind::Gone,
                prev_hash: previous.get(key).and_then(|(_, _, h)| h.clone()),
                new_hash: None,
            });
        }
    }

    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mt_core::TagSet;

    fn entry(key: &str, size: u64, mtime: i64, tags: Option<TagSet>) -> ScanEntry {
        ScanEntry {
            rel_path: key.to_string(),
            path_key: key.to_string(),
            size,
            mtime,
            duration_sec: 0,
            tags,
            read_error: None,
        }
    }

    fn tag(title: &str) -> TagSet {
        TagSet {
            title: Some(title.into()),
            ..Default::default()
        }
    }

    fn h(t: &TagSet) -> String {
        stable_fnv1a(&serde_json::to_string(t).unwrap())
    }

    #[test]
    fn detects_new_modified_external_gone() {
        let prev: PrevIndex = HashMap::from([
            ("a.flac".into(), (100, 1000, Some(h(&tag("旧"))))),
            ("b.flac".into(), (100, 1000, Some(h(&tag("原"))))),
            ("gone.flac".into(), (100, 1000, Some("old-hash".into()))),
        ]);
        let cur = vec![
            entry("a.flac", 100, 1000, Some(tag("旧"))),   // 未变
            entry("b.flac", 101, 1001, Some(tag("改了"))), // 内容变化 → External
            entry("c.flac", 50, 500, Some(tag("新"))),     // 新文件
        ];
        let changes = detect(&prev, &cur);
        let kinds: Vec<(String, ChangeKind)> =
            changes.iter().map(|c| (c.key.clone(), c.kind)).collect();
        assert_eq!(kinds[0], ("a.flac".into(), ChangeKind::Unchanged));
        assert!(
            kinds
                .iter()
                .any(|(k, t)| k == "b.flac" && *t == ChangeKind::External)
        );
        assert!(
            kinds
                .iter()
                .any(|(k, t)| k == "c.flac" && *t == ChangeKind::New)
        );
        assert!(
            kinds
                .iter()
                .any(|(k, t)| k == "gone.flac" && *t == ChangeKind::Gone)
        );
    }

    #[test]
    fn meta_only_change_is_modified_not_external() {
        let prev: PrevIndex = HashMap::from([("a.flac".into(), (100, 1000, Some(h(&tag("同")))))]);
        let cur = vec![entry("a.flac", 101, 1001, Some(tag("同")))];
        let changes = detect(&prev, &cur);
        assert_eq!(changes[0].kind, ChangeKind::Modified);
    }
}
