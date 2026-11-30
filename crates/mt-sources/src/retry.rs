//! 出网重试策略：5xx / 429 / 传输错误视为**瞬时**，退避重试；4xx 直接失败。
//!
//! 背景：MusicBrainz 在维护窗口或限流时会返回 503，一次抖动就让整张专辑
//! 刮削失败体验很差。这里做有限次退避重试，并把间隔保底在 ≥1.2 s
//! （MB 要求 1 rps，重试也不能超速）。

use std::time::Duration;

use crate::http::HttpError;

/// 重试策略。
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// 总尝试次数（含首次）
    pub attempts: u32,
    /// 首次退避
    pub base_delay: Duration,
    /// 退避上限
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 3,
            // 1.2s：比 MB 的 1 rps 稍宽，重试本身不会触发限流
            base_delay: Duration::from_millis(1200),
            max_delay: Duration::from_secs(6),
        }
    }
}

/// 是否值得重试：瞬时错误重试，参数/路由错误不重试。
pub fn retryable(e: &HttpError) -> bool {
    match e {
        HttpError::Transport(_) => true,
        HttpError::Status(code) => retryable_status(*code),
        HttpError::NotFound => false,
    }
}

/// 按 HTTP 状态码判断是否可重试：408 / 429 / 5xx 可重试；
/// 400 / 401 / 403 / 404 等确定性错误立即返回。
pub fn retryable_status(code: u16) -> bool {
    code == 408 || code == 429 || (500..=599).contains(&code)
}

/// 本次失败后的等待时长：服务端给了合法 `Retry-After`（秒）就优先用它，
/// 否则退回指数退避；不可重试的状态码返回 `None`。
///
/// `retry_after_secs` 由调用方用 `crate::http::parse_retry_after_seconds` 从响应头解析。
pub fn delay_after(
    policy: &RetryPolicy,
    attempt: u32,
    status: u16,
    retry_after_secs: Option<u64>,
) -> Option<std::time::Duration> {
    if !retryable_status(status) {
        return None;
    }
    match retry_after_secs {
        Some(secs) => Some(std::time::Duration::from_secs(secs)),
        None => Some(delay_for(policy, attempt)),
    }
}

/// 第 n 次（0 基）失败后的等待时长：base * 2^n，封顶 max。
pub fn delay_for(policy: &RetryPolicy, attempt: u32) -> Duration {
    let mult = 1u32.checked_shl(attempt).unwrap_or(u32::MAX);
    policy.base_delay.saturating_mul(mult).min(policy.max_delay)
}

/// 执行带重试的操作（真实 sleep）。忙碌冷却期内快速失败。
pub fn run<T>(
    policy: RetryPolicy,
    mut op: impl FnMut() -> Result<T, HttpError>,
) -> Result<T, HttpError> {
    run_guarded(policy, std::thread::sleep, &mut op, true)
}

/// 与 `run` 相同，但**不共用** MB 的全局忙碌冷却。
/// 用于其它数据源（例如 Discogs）：MB 宕机不应该连带阻塞别的源。
pub fn run_isolated<T>(
    policy: RetryPolicy,
    mut op: impl FnMut() -> Result<T, HttpError>,
) -> Result<T, HttpError> {
    run_guarded(policy, std::thread::sleep, &mut op, false)
}

/// 可注入 sleep 的版本（测试用，不真的等待）。
pub fn run_with_sleep<T>(
    policy: RetryPolicy,
    sleep: impl FnMut(Duration),
    op: &mut impl FnMut() -> Result<T, HttpError>,
) -> Result<T, HttpError> {
    run_guarded(policy, sleep, op, false)
}

/// 全局忙碌冷却：MB 全线 503 时，后续请求**快速失败**而不是每首都退避重试。
/// 一张 13 首的专辑若每首都重试 3 次（约 3.6 s），会白等 ~45 s。
static BUSY_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 标记「服务繁忙」：接下来 `secs` 秒内的请求直接快速失败。
pub fn mark_busy(secs: u64) {
    BUSY_UNTIL.store(now_secs() + secs, std::sync::atomic::Ordering::Relaxed);
}

