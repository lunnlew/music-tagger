//! MusicBrainz 内置源：强制 1 rps、TTL 缓存、User-Agent（§22.8 / §23.4）。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::cache::TtlCache;
use crate::http::{HttpError, HttpGet, UreqClient};
use crate::rate::RateLimiter;
use crate::{Candidate, SourceError};

pub const MB_USER_AGENT: &str = "MusicShelf/0.2 ( https://github.com/lunnlew/music-tagger )";

/// release 搜索查询。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseQuery {
    pub title: String,
    pub artist: Option<String>,
}

impl ReleaseQuery {
    /// 组 MB query：`release:"标题" AND artist:"艺术家"`，全部转义引号。
    fn to_mb_query(&self) -> String {
        let esc = |s: &str| s.replace('"', r#"\""#);
        let mut parts = vec![format!("release:\"{}\"", esc(&self.title))];
        if let Some(a) = &self.artist
            && !a.trim().is_empty()
        {
            parts.push(format!("artist:\"{}\"", esc(a)));
        }
        parts.join(" AND ")
    }
}

#[derive(Debug, Deserialize)]
struct MbRelease {
    id: String,
    title: String,
    #[serde(rename = "artist-credit")]
    artist_credit: Option<Vec<MbCredit>>,
    date: Option<String>,
    #[serde(rename = "track-count")]
    track_count: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct MbCredit {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MbResponse {
    releases: Option<Vec<MbRelease>>,
}

pub struct MusicBrainz {
    client: Box<dyn HttpGet>,
    /// 限流器与缓存都是**进程级共享**的（见 `shared`）。
    ///
    /// 原来它们是实例字段，而 `MusicBrainz::default()` 每次调用都新建实例
    /// → 每个实例的限流器都是全新的、第一个请求立即放行 → **限流等于没生效**：
    /// 4 个刮削分片各自新建 client，对 MB 的实际速率远超 1 req/s → 503
    /// → 触发全局熔断 → 全员跳过 MB（实测 300 首抽样只产出 5 条建议）。
    /// 缓存同理失效：同一张专辑的几十首歌各查一次 MB，纯浪费配额。
    rate: std::sync::Arc<RateLimiter>,
    cache: std::sync::Arc<TtlCache>,
    /// 同 URL 并发查询合并表（single-flight），与限流器/缓存一样进程级共享。
    inflight: std::sync::Arc<InFlight>,
    base: String,
    ua: String,
}

/// 同一 URL 的并发 release 查询合并（single-flight）。
///
/// 缓存检查发生在限流等待之前：N 个刮削分片同时查同一 URL（同一张专辑、同一首
/// 曲目的相同文本查询）时全部 miss，随后各自排 1 rps 的队、各发一次 HTTP。
/// 这里让第一个调用者（leader）过限流器、发请求、写缓存；其余调用者等 leader 的
/// 结果，**不占限流槽**。成功响应体与「无结果（404/空响应）」共享给等待者，结果与
/// 独立调用完全一致；leader 失败时不共享错误（错误类型不可 Clone），等待者各自
/// 重试，语义与各自独立请求相同。
#[derive(Default)]
struct InFlight {
    map: std::sync::Mutex<HashMap<String, Arc<Flight>>>,
}

#[derive(Clone)]
enum FlightOutcome {
    /// leader 拿到非空响应体（此时已写入 `TtlCache`）。
    Body(String),
    /// leader 确定「无结果」（404 / 空响应体）：不写缓存，但同一刻的等待者共享。
    Empty,
    /// leader 失败：等待者各自成为新 leader 重试。
    Failed,
}

struct Flight {
    /// `None` = 仍在请求中；`Some` = 结果已就绪。
    state: std::sync::Mutex<Option<FlightOutcome>>,
    cv: std::sync::Condvar,
}

impl Flight {
    fn finish(&self, outcome: FlightOutcome) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *state = Some(outcome);
        self.cv.notify_all();
    }
}

impl InFlight {
    /// 只移除本 flight 自己的登记（正常路径下 waiter 醒来前已出表）。
    fn remove(&self, url: &str, flight: &Arc<Flight>) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = map.get(url)
            && Arc::ptr_eq(cur, flight)
        {
            map.remove(url);
        }
    }
}

/// leader 收尾守卫：正常路径调 `complete`；panic unwind 时也要出表并唤醒等待者，
/// 否则跟随者会永远等在条件变量上。
struct LeaderGuard<'a> {
    inflight: &'a InFlight,
    url: &'a str,
    flight: Arc<Flight>,
    done: bool,
}

