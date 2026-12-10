//! 鉴权（§30.3 / T27）：Bearer token（桌面）或会话 Cookie（浏览器）+ CSRF 校验。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, Method};

/// 连续失败多少次之后开始退避（#1004）。
const LOGIN_FREE_FAILS: u32 = 5;
/// 退避基数：第 6 次起等 2s，之后 4s / 8s …… （上限见 `LOGIN_BACKOFF_MAX`）。
const LOGIN_BACKOFF_BASE: Duration = Duration::from_secs(2);
const LOGIN_BACKOFF_MAX: Duration = Duration::from_secs(60);
/// 失败记录的保鲜期：超过这么久没再失败就清掉，免得表无限长。
const LOGIN_RECORD_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug)]
pub struct Auth {
    token: Option<String>,
    password: Option<String>,
    /// 本机回环且未配置凭据时放行（桌面/开发）
    permissive: bool,
    sessions: Mutex<HashMap<String, Instant>>,
    ttl: Duration,
    /// 登录失败退避：key = 客户端 IP（拿不到 peer 时用 `*` 共用一个桶）。
    /// value = (连续失败次数, 这条记录最后一次失败的时刻)。
    logins: Mutex<HashMap<String, (u32, Instant)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthError(pub u16);

impl Auth {
    pub fn new(token: Option<String>, password: Option<String>, permissive: bool) -> Self {
        Self {
            token,
            password,
            permissive,
            sessions: Mutex::new(HashMap::new()),
            ttl: Duration::from_hours(12),
            logins: Mutex::new(HashMap::new()),
        }
    }

    /// 校验密码并签发会话；密码不对返回 None。
    pub fn issue_session(&self, password: &str) -> Option<String> {
        let Some(expected) = &self.password else {
            return None;
        };
        if expected != password {
            return None;
        }
        let tok = uuid::Uuid::new_v4().to_string();
        // 锁毒化后取回内部值继续：签发会话不该因别处 panic 而全线失败
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tok.clone(), Instant::now());
        Some(tok)
    }

    pub fn cookie_header(tok: &str) -> String {
        format!("mt_session={tok}; HttpOnly; SameSite=Lax; Path=/")
    }

    /// 这个客户端现在还要等多久才能再试密码（`None` = 可以试）。
    ///
    /// 为什么是**全局按 IP**、不是「锁账号」：本工具没有账号体系，只有一份密码；
    /// 锁账号等于锁所有人。按 IP 分散后，一个来源打爆不会把别的来源一起关在门外。
    /// 拿不到 peer（未经 `into_make_service_with_connect_info` 起服务）时退化成
    /// 一个共享桶——比完全不限速好，且不会因为缺少连接信息而**放行**。
    pub fn login_retry_after(&self, peer: Option<IpAddr>) -> Option<u64> {
        let now = Instant::now();
        let mut m = self.logins.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, (_, at)| now.duration_since(*at) < LOGIN_RECORD_TTL);
        let (fails, last) = *m.get(&login_key(peer))?;
        if fails < LOGIN_FREE_FAILS {
            return None;
        }
        let wait = backoff(fails);
        let elapsed = now.duration_since(last);
        (elapsed < wait).then(|| (wait - elapsed).as_secs().max(1))
    }

    /// 记一次失败；返回累计连续失败次数（供日志/测试断言）。
    pub fn login_failed(&self, peer: Option<IpAddr>) -> u32 {
        let mut m = self.logins.lock().unwrap_or_else(|e| e.into_inner());
        let e = m.entry(login_key(peer)).or_insert((0, Instant::now()));
        e.0 = e.0.saturating_add(1);
        e.1 = Instant::now();
        e.0
    }

    /// 登录成功：清掉这个来源的失败记录。
    pub fn login_succeeded(&self, peer: Option<IpAddr>) {
        self.logins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&login_key(peer));
    }

    /// 授权；`host` 用于写操作的 Origin 校验。
    pub fn authorize(
        &self,
        headers: &HeaderMap,
        method: &Method,
        host: Option<&str>,
    ) -> Result<(), AuthError> {
        if let Some(expected) = &self.token
            && headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                == Some(expected.as_str())
        {
            return Ok(());
        }

        if let Some(cookie) = headers.get("cookie").and_then(|v| v.to_str().ok()) {
            for part in cookie.split(';') {
                if let Some(val) = part.trim().strip_prefix("mt_session=") {
                    let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    s.retain(|_, at| at.elapsed() < self.ttl);
                    if s.contains_key(val) {
                        let is_write =
                            !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
                        if is_write {
                            let origin = headers
                                .get("origin")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default();
                            let ok = match host {
                                Some(h) if !origin.is_empty() => origin_matches_host(origin, h),
                                _ => false,
                            };
                            if !ok {
                                return Err(AuthError(403));
                            }
                        }
                        return Ok(());
                    }
                }
            }
        }

        if self.permissive {
            return Ok(());
        }
        Err(AuthError(401))
    }
}

/// 失败记录的键：拿得到 peer 就按 IP 分桶，拿不到用一个共享桶（*）。
fn login_key(peer: Option<IpAddr>) -> String {
    peer.map(|ip| ip.to_string())
        .unwrap_or_else(|| "*".to_string())
}

/// 指数退避：第 6 次起 2s、4s、8s …… 上限 60s。
fn backoff(fails: u32) -> Duration {
    let exp = fails.saturating_sub(LOGIN_FREE_FAILS).clamp(1, 6);
    (LOGIN_BACKOFF_BASE * 2u32.pow(exp - 1)).min(LOGIN_BACKOFF_MAX)
}

