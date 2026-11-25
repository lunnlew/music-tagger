//! 鉴权（§30.3 / T27）：Bearer token（桌面）或会话 Cookie（浏览器）+ CSRF 校验。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, Method};

#[derive(Debug)]
pub struct Auth {
    token: Option<String>,
    password: Option<String>,
    /// 本机回环且未配置凭据时放行（桌面/开发）
    permissive: bool,
    sessions: Mutex<HashMap<String, Instant>>,
    ttl: Duration,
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
                                Some(h) if !origin.is_empty() => origin.ends_with(h),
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