/// 清除忙碌标记（成功一次即可解除）。
pub fn clear_busy() {
    BUSY_UNTIL.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// 剩余冷却秒数；0 表示不忙。
pub fn busy_remaining() -> u64 {
    BUSY_UNTIL
        .load(std::sync::atomic::Ordering::Relaxed)
        .saturating_sub(now_secs())
}

/// 繁忙时的快速失败错误（带可读原因，可直接展示给用户）。
pub fn busy_error() -> HttpError {
    HttpError::Transport(format!(
        "MusicBrainz 繁忙（服务端 5xx），{} 秒后自动重试",
        busy_remaining().max(1)
    ))
}

/// 带忙碌冷却控制的实现。`use_cooldown=false` 用于隔离全局状态。
fn run_guarded<T>(
    policy: RetryPolicy,
    mut sleep: impl FnMut(Duration),
    op: &mut impl FnMut() -> Result<T, HttpError>,
    use_cooldown: bool,
) -> Result<T, HttpError> {
    if use_cooldown && busy_remaining() > 0 {
        return Err(busy_error());
    }
    let attempts = policy.attempts.max(1);
    for attempt in 0..attempts {
        match op() {
            Ok(v) => {
                if use_cooldown {
                    clear_busy();
                }
                return Ok(v);
            }
            Err(e) => {
                let can_retry = retryable(&e) && attempt + 1 < attempts;
                if !can_retry {
                    // 最终失败且属瞬时类错误：进入冷却，后续请求快速失败
                    if use_cooldown && retryable(&e) {
                        mark_busy(30);
                    }
                    return Err(e);
                }
                sleep(delay_for(&policy, attempt));
            }
        }
    }
    Err(HttpError::Transport("重试次数用尽".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> RetryPolicy {
        RetryPolicy {
            attempts: 3,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(500),
        }
    }

    #[test]
    fn retries_transient_503_then_succeeds() {
        let mut calls = 0;
        let mut sleeps = Vec::new();
        let out = run_with_sleep(policy(), |d| sleeps.push(d), &mut || {
            calls += 1;
            if calls < 3 {
                Err(HttpError::Status(503))
            } else {
                Ok("ok".to_string())
            }
        });
        assert_eq!(out.unwrap(), "ok");
        assert_eq!(calls, 3, "应在第 3 次成功");
        assert_eq!(sleeps.len(), 2, "两次退避");
        assert!(sleeps[0] < sleeps[1], "退避应递增：{sleeps:?}");
    }

    #[test]
    fn does_not_retry_4xx() {
        let mut calls = 0;
        let out: Result<(), _> = run_with_sleep(policy(), |_| {}, &mut || {
            calls += 1;
            Err(HttpError::Status(400))
        });
        assert!(matches!(out, Err(HttpError::Status(400))));
        assert_eq!(calls, 1, "4xx 不应重试");
    }

    #[test]
    fn gives_up_after_attempts() {
        let mut calls = 0;
        let out: Result<(), _> = run_with_sleep(policy(), |_| {}, &mut || {
            calls += 1;
            Err(HttpError::Status(503))
        });
        assert!(out.is_err());
        assert_eq!(calls, 3, "最多尝试 attempts 次");
        // 耗尽重试会置 30 秒全局冷却；不清掉会泄漏给同进程里并行跑的其它测试
        // （表现为别的源突然报「繁忙」而失败）
        clear_busy();
    }

    #[test]
    fn retryable_status_only_transient() {
        for code in [400u16, 401, 403, 404, 405, 422] {
            assert!(!retryable_status(code), "{code} 是确定性错误，不应重试");
        }
        for code in [408u16, 429, 500, 502, 503, 599] {
            assert!(retryable_status(code), "{code} 是瞬时错误，应重试");
        }
    }

    #[test]
    fn delay_after_honors_retry_after() {
        let p = policy();
        // 429 带 Retry-After=3 → 等待恰好 3 秒，而非指数退避
        assert_eq!(
            delay_after(&p, 0, 429, Some(3)),
            Some(Duration::from_secs(3))
        );
        // 503 无 Retry-After → 退回指数退避
        assert_eq!(
            delay_after(&p, 0, 503, None),
            Some(Duration::from_millis(100))
        );
        // 400/401/403/404 → 不重试
        for code in [400u16, 401, 403, 404] {
            assert_eq!(delay_after(&p, 0, code, Some(99)), None, "{code} 不该重试");
        }
    }

    #[test]
    fn delay_is_capped() {
        let p = RetryPolicy {
            attempts: 5,
            base_delay: Duration::from_millis(1000),
            max_delay: Duration::from_millis(2500),
        };
        assert_eq!(delay_for(&p, 0), Duration::from_millis(1000));
        assert_eq!(delay_for(&p, 1), Duration::from_millis(2000));
        assert_eq!(delay_for(&p, 2), Duration::from_millis(2500), "封顶");
        assert_eq!(delay_for(&p, 9), Duration::from_millis(2500), "不溢出");
    }

    #[test]
    fn cooldown_makes_next_calls_fail_fast() {
        // 直接用 run_guarded 隔离全局冷却，避免测试互相影响
        clear_busy();
        let mut calls = 0;
        // 第一个操作：一直 503，耗尽 3 次尝试 → 应标记冷却
        let out: Result<(), _> = run_guarded(
            policy(),
            |_| {},
            &mut || {
                calls += 1;
                Err(HttpError::Status(503))
            },
            true,
        );
        assert!(out.is_err());
        assert_eq!(calls, 3);
        assert!(busy_remaining() > 0, "最终失败后应进入冷却");

        // 冷却期内的新调用：一次都不应真正执行
        let mut second_calls = 0;
        let out2: Result<(), _> = run_guarded(
            policy(),
            |_| {},
            &mut || {
                second_calls += 1;
                Ok(())
            },
            true,
        );
        assert!(out2.is_err(), "冷却期应快速失败");
        assert_eq!(second_calls, 0, "冷却期不应发起请求");
        assert!(
            matches!(&out2, Err(HttpError::Transport(m)) if m.contains("繁忙")),
            "错误应说明繁忙：{out2:?}"
        );
        clear_busy();
    }

    #[test]
    fn success_clears_cooldown() {
        mark_busy(30);
        assert!(busy_remaining() > 0);
        let out: Result<u8, _> = run_guarded(policy(), |_| {}, &mut || Ok(1), true);
        // 冷却期内不该执行 → 先解除再验证成功会清标记
        assert!(out.is_err());
        clear_busy();
        let out: Result<u8, _> = run_guarded(policy(), |_| {}, &mut || Ok(1), true);
        assert_eq!(out.unwrap(), 1);
        assert_eq!(busy_remaining(), 0, "成功后应清除冷却");
    }
}
