//! 多库规则（T48 验收）：跨库写默认禁止；嵌套根拒绝。

use std::path::{Path, PathBuf};

/// 跨库写入默认禁止（表现从独立的「本库只读」特性出发）。
pub const CROSS_LIBRARY_WRITE_ALLOWED_BY_DEFAULT: bool = false;

pub fn cross_lib_write_allowed(from_lib: i64, to_lib: i64) -> bool {
    if from_lib == to_lib {
        return true;
    }
    CROSS_LIBRARY_WRITE_ALLOWED_BY_DEFAULT
}

/// 归一化路径为可比较的段序列。
///
/// 规则：
/// - 大小写不敏感（Windows / SMB 挂载常见）；
/// - `/` 与 `\` 等价，去掉重复与尾部斜杠、`.`，折叠 `..`；
/// - **保留**卷/盘符前缀（`x:`）、UNC 前缀（`\\server\share` → `//` 标记 +
///   服务器/共享段）以及 POSIX 绝对路径的 `/` 标记。
///
/// 为什么不用 `Path::components()`：Windows 上 `Component::Prefix`（盘符、
/// UNC 服务器/共享名）和 `Component::RootDir` 都落进被忽略的分支——
/// `X:\music` 与 `Y:\music` 会归一化成同一串，换个盘符就被误判成
/// 「已经注册过了」；两个不同共享的 UNC 路径也会撞在一起。这里直接按字符串
/// 切分，让盘符与 UNC 前缀在比较中生效，且 `/`、`\` 两种写法在所有宿主
/// 平台上都等价（避免测试在 Linux 上漏掉 Windows 语义）。
fn norm(p: &Path) -> Vec<String> {
    let raw = p.to_string_lossy().replace('\\', "/");
    let lower = raw.to_lowercase();
    let mut rest: &str = lower.as_str();
    let mut out: Vec<String> = Vec::new();

    // Windows 扩展长度 / 设备前缀：\\?\X:\...、\\?\UNC\server\share、
    // \\.\X:\...。去掉后按普通盘符 / UNC 继续解析。
    if let Some(stripped) = rest.strip_prefix("//?/") {
        rest = stripped;
        if let Some(unc) = rest.strip_prefix("unc/") {
            out.push("//".to_string());
            rest = unc;
        }
    } else if let Some(stripped) = rest.strip_prefix("//./") {
        rest = stripped;
    }

    if out.is_empty() {
        let bytes = rest.as_bytes();
        let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if let Some(stripped) = rest.strip_prefix("//") {
            // UNC：\\server\share\...；用 `//` 标记，与 POSIX 绝对路径 `/...` 区分
            out.push("//".to_string());
            rest = stripped;
        } else if has_drive {
            out.push(rest[..2].to_string());
            rest = &rest[2..];
        } else if let Some(stripped) = rest.strip_prefix('/') {
            out.push("/".to_string());
            rest = stripped;
        }
    }

    let prefix_len = out.len();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.len() > prefix_len {
                    out.pop();
                }
            }
            s => out.push(s.to_string()),
        }
    }
    out
}

/// 一条已注册的根：路径 + 归属库名（只用于报错文案，让用户知道撞了哪个库）。
#[derive(Debug, Clone)]
pub struct RegisteredRoot {
    pub path: PathBuf,
    pub library: Option<String>,
}

/// 新根与既有根存在包含关系 → Err(说明)。
///
/// `existing` 应只包含**其它**已注册根：修改根路径时先把正在被替换的旧根
/// 排除掉，否则换盘符之外的同根改写法 / 迁到自身子目录会被自己挡住。
pub fn validate_root(existing: &[PathBuf], new: &Path) -> Result<(), String> {
    let roots: Vec<RegisteredRoot> = existing
        .iter()
        .cloned()
        .map(|path| RegisteredRoot {
            path,
            library: None,
        })
        .collect();
    validate_root_with_owners(&roots, new)
}

