//! issue #14（AC3 / AC4 的窄切片）：限流与缓存「进程级共享」的**跨客户端实例**
//! characterization（只钉现状，不改生产行为）。
//!
//! 现状：`itunes.rs` / `discogs.rs` / `coverart.rs` 的生产构造器都已改走
//! `crate::rate::shared(<name>, …)` 与 `crate::cache::shared(<name>, …)`
//! （`musicbrainz.rs` 另有 `fn shared()`）。但此前只有「注册表实现单测」与
//! 「`Arc::ptr_eq` 身份断言」——身份相同不等于**行为**共享。本文件补的是行为证据：
//!
//! 1. 两个**独立实例**（都走生产构造器 `with_client(...)`）各发一次请求时，
//!    两次真正出网的时刻被**同一个**速率预算串行化（间隔 ≥ interval×0.9）；
//! 2. 实例 A 写入响应后，实例 B 请求同一 key 时**自己的 HTTP 客户端 0 次调用**
//!    （命中 A 写入的共享缓存），且拿到的是 A 的响应体而不是 B 自己预置的响应；
//! 3. `rate::shared` / `cache::shared` 的注册表身份：同名两次 `Arc::ptr_eq` 为真、
//!    不同名为假（确定性兜底，不依赖时钟）。
//!
//! 命名空间纪律：注册表「先到者决定配置」，所以除生产构造器本身所用的源名外，
//! 本文件**不额外用生产源名调 `rate::shared` / `cache::shared`**——测试若抢先拿
//! 生产名注册一个硬编码速率，就等于把生产的真实配置盖掉，反而让限流用例失去
//! 判别力（掩盖「生产改快了」这类回归）。
//!
//! 范围说明：MusicBrainz 的「两把锁合并到同一注册表」是**生产改动**，不在本切片；
//! 这里只复核 `with_client_shared` 既有的共享路径（身份级，非行为级）。
//!
//! ## 为什么放在 integration test
//!
//! `tests/` 下的目标**不启用** `cfg(test)`，所以本文件只使用 crate 的公开 API，
//! `src/` 一个字节都不用改（本切片要求「只加测试」）。同时它是**独立测试二进制
//! = 独立进程**，与 crate 内单测（例如 `rate::tests::shared_limiter_serialize_concurrent_callers`）
//! 不共享进程级注册表，不会互相抢预算。
//!
//! ## 并行安全（本文件内多个用例共享同一进程的注册表）
//!
//! - 时间断言一律取**下界**（`gap >= interval×0.9`），余量 = interval 的 10%
//!   （iTunes / CAA 50ms、Discogs 111ms）≫ 实测记录抖动（µs 级）。注意这个余量
//!   不能往 10% 以上收紧：A 侧（`rate.wait()` 返回后、探针打点前）被抢占会让 A 的
//!   记录点变晚，从而**缩小**观测间隔；
//! - 缓存用例各用**专属 base / term / token**（都带 `rateshare`），不会命中别的
//!   用例写入的响应，也就不会把「B 真的发了请求」误判成「B 命中缓存」；
//! - 全程不触网。墙钟总量 ≈2.2s，全部来自 `discogs-auth` 这一把限流器的
//!   **3 次 `wait()` = 2×1111ms**（限流用例 A / B 各 1 次 + 缓存用例 A 1 次，
//!   B 命中缓存不出网）；再往该命名空间加用例会每次 +1111ms。
//!
//! ## 变异自证（人工施加、跑后即还原，提交里 `src/` 零改动）
//!
//! 把某源的 `rate: crate::rate::shared(name, …)` 换成
//! `Arc::new(RateLimiter::new(…))`、`cache: crate::cache::shared(…)` 换成
//! `Arc::new(TtlCache::new(…))`（退化为 per-instance）后，该源的两个用例会**同时**
//! 变红，且失败点各自固定、可直接辨认：
//!
//! - 限流用例打在「两次出网间隔 ≥ interval×0.9」上——没有共享预算时两次背靠背
//!   调用只隔 44–79µs（iTunes 78µs / Discogs 45µs / CAA 44µs），远小于 450ms
//!   或 1000ms 的下界；
//! - 缓存用例打在「B 必须读到 A 写入的响应」上——B 读到自己预置的那份
//!   （`OwnOfB` / `7002 - OwnOfB` / `own-of-b.jpg`）而不是 A 的，且 `count()` 变成 1。
//!
//! 还原后全绿（每个源两次用例全绿，整文件 8/8）。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mt_sources::coverart::CoverArtArchive;
use mt_sources::discogs::{Discogs, DiscogsQuery};
use mt_sources::http::{HttpError, HttpGet};
use mt_sources::itunes::ITunes;
use mt_sources::musicbrainz::{MB_USER_AGENT, MusicBrainz};

