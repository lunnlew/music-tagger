//! HTTP 抽象：方便测试注入，不直接依赖具体客户端。

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("HTTP 请求失败: {0}")]
    Transport(String),
    #[error("HTTP 状态异常: {0}")]
    Status(u16),
    /// 404 的显式语义：调用方自行决定「无结果」还是错误，不再由 HttpGet 统一吞成空串。
    #[error("资源不存在 (404)")]
    NotFound,
}

/// 宿主侧唯一的出网途径（§22.1 插件不走这里）。
pub trait HttpGet: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError>;

    /// 兼容旧语义：仅在调用方明确接受「404 = 无结果」时把 NotFound 转为空串。
    /// 新调用方应直接调用 `get` 并按源决定 404 的含义。
    fn get_or_empty(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError> {
        match self.get(url, headers) {
            Err(HttpError::NotFound) => Ok(String::new()),
            other => other,
        }
    }
}

/// 需要读取 HTTP 状态码的出网（MusicBrainz 的 429/503 退避必须区分状态码）。
#[derive(Debug, Clone)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
    /// 从 `Retry-After` 响应头解析出的等待秒数（429/503 退避用）。
    pub retry_after_secs: Option<u64>,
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
    /// 服务端明确拒绝：状态码 + 响应体 + 解析出的 Retry-After 秒数。
    #[error("HTTP 状态异常: {0}")]
    Status(u16, String, Option<u64>),
}

/// 默认实现：ureq（阻塞、rustls）。
pub struct UreqClient {
    timeout_ms: u64,
    /// None = 直连；Some = 走该代理（按源解析，见 crate::proxy）
    proxy: Option<String>,
    /// 绑定的数据源 ID（供回归测试断言代理接线，不参与实际请求）
    source: String,
}

impl Default for UreqClient {
    fn default() -> Self {
        Self {
            timeout_ms: 10_000,
            proxy: None,
            source: String::new(),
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
            proxy: resolved_proxy_for_source(name),
            source: name.to_string(),
        }
    }

    /// 该客户端绑定的数据源 ID；"" 表示未绑定（default/with_proxy）。
    pub fn source(&self) -> &str {
        &self.source
    }

    /// 显式指定代理（测试用）。
    pub fn with_proxy(timeout_ms: u64, proxy: Option<String>) -> Self {
        Self {
            timeout_ms,
            proxy,
            source: String::new(),
        }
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
            Err(ureq::Error::Status(404, _)) => Err(HttpError::NotFound),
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
                let retry_after_secs = resp
                    .header("retry-after")
                    .and_then(|v| parse_retry_after_seconds(v, std::time::SystemTime::now()));
                resp.into_string()
                    .map(|body| HttpReply {
                        status,
                        body,
                        retry_after_secs,
                    })
                    .map_err(|e| HttpError::Transport(e.to_string()))
            }
            // 4xx/5xx 也要把状态码交给调用方（MB 靠 503/429 决定退避）。
            Err(ureq::Error::Status(status, resp)) => {
                let retry_after_secs = resp
                    .header("retry-after")
                    .and_then(|v| parse_retry_after_seconds(v, std::time::SystemTime::now()));
                Ok(HttpReply {
                    status,
                    body: resp.into_string().unwrap_or_default(),
                    retry_after_secs,
                })
            }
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
            Err(ureq::Error::Status(code, resp)) => {
                let retry_after_secs = resp
                    .header("retry-after")
                    .and_then(|v| parse_retry_after_seconds(v, std::time::SystemTime::now()));
                Err(PostError::Status(
                    code,
                    resp.into_string().unwrap_or_default(),
                    retry_after_secs,
                ))
            }
            Err(e) => Err(PostError::Transport(e.to_string())),
        }
    }
}

/// 按数据源解析出网代理字符串。唯一解析入口：`UreqClient` 与封面下载共用，
/// 也是单测断言「按源接线」的纯函数（不触网）。
pub fn resolved_proxy_for_source(source: &str) -> Option<String> {
    crate::proxy::for_source(source).url().map(str::to_string)
}

/// 按数据源解析代理的封面二进制下载入口。
///
/// 与 `UreqClient::for_source_with_timeout` 共用 `resolved_proxy_for_source`，
/// 保证元数据 JSON 与封面二进制走同一套按源代理配置。
/// `source` 为空串表示未绑定来源：不套按源代理，由 `proxy::for_source` 走全局兜底/直连。
///
/// 带大小上限与 Content-Type 校验：只给图片用，`max_bytes` 默认 8 MiB，
/// 超了就报错而不是把内存吃满；返回 `(bytes, mime)`，mime 来自响应头，
/// 缺失时按魔数推断。
pub fn fetch_bytes_for_source(
    source: &str,
    url: &str,
    user_agent: &str,
    max_bytes: usize,
) -> Result<(Vec<u8>, String), HttpError> {
    use std::io::Read;

    let mut builder = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(20));
    if let Some(p) = resolved_proxy_for_source(source)
        && let Ok(parsed) = ureq::Proxy::new(&p)
    {
        builder = builder.proxy(parsed);
    }
    let resp = builder
        .build()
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

