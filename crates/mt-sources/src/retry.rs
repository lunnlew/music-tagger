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

/// 服务端 `Retry-After` 的绝对上限（秒）。代理可能返回超大值（甚至 u64::MAX），
/// 封顶避免 worker 永久挂起；与 mt-server 的 MusicBrainz 退避路径保持一致。
pub const RETRY_AFTER_MAX_SECS: u64 = 60;

/// 本次失败后的等待时长：服务端给了合法 `Retry-After`（秒）就优先用它（封顶 60 秒），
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
        Some(secs) => Some(Duration::from_secs(secs.min(RETRY_AFTER_MAX_SECS))),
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
    run_guarded(policy, std::thread::sleep, &mut op, true, |_| None)
}

/// 与 `run` 相同，但每次失败后会询问 `retry_after` 提供者（HTTP 层从响应头解析出的
/// 秒数），按 `delay_after` 决定等待，封顶 60 秒。
/// 提供者一律返回 `None` 时行为与 `run` 完全一致（仍走冷却/clear_busy 语义）。
///
/// `sleep` 可注入：生产传 `std::thread::sleep`；测试传记录型闭包，于是
/// 「实际等了多久」能被断言——这是证明生产路径真的消费了服务端提示的唯一手段。
/// 与 `run_with_retry_after_and_sleep` 的区别只在于**是否共用** MB 全局忙碌冷却：
/// 本入口与 `run` 一样共用（生产路径必须保持），后者不共用（单测隔离）。
pub fn run_with_retry_after<T>(
    policy: RetryPolicy,
    sleep: impl FnMut(Duration),
    op: &mut impl FnMut() -> Result<T, HttpError>,
    retry_after: impl FnMut(&HttpError) -> Option<u64>,
) -> Result<T, HttpError> {
    run_guarded(policy, sleep, op, true, retry_after)
}

/// 与 `run` 相同，但**不共用** MB 的全局忙碌冷却。
/// 用于其它数据源（例如 Discogs）：MB 宕机不应该连带阻塞别的源。
pub fn run_isolated<T>(
    policy: RetryPolicy,
    mut op: impl FnMut() -> Result<T, HttpError>,
) -> Result<T, HttpError> {
    run_guarded(policy, std::thread::sleep, &mut op, false, |_| None)
}

/// 可注入 sleep 的版本（测试用，不真的等待）。
pub fn run_with_sleep<T>(
    policy: RetryPolicy,
    sleep: impl FnMut(Duration),
    op: &mut impl FnMut() -> Result<T, HttpError>,
) -> Result<T, HttpError> {
    run_guarded(policy, sleep, op, false, |_| None)
}