// ---------------------------------------------------------------- 探针

/// 记录型假客户端：不发真实网络，记录**每次** `get` 的时刻与次数。
///
/// `Clone` 克隆的是同一份计数器/时刻表（`Arc`），所以测试能一边把实例交给
/// 生产构造器、一边在外层断言「到底出网几次、什么时候出网」。
#[derive(Clone)]
struct Probe {
    body: &'static str,
    calls: Arc<AtomicUsize>,
    at: Arc<Mutex<Vec<Instant>>>,
}

impl Probe {
    fn new(body: &'static str) -> Self {
        Self {
            body,
            calls: Arc::new(AtomicUsize::new(0)),
            at: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// 该实例自身发出的 HTTP 请求次数。
    fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// 该实例第一次出网的时刻。
    fn first_at(&self) -> Option<Instant> {
        lock(&self.at).first().copied()
    }
}

impl HttpGet for Probe {
    fn get(&self, _url: &str, _headers: &[(&str, &str)]) -> Result<String, HttpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.at).push(Instant::now());
        Ok(self.body.to_string())
    }
}

/// 锁毒化后取回内部值（仓库既有惯例：测试里用 `into_inner` 而不是 `unwrap`）。
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 解开 `Result`：`clippy::unwrap_used` 在 integration test 目标上同样生效
/// （`src/lib.rs` 的 `cfg_attr(test, allow(...))` 不覆盖 `tests/`），所以用 `panic!`。
fn ok<T>(r: Result<T, mt_sources::SourceError>, what: &str) -> T {
    match r {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn first_call_at(p: &Probe, who: &str) -> Instant {
    match p.first_at() {
        Some(t) => t,
        None => panic!("{who} 必须真的发出 1 次 HTTP 请求（探针未被调用）"),
    }
}

/// 断言 `b` 发生在 `a` 之后至少 `min`（下界，容忍调度抖动）。
fn assert_gap_at_least(a: Instant, b: Instant, min: Duration, msg: &str) {
    let gap = b.saturating_duration_since(a);
    assert!(
        gap >= min,
        "{msg}：两次出网间隔应 ≥ {min:?}（= interval×0.9），实际 {gap:?}"
    );
}

// ---------------------------------------------------------------- 限流：跨实例共享

/// iTunes：两个独立实例必须串行化在**同一个** 2 req/s 预算上。
///
/// 两个实例都走生产构造器 `ITunes::with_client(...)`（因此拿到的是
/// `rate::shared("itunes", 2.0)`）。若限流退化为 per-instance，两个实例的**首次**
/// 请求都会立即放行 → 间隔 ≈ 0 → 断言必红（变异自证见文件头）。
#[test]
fn itunes_two_instances_serialize_on_the_shared_rate_budget() {
    let body = r#"{"resultCount":1,"results":[{"collectionName":"RateShare","artistName":"A"}]}"#;
    let a_probe = Probe::new(body);
    let b_probe = Probe::new(body);
    let base = "https://itunes-rateshare.test".to_string();
    let a = ITunes::with_client(Box::new(a_probe.clone()), base.clone(), "ua".into());
    let b = ITunes::with_client(Box::new(b_probe.clone()), base, "ua".into());

    // 不同 term → 不同 URL → 不会命中对方的缓存，两次都必须真的出网。
    let ha = ok(a.search_albums("rateshare-rate-a", 10), "实例 A 搜索失败");
    assert_eq!(ha.len(), 1, "实例 A 应拿到预置结果");
    let hb = ok(b.search_albums("rateshare-rate-b", 10), "实例 B 搜索失败");
    assert_eq!(hb.len(), 1, "实例 B 应拿到预置结果");
    assert_eq!(a_probe.count(), 1, "实例 A 必须恰好出网 1 次");
    assert_eq!(
        b_probe.count(),
        1,
        "实例 B 必须恰好出网 1 次（走缓存就不算限流证据）"
    );

    // 生产定价 2 req/s → 500ms 间隔；取 90% 作下界。
    assert_gap_at_least(
        first_call_at(&a_probe, "实例 A"),
        first_call_at(&b_probe, "实例 B"),
        Duration::from_millis(450),
        "两个 iTunes 实例的首次请求必须共用同一速率预算（间距 ≈ 500ms）",
    );
}

/// Discogs（认证命名空间 `discogs-auth`，0.9 req/s）：两个独立实例共享同一预算。
///
/// 同一 token → 同一命名空间；不同标题 → 不同缓存键，B 必须真的出网才能被限流。
#[test]
fn discogs_two_instances_serialize_on_the_shared_rate_budget() {
    let body = r#"{"results":[{"id":7001,"title":"RateShare - Probe"}]}"#;
    let a_probe = Probe::new(body);
    let b_probe = Probe::new(body);
    let mk = |probe: &Probe| {
        Discogs::with_client(
            Box::new(probe.clone()),
            "https://discogs-rateshare.test".to_string(),
            "ua".to_string(),
            // 同一 token：认证命名空间 → 同一份 rate/cache。
            Some("tok-rateshare".to_string()),
        )
    };
    let a = mk(&a_probe);
    let b = mk(&b_probe);

    let ha = ok(
        a.search_release(&DiscogsQuery {
            title: "RateShareDgRateA".into(),
            artist: None,
        }),
        "Discogs 实例 A 搜索失败",
    );
    assert_eq!(ha.len(), 1, "实例 A 应拿到预置结果");
    let hb = ok(
        b.search_release(&DiscogsQuery {
            title: "RateShareDgRateB".into(),
            artist: None,
        }),
        "Discogs 实例 B 搜索失败",
    );
    assert_eq!(hb.len(), 1, "实例 B 应拿到预置结果");
    assert_eq!(a_probe.count(), 1, "实例 A 必须恰好出网 1 次");
    assert_eq!(b_probe.count(), 1, "实例 B 必须恰好出网 1 次");

    // 认证 0.9 req/s → 1111ms 间隔；取 90%（1000ms）作下界。
    assert_gap_at_least(
        first_call_at(&a_probe, "实例 A"),
        first_call_at(&b_probe, "实例 B"),
        Duration::from_millis(1000),
        "两个 Discogs 认证实例必须共用同一速率预算（间距 ≈ 1111ms）",
    );
}

/// Cover Art Archive：两个独立实例共享同一 2 req/s 预算。
#[test]
fn coverart_two_instances_serialize_on_the_shared_rate_budget() {
    let body = r#"{"images":[{"front":true,"image":"https://img/rateshare.jpg"}]}"#;
    let a_probe = Probe::new(body);
    let b_probe = Probe::new(body);
    let base = "https://caa-rateshare.test".to_string();
    let a = CoverArtArchive::with_client(Box::new(a_probe.clone()), base.clone(), "ua".into());
    let b = CoverArtArchive::with_client(Box::new(b_probe.clone()), base, "ua".into());

    // 不同 mbid → 不同 URL → 两次都必须真的出网。
    let ia = ok(a.release_images("rateshare-rate-a"), "CAA 实例 A 请求失败");
    assert_eq!(ia.len(), 1, "实例 A 应拿到预置封面");
    let ib = ok(b.release_images("rateshare-rate-b"), "CAA 实例 B 请求失败");
    assert_eq!(ib.len(), 1, "实例 B 应拿到预置封面");
    assert_eq!(a_probe.count(), 1, "实例 A 必须恰好出网 1 次");
    assert_eq!(b_probe.count(), 1, "实例 B 必须恰好出网 1 次");

    assert_gap_at_least(
        first_call_at(&a_probe, "实例 A"),
        first_call_at(&b_probe, "实例 B"),
        Duration::from_millis(450),
        "两个 CAA 实例的首次请求必须共用同一速率预算（间距 ≈ 500ms）",
    );
}

// ---------------------------------------------------------------- 缓存：跨实例共享

/// iTunes：实例 A 写入后，实例 B（**自己的探针预置了另一份响应**）必须 0 次出网
/// 并拿到 A 的响应体。
///
/// 反向证据：若缓存退化为 per-instance，B 会调用自己的探针 → `count() == 1` 且
/// 拿到 `OwnOfB` → 两条断言同时红（变异自证见文件头）。
#[test]
fn itunes_second_instance_reads_first_instances_cache_without_http() {
    let a_probe = Probe::new(r#"{"resultCount":1,"results":[{"collectionName":"SharedByA"}]}"#);
    let b_probe = Probe::new(r#"{"resultCount":1,"results":[{"collectionName":"OwnOfB"}]}"#);
    let base = "https://itunes-rateshare-cache.test".to_string();
    let a = ITunes::with_client(Box::new(a_probe.clone()), base.clone(), "ua".into());
    let b = ITunes::with_client(Box::new(b_probe.clone()), base, "ua".into());

    let ha = ok(a.search_albums("rateshare-cache-it", 10), "实例 A 搜索失败");
    assert_eq!(ha.len(), 1, "实例 A 应拿到预置结果");
    assert_eq!(ha[0].album, "SharedByA");
    assert_eq!(a_probe.count(), 1, "实例 A 首次必须出网");

    let hb = ok(
        b.search_albums("rateshare-cache-it", 10),
        "实例 B 搜索失败（应命中共享缓存）",
    );
    assert_eq!(hb.len(), 1, "实例 B 应拿到结果");
    assert_eq!(hb[0].album, "SharedByA", "实例 B 必须读到 A 写入的缓存");
    assert_eq!(
        b_probe.count(),
        0,
        "实例 B 必须 0 次 HTTP（命中 A 写入的进程级共享缓存）"
    );
}

/// Discogs：同一 token（同一缓存键空间）下，实例 B 0 次出网且拿到 A 的响应。
#[test]
fn discogs_second_instance_reads_first_instances_cache_without_http() {
    let a_probe = Probe::new(r#"{"results":[{"id":7001,"title":"A - SharedByA"}]}"#);
    let b_probe = Probe::new(r#"{"results":[{"id":7002,"title":"B - OwnOfB"}]}"#);
    let mk = |probe: &Probe| {
        Discogs::with_client(
            Box::new(probe.clone()),
            "https://discogs-rateshare-cache.test".to_string(),
            "ua".to_string(),
            // 与限流用例不同的 token：独立缓存键，避免两个用例串味。
            Some("tok-rateshare-cache".to_string()),
        )
    };
    let a = mk(&a_probe);
    let b = mk(&b_probe);
    let q = DiscogsQuery {
        title: "RateShareDgCache".into(),
        artist: None,
    };

    let ha = ok(a.search_release(&q), "实例 A 搜索失败");
    assert_eq!(ha.len(), 1, "实例 A 应拿到预置结果");
    assert_eq!(ha[0].release_id, "7001");
    assert_eq!(a_probe.count(), 1, "实例 A 首次必须出网");

    let hb = ok(b.search_release(&q), "实例 B 搜索失败（应命中共享缓存）");
    assert_eq!(hb.len(), 1, "实例 B 应拿到结果");
    assert_eq!(
        hb[0].release_id, "7001",
        "实例 B 必须读到 A 写入的缓存（而不是自己的 7002）"
    );
    assert_eq!(
        b_probe.count(),
        0,
        "实例 B 必须 0 次 HTTP（命中 A 写入的进程级共享缓存）"
    );
}

/// Cover Art Archive：实例 B 0 次出网且拿到 A 写入的封面。
#[test]
fn coverart_second_instance_reads_first_instances_cache_without_http() {
    let a_probe =
        Probe::new(r#"{"images":[{"front":true,"image":"https://img/rateshare-a.jpg"}]}"#);
    let b_probe = Probe::new(r#"{"images":[{"front":true,"image":"https://img/own-of-b.jpg"}]}"#);
    let base = "https://caa-rateshare-cache.test".to_string();
    let a = CoverArtArchive::with_client(Box::new(a_probe.clone()), base.clone(), "ua".into());
    let b = CoverArtArchive::with_client(Box::new(b_probe.clone()), base, "ua".into());

    let ia = ok(a.release_images("rateshare-cache-mbid"), "实例 A 请求失败");
    assert_eq!(ia.len(), 1, "实例 A 应拿到预置封面");
    assert_eq!(ia[0].image, "https://img/rateshare-a.jpg");
    assert_eq!(a_probe.count(), 1, "实例 A 首次必须出网");

    let ib = ok(
        b.release_images("rateshare-cache-mbid"),
        "实例 B 请求失败（应命中共享缓存）",
    );
    assert_eq!(ib.len(), 1, "实例 B 应拿到封面");
    assert_eq!(
        ib[0].image, "https://img/rateshare-a.jpg",
        "实例 B 必须读到 A 写入的缓存"
    );
    assert_eq!(
        b_probe.count(),
        0,
        "实例 B 必须 0 次 HTTP（命中 A 写入的进程级共享缓存）"
    );
}

// ---------------------------------------------------------------- 注册表身份（确定性兜底）

/// `rate::shared` / `cache::shared` 的身份语义：同名 → 同一 `Arc`；不同名 → 不同。
///
/// 这是时间断言之外的确定性兜底：不依赖时钟、不受并行用例影响。
/// 本用例只观测**身份**（`Arc::ptr_eq`），不观测生效的 interval / TTL：
/// `RateLimiter::interval()` 带 `#[cfg(test)]`（integration 目标看不到），
/// `TtlCache` 没有 TTL 读法。但配置在 `new()` 里一次赋值、类型里没有 setter，
/// 所以「同名返回同一实例」已足以说明第二次传入的 per_sec / TTL 不会生效。
#[test]
fn shared_registry_is_identity_per_name_and_distinct_across_names() {
    let r1 = mt_sources::rate::shared("rateshare-identity-a", 2.0);
    let r2 = mt_sources::rate::shared("rateshare-identity-a", 99.0);
    assert!(
        Arc::ptr_eq(&r1, &r2),
        "同名两次必须返回同一个限流器（第二次的 per_sec 被忽略）"
    );
    let r3 = mt_sources::rate::shared("rateshare-identity-b", 2.0);
    assert!(!Arc::ptr_eq(&r1, &r3), "不同名必须是不同限流器");

    let c1 = mt_sources::cache::shared("rateshare-identity-a", Duration::from_secs(1));
    let c2 = mt_sources::cache::shared("rateshare-identity-a", Duration::from_secs(3600));
    assert!(
        Arc::ptr_eq(&c1, &c2),
        "同名两次必须返回同一个缓存（第二次的 TTL 被忽略）"
    );
    let c3 = mt_sources::cache::shared("rateshare-identity-b", Duration::from_secs(1));
    assert!(!Arc::ptr_eq(&c1, &c3), "不同名必须是不同缓存");
}

// ---------------------------------------------------------------- MusicBrainz（已有共享路径）

/// MusicBrainz：生产构造器 `with_client_shared` 的两个独立实例，共用
/// `musicbrainz::shared_rate()` 那一把 1 req/s 预算。
///
/// release（本 crate）与 recording（`mt-server`）共用同一预算的既有证据：
/// - `crates/mt-sources/src/musicbrainz.rs::recording_and_release_queries_use_the_same_shared_mb_rate`
/// - `crates/mt-server/src/musicbrainz.rs::recording_uses_the_shared_mb_rate_budget_and_single_ua`
///
/// 本用例只补「两个独立实例」这一层，且**不等待**（1 req/s 的真等待会拖慢套件）。
#[test]
fn musicbrainz_two_shared_instances_use_the_same_process_budget() {
    let base = "https://mb-rateshare.test".to_string();
    let a = MusicBrainz::with_client_shared(
        Box::new(Probe::new("{}")),
        base.clone(),
        MB_USER_AGENT.into(),
    );
    let b = MusicBrainz::with_client_shared(Box::new(Probe::new("{}")), base, MB_USER_AGENT.into());
    assert!(
        Arc::ptr_eq(a.rate(), b.rate()),
        "两个 MB 实例必须共用同一把进程级限流器"
    );
    assert!(
        Arc::ptr_eq(a.rate(), &mt_sources::musicbrainz::shared_rate()),
        "MB 实例必须用 musicbrainz::shared_rate() 那把（recording 复用的同一把）"
    );
}
