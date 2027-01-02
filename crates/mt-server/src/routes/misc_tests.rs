//! 从 `misc.rs` 拆出的内联测试模块（#1036，纯搬迁，行为零变更）。

use super::*;
use axum::body::{Body, to_bytes};
use axum::http::Request as HttpRequest;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

fn cand(source: &str, id: &str, title: &str, score: f64) -> matcher::MatchCand {
    matcher::MatchCand {
        source: source.into(),
        release_id: id.into(),
        title: title.into(),
        artist: Some("陆云舟".into()),
        album: None,
        year: None,
        track_count: None,
        score,
        duration_sec: None,
        track_no: None,
        breakdown: None,
        fusion: None,
    }
}

/// 七维都有值的构成：贡献之和等于总分，便于验证 API 口径没改。
fn full_breakdown(score: f32) -> mt_core::score::ScoreBreakdown {
    mt_core::score::ScoreBreakdown {
        title: score,
        artist: score,
        album: score,
        duration: score,
        track: score,
        trust: score,
        year: score,
        total: score,
        known: [true; 7],
    }
}

/// U3 契约：每个候选都带分字段构成（分数 + 权重 + 贡献 + 证据），不是只有一个候选有。
#[test]
fn match_payload_exposes_multi_candidate_field_breakdown() {
    let mut first = cand("musicbrainz", "mb1", "晚风", 0.92);
    first.breakdown = Some(full_breakdown(0.92));
    let mut second = cand("qq", "qq1", "晚风", 0.81);
    second.breakdown = Some(full_breakdown(0.81));
    let payload = match_payload(vec![first, second]);

    let items = payload["candidates"].as_array().expect("candidates 数组");
    assert_eq!(items.len(), 2);
    for (item, expected) in items.iter().zip([0.92_f64, 0.81]) {
        let detail = &item["score_breakdown"];
        assert!(
            (detail["total"].as_f64().unwrap_or(-1.0) - expected).abs() < 1e-5,
            "总分沿用候选分：{detail:?}"
        );
        let dims = detail["dimensions"].as_array().expect("dimensions 数组");
        assert_eq!(dims.len(), 7, "七个维度都要暴露：{dims:?}");
        let weight_sum: f64 = dims
            .iter()
            .map(|d| d["weight"].as_f64().unwrap_or(0.0))
            .sum();
        assert!(
            (weight_sum - 1.0).abs() < 1e-5,
            "权重合计仍是 1.0：{weight_sum}"
        );
        let contribution_sum: f64 = dims
            .iter()
            .map(|d| d["contribution"].as_f64().unwrap_or(0.0))
            .sum();
        assert!(
            (contribution_sum - expected).abs() < 1e-4,
            "贡献之和等于总分：{contribution_sum}"
        );
        for d in dims {
            assert!(d["field"].is_string());
            assert!(d["score"].is_number());
            assert!(d["known"].is_boolean());
            assert!(d["evidence"].is_array());
        }
    }
    let title = items[0]["score_breakdown"]["dimensions"]
        .as_array()
        .expect("dimensions")
        .iter()
        .find(|d| d["field"] == "title")
        .expect("标题维度");
    assert!(
        (title["score"].as_f64().unwrap_or(0.0) - 0.92).abs() < 1e-5,
        "标题维度暴露原始相似度：{title:?}"
    );
    assert!(
        title["evidence"]
            .as_array()
            .expect("证据数组")
            .iter()
            .any(|e| e["field"] == "title" && e["agree"] == 1 && e["conflict"] == 0),
        "标题证据来自另一个独立源：{title:?}"
    );
}

/// 指纹候选没有七维构成：必须显式为空，不能编造一份分数字段。
#[test]
fn match_payload_keeps_absent_breakdown_null() {
    let payload = match_payload(vec![cand("acoustid", "r1", "晚风", 0.98)]);
    let item = &payload["candidates"][0];
    assert!(
        item.as_object()
            .is_some_and(|m| m.contains_key("score_breakdown")),
        "字段必须存在，前端不用猜：{item:?}"
    );
    assert!(item["score_breakdown"].is_null(), "不能编造构成：{item:?}");
    assert_eq!(item["score"].as_f64(), Some(0.98), "旧字段保持不变");
}

/// #1031 第 3b-2 片 + 迭代 8：两个独立源给出相同字段时，候选与顶层都带融合置信度/分档
/// 与信任校准决策；`pick` 与原有分数口径不变。netease + qq 属低质源，一致也只得 review。
#[test]
fn match_payload_exposes_fusion_high_tier_for_agreeing_sources() {
    let mut a = cand("netease", "ne1", "晚风", 0.92);
    a.artist = Some("陆云舟".into());
    a.album = Some("晨雾岭".into());
    a.year = Some(2003);
    let mut b = cand("qq", "qq1", "晚风", 0.90);
    b.artist = Some("陆云舟".into());
    b.album = Some("晨雾岭".into());
    b.year = Some(2003);
    let payload = match_payload(vec![a, b]);
    assert_eq!(payload["fusion"]["tier"], "high");
    assert_eq!(payload["fusion"]["tier_label"], "高置信");
    assert_eq!(
        payload["fusion"]["calibrated_decision"], "review",
        "低质源（netease/qq）一致也不得 auto"
    );
    let title = payload["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields")
        .iter()
        .find(|f| f["field"] == "title")
        .expect("title 融合字段");
    assert_eq!(title["confidence"], 1.0);
    assert_eq!(title["tier"], "high");
    assert_eq!(title["calibrated_decision"], "review");
    let trust = title["winner_trust"].as_f64().expect("winner_trust 数字");
    assert!(
        (trust - 0.6).abs() < 1e-4,
        "netease 0.6 应为最高信任，实际 {trust}"
    );
    assert_eq!(title["trust_conflict"], false);
    assert!(
        title["sources"].as_array().is_some_and(|s| s.len() == 2),
        "融合 field 要保留两个支持来源：{title:?}"
    );
    for item in payload["candidates"].as_array().expect("candidates") {
        let fusion = &item["fusion"];
        assert_eq!(fusion["tier"], "high", "候选级融合档位：{item:?}");
        assert_eq!(fusion["confidence"], 1.0);
        assert_eq!(
            fusion["calibrated_decision"], "review",
            "候选级融合也要带出校准决策：{item:?}"
        );
    }
    assert_eq!(payload["pick"]["best"], serde_json::json!(0));
}