impl LeaderGuard<'_> {
    fn complete(&mut self, outcome: FlightOutcome) {
        // 先出表再唤醒：等待者看到 Failed 重走循环时能干净地成为新 leader。
        self.inflight.remove(self.url, &self.flight);
        self.flight.finish(outcome);
        self.done = true;
    }
}

impl Drop for LeaderGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.inflight.remove(self.url, &self.flight);
            self.flight.finish(FlightOutcome::Failed);
        }
    }
}

struct Shared {
    rate: Arc<RateLimiter>,
    cache: Arc<TtlCache>,
    inflight: Arc<InFlight>,
}

/// 进程级共享的限流器、响应缓存与并发合并表。
///
/// MB 的 1 req/s 是**按 IP** 算的，所以整个进程（所有分片、所有线程）必须共用
/// 一个限流器才有效；响应缓存与 single-flight 合并表同理，必须跨实例共享。
fn shared() -> &'static Shared {
    static SHARED: std::sync::OnceLock<Shared> = std::sync::OnceLock::new();
    SHARED.get_or_init(|| Shared {
        rate: Arc::new(RateLimiter::new(1.0)), // MB 强制 1 req/s
        cache: Arc::new(TtlCache::new(Duration::from_hours(1))),
        inflight: Arc::new(InFlight::default()),
    })
}

/// 进程级共享的 MB 限流器（`musicbrainz` 源，1 req/s）。
///
/// 供 `mt-server` 的 recording 详情查询复用：release 搜索（本 crate）与
/// recording 详情（mt-server）必须共用**同一个**速率预算，否则两套互不相识
/// 的限流叠加后实际速率仍可能超过 MB 按 IP 计的上限（#36）。
pub fn shared_rate() -> Arc<RateLimiter> {
    shared().rate.clone()
}

/// 规范化 base URL：去空白、去尾部斜杠；空的/纯空白回落官方地址。
///
/// 单独抽出来是为了可测——``set_var`` 在 Rust 2024 里是 unsafe，
/// 而这个 crate 禁止 unsafe，所以测试只覆盖纯逻辑。
fn normalize_base(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .map(|v| v.trim_end_matches('/'))
        .filter(|v| !v.is_empty())
        .unwrap_or("https://musicbrainz.org")
        .to_string()
}

/// 默认 base：可用 `MT_MB_BASE` 覆盖（测试打桩 / 自建镜像用）。
///
/// 线程内覆盖（`BaseOverrideGuard`）优先于该环境变量：环境变量是**进程级**的，
/// `cargo test` 并行跑时任何线程都会读到它；需要「只让本线程的请求走本地桩」的
/// 测试必须用线程级覆盖，否则别的用例的请求也会被打进同一个桩（issue #422）。
pub fn default_base() -> String {
    if let Some(base) = BASE_OVERRIDE.with(|slot| slot.borrow().clone()) {
        return normalize_base(Some(&base));
    }
    normalize_base(std::env::var("MT_MB_BASE").ok().as_deref())
}

thread_local! {
    /// 当前线程的 MB base 覆盖（测试用，见 `BaseOverrideGuard`）。
    ///
    /// 用 `thread_local!` 而不是全局静态/环境变量是刻意的：并行测试里「把 base
    /// 指向本地回环桩」这件事**只能属于发起它的那条线程**。进程级覆盖会把别的
    /// 用例的真实 MB 请求一起改道，桩的计数于是混入别人的流量。
    static BASE_OVERRIDE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// 线程级 MB base 覆盖的 RAII 守卫：`Drop` 时恢复安装前的值（panic unwind 也恢复）。
///
/// 典型用法（测试）：
/// ```ignore
/// let scope = BaseOverrideGuard::install("http://127.0.0.1:PORT");
/// // 本线程内构造的 MusicBrainz 客户端都会走这个 base
/// drop(scope);
/// ```
///
/// 刻意 `!Send`/`!Sync`（`PhantomData<Rc<()>>`）：覆盖只对安装它的线程生效，
/// 把守卫搬到别的线程会让「恢复」落到错误的线程上。
pub struct BaseOverrideGuard {
    prev: Option<String>,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl BaseOverrideGuard {
    /// 把**当前线程**的 MB base 覆盖为 `base`。
    pub fn install(base: &str) -> Self {
        let prev = BASE_OVERRIDE.with(|slot| slot.borrow_mut().replace(base.to_string()));
        Self {
            prev,
            _not_send: std::marker::PhantomData,
        }
    }
}

impl Drop for BaseOverrideGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        BASE_OVERRIDE.with(|slot| *slot.borrow_mut() = prev);
    }
}