/// 同 [`validate_root`]，但每条既有根带归属库名，用于给出
/// 「与库「X」的根 … 冲突」的可读原因与改选建议。
pub fn validate_root_with_owners(existing: &[RegisteredRoot], new: &Path) -> Result<(), String> {
    let new_norm = norm(new);
    if new_norm.is_empty() {
        return Err("根目录为空：请填写要登记的根目录路径".to_string());
    }
    for e in existing {
        let e_norm = norm(&e.path);
        if e_norm.is_empty() {
            continue;
        }
        let e_str = e.path.to_string_lossy();
        let new_str = new.to_string_lossy();
        let owner = match e.library.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => format!("库「{name}」的"),
            _ => String::new(),
        };
        if new_norm == e_norm {
            return Err(format!(
                "{new_str} 已经注册过了：与{owner}已注册根 {e_str} 是同一个目录（忽略大小写与斜杠差异）。请换一个目录；若只想改这个根的写法，请直接编辑原根"
            ));
        }
        // 新根在既有根之下
        if new_norm.len() > e_norm.len() && new_norm.starts_with(&e_norm) {
            return Err(format!(
                "{new_str} 在{owner}已注册根 {e_str} 之下，嵌套根会被拒（会重复扫描同一批文件）。请改选与 {e_str} 并列的目录，或先修改/移除 {e_str}"
            ));
        }
        // 既有根在新根之下
        if e_norm.len() > new_norm.len() && e_norm.starts_with(&new_norm) {
            return Err(format!(
                "{new_str} 包含了{owner}已注册根 {e_str}，嵌套根会被拒（会重复扫描同一批文件）。请改选 {e_str} 下的子目录，或先移除 {e_str}"
            ));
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

    /// 盘符与 UNC 前缀必须参与比较。
    ///
    /// Windows 上旧实现用 `Path::components()`，`Prefix`（盘符、UNC 服务器/共享名）
    /// 被落进忽略分支，`X:\music` 与 `Y:\music` 归一化后相等 → 换盘符被当成
    /// 「已经注册过了」。这里用字符串归一化，保证在 Linux 上跑测试也能钉住语义。
    #[test]
    fn drive_letter_and_unc_prefix_distinguish_roots() {
        let existing = vec![p(r"X:\music")];
        assert!(
            validate_root(&existing, &p(r"Y:\music")).is_ok(),
            "换盘符不是重复根"
        );
        assert!(
            validate_root(&existing, &p(r"Y:\music\lossy")).is_ok(),
            "换盘符后放在其子目录也不是嵌套"
        );
        assert!(
            validate_root(&existing, &p(r"X:\music\lossy")).is_err(),
            "同盘下嵌套仍要拒"
        );
        assert!(
            validate_root(&existing, &p("x:/Music/")).is_err(),
            "大小写 / 斜杠 / 尾斜杠归一后相同"
        );

        let unc = vec![p(r"\\nas\share\music")];
        assert!(
            validate_root(&unc, &p(r"\\nas\other\music")).is_ok(),
            "同一服务器的不同共享不是同一个根"
        );
        assert!(
            validate_root(&unc, &p(r"\\nas2\share\music")).is_ok(),
            "不同服务器的同名共享不是同一个根"
        );
        assert!(
            validate_root(&unc, &p(r"\\NAS\Share\Music\")).is_err(),
            "UNC 大小写 / 尾斜杠归一后相同"
        );
        assert!(
            validate_root(&unc, &p(r"\\nas\share\music\lossy")).is_err(),
            "UNC 下的子目录仍是嵌套"
        );
    }

    #[test]
    fn conflict_message_names_owner_library_and_suggests_action() {
        let existing = vec![RegisteredRoot {
            path: p(r"X:\video"),
            library: Some("测试库".into()),
        }];
        let err = validate_root_with_owners(&existing, &p(r"X:\video\sub")).unwrap_err();
        assert!(err.contains("测试库"), "要点名冲突根归属的库：{err}");
        assert!(err.contains("嵌套"), "要说明违反了哪条规则：{err}");
        assert!(err.contains("请"), "要给出改选建议：{err}");
    }
}