/// 迭代 8：高质源（musicbrainz 0.9 + discogs 0.9）一致 → 顶层/字段级/候选级均为 auto；
/// `/api/match` 仍不拿它改 `pick`。
#[test]
fn match_payload_calibrates_trusted_agreeing_sources_to_auto() {
    let mut a = cand("musicbrainz", "mb1", "晚风", 0.92);
    a.album = Some("晨雾岭".into());
    a.year = Some(2003);
    let mut b = cand("discogs", "dg1", "晚风", 0.90);
    b.album = Some("晨雾岭".into());
    b.year = Some(2003);
    let payload = match_payload(vec![a, b]);
    assert_eq!(payload["fusion"]["calibrated_decision"], "auto");
    let title = payload["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields")
        .iter()
        .find(|f| f["field"] == "title")
        .expect("title 融合字段");
    assert_eq!(title["calibrated_decision"], "auto");
    let trust = title["winner_trust"].as_f64().expect("winner_trust 数字");
    assert!(
        (trust - 0.9).abs() < 1e-4,
        "musicbrainz/discogs 0.9 应为最高信任，实际 {trust}"
    );
    assert_eq!(title["dissent_trust"], serde_json::Value::Null);
    assert_eq!(title["trust_conflict"], false);
    for item in payload["candidates"].as_array().expect("candidates") {
        assert_eq!(
            item["fusion"]["calibrated_decision"], "auto",
            "候选级融合也要带出 auto：{item:?}"
        );
    }
    assert_eq!(payload["pick"]["best"], serde_json::json!(0));
}

/// 冲突值必须留在融合字段的 alternatives 里；单源只能是低置信。
#[test]
fn match_payload_fusion_preserves_alternatives_and_single_source_low_tier() {
    let mut a = cand("netease", "ne1", "晚风", 0.92);
    a.artist = Some("陆云舟".into());
    a.album = Some("晨雾岭".into());
    a.year = Some(2003);
    let mut b = cand("qq", "qq1", "晚风 (Live)", 0.80);
    b.artist = Some("陆云舟".into());
    b.album = Some("晨雾岭".into());
    b.year = Some(2003);
    let payload = match_payload(vec![a.clone(), b]);
    let title = payload["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields")
        .iter()
        .find(|f| f["field"] == "title")
        .expect("title 融合字段");
    assert_eq!(title["confidence"], 0.5, "1:1 冲突标题融合置信度 0.5");
    assert!(
        title["alternatives"].as_array().is_some_and(|alts| alts
            .iter()
            .any(|a| a["source"] == "qq" && a["value"] == "晚风 (Live)")),
        "冲突值要留在 alternatives：{title:?}"
    );

    // 单源：四个字段都只有一票 → 0.5 低置信（不是高置信）。
    let single = match_payload(vec![a]);
    assert_eq!(single["fusion"]["tier"], "low");
    assert_eq!(single["candidates"][0]["fusion"]["tier"], "low");
    assert_eq!(single["candidates"][0]["fusion"]["confidence"], 0.5);
}

/// issue #7 契约：/api/match 的每个候选都带来源证据，pick 总带 margin。
#[test]
fn match_payload_exposes_evidence_and_margin() {
    let cands = vec![
        cand("musicbrainz", "mb1", "晚风", 0.92),
        cand("qq", "qq1", "晚风", 0.81),
    ];
    let payload = match_payload(cands);
    let items = payload["candidates"].as_array().expect("candidates 数组");
    assert_eq!(items.len(), 2);
    let evidence = items[0]["evidence"].as_array().expect("每个候选带证据");
    assert!(
        evidence
            .iter()
            .any(|e| e["field"] == "title" && e["agree"] == 1 && e["conflict"] == 0),
        "标题被第二个源证实：{evidence:?}"
    );
    assert!(
        payload["pick"]["margin"].is_number(),
        "margin 必须始终可见，不只在不确定的时候"
    );
}

/// 把 fmt 输出收进内存的 writer。普通 `with_default` 只作用于当前线程；
/// worker 线程里打的 warn 另靠 `global_log_capture` 安装的一次性全局 subscriber。
#[derive(Clone)]
struct CaptureWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 进程级日志捕获（只安装一次）。
///
/// 开库失败的 warn 现在打在 worker 线程里（R372-01：放到接收侧会因超时丢诊断），
/// 而 `with_default` 的 dispatcher 是线程局部的，捕获不到 worker 的日志。
/// 捕获器只收 WARN；并行用例的日志也会落进来，所以每条用例用唯一错误串认领自己那条。
fn global_log_capture() -> Arc<std::sync::Mutex<Vec<u8>>> {
    static BUF: std::sync::OnceLock<Arc<std::sync::Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
    BUF.get_or_init(|| {
        let buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || CaptureWriter(writer.clone()))
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .finish();
        // 若进程里已有别的全局 subscriber，捕获会失效——让依赖它的用例直接红，
        // 而不是静默通过。
        let _ = tracing::subscriber::set_global_default(subscriber);
        buf
    })
    .clone()
}