impl Default for MusicBrainz {
    fn default() -> Self {
        Self::with_client_shared(
            Box::new(UreqClient::for_source("musicbrainz")),
            default_base(),
            MB_USER_AGENT.to_string(),
        )
    }
}

impl MusicBrainz {
    /// 测试用的独立实例（自己的限流器与缓存，不影响全局）。
    pub fn with_client(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        Self::with_client_and_rate(
            client,
            base,
            ua,
            std::sync::Arc::new(RateLimiter::new(1.0)),
            std::sync::Arc::new(TtlCache::new(Duration::from_hours(1))),
        )
    }

    /// 供调用方回归断言：本实例是否使用进程级共享的 MB 速率预算（#36）。
    pub fn rate(&self) -> &std::sync::Arc<RateLimiter> {
        &self.rate
    }

    /// 生产构造器：限流器与缓存都取进程级共享实例（#36）。
    ///
    /// `with_client` 每次新建独立限流器，只适合测试隔离；所有生产调用点
    /// 必须用本构造器，否则 recording 与 release 两套预算会各自放行 1 req/s，
    /// 合计仍超过 MB 按 IP 的 1 req/s 上限。
    pub fn with_client_shared(client: Box<dyn HttpGet>, base: String, ua: String) -> Self {
        let s = shared();
        Self {
            client,
            rate: s.rate.clone(),
            cache: s.cache.clone(),
            inflight: s.inflight.clone(),
            base,
            ua,
        }
    }

    /// 指定共享限流器与缓存（生产路径）；并发合并表是本实例独立的
    /// （测试隔离用，`with_client_shared` 才共享进程级合并表）。
    pub fn with_client_and_rate(
        client: Box<dyn HttpGet>,
        base: String,
        ua: String,
        rate: std::sync::Arc<RateLimiter>,
        cache: std::sync::Arc<TtlCache>,
    ) -> Self {
        Self {
            client,
            rate,
            cache,
            inflight: Arc::new(InFlight::default()),
            base,
            ua,
        }
    }

    pub fn search_release(&self, q: &ReleaseQuery) -> Result<Vec<Candidate>, SourceError> {
        self.search_release_with_sleep(q, std::thread::sleep)
    }

    /// 与 `search_release` 相同，但等待时长可注入（测试用，不真的等待）。
    ///
    /// 生产传 `std::thread::sleep`；测试传记录型闭包，断言「实际等了多久」——
    /// 这是证明生产路径真的消费了服务端 `Retry-After` 的唯一非空洞手段（#288）。
    fn search_release_with_sleep(
        &self,
        q: &ReleaseQuery,
        mut sleep: impl FnMut(Duration),
    ) -> Result<Vec<Candidate>, SourceError> {
        let query = urlencode(&q.to_mb_query());
        let url = format!("{}/ws/2/release/?query={}&fmt=json", self.base, query);

        let body = match self.cache.get(&url) {
            Some(b) => b,
            None => match self.fetch_coalesced(&url, &mut sleep)? {
                Some(b) => b,
                None => return Ok(Vec::new()),
            },
        };

        let resp: MbResponse = serde_json::from_str(&body).map_err(SourceError::Json)?;
        Ok(resp
            .releases
            .unwrap_or_default()
            .into_iter()
            .map(|r| Candidate {
                source: Some("musicbrainz".into()),
                release_id: r.id,
                title: r.title,
                artist: r
                    .artist_credit
                    .and_then(|c| c.into_iter().find_map(|c| c.name)),
                year: r
                    .date
                    .and_then(|d| d.chars().take(4).collect::<String>().parse().ok()),
                track_count: r.track_count,
                extra: HashMap::new(),
            })
            .collect())
    }