/// `Origin` 必须与 `Host` **逐段相等**（协议 + 主机 + 端口）。
///
/// 不能用后缀匹配：`http://x127.0.0.1:8080` 也满足 `ends_with("127.0.0.1:8080")`，
/// 而 `x127.0.0.1` 可以是一个真实注册的域名（#1004）。
/// `SameSite=Lax` 挡住了大部分实际利用，但判据本身不该是错的。
fn origin_matches_host(origin: &str, host: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    // 浏览器发的 Origin 不带路径；带路径 / 用户信息的一律不认
    if rest.contains('/') || rest.contains('@') {
        return false;
    }
    rest.eq_ignore_ascii_case(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    #[test]
    fn bearer_token_grants_access() {
        let a = Auth::new(Some("t0k".into()), None, false);
        assert_eq!(
            a.authorize(
                &headers(&[("authorization", "Bearer t0k")]),
                &Method::GET,
                None
            ),
            Ok(())
        );
        assert_eq!(
            a.authorize(
                &headers(&[("authorization", "Bearer nope")]),
                &Method::GET,
                None
            ),
            Err(AuthError(401))
        );
    }

    #[test]
    fn session_cookie_and_csrf() {
        let a = Auth::new(None, Some("pw".into()), false);
        assert!(a.issue_session("wrong").is_none());
        let tok = a.issue_session("pw").unwrap();
        let c = format!("mt_session={tok}");
        assert_eq!(
            a.authorize(&headers(&[("cookie", c.as_str())]), &Method::GET, None),
            Ok(())
        );
        // 写操作缺 Origin → 403
        assert_eq!(
            a.authorize(
                &headers(&[("cookie", c.as_str())]),
                &Method::POST,
                Some("localhost:8080")
            ),
            Err(AuthError(403))
        );
        // Origin 匹配 → 放行
        assert_eq!(
            a.authorize(
                &headers(&[("cookie", c.as_str()), ("origin", "http://localhost:8080")]),
                &Method::POST,
                Some("localhost:8080")
            ),
            Ok(())
        );
    }

    /// **#1004**：连续失败要退避，且按来源分桶、成功即清零。
    #[test]
    fn login_backoff_kicks_in_after_free_failures() {
        let a = Auth::new(None, Some("pw".into()), false);
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        for n in 1..=LOGIN_FREE_FAILS - 1 {
            assert_eq!(a.login_failed(Some(ip)), n);
        }
        assert_eq!(a.login_retry_after(Some(ip)), None, "4 次以内不该拦");
        a.login_failed(Some(ip)); // 第 5 次
        let wait = a.login_retry_after(Some(ip)).expect("第 5 次失败后要退避");
        assert!((1..=2).contains(&wait), "首次退避 2s，实际 {wait}s");

        // 按 IP 分桶：另一个来源不受影响（一个来源打爆不牵连别人）
        let other: IpAddr = "10.0.0.2".parse().unwrap();
        assert_eq!(a.login_retry_after(Some(other)), None);

        // 成功一次即清零
        a.login_succeeded(Some(ip));
        assert_eq!(a.login_retry_after(Some(ip)), None);
    }

    /// 退避随失败次数增长（指数），并有上限。
    #[test]
    fn login_backoff_grows() {
        let a = Auth::new(None, Some("pw".into()), false);
        let ip: IpAddr = "10.0.0.3".parse().unwrap();
        for _ in 0..LOGIN_FREE_FAILS + 3 {
            a.login_failed(Some(ip));
        }
        let wait = a.login_retry_after(Some(ip)).expect("应处于退避窗口");
        // 8 次失败 ⇒ 2^(8-5-1) * 2s = 8s（秒向下取整，容 1s 抖动）
        assert!(
            (7..=8).contains(&wait),
            "第 8 次失败应退避 8s，实际 {wait}s"
        );
        assert_eq!(backoff(1), LOGIN_BACKOFF_BASE, "下限仍是 2s");
        assert_eq!(backoff(99), LOGIN_BACKOFF_MAX, "上限 60s");
    }

    /// **#1004**：`Origin` 与 `Host` 逐段相等，不再用后缀匹配。
    #[test]
    fn csrf_origin_must_match_host_segment_wise() {
        assert!(origin_matches_host(
            "http://127.0.0.1:8080",
            "127.0.0.1:8080"
        ));
        assert!(origin_matches_host(
            "https://Example.COM:443",
            "example.com:443"
        ));
        // 后缀相同的“邻居域名”不许通过（旧判据 ends_with 会放行）
        assert!(!origin_matches_host(
            "http://x127.0.0.1:8080",
            "127.0.0.1:8080"
        ));
        assert!(!origin_matches_host(
            "http://evil.com/127.0.0.1:8080",
            "127.0.0.1:8080"
        ));
        assert!(!origin_matches_host("null", "127.0.0.1:8080"));
        assert!(!origin_matches_host(
            "http://user@evil.com",
            "127.0.0.1:8080"
        ));
    }

    #[test]
    fn permissive_mode_allows_without_credentials() {
        let a = Auth::new(None, None, true);
        assert_eq!(a.authorize(&headers(&[]), &Method::GET, None), Ok(()));
        let strict = Auth::new(None, None, false);
        assert_eq!(
            strict.authorize(&headers(&[]), &Method::GET, None),
            Err(AuthError(401))
        );
    }
}