/// issue #365 修法 1：搜索线程独立开库失败 → 按「源关闭 → 跳过」返回空候选
/// （fail-closed），不置 `mark_busy`，并留下能区分「开库失败」与「用户关闭」的告警。
///
/// 变异鉴别（issue #378 修掉「恒真断言」后的口径）：
/// - 开库失败分支改成 `Err(..)`：`Ok(空候选)` 断言变红，熔断计数也会从 0 变 1；
/// - 删掉 `tracing::warn!`：捕获到的日志为空，告警断言变红；
/// - 失败分支**回退到另一条连接再搜索**：`open` 工厂第 2 次调用会交出一条
///   **可用**连接（见下面的注入），所以这种改法能编译过，`search_calls` 断言变红；
/// - 失败分支**重试开库**（不搜索）：`open_calls` 断言变红（不重试是契约）。
///
/// 注入的 `open` 为什么「先 Err、再给一条可用连接」：故障分支手里若拿不到
/// 第二条连接，「不得再搜索」就只是类型签名保证的恒真断言（issue #378 /
/// H-372-1）。让工厂第 2 次调用交出一条真连接，「失败后回退到另一条连接
/// 再搜索」才是**可编译的真实改坏形态**，断言对它才有鉴别力。
#[test]
fn match_mb_leg_open_failure_is_fail_closed_logged_and_keeps_mb_usable() {
    let logs = global_log_capture();
    let token = "injected: R365 immediate open failure";
    let search_calls = Arc::new(AtomicUsize::new(0));
    let busy_calls = Arc::new(AtomicUsize::new(0));
    let open_calls = Arc::new(AtomicUsize::new(0));
    let q = mt_sources::ReleaseQuery {
        title: "晚风".into(),
        artist: Some("陆云舟".into()),
    };

    let (search_probe, busy_probe, open_probe) =
        (search_calls.clone(), busy_calls.clone(), open_calls.clone());
    let out = mb_search_leg_with(
        &q,
        "陆云舟 - 晚风.flac",
        false,
        MB_SEARCH_BUDGET,
        move || {
            let n = open_probe.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(token.to_string());
            }
            // 第 2 次调用交出一条**可用**连接：这样「失败分支回退到另一条连接
            // 再搜索」才是可编译的真实改坏形态，下面的断言对它才有鉴别力。
            rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())
        },
        move |_conn, _q| -> Result<Vec<matcher::MatchCand>, String> {
            search_probe.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        },
        move |_secs| {
            busy_probe.fetch_add(1, Ordering::SeqCst);
        },
    );

    // 先断言「不置 busy」：开库失败一旦被当成 MB 连不上，会熔断两分钟，
    // 这是这条分支最危险的静默副作用，比返回结构更该先钉住。
    assert_eq!(
        busy_calls.load(Ordering::SeqCst),
        0,
        "开库失败不是「MB 连不上」，不得触发 mark_busy 熔断"
    );
    // 「不得再搜索」：失败分支若能拿到另一条连接（工厂第 2 次调用会给出一条
    // 可用连接），就必须**不**拿它去搜索——否则等于绕过源开关。这条断言现在
    // 对应一个可编译的真实改坏形态（issue #378），不再是类型签名保证的恒真断言。
    assert_eq!(
        search_calls.load(Ordering::SeqCst),
        0,
        "开库失败时不能再去搜索（否则等于绕过源开关）"
    );
    // 只开一次库：失败分支必须就地 fail-closed，既不重试、也不回退去开第二条连接。
    assert_eq!(
        open_calls.load(Ordering::SeqCst),
        1,
        "开库失败必须就地 fail-closed：只开一次，不重试也不回退到另一条连接"
    );
    let cands = out.expect("开库失败必须按「源关闭 → 跳过」返回 Ok(空候选)，不能变成错误");
    assert!(cands.is_empty(), "fail-closed 不得凭空造候选：{cands:?}");
    let bytes = logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(
        text.contains(token),
        "开库失败必须留诊断（用唯一错误串认领本次的 warn）：{text:?}"
    );
    assert!(
        text.contains("mt_server::match"),
        "告警必须带固定 target 便于检索，实际日志：{text:?}"
    );
    assert!(
        text.contains("开库失败") && text.contains("不是用户在设置里关闭"),
        "告警要说明是开库失败而不是用户关闭，实际日志：{text:?}"
    );
}

/// 对照组（变异鉴别）：开库成功时必须真的用这条连接去搜索。
/// 若把分支改成「恒关闭」（无论开库成败都返回空），本用例变红。
#[test]
fn match_mb_leg_searches_on_the_connection_it_opens() {
    let q = mt_sources::ReleaseQuery {
        title: "晚风".into(),
        artist: Some("陆云舟".into()),
    };
    let opened = Arc::new(AtomicUsize::new(0));
    let probe = opened.clone();
    let out = mb_search_leg_with(
        &q,
        "x.flac",
        false,
        MB_SEARCH_BUDGET,
        move || {
            probe.fetch_add(1, Ordering::SeqCst);
            let c = rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())?;
            // 标记表：搜索闭包必须拿到**这一条**连接，而不是别的连接。
            c.execute_batch("CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('leg-open');")
                .map_err(|e| e.to_string())?;
            Ok(c)
        },
        |c, _q| {
            let marker: String = c
                .query_row("SELECT v FROM marker", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert_eq!(marker, "leg-open", "搜索必须使用 open 返回的那条连接");
            Ok(vec![cand("musicbrainz", "rel-leg", "晚风", 0.9)])
        },
        |_secs| panic!("开库成功、搜索正常时不该触发熔断"),
    );

    assert_eq!(
        opened.load(Ordering::SeqCst),
        1,
        "独立连接工厂必须被调用一次"
    );
    let got = out.expect("开库成功、搜索正常时必须原样返回候选");
    assert_eq!(got.len(), 1, "候选必须透传：{got:?}");
    assert_eq!(got[0].release_id, "rel-leg");
}

/// R372-01：`open` 慢过预算才失败时，诊断仍必须留下。
///
/// 缺陷形态：warn 若打在接收侧，预算一到调用方先走 `Err(_)` 超时分支，
/// `ConfigDbUnavailable` 被丢弃 ⇒ 用户只看到「MusicBrainz 超时」+ `mark_busy(120)`，
/// 日志为空。这里用 50ms 预算 + 150ms 才失败的 open 复现该边界（不真等 8 秒）。
///
/// 变异鉴别：
/// - 删掉 worker 内的 warn：本用例红（日志里没有本次的唯一错误串）；
/// - 把 warn 挪回接收侧：超时分支先返回，worker 的失败结果没人收，本用例红。
#[test]
fn match_mb_leg_slow_open_failure_still_warns_after_receiver_timeout() {
    let logs = global_log_capture();
    let token = "injected: R372-01 slow open failure";
    let q = mt_sources::ReleaseQuery {
        title: "晚风".into(),
        artist: Some("陆云舟".into()),
    };
    let out = mb_search_leg_with(
        &q,
        "x.flac",
        false,
        std::time::Duration::from_millis(50),
        move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            Err(token.to_string())
        },
        |_conn, _q| -> Result<Vec<matcher::MatchCand>, String> {
            panic!("开库失败时不得搜索")
        },
        |_secs| {},
    );
    assert!(
        matches!(out, Err(ref e) if e.contains("超时")),
        "调用方必须先命中超时分支（这正是旧实现丢诊断的路径）：{out:?}"
    );

    // worker 在 150ms 后才失败并打日志；轮询等它，不固定睡。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let text = loop {
        let bytes = logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.contains(token) || std::time::Instant::now() > deadline {
            break text;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(
        text.contains(token),
        "开库失败即使晚于预算也必须留诊断（warn 要打在失败发生点）：{text:?}"
    );
    assert!(
        text.contains("mt_server::match"),
        "慢开库失败的告警也必须带 target：{text:?}"
    );
}