    /// 同一 URL 的并发查询合并：leader 走 `fetch_direct`，跟随者等结果、不占限流槽。
    fn fetch_coalesced(
        &self,
        url: &str,
        sleep: &mut impl FnMut(Duration),
    ) -> Result<Option<String>, SourceError> {
        loop {
            let (flight, is_leader) = {
                let mut map = self.inflight.map.lock().unwrap_or_else(|e| e.into_inner());
                match map.get(url) {
                    Some(f) => (f.clone(), false),
                    None => {
                        let f = Arc::new(Flight {
                            state: std::sync::Mutex::new(None),
                            cv: std::sync::Condvar::new(),
                        });
                        map.insert(url.to_string(), f.clone());
                        (f, true)
                    }
                }
            };
            if !is_leader {
                let outcome = {
                    let mut state = flight.state.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(o) = state.as_ref() {
                            break o.clone();
                        }
                        state = flight.cv.wait(state).unwrap_or_else(|e| e.into_inner());
                    }
                };
                match outcome {
                    FlightOutcome::Body(b) => return Ok(Some(b)),
                    FlightOutcome::Empty => return Ok(None),
                    // leader 失败：出表后重走循环（自己成为新 leader），
                    // 与独立调用时的重试/错误形态一致。
                    FlightOutcome::Failed => continue,
                }
            }

            let mut guard = LeaderGuard {
                inflight: &self.inflight,
                url,
                flight: flight.clone(),
                done: false,
            };
            // 缓存 miss 与成为 leader 之间，上一个 leader 可能刚写完缓存：
            // 再查一次，避免白占一个 1 rps 配额槽。
            if let Some(b) = self.cache.get(url) {
                guard.complete(FlightOutcome::Body(b.clone()));
                return Ok(Some(b));
            }
            let result = self.fetch_direct(url, sleep);
            match &result {
                Ok(Some(b)) => guard.complete(FlightOutcome::Body(b.clone())),
                Ok(None) => guard.complete(FlightOutcome::Empty),
                Err(_) => guard.complete(FlightOutcome::Failed),
            }
            return result;
        }
    }

    /// leader 路径：真正走限流 + HTTP + 重试；`Ok(None)` 表示无结果（404/空响应体）。
    fn fetch_direct(
        &self,
        url: &str,
        sleep: &mut impl FnMut(Duration),
    ) -> Result<Option<String>, SourceError> {
        // 503/429/传输错误是瞬时的：退避重试，且每次尝试都过限速器（不超速）。
        //
        // 服务端给了 `Retry-After` 就按它等（封顶 60 秒），否则退回指数退避。
        // `retry_after` 记录**本次尝试**响应头里的提示；每次尝试开始时清空，
        // 避免上一次尝试的陈旧值被下一次误用。
        let retry_after: std::cell::Cell<Option<u64>> = std::cell::Cell::new(None);
        let mut op = || {
            // 每次尝试开始时清空上一次的陈旧提示。
            retry_after.set(None);
            self.rate.wait();
            let reply = match self
                .client
                .get_status(url, &[("User-Agent", self.ua.as_str())])
            {
                Ok(r) => r,
                // 客户端**直接以错误形式**报 404（只有未覆写 `get_status` 的
                // 测试替身会走这里；生产走下方 `404 =>` 分支）——
                // 两者语义相同：无结果、不缓存、也都不解除「繁忙」冷却。
                Err(HttpError::NotFound) => return Err(HttpError::NotFound),
                Err(e) => return Err(e),
            };
            retry_after.set(reply.retry_after_secs);
            match reply.status {
                200..=299 => Ok(reply.body),
                // 404 = 无结果：与旧 `get_or_empty` 等价（空串 → 不缓存、返回空列表）。
                404 => Err(HttpError::NotFound),
                // 其它非 2xx：按仓库既有的状态码形态交给重试层
                // （408/429/5xx 可重试，4xx 立即失败）——与 mt-server 的
                // recording 路径（crates/mt-server/src/musicbrainz.rs）一致。
                code => Err(HttpError::Status(code)),
            }
        };
        let b = crate::retry::run_with_retry_after(
            crate::retry::RetryPolicy::default(),
            sleep,
            &mut op,
            |_| retry_after.get(),
        );
        let b = match b {
            Ok(b) => b,
            // 404（无结果）不是错误：与旧 `get_or_empty` 语义一致，返回空列表。
            Err(HttpError::NotFound) => return Ok(None),
            Err(e) => return Err(SourceError::from(e)),
        };
        // 404（无结果）不缓存空串，直接返回空
        if b.is_empty() {
            return Ok(None);
        }
        self.cache.put(url, b.clone());
        Ok(Some(b))
    }
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

