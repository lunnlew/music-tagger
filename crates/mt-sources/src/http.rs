//! HTTP 抽象：方便测试注入，不直接依赖具体客户端。

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("HTTP 请求失败: {0}")]
    Transport(String),
    #[error("HTTP 状态异常: {0}")]
    Status(u16),
}

/// 宿主侧唯一的出网途径（§22.1 插件不走这里）。
pub trait HttpGet: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError>;
}

/// 默认实现：ureq（阻塞、rustls）。
pub struct UreqClient {
    timeout_ms: u64,
}

impl Default for UreqClient {
    fn default() -> Self {
        Self { timeout_ms: 10_000 }
    }
}

impl HttpGet for UreqClient {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError> {
        let mut req = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_millis(self.timeout_ms))
            .build()
            .get(url);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        match req.call() {
            Ok(resp) => resp
                .into_string()
                .map_err(|e| HttpError::Transport(e.to_string())),
            Err(ureq::Error::Status(404, _)) => Ok(String::new()),
            Err(e) => Err(HttpError::Transport(e.to_string())),
        }
    }
}

/// 测试用假客户端：按 URL 返回预置内容，并计数。
#[cfg(test)]
pub struct FakeClient {
    pub responses: std::collections::HashMap<String, String>,
    pub calls: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl FakeClient {
    pub fn new() -> Self {
        Self {
            responses: std::collections::HashMap::new(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[cfg(test)]
impl Default for FakeClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl HttpGet for FakeClient {
    fn get(&self, url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.responses
            .get(url)
            .cloned()
            .ok_or_else(|| HttpError::Transport(format!("no canned response for {url}")))
    }
}