/// issue #365 关联项：`/api/match` 在 MB 关闭时保持既有 409（code=2）语义，
/// 且不进入搜索线程。这里走真实 router + 真实 handler，钉住现状。
#[tokio::test]
async fn match_returns_409_when_mb_disabled() {
    let dir = std::env::current_dir()
        .expect("current_dir")
        .join("target/tmp-test/mt-server-match-409");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).expect("migrated db");
    let mut list = crate::sources::defaults();
    list.iter_mut()
        .find(|s| s.id == "musicbrainz")
        .expect("defaults 含 MusicBrainz")
        .enabled = false;
    crate::sources::save(&conn, &list).expect("save sources");
    let db = Arc::new(std::sync::Mutex::new(conn));
    let state = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(Auth::new(Some("t".into()), None, false)),
        jobs: crate::JobHub::new(db),
        cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    let res = crate::routes::build(state)
        .oneshot(
            HttpRequest::post("/api/match")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"track_id":1}"#))
                .expect("request"),
        )
        .await
        .expect("response");

    assert_eq!(
        res.status(),
        StatusCode::CONFLICT,
        "MB 关闭必须保持既有 409，而不是 200 空候选或 5xx"
    );
    let body = to_bytes(res.into_body(), 1_000_000)
        .await
        .expect("body bytes");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON 错误体");
    assert_eq!(json["code"], 2, "既有错误码要保持：{json:?}");
    assert!(
        json["message"]
            .as_str()
            .is_some_and(|m| m.contains("MusicBrainz")),
        "错误信息要指出是 MB 源被禁用：{json:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P5：不存在的曲目走 `/api/match` 必须按语义回 404「曲目不存在」，
/// 不能再落到 `query_for` 被报成 400「曲目没有标签，无法匹配」；
/// 存在的曲目缺标签时保持 400（那是真实的标签缺失，不是路径错误）。
#[tokio::test]
async fn match_returns_404_for_nonexistent_track_and_400_for_missing_tags() {
    let dir = std::env::current_dir()
        .expect("current_dir")
        .join("target/tmp-test")
        .join(format!("mt-server-match-404-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).expect("migrated db");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, '占位库', '/<LOCAL_WORK>')",
        [],
    )
    .expect("library");
    conn.execute(
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (2, 1, 'k2', '占位歌手 - 占位曲名.flac')",
        [],
    )
    .expect("track");
    let db = Arc::new(std::sync::Mutex::new(conn));
    let state = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(Auth::new(Some("t".into()), None, false)),
        jobs: crate::JobHub::new(db),
        cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    let app = crate::routes::build(state);
    let post = |track_id: i64| {
        app.clone().oneshot(
            HttpRequest::post("/api/match")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(Body::from(format!(r#"{{"track_id":{track_id}}}"#)))
                .expect("request"),
        )
    };

    let res = post(999_999_999).await.expect("response");
    assert_eq!(res.status(), StatusCode::NOT_FOUND, "不存在的曲目应回 404");
    let body = to_bytes(res.into_body(), 1_000_000).await.expect("body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON 错误体");
    assert_eq!(json["code"], 2, "{json:?}");
    assert!(
        json["message"]
            .as_str()
            .is_some_and(|m| m.contains("曲目不存在")),
        "错误信息应说明曲目不存在：{json:?}"
    );

    let res = post(2).await.expect("response");
    assert_eq!(
        res.status(),
        StatusCode::BAD_REQUEST,
        "存在的曲目缺标签仍是 400，不能一并改成 404"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 迭代 7：`/api/match` 的融合视图必须接本地现值（`mt_sources::fuse::Current`）。
///
/// 走真实 router + 真实 handler：本地已有且与候选一致的字段（title/artist/year）
/// 按 `Current` 语义不再进入融合建议，只有与现值不同的 album 被提出；结果与
/// 直接调 `fuse_candidates` 一致。指纹缓存命中让请求零网络、确定性。
#[tokio::test]
async fn match_route_fusion_filters_fields_against_local_current() {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::current_dir()
        .expect("current_dir")
        .join("target/tmp-test")
        .join(format!(
            "mt-server-match-current-{}-{seq}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let db_path = dir.join("match-current.db");
    let conn = mt_db::open_migrated(&db_path).expect("migrated db");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, '占位库', '/<LOCAL_WORK>')",
        [],
    )
    .expect("library");
    conn.execute(
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (1, 1, 'k', '占位歌手 - 占位曲名.flac')",
        [],
    )
    .expect("track");
    // 本地现值：title / artist / year 与候选一致，album 与候选不同。
    conn.execute(
        "INSERT INTO tag (track_id, title, artist, album, year)
         VALUES (1, '占位曲名', '占位歌手', '占位专辑乙', 2001)",
        [],
    )
    .expect("tag");

    // 指纹缓存命中：`api_match` 在 0.9 以上的快路径直接返回这一条候选，零网络。
    crate::config::save(&conn, "acoustid.enabled", Some("1")).expect("enable acoustid");
    crate::config::save(&conn, "acoustid.key", Some("占位测试 key")).expect("acoustid key");
    let fp = "AQADtPlaceholderFingerprint";
    conn.execute(
        "INSERT INTO fingerprint (track_id, kind, fp) VALUES (1, 'chromaprint', ?1)",
        rusqlite::params![fp],
    )
    .expect("fingerprint");
    let hit = crate::acoustid::LookupResult {
        acoustid_id: "占位-acoustid".into(),
        score: 0.98,
        recording_id: None,
        title: Some("占位曲名".into()),
        artist: Some("占位歌手".into()),
        album: Some("占位专辑甲".into()),
        year: Some(2001),
    };
    conn.execute(
        "INSERT INTO acoustid_cache (track_id, fp_hash, status, payload, fetched_at)
         VALUES (1, ?1, 'hit', ?2, unixepoch())",
        rusqlite::params![
            crate::acoustid::hash_fp(fp),
            serde_json::to_string(&hit).expect("payload json"),
        ],
    )
    .expect("acoustid cache");

    let local = matcher::local_meta(&conn, 1);
    let current = matcher::current_from_meta(&local);
    let direct_cand = mt_sources::SourceCandidate {
        source_id: "acoustid".into(),
        external_id: String::new(),
        title: Some("占位曲名".into()),
        artist: Some("占位歌手".into()),
        album: Some("占位专辑甲".into()),
        year: Some(2001),
        track_count: None,
        duration_sec: None,
        isrc: None,
        cover_urls: Vec::new(),
        score_hint: 0.0,
        raw: serde_json::Value::Null,
    };
    let expected_fusion = serde_json::to_value(matcher::fused_field_views(
        &mt_sources::fuse::fuse_candidates(&[direct_cand], &current),
    ))
    .expect("expected fusion json");

    let db = Arc::new(std::sync::Mutex::new(conn));
    let state = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(Auth::new(Some("t".into()), None, false)),
        jobs: crate::JobHub::new(db),
        cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    let res = crate::routes::build(state)
        .oneshot(
            HttpRequest::post("/api/match")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"track_id":1}"#))
                .expect("request"),
        )
        .await
        .expect("response");

    assert_eq!(res.status(), StatusCode::OK, "指纹快路径应返回 200");
    let body = to_bytes(res.into_body(), 1_000_000)
        .await
        .expect("body bytes");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON body");
    assert_eq!(
        json["candidates"].as_array().map(|a| a.len()),
        Some(1),
        "指纹候选不得丢：{json:?}"
    );
    let fields = json["fusion"]["fields"]
        .as_array()
        .expect("fusion.fields 数组");
    assert_eq!(
        fields.len(),
        1,
        "只有与本地现值不同的 album 应被提出（title/artist/year 与现值一致）：{fields:?}"
    );
    assert_eq!(
        fields[0]["field"], "album",
        "被提出的字段必须是 album：{fields:?}"
    );
    assert_eq!(fields[0]["value"], "占位专辑甲");
    assert!(
        fields
            .iter()
            .all(|f| f["field"] != "title" && f["field"] != "artist" && f["field"] != "year"),
        "与本地现值一致的字段不得进入融合建议：{fields:?}"
    );
    assert_eq!(
        json["fusion"]["fields"], expected_fusion,
        "路由融合视图必须与直接调 fuse_candidates 一致"
    );
    assert_eq!(json["fusion"]["tier"], "low");
    assert_eq!(
        json["fusion"]["calibrated_decision"], "review",
        "单源 acoustid（support=1）只能 review，不得 auto：{json:?}"
    );
    assert_eq!(fields[0]["calibrated_decision"], "review");
    assert_eq!(fields[0]["winner_trust"].as_f64(), Some(1.0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stalled_workers_thresholds_are_strict_and_ignore_null_beats() {
    let wd = crate::watchdog::WatchdogStats::default();
    let workers = serde_json::json!({"fp": 120, "tags": 121, "scrape": null});
    assert_eq!(
        stalled_workers(&workers, 120, &wd),
        vec!["tags".to_string()],
        "等于阈值不算停滞（>），未启动（null）不报"
    );
    let fresh = serde_json::json!({"fp": null, "tags": null, "scrape": null});
    assert!(
        stalled_workers(&fresh, 120, &wd).is_empty(),
        "心跳从未上报（未启动）不能判停滞"
    );
    let all = serde_json::json!({"fp": 121, "tags": 121, "scrape": 121});
    assert_eq!(
        stalled_workers(&all, 120, &wd),
        vec!["fp".to_string(), "tags".to_string(), "scrape".to_string()]
    );
}

/// 手工构造看门狗统计（`by_kind` 走默认全零，本组用例只关心进程级判定）。
fn wd_stats(
    active: usize,
    last_timeout_age_secs: Option<u64>,
    last_success_age_secs: Option<u64>,
) -> crate::watchdog::WatchdogStats {
    crate::watchdog::WatchdogStats {
        active,
        last_timeout_age_secs,
        last_success_age_secs,
        ..Default::default()
    }
}

/// #1024 残留：看门狗槽位饱和本身不再构成停滞——只有「真挂住」才进名单。
/// 45 分钟 NAS 长跑里 active=64 触发了一次误报 503（verify-4d §4.2），
/// 当时 worker 心跳 12s 内还在推进；这条用例钉住那个形态不得再报。
#[test]
fn stalled_workers_watchdog_reports_only_true_hangs() {
    let workers = serde_json::json!({"fp": 1, "tags": 1, "scrape": 1});
    // 饱和但最近 1 秒还有成功返回 = 仍在推进，不进名单。
    let progressing = wd_stats(crate::watchdog::MAX_ACTIVE, Some(1), Some(1));
    assert!(
        stalled_workers(&workers, 300, &progressing).is_empty(),
        "槽位饱和但仍在推进不能报 watchdog 停滞（这就是那次 503 误报）"
    );
    // 没饱和、最近也没有成功返回，但超时比成功更早 = 空闲，不报。
    assert!(
        stalled_workers(&workers, 300, &wd_stats(0, Some(5000), Some(4000))).is_empty(),
        "空闲（超时早于成功）不报"
    );
    // 新进程刚起步（从未成功过，成功基线=启动至今 2 秒）不报。
    assert!(
        stalled_workers(&workers, 300, &wd_stats(8, Some(1), Some(2))).is_empty(),
        "刚起步的超时不能立刻判挂"
    );
    // 饱和且 300 秒内零成功 = 真挂住。
    assert_eq!(
        stalled_workers(
            &workers,
            300,
            &wd_stats(crate::watchdog::MAX_ACTIVE, Some(1), Some(400))
        ),
        vec!["watchdog".to_string()],
        "槽位持续饱和且零成功必须报 watchdog"
    );
    // 没饱和但持续超时、零成功（例如拷贝名额被没返回的读占满）也必须报。
    assert_eq!(
        stalled_workers(&workers, 300, &wd_stats(8, Some(10), Some(400))),
        vec!["watchdog".to_string()],
        "持续超时零成功即使槽位没满也要报"
    );
}

/// deep health 的输入快照（默认全健康；用例按需覆盖字段）。
fn deep_ctx(wd: crate::watchdog::WatchdogStats) -> HealthDeepCtx {
    HealthDeepCtx {
        version: "test",
        read_only: false,
        db_ok: true,
        db_ms: 5,
        workers_age: serde_json::json!({"fp": null, "tags": null, "scrape": null}),
        stale_secs: 300,
        wd,
        shutting_down: false,
        journal_recovered: 0,
        journal_suspicious: 0,
    }
}

/// #1024 残留的核心行为：饱和但仍在推进 → HTTP 200 + degraded + 说明，不再 503。
#[test]
fn health_deep_payload_reports_saturated_progressing_as_degraded_200() {
    // verify-4d §4.2 的实测形态：active=64、超时风暴，但 worker 心跳 12 秒内
    // 还在推进、看门狗最近 1 秒还有成功返回。
    let wd = crate::watchdog::WatchdogStats {
        active: crate::watchdog::MAX_ACTIVE,
        timed_out: 190,
        last_timeout_age_secs: Some(1),
        last_success_age_secs: Some(1),
        ..Default::default()
    };
    let mut ctx = deep_ctx(wd);
    ctx.workers_age = serde_json::json!({"fp": 0, "tags": 12, "scrape": 2});
    let (body, status) = health_deep_payload(&ctx);
    assert_eq!(status, StatusCode::OK, "饱和但仍在推进不得再回 503");
    assert_eq!(body["ok"], false, "但也不是 ok：degraded 要如实暴露");
    assert_eq!(body["status"], "degraded");
    assert_eq!(body["stalled"], serde_json::json!([]), "不能误报 stalled");
    assert_eq!(body["watchdog"]["saturated"], true);
    assert_eq!(body["watchdog"]["stalled"], false);
    assert_eq!(body["watchdog"]["last_success_age_secs"], 1);
    let note = body["watchdog"]["note"].as_str().unwrap_or_default();
    assert!(note.contains("降级"), "说明要讲清这是降级不是停滞：{note}");
}

/// 真挂住（饱和且零成功）必须保持 503 + stalled 名单 —— 修误报不能把真报修没。
#[test]
fn health_deep_payload_keeps_503_for_real_watchdog_hang() {
    let wd = wd_stats(crate::watchdog::MAX_ACTIVE, Some(1), Some(400));
    let (body, status) = health_deep_payload(&deep_ctx(wd));
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "真挂住必须保持 503"
    );
    assert_eq!(body["ok"], false);
    assert_eq!(body["status"], "degraded");
    assert_eq!(body["stalled"], serde_json::json!(["watchdog"]));
    assert_eq!(body["watchdog"]["stalled"], true);
    assert!(
        body["watchdog"]["note"]
            .as_str()
            .unwrap_or_default()
            .contains("停滞")
    );
}

/// 与看门狗无关的既有 503 语义保持不变：db 探针失败/过慢、worker 心跳超时。
#[test]
fn health_deep_payload_keeps_503_for_db_and_worker_failures() {
    let mut ctx = deep_ctx(crate::watchdog::WatchdogStats::default());
    ctx.db_ok = false;
    let (body, status) = health_deep_payload(&ctx);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["ok"], false);
    assert_eq!(body["status"], "degraded");

    let mut ctx = deep_ctx(crate::watchdog::WatchdogStats::default());
    ctx.db_ms = 1200;
    let (_, status) = health_deep_payload(&ctx);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "db 过慢仍是 503");

    let mut ctx = deep_ctx(crate::watchdog::WatchdogStats::default());
    ctx.workers_age = serde_json::json!({"fp": 320, "tags": 1, "scrape": 1});
    let (body, status) = health_deep_payload(&ctx);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["stalled"], serde_json::json!(["fp"]));
}

/// 响应体形状契约：既有字段（nas-soak.ps1 与前端 HealthDeepDto 依赖）全部保留，
/// 新字段（按调用点分类）按固定顺序暴露。
#[test]
fn health_deep_payload_keeps_legacy_fields_and_exposes_by_kind() {
    let wd = crate::watchdog::WatchdogStats {
        active: 3,
        timed_out: 7,
        last_timeout_age_secs: Some(20),
        last_success_age_secs: Some(2),
        by_kind: crate::watchdog::WatchdogKind::ALL
            .iter()
            .enumerate()
            .map(|(i, k)| crate::watchdog::KindStats {
                kind: k.as_str(),
                active: 1,
                attempts: i as u64 + 1,
                timeouts: if i == 1 { 2 } else { 0 },
                slot_timeouts: if i == 1 { 1 } else { 0 },
            })
            .collect(),
    };
    let (body, status) = health_deep_payload(&deep_ctx(wd));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["status"], "ok");
    for key in [
        "version",
        "read_only",
        "db_ok",
        "db_ms",
        "workers_age_secs",
        "stalled",
        "shutting_down",
        "journal_recovered",
        "journal_suspicious",
    ] {
        assert!(body.get(key).is_some(), "既有字段 {key} 不能丢：{body}");
    }
    for key in ["active", "timed_out", "last_timeout_age_secs"] {
        assert!(
            body["watchdog"].get(key).is_some(),
            "watchdog.{key} 不能丢：{}",
            body["watchdog"]
        );
    }
    assert_eq!(body["watchdog"]["active"], 3);
    assert_eq!(body["watchdog"]["timed_out"], 7);
    assert_eq!(body["watchdog"]["last_timeout_age_secs"], 20);
    assert_eq!(body["watchdog"]["last_success_age_secs"], 2);
    assert_eq!(body["watchdog"]["saturated"], false);
    assert_eq!(body["watchdog"]["stalled"], false);
    assert!(body["watchdog"]["note"].is_null(), "健康时不需要说明");

    let by_kind = body["watchdog"]["by_kind"]
        .as_array()
        .expect("by_kind 必须是数组");
    assert_eq!(by_kind.len(), crate::watchdog::WatchdogKind::COUNT);
    let want: Vec<&str> = crate::watchdog::WatchdogKind::ALL
        .iter()
        .map(|k| k.as_str())
        .collect();
    let got: Vec<&str> = by_kind
        .iter()
        .map(|k| k["kind"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(got, want, "by_kind 顺序与 WatchdogKind::ALL 一致");
    assert_eq!(by_kind[0]["attempts"], 1);
    assert_eq!(by_kind[1]["timeouts"], 2);
    assert_eq!(
        by_kind[1]["slot_timeouts"], 1,
        "等槽位超时要能在 by_kind 里看到"
    );
    for k in by_kind {
        for key in ["active", "attempts", "timeouts", "slot_timeouts"] {
            assert!(k[key].is_u64(), "by_kind.{key} 必须是数字：{k}");
        }
    }
}

/// 走真实 router 的契约测试：deep healthz 的新字段真的从 handler 冒出来。
/// 看门狗统计是进程级全局、无法注入，这里只断言形状与「503 ⟺ 探针失败/停滞」
/// 的自洽，不断言具体数值（并发跑的看门狗单元测试会改这些全局计数）。
#[tokio::test]
async fn healthz_deep_exposes_watchdog_by_kind_over_http() {
    let dir = std::env::current_dir()
        .expect("current_dir")
        .join("target/tmp-test/mt-server-healthz-deep");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    let db_path = dir.join("t.db");
    let conn = mt_db::open_migrated(&db_path).expect("migrated db");
    let db = Arc::new(std::sync::Mutex::new(conn));
    let state = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(Auth::new(None, None, false)),
        jobs: crate::JobHub::new(db),
        cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    let res = crate::routes::build(state)
        .oneshot(
            HttpRequest::get("/healthz?deep=1")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = res.status();
    let body = to_bytes(res.into_body(), 1_000_000)
        .await
        .expect("body bytes");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("deep health JSON");

    let by_kind = json["watchdog"]["by_kind"]
        .as_array()
        .expect("deep healthz 必须暴露 watchdog.by_kind");
    assert_eq!(by_kind.len(), crate::watchdog::WatchdogKind::COUNT);
    for (k, kind) in by_kind
        .iter()
        .zip(crate::watchdog::WatchdogKind::ALL.iter())
    {
        assert_eq!(k["kind"], kind.as_str());
        assert!(k["active"].is_u64());
        assert!(k["attempts"].is_u64());
        assert!(k["timeouts"].is_u64());
        assert!(k["slot_timeouts"].is_u64());
    }
    assert!(
        json["watchdog"]["saturated"].is_boolean()
            && json["watchdog"]["stalled"].is_boolean()
            && json["watchdog"]["last_success_age_secs"].is_u64(),
        "饱和/停滞/最近成功必须如实暴露：{}",
        json["watchdog"]
    );
    // 与生产口径完全一致的自洽性：探针健康且无停滞 ⇒ 200，否则 503。
    let stalled = json["stalled"].as_array().cloned().unwrap_or_default();
    let db_ok = json["db_ok"].as_bool().unwrap_or(false);
    let db_ms = json["db_ms"].as_u64().unwrap_or(0);
    if db_ok && db_ms < 1000 && stalled.is_empty() {
        assert_eq!(status, StatusCode::OK);
    } else {
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "stalled={stalled:?} db_ok={db_ok} db_ms={db_ms}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 预算覆盖的串行锁（R399-L1，仅测试态）：`millis()` 取到后存进守卫，
/// 守卫析构时（字段析构）释放。并发使用者在这里排队，而不是在彼此的
/// 超时窗口里覆盖预算。锁中毒说明上一个持有者在 `millis()` 的 panic 里
/// unwind，用 `into_inner` 恢复，与 `crate::musicbrainz::busy_state_guard`
/// 同一口径。
static SEARCH_BUDGET_OVERRIDE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 测试用搜索腿预算覆盖（RAII 恢复）。只有走真实 router 的那条用例需要它。
/// R399-L1：`millis()` 先取进程级串行锁并把它存进守卫，因此并发使用者会
/// 排队。R399-M2：静态值用 CAS 从 0 占用，占不到就响亮失败且不改写静态。
struct SearchBudgetOverride {
    prev: u64,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl SearchBudgetOverride {
    fn millis(ms: u64) -> Self {
        // 先取串行锁（R399-L1）：并发使用者在这里排队，不会在别人的超时
        // 窗口里覆盖预算。锁中毒时恢复内部值继续——与 busy_state_guard 同口径。
        // 注意：这把锁不可重入，同一线程再取第二个守卫会阻塞（死锁），所以误用
        // 路径由下面的用例直接占住静态来验，而不是真的持两个守卫。
        let lock = SEARCH_BUDGET_OVERRIDE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 再 CAS 占位（R399-M2）：`swap` 会先写再断言，误用路径上第一个使用者
        // 的 60000 已被改成 1000，而误用者没有 RAII 实例，静态要等前者的
        // `Drop` 才回到 0。CAS 失败时静态原样保留，只 panic 报出当前占用值。
        let prev = MB_SEARCH_BUDGET_OVERRIDE_MS
            .compare_exchange(0, ms, Ordering::SeqCst, Ordering::SeqCst)
            .unwrap_or_else(|cur| {
                panic!(
                    "搜索腿预算覆盖已被 {cur}ms 占用：同一时刻只允许一个使用者\
                     （否则并发用例会在彼此的超时窗口里跑）"
                )
            });
        Self { prev, _lock: lock }
    }
}

impl Drop for SearchBudgetOverride {
    fn drop(&mut self) {
        // 先写回旧值，再由字段析构释放串行锁（`Drop::drop` 跑在字段之前）。
        MB_SEARCH_BUDGET_OVERRIDE_MS.store(self.prev, Ordering::SeqCst);
    }
}

/// issue #395 / R399-M2：预算覆盖是**进程级**的测试状态。静态已被占用时，CAS
/// 必须**失败且不改写**前者的值——`swap` 在断言之前时，误用动作本身会把 60000
/// 改成 1000，而误用者没有 RAII 实例，静态要等第一个使用者的 `Drop` 才回到 0：
/// 保护反而破坏了被保护的状态。
///
/// 这里把静态直接占成 60000ms，模拟「前一个使用者的值尚未恢复」，再取一次
/// 覆盖。注意口径（评审 BM-L2）：**真实**的并发第二使用者不会走到这条分支——
/// 它会在串行锁上排队，等前一个守卫 `Drop` 把静态复位后 CAS 成功（安全但不
/// 响亮）；同线程重复获取则是阻塞而不是 panic。本用例覆盖的是「静态已被占用
/// 时 CAS 失败」这条分支：失败是响亮的，且失败路径没有改写静态。
///
/// 与 `match_open_failure_on_real_route_...` 串行：两者都持
/// `busy_state_guard()`（那条用例本来就用它独占进程级熔断状态）。本用例直接
/// 写静态、绕过了 `SearchBudgetOverride` 的串行锁，所以仍需这把守卫把它和
/// 真正持守卫的用例隔开，否则它可能撞上一个尚未恢复的值。
#[test]
fn cas_failure_keeps_the_occupied_budget_value_intact() {
    let _busy = crate::musicbrainz::busy_state_guard();
    // 占位用 RAII 复位：断言失败或 panic 时也把静态还原成 0，不污染后续用例。
    struct Occupied;
    impl Drop for Occupied {
        fn drop(&mut self) {
            MB_SEARCH_BUDGET_OVERRIDE_MS.store(0, Ordering::SeqCst);
        }
    }
    let _occupied = Occupied;
    MB_SEARCH_BUDGET_OVERRIDE_MS.store(60_000, Ordering::SeqCst);

    let second = std::panic::catch_unwind(|| SearchBudgetOverride::millis(1_000));
    let payload = match second {
        Ok(_) => panic!("第二个预算覆盖使用者必须立刻失败，而不是静默覆盖前者的值"),
        Err(payload) => payload,
    };
    let msg = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("<非字符串 panic>");
    assert!(
        msg.contains("60000"),
        "失败信息要指出当前已被占用的值：{msg:?}"
    );
    assert_eq!(
        MB_SEARCH_BUDGET_OVERRIDE_MS.load(Ordering::SeqCst),
        60_000,
        "失败的第二使用者不得覆盖第一个使用者的预算值（先 swap 再断言会留下 1000）"
    );
}

/// R399-L1：静态是进程级状态，覆盖作用域结束后必须回到 0（= 用生产常量），
/// 否则后续用例会继承一个假的预算值。顺带钉住串行锁确实在整个作用域内被持有，
/// 而不是只在 `millis()` 里短暂取放。
///
/// 与另外两条覆盖用例串行：`busy_state_guard` 让本用例与直接写静态的误用
/// 用例、以及走真实 router 的那条用例不会互相踩（获取顺序固定为
/// `busy_state_guard` → 预算串行锁）。
#[test]
fn search_budget_override_restores_static_to_zero_after_scope() {
    let _busy = crate::musicbrainz::busy_state_guard();
    {
        let _budget = SearchBudgetOverride::millis(60_000);
        assert_eq!(
            MB_SEARCH_BUDGET_OVERRIDE_MS.load(Ordering::SeqCst),
            60_000,
            "覆盖作用域内静态应是指定值"
        );
        assert!(
            matches!(
                SEARCH_BUDGET_OVERRIDE_LOCK.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ),
            "守卫必须在整个作用域内持有串行锁（被占用的具体形态必须是 WouldBlock，\
             不能把中毒误当成本用例要钉的「被持有」），否则并发使用者会互相覆盖"
        );
    }
    assert_eq!(
        MB_SEARCH_BUDGET_OVERRIDE_MS.load(Ordering::SeqCst),
        0,
        "覆盖作用域结束后必须恢复成 0，否则后续用例会继承一个假的预算"
    );
}

/// M-372-2（接线无测试）：`mb_search_leg_with` 的几条用例都直接调私有函数
/// 并注入假实现；真正的接线在 `api_match`（`mt_db::open(&db_path)` /
/// `matcher::search` / `mark_busy`）。接线接错时那些用例仍全绿，
/// 所以这里补一条走**真实 router** 的用例。
///
/// 场景：`st.db` 正常（源开关、标签都读得到），只有 `db_path` 指向打不开的
/// 路径 ⇒ 搜索腿开库失败 ⇒ fail-closed ⇒ **200 + 空候选**，
/// 不能是 502（`Err` 会被当成「MB 连不上」→ 熔断两分钟）或 5xx。
///
/// R382-01（评审变异 M8）：只看响应码**分不清**「fail-closed 生效」与
/// 「MB 腿整条没接」——把整条腿删掉，请求照样是 200 + 空候选。所以这里
/// 还要断言 fail-closed 的 `warn!` 真的由**本请求**打出：错误串里嵌入
/// 唯一 token（放在库路径里，`mt-db::with_path` 会把路径带进错误串），
/// 用它认领自己那条日志，不依赖用例执行顺序。
#[tokio::test]
async fn match_open_failure_on_real_route_returns_200_with_empty_candidates() {
    // 熔断状态是**进程级**的：503 用例会把 `BUSY_UNTIL` 写上 60 秒，
    // 那样这条请求会走「MB 繁忙」分支变成 502。独占并复位它。
    // 注意：本守卫持的是 `!Send` 的 `std::sync::MutexGuard`，只适用于
    // current-thread 的 `#[tokio::test]`（改成 multi_thread 需换
    // `tokio::sync::Mutex` 或 `blocking_lock`，见 `busy_state_guard`）。
    let _busy = crate::musicbrainz::busy_state_guard();
    // R382-06：这条用例走真实 router，没有预算注入点，只能吃生产常量 8 秒。
    // Windows bind mount + 并发负载下 worker 偶尔超过 8 秒才把结果送回，请求
    // 就命中 `recv_timeout` 超时分支变成 502（还 `mark_busy(120)`），门禁随机变红。
    // 把预算放大到 60 秒：调度延迟不再左右结论，而「开库失败 ⇒ 200 + 空候选 +
    // 本请求 token 的 warn」这些断言一条不少。
    let _budget = SearchBudgetOverride::millis(60_000);
    let logs = global_log_capture();
    // 唯一串：进库路径 → 进开库失败的错误串 → 进 warn 的 `error=` 字段。
    let token = "R382-01 open-failure marker";

    let dir = std::env::current_dir()
        .expect("current_dir")
        .join("target/tmp-test/mt-server-match-open-failure");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    // 打不开的库路径：父目录正常，**这条路径本身是个目录** ⇒
    // `Connection::open` 返回 unable to open database file，
    // `mt_db::open` 再用 `with_path` 把路径拼进错误串（真实形态：磁盘/权限/锁住）。
    let db_path = dir.join(format!("{token}.db"));
    std::fs::create_dir_all(&db_path).expect("db_path as a directory");

    // 共享连接正常：源开关（默认 MB 开）与标签都读得到。
    let conn = mt_db::open_migrated(dir.join("real.db")).expect("migrated db");
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
        [],
    )
    .expect("library");
    conn.execute(
        "INSERT INTO track (id, library_id, path_key, rel_path)
         VALUES (1, 1, 'k', '陆云舟 - 晚风.flac')",
        [],
    )
    .expect("track");
    conn.execute(
        "INSERT INTO tag (track_id, title, artist) VALUES (1, '晚风', '陆云舟')",
        [],
    )
    .expect("tag");
    let db = Arc::new(std::sync::Mutex::new(conn));
    let state = AppState {
        data_dir: dir.clone(),
        db_path,
        music_dir: None,
        read_only: false,
        db: db.clone(),
        auth: Arc::new(Auth::new(Some("t".into()), None, false)),
        jobs: crate::JobHub::new(db),
        cancel: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    };
    let res = crate::routes::build(state)
        .oneshot(
            HttpRequest::post("/api/match")
                .header("authorization", "Bearer t")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"track_id":1}"#))
                .expect("request"),
        )
        .await
        .expect("response");

    assert_eq!(
        res.status(),
        StatusCode::OK,
        "开库失败必须 fail-closed 成 200 + 空候选，不能是 502（当成 MB 连不上）或 5xx"
    );
    let body = to_bytes(res.into_body(), 1_000_000)
        .await
        .expect("body bytes");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("JSON 错误体");
    assert_eq!(
        json["candidates"].as_array().map(|a| a.len()),
        Some(0),
        "开库失败不得凭空造候选：{json:?}"
    );
    // R382-01：响应码之外还要钉住「这条腿真的被调用过、并且真的开库失败」。
    // 评审变异 M8 把整条 MB 腿删掉后，上面两条断言仍然是绿的。
    let bytes = logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(
        text.contains(token),
        "本请求必须真的发生开库失败并留下 fail-closed 诊断（token 在错误串里），\
         否则「fail-closed 生效」与「MB 腿整条没接」不可区分：{text:?}"
    );
    // #393 / #399：不能只对整个 `text` 做子串匹配，也不能只对单行做**无边界**
    // 子串匹配。`mt_server::matcher`（matcher 的默认 target）与
    // `mt_server::match` 互为前缀，两者都满足 `contains("mt_server::match")`，
    // 所以断言必须带上 tracing fmt 的 `target:` 边界（输出形如
    // `WARN mt_server::match: <message>`，只有真正的 target 才紧接冒号）。
    // 先按 token 认领**本请求那一行**，再要求同一行带 target 边界与文案。
    // 上面的 token 断言已保证至少一行含 token（token 不含换行），所以这里的
    // `find` 不可能落空；`unwrap_or_default` 只为不重复 panic 信息（F399-02）。
    let hit = text
        .lines()
        .find(|line| line.contains(token))
        .unwrap_or_default();
    assert!(
        hit.contains("mt_server::match:") && hit.contains("开库失败"),
        "诊断必须来自搜索腿：认领到的那一行（含本请求 token）必须带 target \
         `mt_server::match:`（含冒号边界）与文案「开库失败」：{hit:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