impl From<HttpError> for SourceError {
    fn from(e: HttpError) -> Self {
        SourceError::Http(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::FakeClient;
    use crate::http::HttpReply;

    #[test]
    fn mb_base_normalization() {
        // 未设置 -> 官方地址
        assert_eq!(normalize_base(None), "https://musicbrainz.org");
        // 设置 -> 采用，并去掉尾斜杠
        assert_eq!(
            normalize_base(Some("http://127.0.0.1:9999/")),
            "http://127.0.0.1:9999"
        );
        // 多余空白
        assert_eq!(
            normalize_base(Some("  http://stub:8080  ")),
            "http://stub:8080"
        );
        // 空串/纯空白 -> 回落官方地址，避免拼出坏 URL
        assert_eq!(normalize_base(Some("")), "https://musicbrainz.org");
        assert_eq!(normalize_base(Some("   ")), "https://musicbrainz.org");
    }

    #[test]
    fn builds_mb_query_with_escaping() {
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
        };
        assert_eq!(q.to_mb_query(), "release:\"晚风\" AND artist:\"陆云舟\"");
    }

    /// issue #422：base 覆盖必须是**线程局部**的。
    ///
    /// 反例（历史实现）：覆盖走进程级 `MT_MB_BASE`，并行跑的别的用例构造 MB
    /// 客户端时也会读到它，它们的请求就被打进「设置覆盖的那个用例」的回环桩，
    /// 让「MB 关闭后零请求」这类计数断言误红（实测 7 次全量跑红 1 次）。
    #[test]
    fn base_override_is_scoped_to_the_installing_thread() {
        let baseline = default_base();
        let scope = BaseOverrideGuard::install("http://127.0.0.1:9/mb-thread-probe");
        assert_eq!(
            default_base(),
            "http://127.0.0.1:9/mb-thread-probe",
            "本线程必须被覆盖"
        );
        // 另一条线程（= 并行跑着的别的用例）不得看到本线程的覆盖。
        let seen_by_other = std::thread::spawn(default_base)
            .join()
            .expect("探针线程不得 panic");
        assert_eq!(
            seen_by_other, baseline,
            "覆盖泄漏到别的线程：它们的 MB 请求会被改道到本用例的桩上（issue #422）"
        );
        drop(scope);
        assert_eq!(default_base(), baseline, "守卫 Drop 后必须恢复原值");
    }

    /// 覆盖必须在 panic unwind 路径上恢复，否则一个失败用例会把整个进程的
    /// 后续 MB 请求都改道（并且没人再恢复）。
    #[test]
    fn base_override_restores_on_panic() {
        let baseline = default_base();
        let panicked = std::panic::catch_unwind(|| {
            let _scope = BaseOverrideGuard::install("http://127.0.0.1:9/mb-panic-probe");
            panic!("模拟用例 panic");
        });
        assert!(panicked.is_err(), "闭包必须 panic 才覆盖 unwind 路径");
        assert_eq!(default_base(), baseline, "unwind 路径也必须恢复覆盖");
    }

    #[test]
    fn recording_and_release_queries_use_the_same_shared_mb_rate() {
        let a = shared_rate();
        let b = shared_rate();
        assert!(
            std::sync::Arc::ptr_eq(&a, &b),
            "共享限流器必须跨调用是同一实例"
        );
        let mb = MusicBrainz::default();
        assert!(
            std::sync::Arc::ptr_eq(&mb.rate, &a),
            "release 搜索必须使用 recording 复用的那个限流器（1 req/s 按 IP 计）"
        );
        let produced = MusicBrainz::with_client_shared(
            Box::new(crate::http::FakeClient::new()),
            "https://mb.test".into(),
            MB_USER_AGENT.into(),
        );
        assert!(
            std::sync::Arc::ptr_eq(&produced.rate, &a),
            "生产构造器也必须走同一份共享预算，不能每次新建独立限流器"
        );
    }

    #[test]
    fn parses_release_response_and_uses_cache() {
        // 走 `search_release` → `retry::run_with_retry_after`（共用进程级 MB 冷却）：
        // 与其它读写冷却的用例串行（迭代 13）。
        let _cooldown = crate::retry::test_cooldown_lock();
        let body = r#"{"releases":[
            {"id":"r1","title":"晨雾岭","artist-credit":[{"name":"陆云舟"}],"date":"2003-07-31","track-count":11}
        ]}"#;
        let url = "https://mb.test/ws/2/release/?query=release%3A%22%E5%A4%8F%22&fmt=json";
        let mut fake = FakeClient::new();
        fake.responses.insert(url.to_string(), body.to_string());