/// `Retry-After` 的绝对上限，与调用方的 60 秒退避上限保持一致。
const RETRY_AFTER_MAX_SECONDS: u64 = 60;

/// 解析 `Retry-After` 响应头（RFC 7231 §7.1.3）：支持 delta-seconds 与
/// IMF-fixdate（如 `Wed, 21 Oct 2015 07:28:00 GMT`）。
///
/// 返回相对 `now` 还需等待的秒数，按 `RETRY_AFTER_MAX_SECONDS`（60 秒）封顶；
/// 仅空头、不可解析或日期已过去才返回 `None`（让调用方退回有界退避）。
/// 超出上限必须保留 `Some(60)`：调用方用 `None` 判断「服务端没给 Retry-After」，
/// 丢掉提示会让 MB 首请求 503 直接熔断（#87/#81）、AcoustID 退化成 <=6s 退避（#246）。
/// 纯函数，便于表驱动单测，不依赖真实时钟/网络。
pub fn parse_retry_after_seconds(header: &str, now: std::time::SystemTime) -> Option<u64> {
    let h = header.trim();
    if h.is_empty() {
        return None;
    }
    let wait = if let Ok(secs) = h.parse::<u64>() {
        secs
    } else {
        parse_http_date_seconds(h, now)?
    };
    Some(wait.min(RETRY_AFTER_MAX_SECONDS))
}

fn parse_http_date_seconds(s: &str, now: std::time::SystemTime) -> Option<u64> {
    let parts: Vec<&str> = s.split(' ').collect();
    if parts.len() != 6 || parts[5] != "GMT" {
        return None;
    }
    // IMF-fixdate 的星期名带尾随逗号（`Wed,`），必须是七个合法缩写之一；
    // 否则 `Foo, ...` 这类头会被当成合法日期，产生极长退避（R17-F85-4）。
    let weekday = parts[0].strip_suffix(',')?;
    if !is_valid_http_weekday(weekday) {
        return None;
    }
    let day: u32 = parts[1].parse().ok()?;
    let month = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year_str = parts[3];
    // RFC 7231 IMF-fixdate 的年份必须恰好是四位 ASCII 数字。更长的数字串会让
    // days_from_civil / days * 86_400 溢出 i64（debug 下直接 panic）。
    if year_str.len() != 4 || !year_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i64 = year_str.parse().ok()?;
    // 日必须落在该月真实天数内，否则 days_from_civil 会把 2 月 31 日静默归一成 3 月 3 日。
    if !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let clock: Vec<u32> = parts[4]
        .split(':')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    if clock.len() != 3 || clock[0] > 23 || clock[1] > 59 || clock[2] > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    // 即便年份已经收窄到四位，秒数换算仍用受检算术，避免任何未来改动重新引入溢出。
    let target = days
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(clock[0] as i64 * 3600))
        .and_then(|s| s.checked_add(clock[1] as i64 * 60))
        .and_then(|s| s.checked_add(clock[2] as i64))?;
    let current = now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    target
        .checked_sub(current)
        .and_then(|d| u64::try_from(d).ok())
}

/// 公历日期 → 距 1970-01-01 的天数（Howard Hinnant days_from_civil）。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * i64::from(mp) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// RFC 7231 IMF-fixdate 允许的三个字母星期名（大小写敏感）。
fn is_valid_http_weekday(s: &str) -> bool {
    matches!(s, "Sun" | "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat")
}

