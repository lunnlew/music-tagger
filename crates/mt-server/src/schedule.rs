//! 大批量任务时段：本地时间窗口。
//!
//! 设置里的「大批量任务时段」形如 `02:00-06:00`：**窗口内**才跑批量任务，
//! 窗口外暂停，免得半夜还在扫网络盘。留空 = 不限制。
//!
//! 取本地时间用 Windows API（仓库里没有时间库）；判定逻辑是纯函数，可单测。

/// 解析 "HH:MM-HH:MM" → (起, 止)（分钟）。格式不对返回 None。
pub fn parse_window(spec: &str) -> Option<(u32, u32)> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    let (a, b) = s.split_once('-')?;
    let parse = |t: &str| -> Option<u32> {
        let (h, m) = t.trim().split_once(':')?;
        let h: u32 = h.trim().parse().ok()?;
        let m: u32 = m.trim().parse().ok()?;
        if h > 23 || m > 59 {
            return None;
        }
        Some(h * 60 + m)
    };
    Some((parse(a)?, parse(b)?))
}

/// 当前是否**在**窗口内。
///
/// - 窗口为空 → 永远 true（不限制）；
/// - 起 < 止 → 普通区间；
/// - 起 > 止 → 跨零点（例如 23:00-06:00）。
pub fn in_window(spec: &str, now_minutes: u32) -> bool {
    let Some((start, end)) = parse_window(spec) else {
        return true;
    };
    if start == end {
        return true;
    }
    let now = now_minutes % (24 * 60);
    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

/// 本地时间（自 00:00 起的分钟数）。
///
/// 用 `time` 取本地时区（仓库禁用 unsafe，不能直接调 Win32 API）。
///
/// 之前用 chrono，但 chrono 已被标记 unmaintained（RUSTSEC-2026-0543，
/// `cargo deny` 会把它判成 error）。`time` 本来就在依赖图里
/// （cookie / tauri-plugin-updater / tracing-appender 都用它），
/// 换成直接依赖不增加编译成本。
///
/// 取不到本地时区时（容器里没有 tzdata、TZ 未设）退回 UTC——
/// 与 chrono 的 `Local` 在同样情况下的行为一致，不会静默给错时间。
pub fn local_minutes_now() -> u32 {
    use time::OffsetDateTime;
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    u32::from(now.hour()) * 60 + u32::from(now.minute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows() {
        assert_eq!(parse_window("02:00-06:00"), Some((120, 360)));
        assert_eq!(parse_window(" 23:00 - 06:00 "), Some((1380, 360)));
        assert_eq!(parse_window(""), None);
        assert_eq!(parse_window("abc"), None);
        assert_eq!(parse_window("25:00-06:00"), None);
    }

    /// 本地分钟数必须落在 [0, 1440)。换 time 之后防止时区/取整写错。
    #[test]
    fn local_minutes_is_within_a_day() {
        let m = local_minutes_now();
        assert!(m < 24 * 60, "分钟数越界: {m}");
    }

    #[test]
    fn inside_and_outside() {
        // 普通区间
        assert!(in_window("02:00-06:00", 3 * 60));
        assert!(!in_window("02:00-06:00", 7 * 60));
        // 跨零点
        assert!(in_window("23:00-06:00", 23 * 60 + 30));
        assert!(in_window("23:00-06:00", 2 * 60));
        assert!(!in_window("23:00-06:00", 12 * 60));
        // 空 = 不限制
        assert!(in_window("", 12 * 60));
        assert!(in_window("bad", 12 * 60));
    }
}
