//! 离线判定（§24.4）：卷指纹缺失/不一致时的库状态机。

/// 库的在线状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineState {
    /// 卷在、指纹匹配（或无约束）
    Online,
    /// 卷不可达且已过宽限期，或指纹与注册的不一致（换卷）
    Offline,
    /// 卷不可达但仍在宽限期内，或者信息不足
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub struct OfflineCheck {
    /// 库注册的卷指纹
    pub expected_volume: Option<&'static str>,
    /// 现场测得的卷指纹
    pub got_volume: Option<&'static str>,
    /// 该库是否已有曲目（没有曲目就无所谓离线）
    pub has_tracks: bool,
    /// 上次可见时间（unix 毫秒）
    pub last_seen_ms: i64,
    /// 当前时间（unix 毫秒）
    pub now_ms: i64,
    /// 宽限期（天），§24.4 默认 30
    pub grace_days: u32,
}

pub fn offline_state(c: &OfflineCheck) -> OfflineState {
    match (c.expected_volume, c.got_volume) {
        (Some(exp), Some(got)) if exp == got => OfflineState::Online,
        (Some(_), Some(_)) => OfflineState::Offline,
        (Some(_), None) => {
            if c.has_tracks && c.now_ms - c.last_seen_ms > i64::from(c.grace_days) * 86_400_000 {
                OfflineState::Offline
            } else {
                OfflineState::Unknown
            }
        }
        (None, _) => OfflineState::Online,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    #[test]
    fn matching_volume_is_online() {
        assert_eq!(
            offline_state(&OfflineCheck {
                expected_volume: Some("ABC12345"),
                got_volume: Some("ABC12345"),
                has_tracks: true,
                last_seen_ms: 0,
                now_ms: 0,
                grace_days: 30,
            }),
            OfflineState::Online
        );
    }

    #[test]
    fn swapped_volume_is_offline_even_within_grace() {
        assert_eq!(
            offline_state(&OfflineCheck {
                expected_volume: Some("ABC12345"),
                got_volume: Some("DEADBEEF"),
                has_tracks: true,
                last_seen_ms: 0,
                now_ms: 0,
                grace_days: 30,
            }),
            OfflineState::Offline
        );
    }

    #[test]
    fn missing_volume_within_grace_is_unknown() {
        assert_eq!(
            offline_state(&OfflineCheck {
                expected_volume: Some("ABC12345"),
                got_volume: None,
                has_tracks: true,
                last_seen_ms: 0,
                now_ms: 10 * DAY,
                grace_days: 30,
            }),
            OfflineState::Unknown
        );
    }

    #[test]
    fn missing_volume_beyond_grace_is_offline() {
        assert_eq!(
            offline_state(&OfflineCheck {
                expected_volume: Some("ABC12345"),
                got_volume: None,
                has_tracks: true,
                last_seen_ms: 0,
                now_ms: 31 * DAY,
                grace_days: 30,
            }),
            OfflineState::Offline
        );
    }

    #[test]
    fn no_tracks_never_goes_offline() {
        assert_eq!(
            offline_state(&OfflineCheck {
                expected_volume: Some("ABC12345"),
                got_volume: None,
                has_tracks: false,
                last_seen_ms: 0,
                now_ms: 90 * DAY,
                grace_days: 30,
            }),
            OfflineState::Unknown
        );
    }

    #[test]
    fn no_constraint_is_online() {
        assert_eq!(
            offline_state(&OfflineCheck {
                expected_volume: None,
                got_volume: None,
                has_tracks: true,
                last_seen_ms: 0,
                now_ms: 0,
                grace_days: 30,
            }),
            OfflineState::Online
        );
    }
}