/// `run_with_retry_after` 的**不共用全局冷却**版本：只给本 crate 的单测用
/// （隔离 MB 的进程级忙碌冷却，免得单测之间互相污染）。
///
/// 生产路径走 `run_with_retry_after`（共用冷却）——本函数不是生产入口，
/// 因此不暴露为公开 API。
#[cfg(test)]
pub(crate) fn run_with_retry_after_and_sleep<T>(
    policy: RetryPolicy,
    sleep: impl FnMut(Duration),
    op: &mut impl FnMut() -> Result<T, HttpError>,
    retry_after: impl FnMut(&HttpError) -> Option<u64>,
) -> Result<T, HttpError> {
    run_guarded(policy, sleep, op, false, retry_after)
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

/// 测试串行锁：`BUSY_UNTIL` 是进程级共享 `static`，`cargo test` 并行跑时，
/// 断言冷却状态的用例会被别的用例的 `mark_busy`/`clear_busy` 打歪（迭代 13）。
///
/// 凡是读写这份冷却的单测——本文件的冷却断言、以及经 `MusicBrainz::search_release`
/// 走到 `run_with_retry_after` 的用例——都先拿这把锁，拿锁到用例结束（panic 也能解毒）。
#[cfg(test)]
pub(crate) fn test_cooldown_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 繁忙时的快速失败错误（带可读原因，可直接展示给用户）。
pub fn busy_error() -> HttpError {
    HttpError::Transport(format!(
        "MusicBrainz 繁忙（服务端 5xx），{} 秒后自动重试",
        busy_remaining().max(1)
    ))
}

/// 带忙碌冷却控制的实现。`use_cooldown=false` 用于隔离全局状态。
/// `retry_after` 由新入口提供；旧的 `run` / `run_isolated` / `run_with_sleep` 传恒定 `None`，
/// 因此无 Retry-After 时行为与改动前逐字一致。
fn run_guarded<T>(
    policy: RetryPolicy,
    mut sleep: impl FnMut(Duration),
    op: &mut impl FnMut() -> Result<T, HttpError>,
    use_cooldown: bool,
    mut retry_after: impl FnMut(&HttpError) -> Option<u64>,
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
                // 服务端给了 Retry-After 就按它等（封顶 60s）；否则退回原指数退避。
                // 传输错误没有状态码，按 503（可重试）处理，提供者仍可给出等待秒数。
                //
                // R-RRA-L1：`NotFound` 不可重试（`retryable()` 对它返回 false），已在
                // 上面的 `can_retry` 分支提前返回，正常**到不了这里**。这里给 `None`
                // （= 不重试）而不是把它映射成 `404` 再走一遍 `delay_after`：后者会
                // 让人误以为「404 被映射后还会重试」，把不可达分支说成了有效语义。
                // 两条路径的结果相同（都是 `return Err(e)`），也不引入 `unreachable!()`
                // 的 panic 面。
                let wait = match &e {
                    HttpError::Status(code) => {
                        delay_after(&policy, attempt, *code, retry_after(&e))
                    }
                    HttpError::Transport(_) => delay_after(&policy, attempt, 503, retry_after(&e)),
                    HttpError::NotFound => None,
                };
                // `delay_after` 只对**不可重试**的状态码返回 None；走到这里时状态码必然可重试，
                // 所以正常必为 Some。真拿到 None（不可达）就直接返回错误，
                // 不再做一次「永远不会触发」的兜底退避。
                match wait {
                    Some(wait) => sleep(wait),
                    None => return Err(e),
                }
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

    /// R-RRA-L1：`NotFound` 是**确定性错误**，不得进入退避分支。
    ///
    /// 历史实现里那段状态映射把 `NotFound` 映射成 404（不可达），读起来像
    /// 「404 会被当 404 重试」。这条用例把真实不变量钉住：即便重试订阅者
    /// 愿意给出 30 秒等待，404 也必须**一次都不 sleep**、只尝试一次、原样返回。
    #[test]
    fn not_found_never_enters_backoff() {
        let mut calls = 0;
        let mut sleeps: Vec<Duration> = Vec::new();
        let out: Result<(), _> = run_with_retry_after_and_sleep(
            policy(),
            |d| sleeps.push(d),
            &mut || {
                calls += 1;
                Err(HttpError::NotFound)
            },
            // 订阅者「愿意」给 30 秒：若 NotFound 误入退避分支，这里会被消费。
            |_| Some(30),
        );
        assert!(
            matches!(out, Err(HttpError::NotFound)),
            "404 必须原样返回，不能被改写成 Status(404)：{out:?}"
        );
        assert_eq!(calls, 1, "404 是确定性错误：只尝试一次");
        assert!(sleeps.is_empty(), "404 不得退避等待：{sleeps:?}");
    }

    #[test]
    fn gives_up_after_attempts() {
        let _cooldown = test_cooldown_lock();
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
    fn retry_after_in_retry_loop_drives_sleep() {
        let mut calls = 0;
        let mut sleeps = Vec::new();
        let out: Result<&str, _> = run_with_retry_after_and_sleep(
            policy(),
            |d| sleeps.push(d),
            &mut || {
                calls += 1;
                if calls == 1 {
                    Err(HttpError::Status(429))
                } else {
                    Ok("ok")
                }
            },
            |e| match e {
                HttpError::Status(429) => Some(3),
                _ => None,
            },
        );
        assert_eq!(out.unwrap(), "ok");
        assert_eq!(calls, 2, "第一次 429 后重试一次即成功");
        assert_eq!(
            sleeps,
            vec![Duration::from_secs(3)],
            "必须按服务端 Retry-After=3s 等待，而非固定指数退避（100ms）：{sleeps:?}"
        );
    }

    #[test]
    fn retry_after_in_retry_loop_is_capped_at_60s() {
        let mut calls = 0;
        let mut sleeps = Vec::new();
        let out: Result<(), _> = run_with_retry_after_and_sleep(
            policy(),
            |d| sleeps.push(d),
            &mut || {
                calls += 1;
                if calls == 1 {
                    Err(HttpError::Status(503))
                } else {
                    Ok(())
                }
            },
            |_| Some(999_999),
        );
        assert_eq!(out.unwrap(), ());
        assert_eq!(calls, 2);
        assert_eq!(
            sleeps,
            vec![Duration::from_secs(60)],
            "代理给的超大 Retry-After 必须封顶 60 秒，避免永久挂起：{sleeps:?}"
        );
    }

    #[test]
    fn delay_after_caps_retry_after_at_60s() {
        assert_eq!(
            delay_after(&policy(), 0, 429, Some(999_999)),
            Some(Duration::from_secs(60))
        );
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
        // 全局冷却是进程级 static：拿锁串行，别和其它用例的 mark_busy/clear_busy 抢
        let _cooldown = test_cooldown_lock();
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
            |_| None,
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
            |_| None,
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
        let _cooldown = test_cooldown_lock();
        mark_busy(30);
        assert!(busy_remaining() > 0);
        let out: Result<u8, _> = run_guarded(policy(), |_| {}, &mut || Ok(1), true, |_| None);
        // 冷却期内不该执行 → 先解除再验证成功会清标记
        assert!(out.is_err());
        clear_busy();
        let out: Result<u8, _> = run_guarded(policy(), |_| {}, &mut || Ok(1), true, |_| None);
        assert_eq!(out.unwrap(), 1);
        assert_eq!(busy_remaining(), 0, "成功后应清除冷却");
    }
}
