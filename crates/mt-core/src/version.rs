//! 版本号比较（自动更新用）。

/// `latest` 是否真的比 `current` 新。
///
/// 只比数字段（`major.minor.patch`），忽略 `-beta` 这类后缀；
/// 同版本号不算「有更新」；任一侧解析不出来则**不提示更新**（宁可漏报不误报）。
pub fn version_is_newer(latest: &str, current: &str) -> bool {
    /// 解析失败返回 None。
    fn parts(v: &str) -> Option<(u64, u64, u64)> {
        let core = v.split(['-', '+']).next()?.trim();
        let mut it = core.split('.');
        // 第一段必须能解析成数字，否则视为「无法比较」
        let major = it.next()?.trim().parse::<u64>().ok()?;
        let minor = it.next().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
        let patch = it.next().and_then(|p| p.trim().parse().ok()).unwrap_or(0);
        Some((major, minor, patch))
    }
    match (parts(latest), parts(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// 把自动更新插件的原始错误翻译成人话。
///
/// 更新通道最常见的失败其实是「还没发过版」——GitHub 上没有 Release 时
/// 清单地址返回 404，用户看到的是一串英文��自己完全没法判断该做什么。
pub fn describe_update_error(msg: &str) -> String {
    let m = msg.to_ascii_lowercase();
    if m.contains("404") || m.contains("not found") {
        return "还没有发布过带签名清单的版本：GitHub 上还没有 Release，暂时没有可安装的更新"
            .to_string();
    }
    if m.contains("signature") || m.contains("verify") {
        return "签名校验没通过：这个更新包不是本项目发布的，或已损坏".to_string();
    }
    if m.contains("network") || m.contains("connection") || m.contains("timeout") {
        return "连不上 GitHub：请检查网络或代理设置".to_string();
    }
    msg.to_string()
}

#[cfg(test)]
mod tests {
    use super::version_is_newer;

    #[test]
    fn detects_newer_versions() {
        assert!(version_is_newer("0.3.0", "0.2.0"));
        assert!(version_is_newer("1.0.0", "0.9.9"));
        assert!(version_is_newer("0.2.10", "0.2.9"));
        assert!(version_is_newer("0.2", "0.1.9"));
    }

    #[test]
    fn same_or_older_is_not_newer() {
        assert!(!version_is_newer("0.2.0", "0.2.0"));
        assert!(!version_is_newer("0.1.9", "0.2.0"));
        // 后缀被忽略：0.2.0 与 0.2.0-beta.1 视为同版本
        assert!(!version_is_newer("0.2.0", "0.2.0-beta.1"));
        assert!(version_is_newer("0.2.1-beta.1", "0.2.0"));
    }

    #[test]
    fn update_errors_are_translated() {
        use super::describe_update_error;
        // 还没发过版：最常见的失败，要说人话
        assert!(
            describe_update_error("failed to fetch manifest: HTTP 404").contains("还没有发布过")
        );
        assert!(describe_update_error("Not Found").contains("还没有发布过"));
        // 签名不对
        assert!(describe_update_error("signature verification failed").contains("签名校验"));
        // 网络问题
        assert!(describe_update_error("network connection timeout").contains("连不上"));
        // 其它原样透传
        assert_eq!(describe_update_error("boom"), "boom");
    }

    #[test]
    fn malformed_input_fails_closed() {
        assert!(!version_is_newer("", "0.2.0"));
        assert!(!version_is_newer("0.2.0", ""));
        assert!(!version_is_newer("abc", "0.2.0"));
        // 当前版本解析不出来时无法判断新旧 -> 不提示更新
        assert!(!version_is_newer("1.0.0", "abc"));
    }
}
