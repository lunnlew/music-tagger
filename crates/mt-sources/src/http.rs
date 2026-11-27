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
    /// None = 直连；Some = 走该代理（按源解析，见 crate::proxy）
    proxy: Option<String>,
    /// 绑定的数据源 ID（供回归测试断言代理接线，不参与实际请求）
    source: &'static str,
}

impl Default for UreqClient {
    fn default() -> Self {
        Self {
            timeout_ms: 10_000,
            proxy: None,
            source: "",
        }
    }
}

impl UreqClient {
    /// 按数据源名解析代理配置：MT_PROXY_<SOURCE> 优先，其次 MT_PROXY。
    pub fn for_source(name: &'static str) -> Self {
        Self {
            timeout_ms: 10_000,
            proxy: crate::proxy::for_source(name).url().map(str::to_string),
            source: name,
        }
    }

    /// 该客户端绑定的数据源 ID；"" 表示未绑定（default/with_proxy）。
    pub fn source(&self) -> &'static str {
        self.source
    }

    /// 显式指定代理（测试用）。
    pub fn with_proxy(timeout_ms: u64, proxy: Option<String>) -> Self {
        Self {
            timeout_ms,
            proxy,
            source: "",
        }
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
