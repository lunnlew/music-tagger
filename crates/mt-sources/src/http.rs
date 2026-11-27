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

/// 需要读取 HTTP 状态码的出网（MusicBrainz 的 429/503 退避必须区分状态码）。
#[derive(Debug, Clone)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
}

/// 与 `HttpGet` 并列的出网入口：保留状态码，且共用同一套按源代理解析。
pub trait HttpGetWithStatus: Send + Sync {
    fn get_status(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpReply, HttpError>;
}

/// POST 表单出网（AcoustID 指纹太长不能进 URL，只能 POST）。
/// 与 `HttpGet` 一样可注入，默认实现按数据源解析代理。
pub trait HttpPost: Send + Sync {
    fn post_form(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        form: &str,
    ) -> Result<String, PostError>;
}

/// POST 错误：区分传输故障（可重试）与服务端明确拒绝（含响应体，便于分辨原因）。
#[derive(Debug, thiserror::Error)]
pub enum PostError {
    #[error("HTTP 请求失败: {0}")]
    Transport(String),
    #[error("HTTP 状态异常: {0}")]
    Status(u16, String),
}

/// 默认实现：ureq（阻塞、rustls）。
pub struct UreqClient {
    timeout_ms: u64,
    /// None = 直连；Some = 走该代理（按源解析，见 crate::proxy）
    proxy: Option<String>,
}

impl Default for UreqClient {
    fn default() -> Self {
        Self {
            timeout_ms: 10_000,
            proxy: None,
        }
    }
}

impl UreqClient {
    /// 按数据源名解析代理配置：MT_PROXY_<SOURCE> 优先，其次 MT_PROXY。
    pub fn for_source(name: &str) -> Self {
        Self::for_source_with_timeout(name, 10_000)
    }

    /// 同 `for_source`，但显式指定超时（MusicBrainz 录音查询与 AcoustID POST 原有 20s）。
    pub fn for_source_with_timeout(name: &str, timeout_ms: u64) -> Self {
        Self {
            timeout_ms,
            proxy: crate::proxy::for_source(name).url().map(str::to_string),
        }
    }

    /// 显式指定代理（测试用）。
    pub fn with_proxy(timeout_ms: u64, proxy: Option<String>) -> Self {
        Self { timeout_ms, proxy }
    }

    /// 测试可读：确认工厂按源解析到了正确的代理（生产请求也用同一个 `agent()`）。
    pub fn proxy(&self) -> Option<&str> {
        self.proxy.as_deref()
    }

