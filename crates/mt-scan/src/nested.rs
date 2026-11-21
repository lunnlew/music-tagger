//! 嵌套根检测（§24.3）：同一卷内不允许把一个已收录目录当作新根。

use std::path::{Component, Path, PathBuf};

/// 规范化路径为小写组件序列（盘符/UNC 保留）。
fn components(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Prefix(pr) => Some(pr.as_os_str().to_string_lossy().to_lowercase()),
            Component::RootDir => None,
            Component::CurDir => None,
            Component::ParentDir => Some("..".into()),
            Component::Normal(s) => Some(s.to_string_lossy().to_lowercase()),
        })
        .collect()
}

/// `candidate` 是否位于 `roots` 任一目录之内（或等于其中一个根）。
pub fn is_nested(candidate: &Path, roots: &[PathBuf]) -> bool {
    let cand = components(candidate);
    if cand.is_empty() {
        return false;
    }
    roots.iter().any(|r| {
        let rc = components(r);
        !rc.is_empty() && rc.len() < cand.len() && cand[..rc.len()] == rc[..]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_inside_root() {
        let roots = vec![PathBuf::from("/music")];
        assert!(is_nested(Path::new("/music/album/track.flac"), &roots));
        assert!(is_nested(Path::new("/music/album"), &roots));
    }

    #[test]
    fn equal_to_root_is_not_nested() {
        let roots = vec![PathBuf::from("/music")];
        assert!(!is_nested(Path::new("/music"), &roots));
    }

    #[test]
    fn sibling_is_not_nested() {
        let roots = vec![PathBuf::from("/music")];
        assert!(!is_nested(Path::new("/metal/track.flac"), &roots));
        assert!(
            !is_nested(Path::new("/musicalbum"), &roots),
            "前缀相同不算嵌套"
        );
    }

    #[test]
    fn windows_paths_case_insensitive() {
        let roots = vec![PathBuf::from("D:\\Music")];
        assert!(is_nested(Path::new("d:\\music\\A\\t.flac"), &roots));
    }
}
