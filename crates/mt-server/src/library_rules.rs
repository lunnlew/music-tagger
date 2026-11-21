//! 多库规则（T48 验收）：跨库写默认禁止；嵌套根拒绝。

use std::path::{Component, Path, PathBuf};

/// 跨库写入默认禁止（表现从独立的「本库只读」特性出发）。
pub const CROSS_LIBRARY_WRITE_ALLOWED_BY_DEFAULT: bool = false;

pub fn cross_lib_write_allowed(from_lib: i64, to_lib: i64) -> bool {
    if from_lib == to_lib {
        return true;
    }
    CROSS_LIBRARY_WRITE_ALLOWED_BY_DEFAULT
}

fn norm(p: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().to_lowercase()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    parts
}

/// 新根与既有根存在包含关系 → Err(说明)。
pub fn validate_root(existing: &[PathBuf], new: &Path) -> Result<(), String> {
    let new_norm = norm(new);
    if new_norm.is_empty() {
        return Err("根目录为空".to_string());
    }
    for e in existing {
        let e_norm = norm(e);
        let e_str = e.to_string_lossy();
        let new_str = new.to_string_lossy();
        // 新根在既有根之下
        if new_norm.len() > e_norm.len() && new_norm.starts_with(&e_norm) {
            return Err(format!("{new_str} 在已注册根 {e_str} 之下，嵌套根会被拒"));
        }
        // 既有根在新根之下
        if e_norm.len() > new_norm.len() && e_norm.starts_with(&new_norm) {
            return Err(format!("{new_str} 包含了已注册根 {e_str}，嵌套根会被拒"));
        }
        if new_norm == e_norm {
            return Err(format!("{new_str} 已经注册过了"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn cross_library_write_is_blocked_by_default() {
        assert!(cross_lib_write_allowed(1, 1));
        assert!(!cross_lib_write_allowed(1, 2), "跨库写默认禁");
    }

    #[test]
    fn nested_roots_are_rejected_both_ways() {
        let existing = vec![p("D:/Music")];
        assert!(validate_root(&existing, &p("D:/Music/Classical")).is_err());
        assert!(
            validate_root(&existing, &p("D:/MUSIC")).is_err(),
            "大小写不敏感"
        );
        assert!(validate_root(&existing, &p("E:/Oldies")).is_ok());
        // 反过来：新根是既有根的父级
        let existing2 = vec![p("D:/Music/Classical")];
        assert!(validate_root(&existing2, &p("D:/Music")).is_err());
    }

    #[test]
    fn duplicate_root_rejected() {
        let existing = vec![p("D:/Music")];
        assert!(validate_root(&existing, &p("D:/Music")).is_err());
    }
}