    fn agent(&self) -> ureq::Agent {
        let mut b =
            ureq::AgentBuilder::new().timeout(std::time::Duration::from_millis(self.timeout_ms));
        if let Some(p) = &self.proxy
            && let Ok(proxy) = ureq::Proxy::new(p)
        {
            b = b.proxy(proxy);
        }
        b.build()
    }
}

impl HttpGet for UreqClient {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError> {
        let mut req = self.agent().get(url);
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

impl HttpGetWithStatus for UreqClient {
    fn get_status(&self, url: &str, headers: &[(&str, &str)]) -> Result<HttpReply, HttpError> {
        let mut req = self.agent().get(url);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        match req.call() {
            Ok(resp) => {
                let status = resp.status();
                resp.into_string()
                    .map(|body| HttpReply { status, body })
                    .map_err(|e| HttpError::Transport(e.to_string()))
            }
            // 4xx/5xx 也要把状态码交给调用方（MB 靠 503/429 决定退避）。
            Err(ureq::Error::Status(status, resp)) => Ok(HttpReply {
                status,
                body: resp.into_string().unwrap_or_default(),
            }),
            Err(e) => Err(HttpError::Transport(e.to_string())),
        }
    }
}

impl HttpPost for UreqClient {
    fn post_form(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        form: &str,
    ) -> Result<String, PostError> {
        let mut req = self.agent().post(url);
        for (k, v) in headers {
            req = req.set(k, v);
        }
        match req.send_string(form) {
            Ok(resp) => resp
                .into_string()
                .map_err(|e| PostError::Transport(e.to_string())),
            Err(ureq::Error::Status(code, resp)) => Err(PostError::Status(
                code,
                resp.into_string().unwrap_or_default(),
            )),
            Err(e) => Err(PostError::Transport(e.to_string())),
        }
    }
}

/// 下载二进制（封面图）：带大小上限与 Content-Type 校验。
///
/// 只给图片用：`max_bytes` 默认 8 MiB，超了就报错而不是把内存吃满；
/// 返回 `(bytes, mime)`，mime 来自响应头，缺失时按魔数推断。
pub fn fetch_bytes(
    url: &str,
    user_agent: &str,
    max_bytes: usize,
) -> Result<(Vec<u8>, String), HttpError> {
    use std::io::Read;

    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(20))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", user_agent)
        .set("Accept", "image/*")
        .call()
        .map_err(|e| HttpError::Transport(e.to_string()))?;
    let header_mime = resp
        .header("content-type")
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let declared: u64 = resp
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if declared > max_bytes as u64 {
        return Err(HttpError::Transport(format!(
            "图片过大：声明 {declared} 字节，上限 {max_bytes}"
        )));
    }
    let mut buf = Vec::with_capacity(declared.min(max_bytes as u64) as usize);
    resp.into_reader()
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| HttpError::Transport(e.to_string()))?;
    if buf.len() > max_bytes {
        return Err(HttpError::Transport(format!(
            "图片过大：超过上限 {max_bytes} 字节"
        )));
    }
    if buf.is_empty() {
        return Err(HttpError::Transport("图片为空".to_string()));
    }
    let mime = if header_mime.starts_with("image/") {
        header_mime.clone()
    } else {
        sniff_image_mime(&buf).to_string()
    };
    if mime == "application/octet-stream" {
        return Err(HttpError::Transport(format!(
            "不是可识别的图片（响应类型 {header_mime:?}）"
        )));
    }
    Ok((buf, mime))
}

/// 按魔数识别 JPEG / PNG / WebP / GIF；认不出返回 octet-stream。
pub fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else {
        "application/octet-stream"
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

/// 测试用假客户端：按顺序返回预置内容（用于验证「错误响应不进缓存」）。
#[cfg(test)]
pub struct SequenceClient {
    pub responses: std::sync::Mutex<std::collections::VecDeque<String>>,
}

#[cfg(test)]
impl SequenceClient {
    pub fn new(responses: Vec<String>) -> Self {
        Self {
            responses: std::sync::Mutex::new(responses.into()),
        }
    }
}

#[cfg(test)]
impl HttpGet for SequenceClient {
    fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
        let mut q = self.responses.lock().unwrap_or_else(|e| e.into_inner());
        q.pop_front()
            .ok_or_else(|| HttpError::Transport("sequence exhausted".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn for_source_resolves_musicbrainz_proxy() {
        let mut map = std::collections::HashMap::new();
        map.insert(
            "musicbrainz".to_string(),
            "http://proxy.mb.test:1".to_string(),
        );
        crate::proxy::set_overrides(map);
        assert_eq!(
            UreqClient::for_source("musicbrainz").proxy(),
            Some("http://proxy.mb.test:1"),
            "MusicBrainz 出网客户端必须按源解析代理"
        );
        crate::proxy::set_overrides(std::collections::HashMap::new());
    }

    #[test]
    fn for_source_resolves_acoustid_proxy() {
        let mut map = std::collections::HashMap::new();
        map.insert(
            "acoustid".to_string(),
            "http://proxy.acoustid.test:1".to_string(),
        );
        crate::proxy::set_overrides(map);
        let client = UreqClient::for_source("acoustid");
        assert_eq!(
            client.proxy(),
            Some("http://proxy.acoustid.test:1"),
            "AcoustID 出网客户端必须按源解析代理"
        );
        crate::proxy::set_overrides(std::collections::HashMap::new());
    }
}