/// 公历每月天数（含闰年 2 月）。月份在调用方已校验，非法月份落 0 分支。
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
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

    #[test]
    fn cover_download_resolves_per_source_proxy() {
        let mut map = std::collections::HashMap::new();
        map.insert(
            "coverart".to_string(),
            "http://proxy.cover.test:1".to_string(),
        );
        crate::proxy::set_overrides(map);
        assert_eq!(
            resolved_proxy_for_source("coverart").as_deref(),
            Some("http://proxy.cover.test:1"),
            "封面二进制下载必须按 coverart 源解析代理，不能退回直连"
        );
        crate::proxy::set_overrides(std::collections::HashMap::new());
    }

    #[test]
    fn retry_after_delta_seconds() {
        let now = std::time::SystemTime::now();
        assert_eq!(parse_retry_after_seconds("60", now), Some(60));
        assert_eq!(parse_retry_after_seconds(" 30 ", now), Some(30));
        assert_eq!(parse_retry_after_seconds("0", now), Some(0));
    }

    #[test]
    fn retry_after_caps_delta_seconds() {
        let now = std::time::SystemTime::now();
        for header in ["61", "120", "18446744073709551615"] {
            assert_eq!(
                parse_retry_after_seconds(header, now),
                Some(60),
                "超出 60 秒上限的 Retry-After 必须封顶为 Some(60) 保留服务端提示：{header}"
            );
        }
    }

    /// #246：`parse("120")` 必须返回封顶后的 `Some(60)`，不能返回 `None`——
    /// `None` 会被调用方当成「服务端没给 Retry-After」：MB 首请求直接 `mark_busy(60)`，
    /// AcoustID 退化成 <=6s 指数退避。
    #[test]
    fn retry_after_120_is_capped_not_dropped() {
        let now = std::time::SystemTime::now();
        assert_eq!(parse_retry_after_seconds("120", now), Some(60));
    }

    #[test]
    fn retry_after_caps_far_future_http_date() {
        // now 远早于 9999 年，确保这里验证的是上限而不是「日期已过去」。
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600);
        let header = "Fri, 31 Dec 9999 23:59:59 GMT";
        assert_eq!(
            parse_retry_after_seconds(header, now),
            Some(60),
            "远超 60 秒上限的 HTTP-date 必须封顶为 Some(60)，不能丢掉服务端提示"
        );
    }

    #[test]
    fn retry_after_http_date() {
        // 2015-10-21T07:28:00Z = 1445412480 秒（UNIX epoch）
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_445_412_480);
        let header = "Wed, 21 Oct 2015 07:28:00 GMT";
        // 提前 30 秒 → 等待 30 秒
        let before = at - std::time::Duration::from_secs(30);
        assert_eq!(parse_retry_after_seconds(header, before), Some(30));
        // 时刻相等 → 0；已过去 → None
        assert_eq!(parse_retry_after_seconds(header, at), Some(0));
        let after = at + std::time::Duration::from_secs(1);
        assert_eq!(parse_retry_after_seconds(header, after), None);
    }

    #[test]
    fn retry_after_rejects_garbage() {
        let now = std::time::SystemTime::now();
        for bad in [
            "",
            "abc",
            "-5",
            "Wed, 21 Oct 2015 07:28:00 UTC",
            "Sun, 99 Nov 1994 08:49:37 GMT",
        ] {
            assert_eq!(
                parse_retry_after_seconds(bad, now),
                None,
                "bad header: {bad}"
            );
        }
    }

    /// R17-F85-4：HTTP-date 的星期名与日期必须校验，否则 `Foo, 31 Feb 2030 ...`
    /// 会被接受，且 days_from_civil 会把 2 月 31 日静默归一成 3 月 3 日，
    /// 让调用方算出长达数年的退避。非法日期必须返回 None 走有界退避。
    #[test]
    fn retry_after_http_date_rejects_invalid_dates() {
        // now 必须早于下列日期，否则「已过去」也会返回 None，掩盖校验缺失。
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let invalid = [
            (
                "Foo, 31 Feb 2030 07:28:00 GMT",
                "非法星期名 + 不存在的 2 月 31 日",
            ),
            ("Foo, 28 Feb 2030 07:28:00 GMT", "仅星期名非法"),
            (
                "Thu, 31 Feb 2030 07:28:00 GMT",
                "2030 非闰年，2 月只有 28 天",
            ),
            ("Sat, 29 Feb 2030 07:28:00 GMT", "2030 非闰年的 2 月 29 日"),
            ("Tue, 31 Apr 2030 07:28:00 GMT", "4 月只有 30 天"),
            ("Wed, 00 Jan 2031 07:28:00 GMT", "日期不能为 0"),
            (
                "Fri, 31 Dec 1000000000000 23:59:59 GMT",
                "13 位年份不是 RFC 7231 四位数（days*86400 会溢出）",
            ),
        ];
        for (header, why) in invalid {
            assert_eq!(
                parse_retry_after_seconds(header, now),
                None,
                "非法 HTTP-date 必须返回 None 走有界退避：{header}（{why}）"
            );
        }
    }

    #[test]
    fn retry_after_http_date_valid_cross_year() {
        // 2030-12-31T23:59:59Z = 1924991999；跨年边界不能被日期校验误伤。
        let target = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_924_991_999);
        let header = "Tue, 31 Dec 2030 23:59:59 GMT";
        let before = target - std::time::Duration::from_secs(60);
        assert_eq!(parse_retry_after_seconds(header, before), Some(60));
        assert_eq!(parse_retry_after_seconds(header, target), Some(0));
    }

    #[test]
    fn retry_after_http_date_accepts_leap_day() {
        // 2024 是闰年：2 月 29 日必须仍被接受（不能一律按 28 天截断）。
        let target = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_709_164_800);
        let header = "Thu, 29 Feb 2024 00:00:00 GMT";
        assert_eq!(
            parse_retry_after_seconds(header, target - std::time::Duration::from_secs(42)),
            Some(42)
        );
    }

    struct NotFoundClient;

    impl HttpGet for NotFoundClient {
        fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
            Err(HttpError::NotFound)
        }
    }

    #[test]
    fn not_found_is_distinct_and_not_retryable() {
        let client = NotFoundClient;
        let err = client.get("http://example.test/x", &[]).unwrap_err();
        assert!(
            matches!(err, HttpError::NotFound),
            "404 必须是独立错误，不能再被吞成传输错误或成功空体：{err:?}"
        );
        assert!(
            !crate::retry::retryable(&err),
            "404 是确定性错误，不应进入重试"
        );
        assert_eq!(
            client.get_or_empty("http://example.test/x", &[]).unwrap(),
            "",
            "显式选择旧「无结果」语义的调用方仍应得到空串"
        );
    }
}