        let mb = MusicBrainz::with_client(
            Box::new(fake),
            "https://mb.test".to_string(),
            "music-shelf-test".to_string(),
        );
        let q = ReleaseQuery {
            title: "夏".into(),
            artist: None,
        };
        let hits = mb.search_release(&q).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].release_id, "r1");
        assert_eq!(hits[0].year, Some(2003));
        assert_eq!(hits[0].track_count, Some(11));

        // 第二次命中缓存：HTTP 只调一次
        let hits2 = mb.search_release(&q).unwrap();
        assert_eq!(hits2, hits);
        assert!(mb.cache.get(url).is_some());
    }

    /// 假客户端：按顺序返回 `(状态码, Retry-After 秒数)`。
    ///
    /// 同时实现 `get`（只看响应体的旧路径）与 `get_status`（带状态码与提示的新路径），
    /// 这样「接线前 / 接线后」两条路径都能被同一套断言比较。
    struct RetryAfterClient {
        replies: std::sync::Mutex<Vec<(u16, Option<u64>)>>,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl RetryAfterClient {
        /// 返回 (客户端, 请求计数器)：计数器用 Arc 共享，便于断言实际请求了几次。
        fn new(
            replies: Vec<(u16, Option<u64>)>,
        ) -> (Self, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    replies: std::sync::Mutex::new(replies),
                    calls: calls.clone(),
                },
                calls,
            )
        }
    }

    impl HttpGet for RetryAfterClient {
        /// 旧路径：只有响应体，状态码退化成错误。
        fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError> {
            let reply = self.get_status(url, headers)?;
            match reply.status {
                200..=299 => Ok(reply.body),
                code => Err(HttpError::Status(code)),
            }
        }

        fn get_status(
            &self,
            _url: &str,
            _headers: &[(&str, &str)],
        ) -> Result<HttpReply, HttpError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut q = self.replies.lock().unwrap_or_else(|e| e.into_inner());
            let (status, retry_after_secs) = if q.len() > 1 { q.remove(0) } else { q[0] };
            let body = if (200..300).contains(&status) {
                r#"{"releases":[{"id":"r1","title":"夏","artist-credit":[{"name":"陆云舟"}]}]}"#
            } else {
                "busy"
            };
            Ok(HttpReply {
                status,
                body: body.to_string(),
                retry_after_secs,
            })
        }
    }

    /// 构造一个**独立**限流器/缓存的 MB 实例：
    /// 测试不必等 MB 的 1 rps，也不受其它测试的缓存影响。
    fn mb_with(fake: RetryAfterClient) -> MusicBrainz {
        MusicBrainz::with_client_and_rate(
            Box::new(fake),
            "https://mb.test".to_string(),
            "music-shelf-test".to_string(),
            std::sync::Arc::new(crate::rate::RateLimiter::new(100.0)),
            std::sync::Arc::new(crate::cache::TtlCache::new(Duration::from_hours(1))),
        )
    }

    /// #288 / R-RRA-H1：生产重试路径必须真的消费服务端 `Retry-After`。
    ///
    /// 假客户端先返回 `503 + Retry-After: 7`、再返回 200；断言**实际等待**是 7 秒，
    /// 而不是 `RetryPolicy::default()` 的 1.2 秒指数退避。
    /// 若退避循环没有消费响应头，这条断言会红（拿到 1.2s）——前几轮「只加 API
    /// 不接线」被评审打回的原因就在这里。
    #[test]
    fn search_release_waits_for_server_retry_after_on_503() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = RetryAfterClient::new(vec![(503, Some(7)), (200, None)]);
        let mb = mb_with(fake);
        let q = ReleaseQuery {
            title: "夏".into(),
            artist: None,
        };
        let mut sleeps: Vec<Duration> = Vec::new();
        let hits = mb
            .search_release_with_sleep(&q, |d| sleeps.push(d))
            .expect("503 + Retry-After 后必须退避重试并成功");
        assert_eq!(hits.len(), 1, "第二次尝试应拿到 release");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "503 后必须重试一次（总共两次请求）"
        );
        assert_eq!(
            sleeps,
            vec![Duration::from_secs(7)],
            "必须按服务端 Retry-After: 7 等待，而不是 1.2 秒指数退避：{sleeps:?}"
        );
    }

    /// #288 / R-RRA-H1（限流形态）：**429 + Retry-After** 是最需要读取服务端提示的场景。
    ///
    /// 与上面 503 用例走**同一条生产调用链**（`search_release` →
    /// `search_release_with_sleep` → `retry::run_with_retry_after`），只是状态码换成
    /// 限流专用的 429。断言注入的 sleep 收到服务端给的 7 秒，而不是
    /// `RetryPolicy::default()` 的 1.2 秒指数退避——「只加 API 不接线」会在这里变红。
    #[test]
    fn search_release_honors_retry_after_on_429() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = RetryAfterClient::new(vec![(429, Some(7)), (200, None)]);
        let mb = mb_with(fake);
        let q = ReleaseQuery {
            title: "夏".into(),
            artist: None,
        };
        let mut sleeps: Vec<Duration> = Vec::new();
        let hits = mb
            .search_release_with_sleep(&q, |d| sleeps.push(d))
            .expect("429 + Retry-After 后必须退避重试并成功");
        assert_eq!(hits.len(), 1, "第二次尝试应拿到 release");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "429 后必须重试一次（总共两次请求）"
        );
        assert_eq!(
            sleeps,
            vec![Duration::from_secs(7)],
            "必须按服务端 Retry-After: 7 等待，而不是 1.2 秒指数退避：{sleeps:?}"
        );
    }

    /// #288（STD-1）：4xx 是**确定性错误** —— 只请求一次即失败，且**不触发 30 秒熔断**。
    ///
    /// 行为变化（对齐 `retry::retryable_status` 与 mt-server 已上线的 recording 路径）：
    /// 旧行为把 4xx 当成传输错误（重试 3 次后 `mark_busy(30)`），新行为立即失败并按
    /// 普通失败上报——`mt-server` 侧因此不再把 4xx 误判成「源繁忙」而重排。
    #[test]
    fn search_release_fails_fast_on_4xx_without_circuit_break() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = RetryAfterClient::new(vec![(400, None)]);
        let mb = mb_with(fake);
        let q = ReleaseQuery {
            title: "夏".into(),
            artist: None,
        };
        // `busy_remaining` 是**进程级**全局状态：只断言本用例没有把它抬高。
        let busy_before = crate::retry::busy_remaining();
        let err = mb
            .search_release_with_sleep(&q, |_| {})
            .expect_err("400 必须失败");
        assert_eq!(
            err.to_string(),
            SourceError::from(HttpError::Status(400)).to_string(),
            "400 必须按仓库既有的状态码形态上报"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "4xx 是确定性错误：只请求一次，不重试"
        );
        assert!(
            crate::retry::busy_remaining() <= busy_before,
            "4xx 不得触发 30 秒熔断（busy_remaining 是进程级状态，只断言未被本用例抬高）"
        );
    }

    /// #288（STD-4）：404 = 无结果 —— 返回**空列表**，且**不写缓存**。
    ///
    /// 两条 404 路径（客户端直接报 `Err(NotFound)` 与 `Ok(HttpReply{status:404})`）
    /// 语义必须一致：无结果、不缓存、也都不解除「繁忙」冷却。
    #[test]
    fn search_release_404_returns_empty_and_is_not_cached() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = RetryAfterClient::new(vec![(404, None)]);
        let mb = mb_with(fake);
        let q = ReleaseQuery {
            title: "夏".into(),
            artist: None,
        };
        let hits = mb
            .search_release_with_sleep(&q, |_| {})
            .expect("404 是「无结果」，不是错误");
        assert!(hits.is_empty(), "404 必须返回空列表");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "404 是确定性错误：不重试"
        );
        let url = "https://mb.test/ws/2/release/?query=release%3A%22%E5%A4%8F%22&fmt=json";
        assert!(mb.cache.get(url).is_none(), "404 的空结果不得写进缓存");
    }

    /// 计数 + 可延迟的假客户端：用来量「同一 URL 并发时真实发了几次 HTTP」。
    struct CountingClient {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        body: String,
        delay: Duration,
        status: u16,
    }

    impl CountingClient {
        fn new(
            body: &str,
            delay: Duration,
            status: u16,
        ) -> (Self, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    calls: calls.clone(),
                    body: body.to_string(),
                    delay,
                    status,
                },
                calls,
            )
        }
    }

    impl HttpGet for CountingClient {
        fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, HttpError> {
            let reply = self.get_status(url, headers)?;
            match reply.status {
                200..=299 => Ok(reply.body),
                code => Err(HttpError::Status(code)),
            }
        }

        fn get_status(
            &self,
            _url: &str,
            _headers: &[(&str, &str)],
        ) -> Result<HttpReply, HttpError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            let body = if (200..300).contains(&self.status) {
                self.body.clone()
            } else {
                "busy".to_string()
            };
            Ok(HttpReply {
                status: self.status,
                body,
                retry_after_secs: None,
            })
        }
    }

    fn counting_mb(fake: CountingClient) -> MusicBrainz {
        MusicBrainz::with_client_and_rate(
            Box::new(fake),
            "https://mb.test".to_string(),
            "music-shelf-test".to_string(),
            std::sync::Arc::new(crate::rate::RateLimiter::new(100.0)),
            std::sync::Arc::new(crate::cache::TtlCache::new(Duration::from_hours(1))),
        )
    }

    const RELEASE_BODY: &str = r#"{"releases":[
        {"id":"r1","title":"晨雾岭","artist-credit":[{"name":"陆云舟"}],"date":"2003-07-31","track-count":11}
    ]}"#;

    /// 并发同 URL 的 release 查询必须合并成一次 HTTP。
    ///
    /// 缓存检查在限流等待之前：N 个刮削分片同时查同一张专辑（或同一首曲目的
    /// 相同文本查询）时全部 miss，然后各自排 1 rps 的队、各发一次 HTTP——
    /// 白烧 N-1 个配额槽。合并后只有 leader 过限流器，跟随者等结果、不占槽。
    #[test]
    fn concurrent_identical_release_queries_are_merged_into_one_http_request() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = CountingClient::new(RELEASE_BODY, Duration::from_millis(200), 200);
        let mb = std::sync::Arc::new(counting_mb(fake));
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
        };
        let n = 8;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let mb = mb.clone();
                let q = q.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    mb.search_release(&q).map(|hits| hits.len())
                })
            })
            .collect();
        for h in handles {
            assert_eq!(
                h.join()
                    .expect("并发查询线程不得 panic")
                    .expect("查询必须成功"),
                1,
                "每个并发调用者都应拿到同一条结果"
            );
        }
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "同一 URL 的 8 个并发查询只能发 1 次 HTTP（合并重复查询，少烧 7 个 1 rps 配额）"
        );
        // 结果与串行一致：候选字段完整。
        let hits = mb.search_release(&q).expect("再次查询应命中缓存");
        assert_eq!(hits[0].release_id, "r1");
        assert_eq!(hits[0].year, Some(2003));
    }

    /// 不同 URL 的并发查询不得互相合并，各自都要发请求。
    #[test]
    fn concurrent_distinct_release_queries_are_not_merged() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = CountingClient::new(RELEASE_BODY, Duration::from_millis(50), 200);
        let mb = std::sync::Arc::new(counting_mb(fake));
        let n = 4;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|i| {
                let mb = mb.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let q = ReleaseQuery {
                        title: format!("晚风{i}"),
                        artist: None,
                    };
                    barrier.wait();
                    mb.search_release(&q).map(|hits| hits.len())
                })
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().expect("线程不得 panic").expect("查询必须成功"), 1);
        }
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            4,
            "不同查询不能被合并，各发一次"
        );
    }

    /// 并发 404（无结果）可共享给等待者（少发重复请求），但仍不写缓存。
    #[test]
    fn concurrent_404_responses_are_shared_but_not_cached() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = CountingClient::new("", Duration::from_millis(200), 404);
        let mb = std::sync::Arc::new(counting_mb(fake));
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: None,
        };
        let n = 4;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let mb = mb.clone();
                let q = q.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    mb.search_release(&q).map(|hits| hits.len())
                })
            })
            .collect();
        for h in handles {
            assert_eq!(
                h.join()
                    .expect("线程不得 panic")
                    .expect("404 是空结果不是错误"),
                0
            );
        }
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "同一刻的并发 404 只发 1 次请求"
        );
        let url = "https://mb.test/ws/2/release/?query=release%3A%22%E6%99%9A%E9%A3%8E%22&fmt=json";
        assert!(mb.cache.get(url).is_none(), "404 仍不得写进缓存");
    }

    /// 失败不共享成「结果」：leader 失败时，等待者各自重试并得到同样的错误，
    /// 与各自独立调用的错误形态/重试语义一致。
    #[test]
    fn failed_leader_is_not_shared_as_a_result() {
        let _cooldown = crate::retry::test_cooldown_lock();
        let (fake, calls) = CountingClient::new("", Duration::from_millis(50), 400);
        let mb = std::sync::Arc::new(counting_mb(fake));
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: None,
        };
        let n = 3;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let mb = mb.clone();
                let q = q.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    mb.search_release(&q).map(|_| ()).map_err(|e| e.to_string())
                })
            })
            .collect();
        let expected = SourceError::from(HttpError::Status(400)).to_string();
        for h in handles {
            assert_eq!(
                h.join().expect("线程不得 panic").expect_err("400 必须失败"),
                expected,
                "每个调用者都得到与独立请求一致的错误"
            );
        }
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "失败不共享：leader 失败后等待者各自成为 leader 重试（4xx 各 1 次）"
        );
    }
}
