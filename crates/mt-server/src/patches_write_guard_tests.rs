//! 从 `patches.rs` 拆出的内联测试模块 `write_guard_tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use mt_api::{ConfirmSourceDto, FieldChangeDto};

/// 测试兼容垫片：见 tests 模块的同名函数（接受建议 = 只写库，ADR-0001）。
fn accept_for_test(
    conn: &Connection,
    _data_dir: &Path,
    _music_dir: Option<&Path>,
    req: &PatchRequest,
) -> Result<WriteResultDto, PatchError> {
    accept_proposal(conn, req, None)
}

/// 造一个带标签的 wav（与 tests 模块里的同名助手等价，这里独立一份避免跨模块耦合）。
fn silence_wav(path: &Path) {
    use std::io::Write;
    let samples: u32 = 400;
    let data_len = samples * 2;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&8000u32.to_le_bytes());
    b.extend_from_slice(&(8000u32 * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    b.extend(std::iter::repeat_n(0u8, data_len as usize));
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&b).unwrap();
}

struct Env {
    dir: PathBuf,
    conn: Connection,
}

fn env(name: &str) -> Env {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test")
        .join(format!("mt-guard-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    silence_wav(&dir.join("root/a.wav"));
    let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
    conn.execute(
        "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
        params![dir.join("root").to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
        params![dir.join("root").to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.wav', 'a.wav')",
        [],
    )
    .unwrap();
    Env { dir, conn }
}

fn add_lock(conn: &rusqlite::Connection, scope: &str, key: Option<&str>) {
    conn.execute(
        "INSERT INTO lock (kind, scope, target_key, owner) VALUES ('business',?1,?2,'u')",
        params![scope, key],
    )
    .unwrap();
}

fn lock_with(
    conn: &rusqlite::Connection,
    kind: &str,
    effect: &str,
    scope: &str,
    key: Option<&str>,
) {
    conn.execute(
        "INSERT INTO lock (kind, effect, scope, target_key, owner)
         VALUES (?1,?2,?3,?4,'u')",
        params![kind, effect, scope, key],
    )
    .unwrap();
}

/// ADR-0002：四种 effect 在整套写入准入门上各自拦什么。
#[test]
fn effects_gate_admission() {
    let e = env("effects");
    let policy = ConfirmSourceDto::Policy { level: 2 };
    // readonly：自动写入全拦
    lock_with(&e.conn, "business", "readonly", "track", Some("1"));
    assert!(matches!(
        write_admission(&e.conn, 1, &policy, Some(0.99), crate::policy::Level::L2),
        Admission::Blocked(_)
    ));
    e.conn.execute("DELETE FROM lock", []).unwrap();
    // nooverwrite：不带覆盖上下文放行；带覆盖拦下
    lock_with(&e.conn, "business", "nooverwrite", "field", Some("1:title"));
    let fill = WriteCheck {
        field: Some("title"),
        overwrite: false,
        ..Default::default()
    };
    let cover = WriteCheck {
        field: Some("title"),
        overwrite: true,
        ..Default::default()
    };
    assert_eq!(
        write_admission_for(
            &e.conn,
            1,
            &policy,
            Some(0.99),
            crate::policy::Level::L2,
            fill
        ),
        Admission::Allow
    );
    assert_eq!(
        write_admission_for(
            &e.conn,
            1,
            &policy,
            Some(0.99),
            crate::policy::Level::L2,
            cover
        ),
        Admission::Blocked("locked:field".into())
    );
    e.conn.execute("DELETE FROM lock", []).unwrap();
    // nomove / nosidecar 不影响字段写入，但拦对应动作
    lock_with(&e.conn, "business", "nomove", "track", Some("1"));
    let mv = WriteCheck {
        op: crate::locks::Op::Move,
        ..Default::default()
    };
    assert_eq!(
        write_admission_for(
            &e.conn,
            1,
            &ConfirmSourceDto::User,
            None,
            crate::policy::Level::L0,
            mv
        ),
        Admission::Blocked("locked:track".into())
    );
    e.conn.execute("DELETE FROM lock", []).unwrap();
    lock_with(&e.conn, "business", "nosidecar", "library", Some("1"));
    let sc = WriteCheck {
        op: crate::locks::Op::Sidecar,
        ..Default::default()
    };
    assert_eq!(
        write_admission_for(
            &e.conn,
            1,
            &ConfirmSourceDto::User,
            None,
            crate::policy::Level::L0,
            sc
        ),
        Admission::Blocked("locked:library".into())
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// Q14：业务锁不挡手动写入，engine/selfprotect 挡。
#[test]
fn manual_write_bypasses_business_but_not_engine_locks() {
    let e = env("manual-effects");
    lock_with(&e.conn, "business", "readonly", "track", Some("1"));
    assert_eq!(
        write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::User,
            None,
            crate::policy::Level::L0
        ),
        Admission::Allow,
        "业务锁不挡手动"
    );
    e.conn.execute("DELETE FROM lock", []).unwrap();
    lock_with(&e.conn, "engine", "readonly", "track", Some("1"));
    assert_eq!(
        write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::User,
            None,
            crate::policy::Level::L0
        ),
        Admission::Blocked("locked:track".into()),
        "工程锁挡手动"
    );
    e.conn.execute("DELETE FROM lock", []).unwrap();
    lock_with(&e.conn, "selfprotect", "readonly", "library", Some("1"));
    assert_eq!(
        write_admission(
            &e.conn,
            1,
            &ConfirmSourceDto::User,
            None,
            crate::policy::Level::L0
        ),
        Admission::Blocked("locked:library".into()),
        "自保锁挡手动"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

fn policy_req(confidence: Option<f32>) -> PatchRequest {
    PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("自动改的".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 1 },
        request_id: None,
        confidence,
        margin: None,
        origin: None,
        batch_id: None,
    }
}

/// #10 AC3 选项 A（人工裁决「按档降级」）：某档（源 × 置信度段 × 文件类型）
/// 抽检失准时，**只有这一档**的自动写入降级为建议；其它档照写。
///
/// 档键的「源」就是 `accept_proposal_with_conflicts` 收到的 `source_name`
/// （批量自动接受从提案 payload 取），与抽检落库写进 `origin` 的是同一个字符串。
/// 这里按该键种统计行，并换一个源名/段/类型各验一次——闸门若另算一个源名
/// （例如 `policy-L1`），第一条断言就会失败。
#[test]
fn degraded_band_downgrades_only_that_stratum() {
    let e = env("band-degraded");
    e.conn
        .execute("UPDATE track SET rel_path='a.flac' WHERE id=1", [])
        .unwrap();
    // 30 条样本、10 条正确 → Wilson 下界约 0.19，远低于 0.95
    e.conn
        .execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|0.95-0.99|flac', 30, 10, unixepoch())",
            [],
        )
        .unwrap();

    let req = policy_req(Some(0.96)); // 档 = 0.95-0.99，与统计行同档同类型
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
    assert!(kept.is_empty(), "失准档的自动写入必须全部降级为建议");
    assert_eq!(skipped.len(), 1, "只改了 title 一个字段");
    assert!(
        skipped[0].reason.starts_with("policy:band_degraded:"),
        "跳过原因要说清是「按档降级」而不是置信度不够：{}",
        skipped[0].reason
    );
    assert!(
        skipped[0].reason.contains("0.19"),
        "原因里要带该档的 Wilson 下界，便于用户分辨档位：{}",
        skipped[0].reason
    );

    // 换一个源名：同一段/类型下没有统计行 = 未失准，照写。
    // 这条同时钉住「闸门查的就是调用方给的源名」，而不是某个内部标签。
    let (kept, skipped) = gate_and_filter(&e.conn, &req, 1, &[], Some("qq"), None).unwrap();
    assert_eq!(kept.len(), 1, "别的数据源不受影响");
    assert!(skipped.is_empty());

    // 没给源名的旧路径（手动接受 / 导入）不参与按档降级。
    let (kept, skipped) = gate_and_filter(&e.conn, &req, 1, &[], None, None).unwrap();
    assert_eq!(kept.len(), 1, "取不到源名时按档降级不生效（全局熔断照旧）");
    assert!(skipped.is_empty());

    // 同一条统计行不影响**别的置信度段**：0.995 落在 ge0.99，没有样本 = 未失准。
    let mut other_band = policy_req(Some(0.995));
    other_band.changes[0].to = Some("另一个来源的标题".into());
    let (kept, skipped) =
        gate_and_filter(&e.conn, &other_band, 1, &[], Some("musicbrainz"), None).unwrap();
    assert_eq!(kept.len(), 1, "未失准的档照旧自动写入");
    assert!(skipped.is_empty(), "未失准的档不该有跳过原因");

    // 也不影响**别的文件类型**：同段同源、换成 mp3。
    e.conn
        .execute("UPDATE track SET rel_path='a.mp3' WHERE id=1", [])
        .unwrap();
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
    assert_eq!(kept.len(), 1, "flac 档失准不该拦下 mp3 档");
    assert!(skipped.is_empty());
}

/// 按档熔断的样本门槛与全局熔断同一份（`BreakCfg::default().min_samples = 30`）：
/// 29 条样本不下结论（照写），第 30 条才降级。
#[test]
fn degraded_band_requires_min_samples() {
    let e = env("band-min-samples");
    // 全局自动化级别默认 L1；这里要测「L3 的 0.86 本来能写」，先把级别调到 3。
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level', '3')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
    // L3 门槛 0.85、地板对 L3 不生效 → 0.86 本来能写；档 = lt0.90。
    let mut req = policy_req(Some(0.86));
    req.source = ConfirmSourceDto::Policy { level: 3 };
    e.conn
        .execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|lt0.90|other', 29, 0, unixepoch())",
            [],
        )
        .unwrap();
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
    assert_eq!(kept.len(), 1, "29 条样本不足以下「这一档不行」的结论");
    assert!(skipped.is_empty());

    // 第 30 条样本（仍然全错）→ 达到门槛且下界 < 0.95 → 降级
    e.conn
        .execute(
            "UPDATE precision_stat SET sample_count = 30
             WHERE source_name = 'musicbrainz|lt0.90|other'",
            [],
        )
        .unwrap();
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
    assert!(kept.is_empty(), "样本够了且下界跌破阈值就必须降级");
    assert!(
        skipped[0].reason.starts_with("policy:band_degraded:"),
        "{}",
        skipped[0].reason
    );
}

/// 阈值边界：样本够但 Wilson 下界 **≥ 0.95** 时不降级（200/200 → 0.981）。
#[test]
fn degraded_band_respects_wilson_floor() {
    let e = env("band-floor");
    e.conn
        .execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|ge0.99|other', 200, 200, unixepoch())",
            [],
        )
        .unwrap();
    let (kept, skipped) = gate_and_filter(
        &e.conn,
        &policy_req(Some(0.995)),
        1,
        &[],
        Some("musicbrainz"),
        None,
    )
    .unwrap();
    assert_eq!(kept.len(), 1, "下界 0.981 ≥ 0.95，这一档仍然可信");
    assert!(skipped.is_empty());
}

/// #474-4：自动化提案（被分级/按档降级拦下后进复核队列）必须带上产生它的源名。
/// 批量接受从 `$.proposals[].source` 取源名做按档降级；提案不带 source 时重试
/// `source_name=None`，失准档的自动写入会被静默放行——这是写入闸门上的真实风险。
#[test]
fn queued_automation_proposal_keeps_source_for_band_degraded_retry() {
    let e = env("band-retry-source");
    e.conn
        .execute("UPDATE track SET rel_path='a.flac' WHERE id=1", [])
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|0.95-0.99|flac', 30, 10, unixepoch())",
            [],
        )
        .unwrap();

    // 第一次（真刮削提案带 musicbrainz）：失准档 → 全跳过并进复核队列
    let req = policy_req(Some(0.96));
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), None).unwrap();
    assert!(kept.is_empty(), "失准档第一次必须拦下");
    assert!(
        skipped[0].reason.starts_with("policy:band_degraded:"),
        "{}",
        skipped[0].reason
    );

    // 队列里的自动化提案必须带 source，否则批量重试取不到源名
    let payload: String = e
        .conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let root: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let first = root["proposals"][0].clone();
    assert_eq!(
        first["source"].as_str(),
        Some("musicbrainz"),
        "自动化提案必须带上产生它的源名，否则重试时按档降级失效：{payload}"
    );
    assert_eq!(first["origin"].as_str(), Some("automation"));

    // 模拟批量重试：用队列提案里的 source 再判一次，仍须被同一档降级
    let source = first["source"].as_str().map(str::to_string);
    let (kept2, skipped2) =
        gate_and_filter(&e.conn, &req, 1, &[], source.as_deref(), None).unwrap();
    assert!(kept2.is_empty(), "重试仍须被失准档拦下");
    assert!(skipped2[0].reason.starts_with("policy:band_degraded:"));
}

/// 业务锁：被锁的曲目，自动写回必须被跳过。
#[test]
fn locked_track_blocks_automatic_write() {
    let e = env("locked");
    add_lock(&e.conn, "track", Some("1"));
    let a = write_admission(
        &e.conn,
        1,
        &ConfirmSourceDto::Policy { level: 1 },
        Some(0.99),
        crate::policy::Level::L1,
    );
    assert_eq!(a, Admission::Blocked("locked:track".into()), "被锁应被拦下");
}

/// 库级锁覆盖曲目级。
#[test]
fn library_lock_blocks_any_track() {
    let e = env("liblock");
    // 库级锁按 library_id 匹配：target_key 存库 id
    add_lock(&e.conn, "library", Some("1"));
    let a = write_admission(
        &e.conn,
        1,
        &ConfirmSourceDto::Policy { level: 1 },
        Some(0.99),
        crate::policy::Level::L1,
    );
    assert_eq!(a, Admission::Blocked("locked:library".into()));
}

/// 手动写入（用户自己改）不被锁与分级挡住。
#[test]
fn manual_write_is_always_allowed() {
    let e = env("manual");
    add_lock(&e.conn, "track", Some("1"));
    let a = write_admission(
        &e.conn,
        1,
        &ConfirmSourceDto::User,
        None,
        crate::policy::Level::L0,
    );
    assert_eq!(a, Admission::Allow, "手动写入应放行");
}

/// CSV 导入是用户显式给的值 → 放行（不被 L1「只补空」挡住）。
#[test]
fn import_is_allowed() {
    let e = env("import");
    let a = write_admission(
        &e.conn,
        1,
        &ConfirmSourceDto::Import,
        Some(1.0),
        crate::policy::Level::L1,
    );
    assert_eq!(a, Admission::Allow);
}

/// L0（只读）下自动写回必须被拦下。
#[test]
fn level_l0_blocks_automatic_write() {
    let e = env("l0");
    let a = write_admission(
        &e.conn,
        1,
        &ConfirmSourceDto::Policy { level: 0 },
        Some(0.99),
        crate::policy::Level::L0,
    );
    assert_eq!(a, Admission::Blocked("policy:L0".into()));
}

/// 自动写入没带置信度 → 不写（证明不了精度就别写）。
#[test]
fn automatic_write_without_confidence_is_blocked() {
    let e = env("noconf");
    let a = write_admission(
        &e.conn,
        1,
        &ConfirmSourceDto::Policy { level: 1 },
        None,
        crate::policy::Level::L1,
    );
    assert_eq!(a, Admission::Blocked("no_confidence".into()));
}

/// 每库级别以前只写不读：这个库设了 L0（只建议），实际照写。
#[test]
fn per_library_level_takes_effect() {
    let e = env("lib-level");
    // 全局放开到 L3
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let track_id: i64 = e
        .conn
        .query_row("SELECT id FROM track LIMIT 1", [], |r| r.get(0))
        .unwrap();

    // 没设每库级别 → 跟全局（L3）
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
        crate::policy::Level::L3,
        "没设每库级别时应跟全局"
    );

    // 这个库显式设成 L0 → 只建议
    crate::libraries::set_level(&e.conn, 1, "L0").unwrap();
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
        crate::policy::Level::L0,
        "每库级别必须真的参与判定"
    );

    // 设成 L2 → 覆盖已有字段的级别
    crate::libraries::set_level(&e.conn, 1, "L2").unwrap();
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
        crate::policy::Level::L2,
        "每库级别应覆盖全局"
    );

    // 留空 = 跟随全局
    crate::libraries::set_level(&e.conn, 1, "").unwrap();
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, track_id),
        crate::policy::Level::L3,
        "留空应回到全局"
    );

    // 请求声明的等级永远封顶：每库 L3 也只能按请求的来
    crate::libraries::set_level(&e.conn, 1, "L3").unwrap();
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 1 }, track_id),
        crate::policy::Level::L1,
        "请求声明的等级应封顶"
    );
}

/// #47：批量接受声明的级别必须取「当前生效级别」，不能写死 L1。
/// 表内同时锁定 L0 / Suspended / readOnly 三道闸门：配置 → 请求级别 →
/// 生效级别 → 准入结果，任何一环回退都会让对应新行变红。
/// Probation 与 Auto 的差别只在「不许覆盖」（见 `policy::decide`）：
/// 该行的字段是空的（`from: None`），所以补空仍放行，这条钉的是状态传播值。
/// 覆盖被拒的路径由 `probation_only_fills_empty_fields` 守护，
/// 真正的全量降级传播由 Suspended 行守护（它必须被闸门拦下）。
#[test]
fn batch_accept_source_uses_effective_level_table() {
    let e = env("batch-accept-source-level");
    let track_id: i64 = e
        .conn
        .query_row("SELECT id FROM track LIMIT 1", [], |r| r.get(0))
        .unwrap();

    // (场景, 全局, 每库, 熔断状态, readOnly 锁, 期望级别, 期望保留数, 期望首个跳过原因)
    for (
        case,
        global,
        per_lib,
        circuit,
        readonly_lock,
        expected_level,
        expected_kept,
        expected_reason,
    ) in [
        ("global L1", "1", "", "Auto", false, 1u8, 1, None),
        ("global L2", "2", "", "Auto", false, 2, 1, None),
        ("global L3", "3", "", "Auto", false, 3, 1, None),
        ("global L0", "0", "", "Auto", false, 0, 0, Some("policy:L0")),
        (
            "per-lib L0",
            "3",
            "L0",
            "Auto",
            false,
            0,
            0,
            Some("policy:L0"),
        ),
        ("per-lib L3", "1", "L3", "Auto", false, 3, 1, None),
        ("Probation", "3", "", "Probation", false, 3, 1, None),
        (
            "Suspended",
            "3",
            "",
            "Suspended",
            false,
            3,
            0,
            Some("policy:L3"),
        ),
        (
            "readOnly",
            "3",
            "",
            "Auto",
            true,
            3,
            0,
            Some("locked:track"),
        ),
    ] {
        // 每行独立：清掉上一行的锁、熔断状态与复核队列。
        e.conn.execute("DELETE FROM lock", []).unwrap();
        e.conn
            .execute("DELETE FROM preference WHERE key='circuit.state'", [])
            .unwrap();
        e.conn
            .execute(
                "DELETE FROM scrape_proposal WHERE track_id=?1",
                params![track_id],
            )
            .unwrap();
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level',?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![global],
            )
            .unwrap();
        crate::libraries::set_level(&e.conn, 1, per_lib).unwrap();
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('circuit.state',?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![circuit],
            )
            .unwrap();
        let expected_circuit = match circuit {
            "Probation" => mt_core::CircuitState::Probation,
            "Suspended" => mt_core::CircuitState::Suspended,
            _ => mt_core::CircuitState::Auto,
        };
        assert_eq!(
            crate::automation::circuit_state(&e.conn),
            expected_circuit,
            "{case}: 熔断状态应传播到写入闸门"
        );
        if readonly_lock {
            lock_with(&e.conn, "business", "readonly", "track", Some("1"));
        }

        let level = requested_automation_level(&e.conn, track_id);
        assert_eq!(level, expected_level, "{case}: 批量接受应声明当前生效级别");
        // 生效级别再把请求封顶：批量路径传的就是 base，结果应等于 base。
        let source = ConfirmSourceDto::Policy { level };
        let eff = effective_automation_level(&e.conn, &source, track_id);
        let eff_num = match eff {
            crate::policy::Level::L0 => 0,
            crate::policy::Level::L1 => 1,
            crate::policy::Level::L2 => 2,
            crate::policy::Level::L3 => 3,
        };
        assert_eq!(eff_num, expected_level, "{case}: 生效级别应与配置一致");

        // 用批量路径同款 PatchRequest 真走一次闸门，确认新配置级别没有绕过
        // L0 / Suspended / readOnly 三道既有规则。
        let req = PatchRequest {
            track_id: track_id as i32,
            changes: vec![FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some(format!("{case}-title")),
            }],
            source,
            request_id: None,
            confidence: Some(0.99),
            margin: None,
            origin: None,
            batch_id: None,
        };
        let (kept, skipped) = gate_and_filter(&e.conn, &req, track_id, &[], None, None).unwrap();
        assert_eq!(kept.len(), expected_kept, "{case}: 闸门保留字段数");
        match expected_reason {
            Some(reason) => assert_eq!(
                skipped.first().map(|s| s.reason.as_str()),
                Some(reason),
                "{case}: 闸门跳过原因"
            ),
            None => assert!(skipped.is_empty(), "{case}: 不该有跳过字段"),
        }
    }
}

/// #193 / SR-193-1：真跑 `api_scrape_apply_all`，从 tag_version.decision_json
/// 读回「实际到达 accept_proposal 的 PatchRequest.source.level」。
/// 不再自证：调用点若在 seam 之后再写死 `Policy { level: 1 }`，这里必然失败。
#[tokio::test]
async fn batch_accept_request_carries_configured_level_e2e() {
    use axum::extract::State;
    use std::sync::{Arc, Mutex};

    // 生产读取方把空串当作「未设置」；scrape 的 RAII guard 恢复时也可能留下空串。
    // 非空值会禁用 apply-all worker，本测试必须拒绝。
    let no_workers = std::env::var("MT_NO_WORKERS").unwrap_or_default();
    assert!(
        no_workers.is_empty(),
        "本测试需要 apply-all 后台任务真实运行（MT_NO_WORKERS 未设置或空串）"
    );

    fn seed_track(conn: &Connection, id: i64, title: Option<&str>) {
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path, cover_at)
             VALUES (?1, 1, ?2, ?2, unixepoch())",
            params![id, format!("track-{id}.wav")],
        )
        .unwrap();
        let tags = mt_core::TagSet {
            title: title.map(str::to_string),
            ..Default::default()
        };
        let json = mt_db::tags_json(&tags).unwrap();
        mt_db::repo::upsert_tag_row(conn, id, &tags, "{}", &mt_db::stable_hash(&json)).unwrap();
    }

    fn seed_proposal(
        conn: &Connection,
        track_id: i64,
        score: f64,
        to: &str,
        from: Option<&str>,
        margin: Option<f64>,
    ) {
        let mut prop = serde_json::json!({ "field": "title", "to": to, "source": "musicbrainz" });
        if let Some(f) = from {
            prop["from"] = serde_json::json!(f);
        }
        // #461 残余 3：候选分差是 payload 顶层字段（`proposal_margin` 只读顶层），
        // 这里必须真的放进 payload，才能证明「payload.margin → 请求 → 快照」整条链路。
        let mut payload = serde_json::json!({ "proposals": [prop] });
        if let Some(m) = margin {
            payload["margin"] = serde_json::json!(m);
        }
        let payload = payload.to_string();
        conn.execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (?1, 'pending', ?2, ?3, unixepoch())",
            params![track_id, score, payload],
        )
        .unwrap();
    }

    fn wait_done(conn: &Connection) {
        let start = std::time::Instant::now();
        loop {
            let status: String = conn
                .query_row(
                    "SELECT status FROM job WHERE kind='scrape-apply' ORDER BY id DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            if status == "done" || status == "failed" {
                return;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "apply-all 后台任务超时（status={status}）"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn decision_of(conn: &Connection, track_id: i64) -> serde_json::Value {
        let raw: Option<String> = conn
            .query_row(
                "SELECT decision_json FROM tag_version WHERE track_id=?1 ORDER BY id DESC LIMIT 1",
                params![track_id],
                |r| r.get(0),
            )
            .ok();
        serde_json::from_str(&raw.expect("写入应留下决策记录")).unwrap()
    }

    let mut seen = Vec::new();
    for (global, expected_level, overwrite_status, writes_at_086) in [
        ("1", 1u8, "pending", false),
        ("2", 2u8, "accepted", false),
        ("3", 3u8, "accepted", true),
    ] {
        let e = env(&format!("batch-accept-e2e-L{global}"));
        let fill_id = 100 + expected_level as i64;
        let overwrite_id = 200 + expected_level as i64;
        // 每档一个互不相同的分差，避免「值恰好等于默认值」蒙混过关。
        let case_margin = 0.40 + expected_level as f64 / 100.0;
        seed_track(&e.conn, fill_id, None); // 空标题：L1 也能补空写入 → 一定留下决策记录
        seed_track(&e.conn, overwrite_id, Some("旧标题")); // 已有值：L1 只补空，应跳过
        seed_proposal(
            &e.conn,
            fill_id,
            0.99,
            &format!("补空-L{global}"),
            None,
            Some(case_margin),
        );
        seed_proposal(
            &e.conn,
            overwrite_id,
            0.95,
            &format!("覆盖-L{global}"),
            Some("旧标题"),
            Some(case_margin),
        );
        e.conn
            .execute(
                "INSERT INTO preference (key, value) VALUES ('automation_level',?1)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![global],
            )
            .unwrap();
        crate::libraries::set_level(&e.conn, 1, "").unwrap();

        // 用文件库构造 AppState：handler 的后台线程与 cover 收尾都读同一个库。
        let db_path = e.dir.join("data/t.db");
        let db = Arc::new(Mutex::new(mt_db::open_migrated(&db_path).unwrap()));
        let st = crate::AppState {
            data_dir: e.dir.join("data"),
            db_path,
            music_dir: None,
            read_only: false,
            db: db.clone(),
            auth: Arc::new(crate::auth::Auth::new(None, None, true)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
        };

        let resp = crate::routes::scrape::api_scrape_apply_all(State(st)).await;
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        wait_done(&e.conn);

        // 关键断言：决策审计里记下的 requested_level 就是请求 source 的级别，
        // 它由真实 handler 构造的请求一路带到 accept_proposal。
        let d = decision_of(&e.conn, fill_id);
        assert_eq!(
            d["requested_level"], expected_level,
            "到达 accept_proposal 的 source.level 必须是配置生效级别"
        );
        assert_eq!(d["level"], expected_level, "生效级别");
        assert_eq!(d["source"], format!("policy-L{expected_level}"));
        assert_eq!(d["origin"], "scrape");
        assert!(
            d["batch_id"]
                .as_str()
                .is_some_and(|s| s.starts_with("scrape-apply-")),
            "「全部接受」的决策快照应带批次 id：{d}"
        );
        // #461 残余 3（端到端）：`payload.margin → 请求 → tag_version.decision_json`。
        // 只断言「写了」不够：把决策快照的 `.or(payload_margin)` 回落去掉、或让请求
        // 带上错的分差（`proposal_margin` 返回 0.0）时这里必须红。
        // 边界（R43）：「只把 `proposal_margin` 换成 `None`」时本断言仍绿 —— 快照有
        // payload 回落补值；请求这一跳由 apply_all 的分差闸 e2e 覆盖。
        assert!(
            (d["margin"].as_f64().unwrap_or(-1.0) - case_margin).abs() < 1e-9,
            "决策快照应记录提案 payload 的候选分差 margin={case_margin}：{d}"
        );

        // L1/L2/L3 写入差异：同一分数覆盖已有值，L1 只补空 → 留 pending；
        // L2/L3 写入 → accepted，且决策记录带同样的请求级别。
        let status: String = e
            .conn
            .query_row(
                "SELECT status FROM scrape_proposal WHERE track_id=?1",
                params![overwrite_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, overwrite_status, "L{global} 覆盖写入结果");
        if expected_level > 1 {
            let od = decision_of(&e.conn, overwrite_id);
            assert_eq!(od["requested_level"], expected_level);
            // 覆盖路径同样要带同一个分差：两份证据同源（payload 顶层）。
            assert!(
                (od["margin"].as_f64().unwrap_or(-1.0) - case_margin).abs() < 1e-9,
                "覆盖写入的决策快照也应记录 margin={case_margin}：{od}"
            );
        } else {
            let versions: i64 = e
                .conn
                .query_row(
                    "SELECT count(*) FROM tag_version WHERE track_id=?1",
                    params![overwrite_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(versions, 0, "L1 不许覆盖已有值");
        }

        // 低分覆盖 0.86（floor 显式 0.85）：只有 L3 能写；级别取自上面
        // 真实链路观测到的值，而不是测试自己算出来的。
        let observed = d["requested_level"].as_u64().unwrap_or(0) as u8;
        let policy_level = match observed {
            0 => crate::policy::Level::L0,
            1 => crate::policy::Level::L1,
            2 => crate::policy::Level::L2,
            _ => crate::policy::Level::L3,
        };
        let (kept, skipped) = filter_by_policy_with_circuit(
            vec![FieldChange {
                field: mt_core::Field::Title,
                from: Some("旧标题".into()),
                to: Some("低分标题".into()),
            }],
            &mt_core::TagSet {
                title: Some("旧标题".into()),
                ..Default::default()
            },
            Some(0.86),
            policy_level,
            mt_core::CircuitState::Auto,
            0.85,
            None,
        );
        assert_eq!(
            kept.len() == 1,
            writes_at_086,
            "L{global} 在 0.86 的写入判定"
        );
        assert_eq!(skipped.len() + kept.len(), 1);
        seen.push((expected_level, status, kept.len() == 1));
    }
    assert_eq!(
        seen,
        vec![
            (1, "pending".to_string(), false),
            (2, "accepted".to_string(), false),
            (3, "accepted".to_string(), true),
        ],
        "L1/L2/L3 必须写出可区分的结果"
    );
}

/// 决策审计：写盘后版本行里要能回答「当时凭什么这么写」。
#[test]
fn decision_is_recorded_with_the_version() {
    let e = env("decision");
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("decision-1".into()),
            confidence: Some(0.93),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");

    let decision: Option<String> = e
        .conn
        .query_row(
            "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    let d: serde_json::Value =
        serde_json::from_str(&decision.expect("版本行应带决策记录")).unwrap();
    // 全局默认 L1 → 请求的 L2 被压到 L1（生效级别以全局为准）
    assert_eq!(d["source"], "policy-L1");
    assert_eq!(d["level"], 1);
    assert_eq!(d["requested_level"], 2, "请求级别要单独留着");
    assert!((d["confidence"].as_f64().unwrap_or(0.0) - 0.93).abs() < 1e-6);
    assert_eq!(d["policy_version"], POLICY_VERSION);
    assert_eq!(d["fields"], 1);
    assert_eq!(d["changes"][0]["field"], "title");
    assert_eq!(d["changes"][0]["to"], "新标题");
    assert_eq!(d["sampled"], false, "没被抽中时 sampled 应为 false");
}

/// 决策快照要带上候选分差：半年后能回答「当时只赢多少」。
#[test]
fn decision_records_candidate_margin() {
    let e = env("decision-margin");
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("decision-margin-1".into()),
            confidence: Some(0.93),
            margin: Some(0.37),
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let decision: String = e
        .conn
        .query_row(
            "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let d: serde_json::Value = serde_json::from_str(&decision).unwrap();
    assert!(
        (d["margin"].as_f64().unwrap_or(-1.0) - 0.37).abs() < 1e-9,
        "决策快照应记录 margin：{d}"
    );
    assert_eq!(d["circuit"], "auto", "决策快照应记录写入时的熔断状态：{d}");
}

/// 决策快照的 `changes` 只记真正写入的字段：被 L1 跳过的覆盖不能出现，
/// 否则审计里会出现「changes 说有、实际没写」的自相矛盾（#1027）。
#[test]
fn decision_changes_only_contain_written_fields() {
    let e = env("decision-changes-written");
    // 先造一个已有标题，让下面的覆盖被 L1 拦下。
    accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        None,
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("旧标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("seed-title".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        None,
        &PatchRequest {
            track_id: 1,
            changes: vec![
                mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: Some("旧标题".into()),
                    to: Some("新标题".into()),
                },
                mt_api::FieldChangeDto {
                    field: "album".into(),
                    from: None,
                    to: Some("专辑".into()),
                },
            ],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("decision-changes-1".into()),
            confidence: Some(0.99),
            margin: Some(0.50),
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written", "album 补空应写入：{:?}", r.skipped);
    assert!(
        r.skipped.iter().any(|s| s.field == "title"),
        "L1 应跳过 title 覆盖：{:?}",
        r.skipped
    );
    let d = last_decision(&e.conn);
    assert_eq!(d["fields"], 1, "只写了一个字段：{d}");
    let changes = d["changes"].as_array().expect("changes 应是数组");
    assert_eq!(changes.len(), 1, "被跳过的 title 不得进 changes：{d}");
    assert_eq!(changes[0]["field"], "album");
    let skipped = d["skipped_reasons"]
        .as_array()
        .expect("skipped_reasons 应是数组");
    assert!(
        skipped
            .iter()
            .any(|s| s["field"] == "title" && s["reason"] == "policy:L1_fill_only"),
        "被跳过的字段与原因要进审计：{d}"
    );
}

/// 最后一版写入的决策快照（决策审计用例共用）。
fn last_decision(conn: &Connection) -> serde_json::Value {
    let raw: Option<String> = conn
        .query_row(
            "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    let raw = raw.expect("版本行应带决策记录");
    serde_json::from_str(&raw).expect("决策快照必须是 JSON")
}

/// #9 AC3 R1：决策快照要带上**当时的门槛**。
///
/// 只记分数记不下「为什么这条 0.86 写了」：门槛是常量、会随版本变
/// （`policy-v3` 加 margin 闸、`policy-v5` 加按档降级）。半年后拿今天的常量
/// 去解释昨天的快照，等于事后改判据，所以门槛必须随决策一起落库。
#[test]
fn decision_records_the_effective_threshold_and_floor() {
    // 这条断言的是**默认**地板 0.90，而地板走进程级配置缓存：
    // 与临时改地板的用例（#754 R1）互相串行，否则会读到别人设的值。
    let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
    let _restore = crate::tests::RestoreQueueMaxCache;
    // 默认全局 L1：请求 L2 被压到 L1 ⇒ 分级门槛 0.90、地板 0.90
    let l1 = env("decision-threshold-l1");
    let r = accept_for_test(
        &l1.conn,
        &l1.dir.join("data"),
        Some(&l1.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("decision-threshold-1".into()),
            confidence: Some(0.93),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = last_decision(&l1.conn);
    assert_eq!(d["level"], 1, "全局 L1 会把请求的 L2 压到 L1：{d}");
    assert_eq!(d["threshold"], 0.90, "L1 的分级门槛：{d}");
    assert_eq!(d["floor"], 0.90, "L1 吃默认地板 0.90：{d}");

    // 全局 L3：门槛 0.85，且不吃地板（#9 AC1 第三句）⇒ 快照里的 floor 是 0
    let l3 = env("decision-threshold-l3");
    l3.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')",
            [],
        )
        .unwrap();
    let r3 = accept_for_test(
        &l3.conn,
        &l3.dir.join("data"),
        Some(&l3.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("decision-threshold-3".into()),
            confidence: Some(0.86),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r3.outcome, "written", "0.86 在 L3 门槛（0.85）之上");
    let d3 = last_decision(&l3.conn);
    assert_eq!(d3["level"], 3);
    assert_eq!(d3["threshold"], 0.85, "L3 的分级门槛：{d3}");
    assert_eq!(
        d3["floor"], 0.0,
        "L3 不吃全局地板（否则 L3 恒等于 L2）：{d3}"
    );
}

/// #748 R1：快照里的门槛必须是**生效级别**的，不是请求级别的。
///
/// `decision_json` 里 `threshold` 取的是生效级别的手里那把尺子。全局设置会把
/// 请求的级别压低（请求 L3、全局 L1 → 实际 L1），此时两级的门槛不同
/// （0.85 vs 0.90），取错那一份就会在快照里写下「按 0.85 判的」——
/// 而闸门实际按 0.90 拦。验证会话的反例（把 `threshold` 改成
/// `requested_level` 的门槛）在 648 条用例里存活，缺的就是这一条。
#[test]
fn decision_snapshot_records_effective_threshold_not_requested() {
    // 与临时改地板的用例（#754 R1）共用进程级配置缓存 ⇒ 串行。
    let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
    let _restore = crate::tests::RestoreQueueMaxCache;
    let e = env("decision-threshold-requested");
    // 默认全局 L1；请求 L3 ⇒ 生效级别 L1。0.95 两道门槛都过，所以能写下去——
    // 若落在 0.85~0.90 之间，这条用例就分不清是「门槛 0.85 放行」还是「0.90 拦下」。
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("decision-threshold-requested-1".into()),
            confidence: Some(0.95),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = last_decision(&e.conn);
    assert_eq!(d["level"], 1, "全局 L1 把请求的 L3 压到 L1：{d}");
    assert_eq!(d["requested_level"], 3, "请求级别要单独留着（审计用）：{d}");
    assert_eq!(
        d["threshold"], 0.90,
        "门槛要取生效级别 L1 的 0.90，不能取请求级别 L3 的 0.85：{d}"
    );
    assert_eq!(d["floor"], 0.90, "地板同理取生效级别：{d}");
}

/// #748 R2：地板是**可配置**的，快照不能把它抹到两位小数。
///
/// `threshold_snapshot` 存在的理由只是吃掉 `f32` 的尾巴
/// （0.90 会落成 0.8999999761581421）。抹到两位会把用户设的 0.925 记成
/// 0.93——快照与真实闸门自相矛盾，正好违背「快照要能自证门槛」的初衷。
#[test]
fn threshold_snapshot_keeps_configurable_floor_lossless() {
    // f32 的尾巴必须吃掉，否则审计读起来像坏数据
    assert_eq!(
        threshold_snapshot(0.90_f32),
        0.90,
        "0.90 落 JSON 不能是 0.8999999761581421"
    );
    assert_eq!(threshold_snapshot(0.85_f32), 0.85);
    // 用户可设的非两位地板必须原样记下
    assert_eq!(
        threshold_snapshot(0.925_f32),
        0.925,
        "地板设成 0.925 时快照必须记 0.925（抹两位会记成 0.93）"
    );
    assert_eq!(threshold_snapshot(0.9005_f32), 0.9005);
    // 六位以上也不能截断（#754 R2）：API 直接写配置可以写 7 位小数，
    // 固定乘 1e6 会记成 0.912346，与真实闸门自相矛盾。
    // 期望值写**独立常量**（不从被测表达式抄），否则断言只证明了实现等于自己。
    assert_eq!(
        threshold_snapshot(0.9123456_f32),
        0.9123456_f64,
        "7 位小数地板必须原样记下"
    );
    assert_ne!(threshold_snapshot(0.9123456_f32), 0.912346);
    // 同一份函数也决定快照里的 floor：L1 取配置地板原值，L3 恒 0（#9 AC1）
    assert_eq!(level_floor(crate::policy::Level::L1, 0.925), 0.925);
    assert_eq!(level_floor(crate::policy::Level::L2, 0.925), 0.925);
    assert_eq!(level_floor(crate::policy::Level::L3, 0.925), 0.0);
}

/// #754 R1：`floor` 必须真的**读配置**（`confidence_floor()`），不是常量 0.90。
///
/// 验证会话的反例是存活的：把 `decision_json` 里的
/// `level_floor(level, confidence_floor())` 换成 `level_floor(level, 0.90)`，
/// 用户可见行为变了（配置地板 ≠0.90 时快照与真实闸门自相矛盾），
/// 而 `patches::` 全部用例仍绿 —— 纯函数用例钉不到这条接线。
///
/// 所以这里用**非默认地板 0.9125** 真走一次写入，把
/// 「配置 → 进程级缓存 → 闸门 → 快照」整条链钉住，并用 L3 行证明
/// 「L3 不吃地板」这条边界也会随配置变化（#9 AC1）。
///
/// ⚠️ `config::reload` 写的是**进程级**缓存：必须拿锁 + Drop 守卫恢复，
/// 否则会污染并行用例（同 `tests::RestoreQueueMaxCache` 的理由）。
#[test]
fn decision_floor_follows_the_configured_min_confidence() {
    let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
    let _restore = crate::tests::RestoreQueueMaxCache;

    let e = env("decision-floor-configured");
    crate::config::save(&e.conn, "policy.min_confidence", Some("0.9125")).unwrap();
    crate::config::reload(&e.conn);
    assert_eq!(confidence_floor(), 0.9125, "前置：配置地板应已生效");

    // L1（只补空）：分级门槛 0.90、地板 0.9125 ⇒ 快照要分别记这两个数
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("配置地板标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("decision-floor-configured-1".into()),
            confidence: Some(0.95),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = last_decision(&e.conn);
    assert_eq!(d["level"], 1, "默认全局 L1：{d}");
    assert_eq!(
        d["floor"], 0.9125,
        "L1 的地板必须取配置值 0.9125，写死 0.90 就与真实闸门矛盾：{d}"
    );
    assert_eq!(d["threshold"], 0.90, "分级门槛仍是 L1 的 0.90：{d}");
    assert_eq!(d["confidence"], 0.95, "快照里的置信度抹尾后仍是 0.95：{d}");

    // 同一份配置下把全局级别调到 L3：L3 不吃地板 ⇒ 快照 floor 必须是 0
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let r3 = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("L3 标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("decision-floor-configured-2".into()),
            confidence: Some(0.95),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r3.outcome, "written", "L3 覆盖应放行");
    let d3 = last_decision(&e.conn);
    assert_eq!(d3["level"], 3, "全局 L3 时请求 L3 应生效：{d3}");
    assert_eq!(
        d3["floor"], 0.0,
        "L3 不吃全局地板（#9 AC1），配成 0.9125 也一样：{d3}"
    );
    assert_eq!(d3["threshold"], 0.85, "L3 的分级门槛 0.85：{d3}");
}

/// #754 R1（闸门侧）：配置地板不只进快照，**还真的拦写入**。
///
/// 验证会话的反例（存活）：把 `filter_by_policy` 里喂给 `level_floor` 的
/// `confidence_floor()` 换成常量 0.90，全套仍绿 —— 那时快照记 0.9125、闸门却按
/// 0.90 放行，正是 R1 要消除的「快照与闸门自相矛盾」，只是换到了闸门那一侧。
/// 快照用例钉不到这条：它只读落库结果，读不到闸门用的是哪把尺子。
#[test]
fn configured_floor_actually_blocks_writes_below_it() {
    let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
    let _restore = crate::tests::RestoreQueueMaxCache;

    let e = env("floor-blocks-configured");
    // 地板是**进程级**缓存：窗口内任何以 (0.90, 地板) 这一段的置信度写入的用例
    // 都会被误拦。取 0.9125 —— 全仓没有用例落在 (0.90, 0.9125)：
    // 实测 0.95 会打红两条 0.93 的用例，0.925 会打红 `apply_all_band_degraded_*` 的 0.92。
    crate::config::save(&e.conn, "policy.min_confidence", Some("0.9125")).unwrap();
    crate::config::reload(&e.conn);
    assert_eq!(confidence_floor(), 0.9125, "前置：配置地板应已生效");

    let req = |conf: f32, id: &str| PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("地板标题".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 1 },
        request_id: Some(id.to_string()),
        confidence: Some(conf),
        margin: None,
        origin: None,
        batch_id: None,
    };

    // 0.91 过了 L1 的分级门槛（0.90）、低于配置地板（0.9125）⇒ 必须被拦
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req(0.91, "floor-blocks-1"), 1, &[], None, None).unwrap();
    assert!(kept.is_empty(), "低于配置地板不该写：{skipped:?}");
    assert!(
        skipped
            .first()
            .is_some_and(|s| s.reason.starts_with("policy:below_floor")),
        "理由要说清是被地板拦的：{skipped:?}"
    );

    // 对照：0.96 过门槛 ⇒ 放行。差异只来自配置地板，不是别的闸门
    let (kept2, skipped2) =
        gate_and_filter(&e.conn, &req(0.96, "floor-blocks-2"), 1, &[], None, None).unwrap();
    assert_eq!(kept2.len(), 1, "高于地板应放行：{skipped2:?}");
    assert!(skipped2.is_empty(), "{skipped2:?}");
}

/// #7 AC2：决策快照要带上提案里的逐字段证据（known 掩码 + 相似度），
/// 且未知维记 `null` —— 不能补 0（0 是「完全不像」，不是「没信号」）。
#[test]
fn decision_records_field_evidence_from_proposal_payload() {
    let e = env("decision-field-evidence");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.93, ?1, 0)",
            params![serde_json::json!({
                "known": {"title": true, "artist": true, "album": false, "duration": false,
                          "track": false, "trust": true, "year": false},
                "field_confidence": {"title": 0.97, "artist": 0.91, "album": null,
                                     "duration": null, "track": null, "trust": 0.5, "year": null},
            })
            .to_string()],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("decision-evidence-1".into()),
            confidence: Some(0.93),
            margin: Some(0.12),
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert_eq!(d["known"]["title"], true, "known 掩码应原样进快照：{d}");
    assert_eq!(
        d["known"]["album"], false,
        "没有可比信息的维必须是 false：{d}"
    );
    assert!(
        (d["field_confidence"]["title"].as_f64().unwrap_or(-1.0) - 0.97).abs() < 1e-6,
        "逐字段相似度应原样进快照：{d}"
    );
    assert!(
        d["field_confidence"]["album"].is_null(),
        "未知维必须记 null，补 0 等于伪造证据：{d}"
    );
}

/// #9 AC3 / #715 第 3 条：`review` 路径的 patch 不带 margin，
/// 快照里的候选分差要回落到提案 payload —— 否则同一份记录一半取自 payload
/// （known / field_confidence）、一半取自 request（margin 恒 null）。
#[test]
fn review_accept_snapshot_takes_margin_from_proposal_payload() {
    let e = env("review-margin-from-payload");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.93, ?1, 0)",
            params![
                serde_json::json!({
                    "margin": 0.12,
                    "known": {"title": true},
                    "field_confidence": {"title": 0.97},
                })
                .to_string()
            ],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("复核页接受的标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("review-margin-1".into()),
            confidence: Some(0.93),
            // 前端 patch 不拼 margin：这里是复现真实现场的关键
            margin: None,
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert!(
        (d["margin"].as_f64().unwrap_or(-1.0) - 0.12).abs() < 1e-9,
        "review 路径的快照 margin 必须回落到提案 payload：{d}"
    );
}

/// 请求自己带了 margin 时以请求为准（写入侧闸门用的就是这个值，快照要与闸门同源）。
#[test]
fn request_margin_wins_over_proposal_payload() {
    let e = env("request-margin-wins");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.93, ?1, 0)",
            params![serde_json::json!({"margin": 0.12}).to_string()],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("批量接受的标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("request-margin-wins-1".into()),
            confidence: Some(0.93),
            margin: Some(0.37),
            origin: Some("scrape-batch".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert!(
        (d["margin"].as_f64().unwrap_or(-1.0) - 0.37).abs() < 1e-9,
        "请求带了 margin 时不得被 payload 覆盖：{d}"
    );
}

/// payload 里没有 margin（旧 payload）时仍然是 null：没有分差信息不等于分差为 0。
#[test]
fn review_accept_snapshot_margin_stays_null_without_payload_margin() {
    let e = env("review-margin-absent");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.93, ?1, 0)",
            params![serde_json::json!({"proposals": []}).to_string()],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("旧提案的标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("review-margin-absent-1".into()),
            confidence: Some(0.93),
            margin: None,
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert!(
        d["margin"].is_null(),
        "没有分差信息必须记 null，补 0 等于伪造证据：{d}"
    );
}

/// 手工编辑（origin=None）不该挂上别人的提案证据：快照里三个键都应是 null。
#[test]
fn decision_keeps_field_evidence_null_for_manual_edit() {
    let e = env("decision-field-evidence-manual");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.93, ?1, 0)",
            params![
                serde_json::json!({
                    "known": {"title": true},
                    "field_confidence": {"title": 0.97},
                    // 库里有残留的提案分差：手工编辑不得把它捡来当自己的证据（#781）。
                    "margin": 0.12,
                })
                .to_string()
            ],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("手工标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("decision-evidence-manual-1".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert!(d["known"].is_null(), "手工编辑不挂提案证据：{d}");
    assert!(d["field_confidence"].is_null(), "手工编辑不挂提案证据：{d}");
    assert!(
        d["margin"].is_null(),
        "手工编辑不挂提案分差（库里有残留的 0.12）：{d}"
    );
}

/// 旧 payload 没有这两个键：按建议写时也只能记 null，不能补成 false/0。
#[test]
fn decision_keeps_field_evidence_null_for_legacy_payload() {
    let e = env("decision-field-evidence-legacy");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.93, ?1, 0)",
            params![serde_json::json!({"proposals": []}).to_string()],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("旧 payload 标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("decision-evidence-legacy-1".into()),
            confidence: Some(0.93),
            margin: None,
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert!(d["known"].is_null(), "旧 payload 没有 known 就记 null：{d}");
    assert!(
        d["field_confidence"].is_null(),
        "旧 payload 没有逐字段相似度就记 null：{d}"
    );
}

/// 从匹配候选写（origin=match）不是从提案派生的写入：不该挂提案证据。
#[test]
fn decision_keeps_field_evidence_null_for_unrelated_origin() {
    let e = env("decision-field-evidence-match");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'pending', 0.93, ?1, 0)",
            params![
                serde_json::json!({
                    "known": {"title": true},
                    "field_confidence": {"title": 0.97},
                    // 同 #781：匹配写入也不得继承库里的提案分差。
                    "margin": 0.12,
                })
                .to_string()
            ],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("匹配写入标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("decision-evidence-match-1".into()),
            confidence: Some(0.93),
            margin: None,
            origin: Some("match".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert!(
        d["known"].is_null(),
        "match 写入不是从提案派生的，不该挂提案证据：{d}"
    );
    assert!(
        d["margin"].is_null(),
        "match 写入不挂提案分差（库里有残留的 0.12）：{d}"
    );
}

/// 所有**非提案派生**的生产写入来源都不得继承库里残存的提案分差（#781）。
///
/// 上一条只钉了 `origin=None`（手工编辑）与 `match`，而生产上真实的非提案来源还有
/// 四条：批量文本动作（`routes/batch.rs` 传 `batch`）、名字写标签（`routes/nametag.rs`
/// 传 `name-to-tag`）、单首回退（`routes/tracks.rs` 传 `revert:<id>`）、CSV 导入
/// （`io.rs` 在请求里自报 `import`）。它们同样会经过这里：把「只有名单内才读 payload」
/// 改成一个漏项更少的黑名单（例如「除 match 外都读」），上一条用例仍全绿，而用户
/// 在 `/api/tracks/:id/versions` 里看到的 `decision.margin` 会从 `null` 变成别人的值。
///
/// 两种残留取值都试：`0.12` 是常规分差；`0.03` 低于覆盖闸门（`MIN_OVERWRITE_MARGIN`），
/// 正是最容易被「只泄漏低分差」的写法放过去的那一档。
#[test]
fn decision_keeps_margin_null_for_every_non_proposal_origin() {
    struct Case {
        /// 调用方实参（生产入口就是这样传的，`req.origin` 反而常是 `None`）。
        origin_arg: Option<&'static str>,
        /// 请求体自报的来源（与 `origin_arg` 二选一，`write_origin` 让实参优先）。
        req_origin: Option<&'static str>,
        stale_margin: f64,
    }
    let cases = [
        Case {
            origin_arg: Some("batch"),
            req_origin: None,
            stale_margin: 0.12,
        },
        Case {
            origin_arg: Some("name-to-tag"),
            req_origin: None,
            stale_margin: 0.12,
        },
        Case {
            origin_arg: Some("revert:7"),
            req_origin: None,
            stale_margin: 0.12,
        },
        Case {
            origin_arg: None,
            req_origin: Some("import"),
            stale_margin: 0.12,
        },
        // 名单外的新来源（将来加一条写回路径忘了进 EVIDENCE_ORIGINS 时，这里会红）。
        Case {
            origin_arg: Some("dedupe"),
            req_origin: None,
            stale_margin: 0.12,
        },
        Case {
            origin_arg: Some("batch"),
            req_origin: None,
            stale_margin: 0.03,
        },
        Case {
            origin_arg: None,
            req_origin: Some("import"),
            stale_margin: 0.03,
        },
    ];
    for (i, c) in cases.iter().enumerate() {
        let e = env(&format!("decision-margin-origin-{i}"));
        e.conn
            .execute(
                "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
                 VALUES (1, 'pending', 0.93, ?1, 0)",
                params![
                    serde_json::json!({
                        "known": {"title": true},
                        "field_confidence": {"title": 0.97},
                        "margin": c.stale_margin,
                    })
                    .to_string()
                ],
            )
            .unwrap();
        let r = accept_proposal(
            &e.conn,
            &PatchRequest {
                track_id: 1,
                changes: vec![mt_api::FieldChangeDto {
                    field: "title".into(),
                    from: None,
                    to: Some(format!("来源 {} 写标题", i)),
                }],
                source: ConfirmSourceDto::User,
                request_id: Some(format!("decision-margin-origin-{i}")),
                confidence: Some(0.93),
                margin: None,
                origin: c.req_origin.map(|o| o.to_string()),
                batch_id: None,
            },
            c.origin_arg,
        )
        .unwrap();
        assert_eq!(r.outcome, "written", "用例 {i} 应写入成功");
        let d = latest_decision(&e.conn);
        assert!(
            d["margin"].is_null(),
            "来源 {:?}/{:?} 不是提案派生，不该挂残留的 {}：{d}",
            c.origin_arg,
            c.req_origin,
            c.stale_margin
        );
    }
}
/// 决策快照要记下「多源冲突未解决」的字段（#7 AC2 的来源冲突信号）。
#[test]
fn decision_records_unresolved_conflict_fields() {
    let e = env("decision-conflicts");
    let req = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "album".into(),
            from: None,
            to: Some("新专辑".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 1 },
        request_id: Some("decision-conflicts-1".into()),
        confidence: Some(0.95),
        margin: None,
        origin: None,
        batch_id: None,
    };
    let r = accept_proposal_with_conflicts(
        &e.conn,
        &req,
        Some("scrape"),
        &["album".to_string()],
        Some("qq"),
    )
    .unwrap();
    assert_eq!(r.outcome, "written");
    let d = latest_decision(&e.conn);
    assert_eq!(
        d["conflicts"][0], "album",
        "未解决的冲突字段应进决策快照：{d}"
    );
}

/// 取该曲目最近一条版本的决策快照（三个新用例共用）。
fn latest_decision(conn: &Connection) -> serde_json::Value {
    let raw: String = conn
        .query_row(
            "SELECT decision_json FROM tag_version WHERE track_id=1 ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("写入应留下决策记录");
    serde_json::from_str(&raw).unwrap()
}

/// 分差不足的覆盖在**真实接受路径**上被拦下：不写库、进复核队列，
/// 且留在队列里的提案 payload 仍带 margin（否则下一轮就没有分差了）。
#[test]
fn low_margin_overwrite_is_queued_with_margin_preserved() {
    let e = env("low-margin-e2e");
    // 先手动写一个已有标题（覆盖场景的前提）
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("已有标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("manual-seed".into()),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_proposal(&e.conn, &manual, None).unwrap();
    // 覆盖场景要 L2 才可能发生（L1 只补空，原因会是 policy:L1_fill_only）
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();

    // 队列里已有一条待确认提案（带 margin）。**状态用生产路径的 `applying`**：
    // 批量接受会先把行抢占成 applying，再调 accept_proposal；
    // 只按 'pending' 读的话这里读不到，payload 会被整体替换、margin 丢失。
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.99, ?1, unixepoch())",
            params![r#"{"margin":0.03,"top_score":0.99,"proposals":[]}"#],
        )
        .unwrap();

    let req = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 2 },
        request_id: Some("low-margin-1".into()),
        confidence: Some(0.99),
        margin: Some(0.03),
        origin: None,
        batch_id: None,
    };
    let out = accept_proposal(&e.conn, &req, Some("scrape")).unwrap();
    assert_eq!(out.outcome, "skipped", "分差不足不许覆盖");
    assert!(
        out.skipped
            .iter()
            .any(|s| s.reason.starts_with("policy:low_margin")),
        "跳过原因应指出分差：{:?}",
        out.skipped
    );

    let payload: String = e
        .conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .expect("分差不足的覆盖应进复核队列");
    let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(p["proposals"][0]["reason"], "policy:low_margin:0.03<0.10");
    assert_eq!(
        p["margin"], 0.03,
        "合并提案时不能丢掉 payload 顶层的 margin"
    );
    assert_eq!(p["top_score"], 0.99, "其它顶层字段也要原样保留");
}

/// #1017 / 迭代 11 P1-2：`ambiguous=true` 的提案在 Policy 与交互式接受
/// （User + origin=review）下**结果一致**：整体转复核、库值不动。
/// 用户确实要采用其中一个值，走单曲页的手动字段编辑（origin=None）。
#[test]
fn ambiguous_proposal_is_not_auto_written_but_manual_edit_works() {
    let e = env("ambiguous-gate");
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.99, ?1, unixepoch())",
            params![
                r#"{"ambiguous":true,"top_score":0.99,"second_score":0.98,"proposals":[{"field":"title","from":null,"to":"晚风","source":"qq"}]}"#
            ],
        )
        .unwrap();

    let policy = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("晚风".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 1 },
        request_id: Some("ambiguous-policy".into()),
        confidence: Some(0.99),
        margin: Some(0.01),
        origin: None,
        batch_id: None,
    };
    let out = accept_proposal(&e.conn, &policy, Some("scrape")).unwrap();
    assert_eq!(out.outcome, "skipped", "歧义提案不许自动写");
    assert!(
        out.skipped.iter().any(|s| s.reason == "policy:ambiguous"),
        "跳过原因应指出歧义：{:?}",
        out.skipped
    );
    let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, mt_core::TrackId(1))
        .ok()
        .flatten()
        .unwrap_or_default();
    assert_eq!(tags.title, None, "被拦下时库值必须保持不变");

    // 交互式接受（复核页/单曲页）与 Policy 自动写入结果必须一致：也拦。
    let interactive = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("晚风".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("ambiguous-interactive".into()),
        confidence: None,
        margin: None,
        origin: Some("review".into()),
        batch_id: None,
    };
    let out = accept_proposal(&e.conn, &interactive, Some("review")).unwrap();
    assert_eq!(out.outcome, "skipped", "交互式接受也要过歧义闸");
    assert!(
        out.skipped.iter().any(|s| s.reason == "policy:ambiguous"),
        "跳过原因应指出歧义：{:?}",
        out.skipped
    );
    let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, mt_core::TrackId(1))
        .ok()
        .flatten()
        .unwrap_or_default();
    assert_eq!(tags.title, None, "被拦下时库值必须保持不变");

    // 真正的用户手动编辑字段（不是接受建议）仍走 Q14 的放行路径。
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("晚风".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("ambiguous-manual".into()),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    let out = accept_proposal(&e.conn, &manual, None).unwrap();
    assert_eq!(out.outcome, "written", "手动编辑字段不受歧义闸影响");
    let tags = mt_db::repo::current_tags_from_tag_row(&e.conn, mt_core::TrackId(1))
        .ok()
        .flatten()
        .unwrap_or_default();
    assert_eq!(tags.title.as_deref(), Some("晚风"));
}

/// #1027：文本源（QQ/网易云）没有指纹背书，不能自动覆盖已有值；补空仍可写。
#[test]
fn low_trust_source_cannot_auto_overwrite_but_can_fill() {
    let e = env("low-trust");
    accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        None,
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("旧标题".into()),
            }],
            source: ConfirmSourceDto::User,
            request_id: Some("seed-title".into()),
            confidence: None,
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let req = PatchRequest {
        track_id: 1,
        changes: vec![
            mt_api::FieldChangeDto {
                field: "title".into(),
                from: Some("旧标题".into()),
                to: Some("新标题".into()),
            },
            mt_api::FieldChangeDto {
                field: "album".into(),
                from: None,
                to: Some("专辑".into()),
            },
        ],
        source: ConfirmSourceDto::Policy { level: 2 },
        request_id: Some("low-trust-1".into()),
        confidence: Some(0.99),
        margin: Some(0.50),
        origin: None,
        batch_id: None,
    };
    let out =
        accept_proposal_with_conflicts(&e.conn, &req, Some("scrape"), &[], Some("qq")).unwrap();
    assert_eq!(
        out.outcome, "written",
        "album 补空应写入：{:?}",
        out.skipped
    );
    assert!(
        out.skipped
            .iter()
            .any(|s| s.field == "title" && s.reason == "policy:low_trust"),
        "低可信来源的覆盖应被拦下并说明原因：{:?}",
        out.skipped
    );
    let album: Option<String> = e
        .conn
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(album.as_deref(), Some("专辑"), "补空不受低可信闸影响");
}

/// #1027：来源可信度映射是显式的，不再一律 0.9。
#[test]
fn source_trust_mapping_is_explicit() {
    assert_eq!(source_trust_for(Some("acoustid")), 1.0);
    assert_eq!(source_trust_for(Some("qq")), 0.45);
    assert_eq!(source_trust_for(Some("netease")), 0.45);
    assert_eq!(source_trust_for(Some("musicbrainz")), 0.9);
    assert_eq!(source_trust_for(None), 0.9, "缺源名保持旧行为");
}

/// #823 / #461 残余 1：同字段已有**刮削来源**提案时，这次命中的 gate 原因要能
/// 到用户眼前。
///
/// 真实路径上「同字段已有提案」是常态（自动写入的字段一定来自 payload 的
/// proposals），所以改之前 `policy:low_margin:...` 几乎永远不会出现在复核队列里：
/// `queue_for_review` 直接 `continue`，界面只剩一条来源标签（「文本召回」）。
///
/// 变异方向：把「已有提案」分支改回无条件 `continue` ⇒ 顶层 `reason` 仍是
/// 「文本召回」，`reason_of` 返回来源标签，本用例红。
#[test]
fn gate_reason_reaches_review_queue_when_field_already_proposed() {
    let e = env("gate-reason-existing");
    // 已有标题（覆盖场景的前提）+ L2（L1 只补空，根本走不到分差闸）
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("已有标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("manual-seed".into()),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_proposal(&e.conn, &manual, None).unwrap();
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','2')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    // 队列里已有一条**刮削来源**提案：没有 `origin` 键，`reason` 是源备注，
    // 顶层 `reason` 是来源标签。状态用生产路径的 `applying`（批量接受先抢占）。
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.99, ?1, unixepoch())",
            params![
                r#"{"reason":"文本召回","margin":0.03,"top_score":0.99,"proposals":[{"field":"title","from":"已有标题","to":"源给的标题","reason":"文本召回：相似度 0.81"}]}"#
            ],
        )
        .unwrap();

    let req = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 2 },
        request_id: Some("gate-reason-1".into()),
        confidence: Some(0.99),
        margin: Some(0.03),
        origin: None,
        batch_id: None,
    };
    let out = accept_proposal(&e.conn, &req, Some("scrape")).unwrap();
    assert_eq!(out.outcome, "skipped", "分差不足不许覆盖");

    let payload: String = e
        .conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .expect("分差不足的覆盖应进复核队列");
    let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let props = p["proposals"].as_array().cloned().unwrap_or_default();

    // 1) 复核队列接口给出的 reason = 这次的 gate 码（reason_of 的兜底就是顶层 reason）
    assert_eq!(
        crate::routes::scrape::reason_of(&p, &props),
        "policy:low_margin:0.03<0.10",
        "用户要看到「为什么没自动覆盖」，不是来源标签：{p}"
    );
    // 2) 来源标签没丢：挪到 source_reason
    assert_eq!(
        p["source_reason"], "文本召回",
        "顶层来源标签不能被 gate 码顶掉：{p}"
    );
    // 3) 原提案的源备注不被覆盖，也不新增第二条提案
    assert_eq!(
        props.len(),
        1,
        "同字段不得新增第二条提案（否则复核页会看到重复项）：{p}"
    );
    assert_eq!(
        p["proposals"][0]["reason"], "文本召回：相似度 0.81",
        "刮削来源的 reason 是源备注，不能被 gate 码覆盖：{p}"
    );
}

/// #823 / #461 残余 1 的另一半：已有提案是**自动化来源**时，它的 `reason`
/// 本来就是 gate 码 —— 必须更新成这次的，不能停在上一轮的旧码上。
///
/// 变异方向：把更新分支删掉（继续 `continue`）⇒ `reason` 仍是
/// `policy:L1_fill_only`，本用例红。
#[test]
fn stale_automation_reason_is_refreshed_to_the_current_gate() {
    let e = env("gate-reason-refresh");
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("已有标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: Some("manual-seed".into()),
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_proposal(&e.conn, &manual, None).unwrap();
    // 上一轮自动化留下的提案：reason 是旧的 gate 码（L1 只补空）
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.99, ?1, unixepoch())",
            params![
                r#"{"reason":"文本召回","proposals":[{"field":"title","from":"已有标题","to":"旧建议","reason":"policy:L1_fill_only","origin":"automation"}]}"#
            ],
        )
        .unwrap();

    // 这一轮被总门槛拦下（置信度低于地板）—— 与上一轮是**不同的** gate
    let req = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "title".into(),
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 2 },
        request_id: Some("gate-refresh-1".into()),
        confidence: Some(0.5),
        margin: None,
        origin: None,
        batch_id: None,
    };
    let out = accept_proposal(&e.conn, &req, Some("scrape")).unwrap();
    assert_eq!(out.outcome, "skipped", "低于地板不许写");

    let payload: String = e
        .conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let reason = p["proposals"][0]["reason"].as_str().unwrap_or_default();
    assert_ne!(
        reason, "policy:L1_fill_only",
        "不能停在上一轮的旧 gate 码上：{p}"
    );
    assert!(
        reason.starts_with("policy:below_floor"),
        "要更新成这一轮真正的 gate 码：{p}"
    );
    assert_eq!(
        p["proposals"].as_array().map(|a| a.len()),
        Some(1),
        "同字段不得新增第二条提案：{p}"
    );
}

/// 批量接受 seam 必须把提案的分差带进请求，否则写入侧永远看不到 margin。
#[test]
fn batch_accept_request_carries_margin() {
    let e = env("batch-margin");
    let req = batch_accept_patch_request(&e.conn, 1, Vec::new(), 0.97, Some(0.12));
    assert_eq!(req.margin, Some(0.12));
    assert_eq!(req.confidence, Some(0.97_f32));
    assert_eq!(
        req.source,
        ConfirmSourceDto::Policy { level: 1 },
        "级别仍按当前生效配置（默认 L1），margin 不影响分级"
    );
}

/// 总门槛：置信度低于它就一律不自动写（L3 例外，见下一条）。
///
/// 方向很重要：门槛是「不许低于」，**不是**把分数抬到门槛——
/// 抬高等于把低分放行（实现时踩过这个坑）。
#[test]
fn confidence_floor_blocks_low_scores() {
    let tags = mt_core::TagSet::default();
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("T".into()),
    }];
    // L2 门槛 0.90 + 总门槛 0.95 → 0.92 分：低于总门槛 → 不写
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes.clone(),
        &tags,
        Some(0.92),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.95,
        None,
    );
    assert!(kept.is_empty(), "低于总门槛不该写");
    assert!(
        skipped[0].1.starts_with("policy:below_floor"),
        "理由要说清是总门槛：{}",
        skipped[0].1
    );
    // 0.97 分：过门槛 → 照常写
    let (kept2, _) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.97),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.95,
        None,
    );
    assert_eq!(kept2.len(), 1);
    // 默认门槛是 0.90（进程级配置缓存：与临时改地板的用例串行）
    let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
    let _restore = crate::tests::RestoreQueueMaxCache;
    assert_eq!(confidence_floor(), 0.90);
}

/// #9 AC1：L3 不许被全局地板吃掉。
///
/// 地板默认 0.90 高于 L3 门槛 0.85；若地板先于分级生效，L3 在实际写入里
/// 恒等于 L2，用户在设置页选「L3 批量写（≥85%）」等于没选。
/// 这条用**真实默认地板**（0.90）钉住 0.85~0.90 这一段归 L3。
#[test]
fn l3_is_not_clamped_by_the_global_floor() {
    // 读的是默认地板，而它是进程级缓存 ⇒ 与临时改地板的用例串行。
    let _cfg_guard = crate::tests::PROPOSALS_QUEUE_MAX_LOCK.blocking_lock();
    let _restore = crate::tests::RestoreQueueMaxCache;
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("新标题".into()),
    }];
    let floor = confidence_floor();
    assert_eq!(floor, 0.90, "这条测的就是默认地板");

    // L3 + 0.86：低于地板、高于 L3 门槛 → 该写（覆盖非空字段）
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes.clone(),
        &tags,
        Some(0.86),
        crate::policy::Level::L3,
        mt_core::CircuitState::Auto,
        floor,
        None,
    );
    assert_eq!(kept.len(), 1, "L3 在 0.86 该写，不该被 0.90 的地板吃掉");
    assert!(skipped.is_empty());

    // 同一分数换 L2：地板更严，理由仍是总门槛
    let (kept_l2, skipped_l2) = filter_by_policy_with_circuit(
        changes.clone(),
        &tags,
        Some(0.86),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        floor,
        None,
    );
    assert!(kept_l2.is_empty(), "L2 在 0.86 不该写");
    assert!(
        skipped_l2[0].1.starts_with("policy:below_floor"),
        "L2 的理由应是总门槛：{}",
        skipped_l2[0].1
    );

    // L3 自己的门槛仍然生效：0.84 → 精度不足
    let (kept_low, skipped_low) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.84),
        crate::policy::Level::L3,
        mt_core::CircuitState::Auto,
        floor,
        None,
    );
    assert!(kept_low.is_empty(), "L3 自己的门槛（0.85）不能一起被豁免");
    assert_eq!(skipped_low[0].1, "low_confidence");
}

/// #9 AC1：**L1 也要吃全局地板**（`level_floor` 的 L1 分支此前无人钉）。
///
/// 以前全部 L1 用例传的 `floor` 都是 0.0，于是把 `level_floor` 改成「只有 L3 例外」
/// 以外的写法（例如 `_ => 0.0`，把地板整体取消）全套仍绿。这里用 0.95 的地板 +
/// 0.92 的分数量出 L1 与 L3 的差别：**空字段**（L1 本来允许补空）也必须被地板拦下，
/// 否则「只补空」会绕过用户在设置页调高的那条底线。
#[test]
fn l1_does_not_bypass_the_global_floor() {
    let tags = mt_core::TagSet::default(); // 空字段：L1 允许写的那一类
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("T".into()),
    }];
    // 0.92 够得着 L1 的分级门槛（0.90），但够不着 0.95 的地板 ⇒ 不写
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes.clone(),
        &tags,
        Some(0.92),
        crate::policy::Level::L1,
        mt_core::CircuitState::Auto,
        0.95,
        None,
    );
    assert!(kept.is_empty(), "L1 也要吃全局地板，不能只补空就放行");
    assert_eq!(
        skipped[0].1, "policy:below_floor:0.95",
        "理由要说清是总门槛（不是精度不够，也不是 L1 只补空）"
    );
    // 同分同地板换 L3：L3 不吃地板 ⇒ 该写（这条同时钉住例外只给 L3）
    let (kept_l3, skipped_l3) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.92),
        crate::policy::Level::L3,
        mt_core::CircuitState::Auto,
        0.95,
        None,
    );
    assert_eq!(kept_l3.len(), 1, "L3 豁免地板这条不能被顺手删掉");
    assert!(skipped_l3.is_empty());
}

/// 熔断期间**任何**自动写入都必须降级为建议。
///
/// 以前 filter_by_policy 里把 circuit 硬编码成 Auto，
/// 于是状态机算得再准也拦不住写入。
#[test]
fn suspended_circuit_blocks_automatic_writes() {
    let e = env("circuit");
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('circuit.state','Suspended')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    // 全局放到 L3、置信度满分、字段为空——正常情况下必写
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("circuit-1".into()),
            confidence: Some(0.99),
            margin: None,
            origin: None,
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "skipped", "熔断期间不许自动写");
    assert_eq!(r.fields, 0);
    let title: Option<String> = e
        .conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .ok();
    assert!(title.is_none(), "标签不该被写入");
}

/// #9 AC2（#633 选项 1「熔断期间继续抽样自动产出的建议」）：
/// 熔断期间一个字都不写进音频文件，但**自动提案本身仍要进抽检池**。
///
/// 为什么这条必须走生产入口：`suspended_circuit_blocks_automatic_writes` 只证明
/// 「不写」，而验收说的是「熔断后能恢复」。恢复要靠 `precision_stat` 继续有新样本，
/// 样本的唯一入口是抽检批次——所以这里断言批次里真的多了一条 `suggest` 样本，
/// 且源名/置信度/「没有版本」都对。把 `sample_suggestion(...)` 那行删掉，这条必红。
#[test]
fn suspended_circuit_still_samples_the_suggestion() {
    let e = env("circuit-suggest");
    // 熔断：与上一条用例同一套前置（这组前置在 Auto 下是「必写」的，见上一条）。
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('circuit.state','Suspended')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let r = accept_proposal_with_conflicts(
        &e.conn,
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("circuit-suggest-1".into()),
            confidence: Some(0.99),
            margin: None,
            origin: None,
            batch_id: None,
        },
        // 批量自动接受的原样来源：调用方实参 `scrape` + 产生建议的源名。
        Some("scrape"),
        &[],
        Some("musicbrainz"),
    )
    .unwrap();
    assert_eq!(r.outcome, "skipped", "熔断期间仍然不许自动写");

    let raw: String = e
        .conn
        .query_row(
            "SELECT value FROM preference WHERE key='audit.batch'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let batch: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw).unwrap_or_default();
    assert_eq!(batch.len(), 1, "熔断期间的建议必须进抽检批次：{raw}");
    assert_eq!(
        batch[0].origin, "suggest",
        "样本口径要能区分「建议」与「写入」"
    );
    assert_eq!(batch[0].source, "musicbrainz", "源名不能退化成 policy");
    assert_eq!(batch[0].confidence, 0.99);
    assert!(
        batch[0].version_id.is_none(),
        "建议没有写盘，就不该有版本号"
    );

    // 对照组：非熔断（Auto）时同一条提案是「写盘」样本，不是建议样本。
    // 否则「多加一条 suggest」可能只是把写盘样本也标错了口径。
    let e2 = env("circuit-suggest-auto");
    e2.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let ok = accept_proposal_with_conflicts(
        &e2.conn,
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("circuit-suggest-2".into()),
            confidence: Some(0.99),
            margin: None,
            origin: None,
            batch_id: None,
        },
        Some("scrape"),
        &[],
        Some("musicbrainz"),
    )
    .unwrap();
    assert_eq!(ok.outcome, "written", "Auto 下这条本来就该写");
    let raw2: String = e2
        .conn
        .query_row(
            "SELECT value FROM preference WHERE key='audit.batch'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let batch2: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw2).unwrap_or_default();
    assert_eq!(batch2.len(), 1);
    assert_eq!(batch2[0].origin, "policy", "写盘样本仍是 policy 口径");
    assert!(batch2[0].version_id.is_some(), "写盘样本要带版本号");
}

/// 「**只在熔断期间**抽建议样本」这条守卫（#736 R1 / #9 AC2）。
///
/// `sample_suggestion` 的第一道条件是「熔断中」。删掉它之后，`Auto`/`Probation` 下
/// 因为**置信度不够**被拦下的提案也会进抽检池 ⇒ `precision_stat` 里混进
/// 「本来就没打算写」的样本 ⇒ 精度口径被稀释，用户看到的熔断阈值变得没法判断。
///
/// 所以这一条必须同时钉住两头：Auto 下**不产**样本、Suspended 下**产一条**
/// `suggest` 样本。只有前半截时，删掉守卫照样全绿。
#[test]
fn only_the_suspended_circuit_samples_suggestions() {
    // —— Auto：低置信度提案被闸门拦下，但它「本来就没打算写」，不进抽检池 ——
    let e = env("suggest-only-auto");
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let blocked = accept_proposal_with_conflicts(
        &e.conn,
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("suggest-only-auto-1".into()),
            // 0.5 低于 L3 自己的门槛 0.85：这条一定被拦下。
            confidence: Some(0.5),
            margin: None,
            origin: None,
            batch_id: None,
        },
        Some("scrape"),
        &[],
        Some("musicbrainz"),
    )
    .unwrap();
    assert_eq!(blocked.outcome, "skipped", "置信度不够本来就该被拦下");
    let raw: String = e
        .conn
        .query_row(
            "SELECT value FROM preference WHERE key='audit.batch'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let batch: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw).unwrap_or_default();
    assert!(
        batch.is_empty(),
        "Auto 下被闸门拦下的提案不进抽检池（它本来就没打算写）：{raw}"
    );

    // —— Suspended：同一条提案被熔断降级成建议，**要**进抽检池 ——
    let e2 = env("suggest-only-suspended");
    e2.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('circuit.state','Suspended')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    e2.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','3')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let r = accept_proposal_with_conflicts(
        &e2.conn,
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "title".into(),
                from: None,
                to: Some("新标题".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("suggest-only-suspended-1".into()),
            confidence: Some(0.5),
            margin: None,
            origin: None,
            batch_id: None,
        },
        Some("scrape"),
        &[],
        Some("musicbrainz"),
    )
    .unwrap();
    assert_eq!(r.outcome, "skipped", "熔断期间仍然不许自动写");
    let raw2: String = e2
        .conn
        .query_row(
            "SELECT value FROM preference WHERE key='audit.batch'",
            [],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let batch2: Vec<crate::policy::AutoWrite> = serde_json::from_str(&raw2).unwrap_or_default();
    assert_eq!(batch2.len(), 1, "熔断期间的建议必须进抽检池：{raw2}");
    assert_eq!(
        batch2[0].origin, "suggest",
        "样本口径要能区分「建议」与「写入」"
    );
    assert!(
        batch2[0].version_id.is_none(),
        "建议没有写盘，就不该有版本号"
    );
}

/// 生效等级取小：全局更保守时要听全局的。
#[test]
fn effective_level_takes_the_smaller_one() {
    let e = env("level");
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, 0),
        crate::policy::Level::L1,
        "全局更保守时要听全局的"
    );
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','0')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    assert_eq!(
        effective_automation_level(&e.conn, &ConfirmSourceDto::Policy { level: 3 }, 0),
        crate::policy::Level::L0,
        "全局 L0 时请求不能放宽"
    );
}

/// L1 只补空字段：目标字段已有值时跳过，并给出原因。
#[test]
fn level_l1_only_fills_empty_fields() {
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("新标题".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L1,
        mt_core::CircuitState::Auto,
        0.0,
        None,
    );
    assert!(kept.is_empty(), "L1 不许覆盖已有值");
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].1, "policy:L1_fill_only");
}

/// L1 可以补空字段。
#[test]
fn level_l1_fills_empty_field() {
    let tags = mt_core::TagSet::default();
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("新标题".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L1,
        mt_core::CircuitState::Auto,
        0.0,
        None,
    );
    assert_eq!(kept.len(), 1, "空字段应可写");
    assert!(skipped.is_empty());
}

/// 覆盖已有值时的候选分差闸门：分差不够就不覆盖，转建议。
///
/// 置信度回答「有多像」，margin 回答「比第二名强多少」。0.99 分但只赢
/// 0.05 时覆盖，等于用五五开的值换掉一个可能正确的值。
#[test]
fn overwrite_with_low_margin_is_skipped() {
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: Some("已有标题".into()),
        to: Some("新标题".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        Some(0.05),
    );
    assert!(kept.is_empty(), "分差不足时不许覆盖");
    assert_eq!(skipped.len(), 1);
    assert!(
        skipped[0].1.starts_with("policy:low_margin"),
        "原因要指出是分差问题，不是置信度：{}",
        skipped[0].1
    );
}

/// 分差够了照常覆盖；**没有**分差信息（手动/导入/旧请求）时不加闸。
#[test]
fn overwrite_margin_gate_only_fires_below_threshold() {
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = || {
        vec![FieldChange {
            field: mt_core::Field::Title,
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        }]
    };
    let (kept, _) = filter_by_policy_with_circuit(
        changes(),
        &tags,
        Some(0.99),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        Some(MIN_OVERWRITE_MARGIN),
    );
    assert_eq!(
        kept.len(),
        1,
        "刚好到门槛应放行（与 policy 的严格小于口径一致）"
    );

    let (kept_none, _) = filter_by_policy_with_circuit(
        changes(),
        &tags,
        Some(0.99),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        None,
    );
    assert_eq!(kept_none.len(), 1, "没有 margin 的旧请求保持原行为");
}

/// 填空白字段不看分差：没有旧值可毁，分差再小也值得填。
#[test]
fn empty_field_ignores_margin_gate() {
    let tags = mt_core::TagSet::default();
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("新标题".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        Some(0.0),
    );
    assert_eq!(kept.len(), 1, "空字段的分差为 0 也应允许填入");
    assert!(skipped.is_empty());
}

/// #9 AC1「L2/L3 覆盖按字段置信度」：整首 0.97，但「专辑」这一维只有 0.62 时，
/// **不许覆盖**已有专辑——把可能正确的值换成五五开的值，比不写更糟。
///
/// 走完整 `accept_proposal` 调用点（不是直接调纯函数）：把 `gate_and_filter`
/// 里那段接线删掉，本用例立刻红。
#[test]
fn overwrite_gated_by_the_fields_own_confidence() {
    let e = env("field-conf-gate");
    // 生效级别 = 请求级别 ∩ 库设置级别（默认 L1）⇒ 不设这一项，
    // L1「只补空」会先把覆盖拦掉，测的就不是逐维闸门了。
    pref_set(&e.conn, "automation_level", "2").unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.97, ?1, 0)",
            params![
                serde_json::json!({
                    "known": {"title": true, "artist": true, "album": true, "duration": true,
                              "track": true, "trust": true, "year": true},
                    "field_confidence": {"title": 0.97, "artist": 0.95, "album": 0.62,
                                         "duration": 0.99, "track": 0.98, "trust": 0.9,
                                         "year": 0.96},
                })
                .to_string()
            ],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: Some("旧专辑".into()),
                to: Some("新专辑".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("field-conf-1".into()),
            confidence: Some(0.97),
            margin: Some(0.50),
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_ne!(
        r.outcome, "written",
        "整体 0.97 也不代表这一维够像，不许覆盖：{:?}",
        r.skipped
    );
    let reason = r
        .skipped
        .iter()
        .find(|s| s.field == "album")
        .map(|s| s.reason.clone())
        .unwrap_or_default();
    assert!(
        reason.starts_with("policy:field_low_confidence:0.62"),
        "理由要指出是这一维的分数不够，而不是整体置信度：{reason}"
    );
    let album: String = e
        .conn
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(album, "旧专辑", "被拦下的覆盖不许动库里的值");
}

/// 对照：这一维自己够像（0.95 ≥ L2 的 0.90）时照常覆盖，
/// 证明上面的拦截来自逐维分数，而不是把覆盖一律打死。
#[test]
fn overwrite_passes_when_the_field_score_is_high() {
    let e = env("field-conf-pass");
    pref_set(&e.conn, "automation_level", "2").unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.97, ?1, 0)",
            params![
                serde_json::json!({
                    "known": {"album": true},
                    "field_confidence": {"album": 0.95},
                })
                .to_string()
            ],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: Some("旧专辑".into()),
                to: Some("新专辑".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 2 },
            request_id: Some("field-conf-2".into()),
            confidence: Some(0.97),
            margin: Some(0.50),
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_eq!(r.outcome, "written", "这一维够像就该写：{:?}", r.skipped);
    let album: String = e
        .conn
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(album, "新专辑");
}

/// #1027：`extra:*` 不能恒判「非空」——Discogs 的 label/catno 目前是
/// `Field::Extra`，恒非空会让 L1 永远补不了这些字段，且永远按覆盖闸处理。
#[test]
fn extra_field_is_empty_until_value_present() {
    let mut tags = mt_core::TagSet::default();
    let label = mt_core::Field::Extra("label".to_string());
    assert!(field_is_empty(&label, &tags), "缺键应算空");
    tags.set_extra("label", Some("青禾".into()));
    assert!(!field_is_empty(&label, &tags), "有值应算非空");
    tags.set_extra("label", Some("   ".into()));
    assert!(field_is_empty(&label, &tags), "纯空白应算空");
}

/// 逐字段闸门的边界：只拦覆盖 / 只拦有分数的字段 / 冲突理由优先 / L3 用 0.85。
#[test]
fn field_confidence_gate_edges() {
    let tags = mt_core::TagSet {
        album: Some("旧专辑".into()),
        ..Default::default()
    };
    let scores = serde_json::json!({"album": 0.62});
    let overwrite = |field: mt_core::Field| {
        vec![FieldChange {
            field,
            from: Some("旧".into()),
            to: Some("新".into()),
        }]
    };

    // 1) 填空白字段不看这一维的分数（没有旧值可毁）
    let (kept, skipped) = split_by_field_confidence(
        vec![FieldChange {
            field: mt_core::Field::Album,
            from: None,
            to: Some("新".into()),
        }],
        &mt_core::TagSet::default(),
        crate::policy::Level::L2,
        0.90,
        &scores,
        &[],
    );
    assert_eq!(kept.len(), 1, "填空白字段不该被逐维分数拦下");
    assert!(skipped.is_empty());

    // 2) 不在提案七维里的字段没有分数 ⇒ 退回整体置信度，不加新闸
    let (kept2, skipped2) = split_by_field_confidence(
        overwrite(mt_core::Field::Genre),
        &tags,
        crate::policy::Level::L2,
        0.90,
        &scores,
        &[],
    );
    assert_eq!(kept2.len(), 1, "没有这一维的分数 ≠ 分数为 0");
    assert!(skipped2.is_empty());

    // 3) 老提案没有 field_confidence ⇒ 整段不加闸
    let (kept3, _) = split_by_field_confidence(
        overwrite(mt_core::Field::Album),
        &tags,
        crate::policy::Level::L2,
        0.90,
        &serde_json::Value::Null,
        &[],
    );
    assert_eq!(kept3.len(), 1, "没有信号时保持原行为");

    // 4) 冲突字段让位给 `policy:conflict_pending`（更根本的理由）
    let (kept4, skipped4) = split_by_field_confidence(
        overwrite(mt_core::Field::Album),
        &tags,
        crate::policy::Level::L2,
        0.90,
        &scores,
        &["album".to_string()],
    );
    assert_eq!(kept4.len(), 1, "冲突字段交给冲突闸，理由要说准");
    assert!(skipped4.is_empty());

    // 5) L3 的覆盖门槛是 0.85，不吃全局地板 0.90
    let (kept5, _) = split_by_field_confidence(
        overwrite(mt_core::Field::Album),
        &tags,
        crate::policy::Level::L3,
        0.90,
        &serde_json::json!({"album": 0.87}),
        &[],
    );
    assert_eq!(kept5.len(), 1, "L3 覆盖门槛 0.85：0.87 应当放行");

    // 6) 正向：L2 下 0.87 < 0.90 必须拦。缺这一条时整道闸被摘掉也全绿（验证判决 R1）。
    let (kept6, skipped6) = split_by_field_confidence(
        overwrite(mt_core::Field::Album),
        &tags,
        crate::policy::Level::L2,
        0.90,
        &serde_json::json!({"album": 0.87}),
        &[],
    );
    assert!(kept6.is_empty(), "0.87 < L2 的门槛 0.90，必须拦");
    assert_eq!(skipped6.len(), 1);
    assert!(
        skipped6[0]
            .1
            .starts_with("policy:field_low_confidence:0.87"),
        "理由码要带分数与门槛：{}",
        skipped6[0].1
    );
}

/// 给用例准备「当前值非空」的标签行（覆盖才有旧值可毁）。
fn set_current_field(tags: &mut mt_core::TagSet, field: mt_core::Field) {
    match field {
        mt_core::Field::Title => tags.title = Some("旧标题".into()),
        mt_core::Field::Artist => tags.artist = Some("旧艺术家".into()),
        mt_core::Field::AlbumArtist => tags.album_artist = Some("旧专辑艺术家".into()),
        mt_core::Field::Album => tags.album = Some("旧专辑".into()),
        mt_core::Field::TrackNo => tags.track_no = Some(1),
        mt_core::Field::DiscNo => tags.disc_no = Some(1),
        mt_core::Field::Year => tags.year = Some(2001),
        mt_core::Field::Genre => tags.genre = Some("旧风格".into()),
        mt_core::Field::Composer => tags.composer = Some("旧作曲".into()),
        mt_core::Field::Lyricist => tags.lyricist = Some("旧作词".into()),
        mt_core::Field::Comment => tags.comment = Some("旧备注".into()),
        mt_core::Field::Lyrics => tags.lyrics = Some("旧歌词".into()),
        other => panic!("本用例没有为 {other:?} 准备当前值"),
    }
}

/// 一条「覆盖已有值」的变更。
fn overwrite_of(field: mt_core::Field) -> Vec<FieldChange> {
    vec![FieldChange {
        field,
        from: Some("旧值".into()),
        to: Some("新值".into()),
    }]
}

/// #727 R2（父单 #9 AC1）：逐维闸门要覆盖**七维映射表的每一项**。
///
/// 只测 `album` 时，把 `proposal_score_key` 的 `"track_no" => "track"` 改成
/// `"title"` 全套仍绿 —— 覆盖会比错维度。这里逐维各给一个低分、其余维给 0.99，
/// 任何一条映射写错都会让那道闸放行，本用例立刻红。
#[test]
fn field_gate_covers_every_proposal_dimension() {
    for (field, key) in [
        (mt_core::Field::Title, "title"),
        (mt_core::Field::Artist, "artist"),
        (mt_core::Field::Album, "album"),
        (mt_core::Field::TrackNo, "track"),
        (mt_core::Field::Year, "year"),
    ] {
        let mut current = mt_core::TagSet::default();
        set_current_field(&mut current, field.clone());
        let mut scores = serde_json::Map::new();
        for dim in ["title", "artist", "album", "track", "year"] {
            scores.insert(dim.to_string(), serde_json::json!(0.99));
        }
        scores.insert(key.to_string(), serde_json::json!(0.10));
        let (kept, skipped) = split_by_field_confidence(
            overwrite_of(field.clone()),
            &current,
            crate::policy::Level::L2,
            0.90,
            &serde_json::Value::Object(scores),
            &[],
        );
        assert!(
            kept.is_empty(),
            "{} 这一维只有 0.10，必须拦：{kept:?}",
            field.key()
        );
        assert_eq!(skipped.len(), 1, "{} 必须留一条拦截理由", field.key());
        assert!(
            skipped[0].1.starts_with("policy:field_low_confidence:0.10"),
            "{} 的理由要带这一维的分数（映射错维度就会变成别维的高分）：{}",
            field.key(),
            skipped[0].1
        );
    }

    // 提案七维里**没有分数**、但可写的标签字段：退回整体置信度，不加新闸。
    for field in [
        mt_core::Field::AlbumArtist,
        mt_core::Field::DiscNo,
        mt_core::Field::Genre,
        mt_core::Field::Composer,
        mt_core::Field::Lyricist,
        mt_core::Field::Comment,
        mt_core::Field::Lyrics,
    ] {
        let mut current = mt_core::TagSet::default();
        set_current_field(&mut current, field.clone());
        let (kept, skipped) = split_by_field_confidence(
            overwrite_of(field.clone()),
            &current,
            crate::policy::Level::L2,
            0.90,
            &serde_json::json!({ "title": 0.99 }),
            &[],
        );
        assert_eq!(
            kept.len(),
            1,
            "{} 没有这一维的分数 ≠ 分数为 0，不该被拦",
            field.key()
        );
        assert!(skipped.is_empty());
    }
}

/// #9 AC1 的**生产构造**回归：批量自动接受由 `batch_accept_patch_request` 生成
/// （请求里 `origin: None`），真正来源是调用方实参 `Some("scrape")`
/// （`routes::scrape` 的 apply_all）。闸门若只看 `req.origin`，这条路径永远不拦 ——
/// 2026-12-07 的验证判决正是这样抓到阻塞的，本用例钉住它。
#[test]
fn batch_accept_path_blocks_low_field_confidence_overwrite() {
    let e = env("field-conf-batch");
    pref_set(&e.conn, "automation_level", "2").unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.97, ?1, 0)",
            params![serde_json::json!({"field_confidence": {"album": 0.62}}).to_string()],
        )
        .unwrap();
    // 生产构造：来源在实参里，请求体里没有 origin。
    let req = batch_accept_patch_request(
        &e.conn,
        1,
        vec![mt_api::FieldChangeDto {
            field: "album".into(),
            from: Some("旧专辑".into()),
            to: Some("新专辑".into()),
        }],
        0.97,
        Some(0.50),
    );
    assert_eq!(
        req.origin, None,
        "批量路径的请求体不带 origin（正是坑所在）"
    );
    let r = accept_proposal_with_conflicts(&e.conn, &req, Some("scrape"), &[], None).unwrap();
    assert_ne!(
        r.outcome, "written",
        "批量自动接受也必须按逐维分数拦：{:?}",
        r.skipped
    );
    let reason = r
        .skipped
        .iter()
        .find(|s| s.field == "album")
        .map(|s| s.reason.clone())
        .unwrap_or_default();
    assert!(
        reason.starts_with("policy:field_low_confidence:0.62"),
        "真实生产构造要被拦，且理由说准是哪一维：{reason}"
    );
    let album: String = e
        .conn
        .query_row("SELECT album FROM tag WHERE track_id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(album, "旧专辑", "被拦下的覆盖不许动库里的值");
}

/// #727 R5（父单 #9 AC1）：逐维理由不许盖住**更根本**的分级理由。
///
/// L1 只补空 —— 这次覆盖的头号原因是「级别不允许覆盖」，不是「专辑这一维只有 0.62」。
/// 写成后者会引导用户去调分数，而真正该做的是把自动化级别提上去。
#[test]
fn level_reason_wins_over_low_field_confidence() {
    let e = env("field-conf-level-reason");
    pref_set(&e.conn, "automation_level", "1").unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.97, ?1, 0)",
            params![serde_json::json!({"field_confidence": {"album": 0.62}}).to_string()],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: Some("旧专辑".into()),
                to: Some("新专辑".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 1 },
            request_id: Some("field-conf-level".into()),
            confidence: Some(0.97),
            margin: Some(0.50),
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_ne!(r.outcome, "written", "L1 不许覆盖已有值：{:?}", r.skipped);
    let reason = r
        .skipped
        .iter()
        .find(|s| s.field == "album")
        .map(|s| s.reason.clone())
        .unwrap_or_default();
    assert_eq!(
        reason, "policy:L1_fill_only",
        "理由要说「L1 只补空」，不是逐维分数：{reason}"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// #727 R5：整档降级（`policy:band_degraded`）同样不被逐维理由遮蔽。
///
/// 这一档失准 ⇒ 整档降级是比「这一维像不像」更根本的原因，用户该等这一档
/// 恢复（或换源），不是去调分数。
#[test]
fn band_degraded_reason_wins_over_low_field_confidence() {
    let e = env("field-conf-band-reason");
    pref_set(&e.conn, "automation_level", "2").unwrap();
    e.conn
        .execute("UPDATE track SET rel_path='a.flac' WHERE id=1", [])
        .unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
        .unwrap();
    // 30 条样本、10 条正确 → Wilson 下界约 0.19，远低于 0.95
    e.conn
        .execute(
            "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
             VALUES ('musicbrainz|0.95-0.99|flac', 30, 10, unixepoch())",
            [],
        )
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.96, ?1, 0)",
            params![serde_json::json!({"field_confidence": {"album": 0.62}}).to_string()],
        )
        .unwrap();
    let req = PatchRequest {
        track_id: 1,
        changes: vec![mt_api::FieldChangeDto {
            field: "album".into(),
            from: Some("旧专辑".into()),
            to: Some("新专辑".into()),
        }],
        source: ConfirmSourceDto::Policy { level: 2 },
        request_id: Some("field-conf-band".into()),
        confidence: Some(0.96),
        margin: Some(0.50),
        origin: None,
        batch_id: None,
    };
    let (kept, skipped) =
        gate_and_filter(&e.conn, &req, 1, &[], Some("musicbrainz"), Some("scrape")).unwrap();
    assert!(kept.is_empty(), "失准档的覆盖必须降级为建议：{skipped:?}");
    let reason = skipped
        .iter()
        .find(|s| s.field == "album")
        .map(|s| s.reason.clone())
        .unwrap_or_default();
    assert!(
        reason.starts_with("policy:band_degraded:"),
        "整档降级要先说话，不能被逐维理由盖住：{reason}"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// #727 R1（父单 #9 AC1）：L3 的逐维门槛是 0.85，不吃全局地板 0.90。
///
/// 把 `threshold` 里的 `.max(confidence_threshold(level))` 删掉（L3 门槛变 0）时
/// 本用例会红：0.80 的覆盖会被放行。
#[test]
fn l3_field_gate_keeps_the_085_threshold() {
    let e = env("field-conf-l3-floor");
    pref_set(&e.conn, "automation_level", "3").unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, album) VALUES (1, '旧专辑')", [])
        .unwrap();
    e.conn
        .execute(
            "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
             VALUES (1, 'applying', 0.86, ?1, 0)",
            params![serde_json::json!({"field_confidence": {"album": 0.80}}).to_string()],
        )
        .unwrap();
    let r = accept_for_test(
        &e.conn,
        &e.dir.join("data"),
        Some(&e.dir.join("root")),
        &PatchRequest {
            track_id: 1,
            changes: vec![mt_api::FieldChangeDto {
                field: "album".into(),
                from: Some("旧专辑".into()),
                to: Some("新专辑".into()),
            }],
            source: ConfirmSourceDto::Policy { level: 3 },
            request_id: Some("field-conf-l3".into()),
            confidence: Some(0.86),
            margin: Some(0.50),
            origin: Some("review".into()),
            batch_id: None,
        },
    )
    .unwrap();
    assert_ne!(r.outcome, "written", "0.80 < L3 的 0.85：{:?}", r.skipped);
    let reason = r
        .skipped
        .iter()
        .find(|s| s.field == "album")
        .map(|s| s.reason.clone())
        .unwrap_or_default();
    assert_eq!(
        reason, "policy:field_low_confidence:0.80<0.85",
        "L3 的逐维门槛是 0.85（分级门槛），不是全局地板 0.90：{reason}"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// #99：多源冲突未解决时，自动写入不得覆盖已有字段（NFO/网络源冲突同形）。
///
/// 场景取最激进的一档：L3、置信度 0.99、分差 0.50 都放行，唯一能拦下这次
/// 覆盖的就是冲突名单本身。把冲突闸去掉，本用例立刻红。
#[test]
fn conflicted_overwrite_is_skipped_even_at_l3_with_high_margin() {
    let tags = mt_core::TagSet {
        year: Some(2002),
        ..Default::default()
    };
    let changes = vec![FieldChange {
        field: mt_core::Field::Year,
        from: Some("2002".into()),
        to: Some("2003".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit_conflicts(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L3,
        mt_core::CircuitState::Auto,
        0.0,
        Some(0.50),
        &["year".to_string()],
        None,
        0.9,
    );
    assert!(kept.is_empty(), "冲突字段不许自动覆盖已有值");
    assert_eq!(skipped.len(), 1);
    assert_eq!(
        skipped[0].1, "policy:conflict_pending",
        "原因要指出是未解决冲突，不是置信度或分差"
    );
}

/// 冲突只拦覆盖：字段为空时照旧补空（没有旧值可毁）。
#[test]
fn conflicted_empty_field_is_still_fillable() {
    let tags = mt_core::TagSet::default();
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("新标题".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit_conflicts(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        Some(0.50),
        &["title".to_string()],
        None,
        0.9,
    );
    assert_eq!(kept.len(), 1, "空字段不受冲突闸影响");
    assert!(skipped.is_empty());
}

/// 冲突名单是逐字段的：没点名的字段照常覆盖，不整首降级成「只补空」。
#[test]
fn conflict_gate_only_matches_named_field() {
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: Some("已有标题".into()),
        to: Some("新标题".into()),
    }];
    let (kept, skipped) = filter_by_policy_with_circuit_conflicts(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        Some(0.50),
        &["album".to_string()],
        None,
        0.9,
    );
    assert_eq!(kept.len(), 1, "没冲突的字段照写");
    assert!(skipped.is_empty());
}

/// 试探期（Probation）只补空：覆盖已有值转建议、补空仍写。
///
/// 走的是生产用的逐字段闸门（`filter_by_policy_with_circuit`），
/// 所以断言的跳过原因也必须准确——是「覆盖被拒」，不是「精度不够」。
#[test]
fn probation_only_fills_empty_fields() {
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = vec![
        FieldChange {
            field: mt_core::Field::Title,
            from: Some("已有标题".into()),
            to: Some("新标题".into()),
        },
        FieldChange {
            field: mt_core::Field::Album,
            from: None,
            to: Some("新专辑".into()),
        },
    ];
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.99),
        crate::policy::Level::L3,
        mt_core::CircuitState::Probation,
        0.0,
        None,
    );
    assert_eq!(kept.len(), 1, "只应保留补空的那个字段");
    assert_eq!(kept[0].field, mt_core::Field::Album);
    assert_eq!(skipped.len(), 1, "覆盖已有值的字段必须被拦下");
    assert_eq!(skipped[0].0.field, mt_core::Field::Title);
    assert_eq!(
        skipped[0].1, "policy:overwrite_not_allowed",
        "试探期拒绝覆盖的原因必须是覆盖被拒，不能报成精度不够"
    );
}

/// 置信度不够时转建议（不写）。
#[test]
fn low_confidence_is_not_written() {
    let tags = mt_core::TagSet::default();
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("T".into()),
    }];
    // L1 需要 ≥0.90
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.5),
        crate::policy::Level::L1,
        mt_core::CircuitState::Auto,
        0.0,
        None,
    );
    assert!(kept.is_empty());
    assert_eq!(skipped.len(), 1);
}

/// 端到端：被锁时，接受建议**真的不写库**，并回报原因。
///
/// 这是闸门最要紧的一条：不是「不调用」，是「库和文件都没变」。
#[test]
fn accept_skips_locked_track_and_reports_reason() {
    let e = env("locked-apply");
    add_lock(&e.conn, "track", Some("1"));
    // 留底：文件一个字节都不能变（接受建议不碰音频文件，ADR-0001）
    let bytes_before = std::fs::read(e.dir.join("root/a.wav")).unwrap();

    // 先手动接受一个标题（手动不受曲目锁阻挡，走库）
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("原标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: None,
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    let r1 = accept_proposal(&e.conn, &manual, None).unwrap();
    assert_eq!(r1.outcome, "written");

    // 自动接受（Policy）必须被锁挡下
    let r2 = accept_proposal(&e.conn, &policy_req(Some(0.99)), None).unwrap();
    assert_eq!(r2.outcome, "skipped", "被锁应跳过");
    assert!(
        r2.skipped.iter().any(|s| s.reason == "locked:track"),
        "应回报 locked:track，实际 {:?}",
        r2.skipped
    );

    // 库值没被改（标题还是手动接受的那条），文件也没被动过
    let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
        .unwrap()
        .unwrap();
    assert_eq!(
        db.title.as_deref(),
        Some("原标题"),
        "被锁的自动接受不应改库"
    );
    assert_eq!(
        std::fs::read(e.dir.join("root/a.wav")).unwrap(),
        bytes_before,
        "被锁的文件不应被自动流程改写"
    );
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 端到端：L0 时自动接受不写库（同样回报 skipped）。
#[test]
fn accept_l0_does_not_write() {
    let e = env("l0-apply");
    e.conn
        .execute(
            "INSERT INTO preference (key, value) VALUES ('automation_level','0')
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [],
        )
        .unwrap();
    let r = accept_proposal(&e.conn, &policy_req(Some(0.99)), None).unwrap();
    assert_eq!(r.outcome, "skipped");
    assert!(r.skipped.iter().any(|s| s.reason == "policy:L0"));
    let title: Option<String> = e
        .conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |r| r.get(0))
        .ok();
    assert!(title.is_none() || title.as_deref() == Some(""));
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// T68：被分级拦下的字段要**进复核队列**，不能静默丢弃。
#[test]
fn skipped_fields_go_to_review_queue() {
    let e = env("review-queue");

    // 先手动写一个标题，让字段非空
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("原标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: None,
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();

    // 自动写（L1，标题非空 → 被拦）
    let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
    assert_eq!(r.outcome, "skipped");
    assert!(r.skipped.iter().any(|s| s.reason == "policy:L1_fill_only"));

    // 复核队列里要有这条，而且带**待写的值**
    let payload: String = e
        .conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=1 AND status='pending'",
            [],
            |r| r.get(0),
        )
        .expect("被拦下的字段应进复核队列");

    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let arr = v.get("proposals").and_then(|p| p.as_array()).unwrap();
    assert_eq!(arr.len(), 1, "应有一条提案：{payload}");
    let p0 = &arr[0];
    assert_eq!(p0.get("field").and_then(|x| x.as_str()), Some("title"));
    assert_eq!(p0.get("to").and_then(|x| x.as_str()), Some("自动改的"));
    assert_eq!(
        p0.get("origin").and_then(|x| x.as_str()),
        Some("automation")
    );
    assert_eq!(
        p0.get("reason").and_then(|x| x.as_str()),
        Some("policy:L1_fill_only")
    );

    let _ = std::fs::remove_dir_all(&e.dir);
}

/// 复核队列不覆盖已有 pending 提案，只合并新字段。
#[test]
fn review_queue_merges_and_does_not_duplicate_field() {
    let e = env("review-merge");
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("原标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: None,
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();

    // 同一字段被拦两次：队列里只应有一条
    accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
    accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();

    let payload: String = e
        .conn
        .query_row(
            "SELECT payload FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    let arr = v.get("proposals").and_then(|p| p.as_array()).unwrap();
    assert_eq!(arr.len(), 1, "同一字段不该重复进队列：{payload}");
    let _ = std::fs::remove_dir_all(&e.dir);
}

/// T69：因锁跳过要留审计，否则用户不知道「为什么点了没变」。
#[test]
fn locked_skip_is_audited() {
    let e = env("audit-skip");
    add_lock(&e.conn, "track", Some("1"));

    let r = accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();
    assert_eq!(r.outcome, "skipped");

    let (op, detail): (String, String) = e
        .conn
        .query_row(
            "SELECT op, detail FROM op_log WHERE track_id=1 ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("应留下审计");
    assert_eq!(op, "write_skipped");
    assert!(detail.contains("locked:track"), "审计要写明原因：{detail}");
    assert!(detail.contains("title"), "审计要写明字段：{detail}");

    let _ = std::fs::remove_dir_all(&e.dir);
}

/// T69：全被分级拦下也要留审计。
#[test]
fn policy_skip_is_audited() {
    let e = env("audit-policy");
    // 先让标题非空
    let manual = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("原标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: None,
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    accept_for_test(&e.conn, &e.dir.join("data"), None, &manual).unwrap();
    accept_for_test(&e.conn, &e.dir.join("data"), None, &policy_req(Some(0.99))).unwrap();

    let n: i64 = e
        .conn
        .query_row(
            "SELECT count(*) FROM op_log WHERE track_id=1 AND op='write_skipped'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(n >= 1, "分级拦下应留审计，实际 {n} 条");
    let _ = std::fs::remove_dir_all(&e.dir);
}

// —— 迭代 11 P1-2：交互式接受与「全部接受」/Policy 同一套写入门控 ——

fn parity_change(field: &str, from: Option<&str>, to: &str) -> FieldChangeDto {
    FieldChangeDto {
        field: field.into(),
        from: from.map(str::to_string),
        to: Some(to.to_string()),
    }
}

fn parity_seed_proposal(conn: &Connection, score: f64, payload: serde_json::Value) {
    conn.execute("DELETE FROM scrape_proposal", []).unwrap();
    conn.execute(
        "INSERT INTO scrape_proposal (track_id, status, score, payload, updated_at)
         VALUES (1, 'pending', ?1, ?2, unixepoch())",
        params![score, payload.to_string()],
    )
    .unwrap();
}

fn parity_set_level(conn: &Connection, level: &str) {
    conn.execute(
        "INSERT INTO preference (key, value) VALUES ('automation_level', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![level],
    )
    .unwrap();
}

fn parity_tags(conn: &Connection) -> mt_core::TagSet {
    mt_db::repo::current_tags_from_tag_row(conn, mt_core::TrackId(1))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// 同一场景分别走交互式接受（`User` + `origin=review`，生产复核页/单曲页请求）
/// 与「全部接受」同款 `Policy` 请求，并断言两边结果一致（结果、跳过原因、
/// 库值、待复核提案行）。
fn parity_run(
    case: &str,
    seed: impl Fn(&Connection),
    changes: Vec<FieldChangeDto>,
) -> (Env, Env, WriteResultDto, WriteResultDto) {
    let a = env(&format!("parity-{case}-interactive"));
    let b = env(&format!("parity-{case}-policy"));
    seed(&a.conn);
    seed(&b.conn);

    let interactive_req = PatchRequest {
        track_id: 1,
        changes: changes.clone(),
        source: ConfirmSourceDto::User,
        request_id: Some(format!("parity-{case}-interactive")),
        // 生产交互式请求可以不带 confidence：后端以提案行 score 为准。
        confidence: None,
        margin: None,
        origin: Some("review".into()),
        batch_id: None,
    };
    let interactive = accept_proposal(&a.conn, &interactive_req, None).unwrap();

    let score: f64 = b
        .conn
        .query_row(
            "SELECT score FROM scrape_proposal WHERE track_id=1",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0.0);
    let policy_req = batch_accept_patch_request(&b.conn, 1, changes, score, None);
    let policy =
        accept_proposal_with_conflicts(&b.conn, &policy_req, Some("scrape"), &[], None).unwrap();

    assert_eq!(
        interactive.outcome, policy.outcome,
        "{case}: 交互式接受与全部接受的结果必须一致"
    );
    assert_eq!(
        interactive.fields, policy.fields,
        "{case}: 写入字段数必须一致"
    );
    assert_eq!(
        interactive.skipped, policy.skipped,
        "{case}: 跳过字段与原因必须一致"
    );
    assert_eq!(
        parity_tags(&a.conn),
        parity_tags(&b.conn),
        "{case}: 两条路径写完后的库值必须一致"
    );
    let proposal_row = |conn: &Connection| -> Option<(String, String)> {
        conn.query_row(
            "SELECT status, payload FROM scrape_proposal WHERE track_id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
    };
    assert_eq!(
        proposal_row(&a.conn),
        proposal_row(&b.conn),
        "{case}: 待复核提案行（收窄后的 payload）必须一致"
    );
    (a, b, interactive, policy)
}

fn assert_skipped_reason(out: &WriteResultDto, reason: &str, case: &str) {
    assert_eq!(
        out.outcome, "skipped",
        "{case}: 应被拦下：{:?}",
        out.skipped
    );
    assert_eq!(
        out.skipped.first().map(|s| s.reason.as_str()),
        Some(reason),
        "{case}: 跳过原因必须是 {reason}：{:?}",
        out.skipped
    );
}

fn assert_skipped_prefix(out: &WriteResultDto, prefix: &str, case: &str) {
    assert_eq!(
        out.outcome, "skipped",
        "{case}: 应被拦下：{:?}",
        out.skipped
    );
    let reason = out
        .skipped
        .first()
        .map(|s| s.reason.as_str())
        .unwrap_or_default();
    assert!(
        reason.starts_with(prefix),
        "{case}: 跳过原因应以 {prefix} 开头：{:?}",
        out.skipped
    );
}

/// 字段锁 / 业务锁：交互式接受不再豁免业务锁，与全部接受同样被拦。
#[test]
fn interactive_accept_matches_policy_under_locks() {
    let changes = vec![parity_change("title", Some("旧标题"), "新标题")];
    let (_a, _b, i, p) = parity_run(
        "track-lock",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                }),
            );
            lock_with(c, "business", "readonly", "track", Some("1"));
        },
        changes.clone(),
    );
    assert_skipped_reason(&i, "locked:track", "交互式-曲目锁");
    assert_skipped_reason(&p, "locked:track", "Policy-曲目锁");
    assert_eq!(parity_tags(&_a.conn).title.as_deref(), Some("旧标题"));
    assert_eq!(parity_tags(&_b.conn).title.as_deref(), Some("旧标题"));

    // 字段锁（nooverwrite）：覆盖被拦、补空放行，两条路径结果一致。
    let (a, _b, i, p) = parity_run(
        "field-lock-overwrite",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                }),
            );
            lock_with(c, "business", "nooverwrite", "field", Some("1:title"));
        },
        changes,
    );
    assert_skipped_reason(&i, "locked:field", "交互式-字段锁-覆盖");
    assert_skipped_reason(&p, "locked:field", "Policy-字段锁-覆盖");
    assert_eq!(parity_tags(&a.conn).title.as_deref(), Some("旧标题"));

    let (a, _b, i, p) = parity_run(
        "field-lock-fill",
        |c| {
            parity_set_level(c, "2");
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "album", "from": null, "to": "新专辑", "source": "discogs"}],
                }),
            );
            lock_with(c, "business", "nooverwrite", "field", Some("1:album"));
        },
        vec![parity_change("album", None, "新专辑")],
    );
    assert_eq!(i.outcome, "written");
    assert_eq!(p.outcome, "written");
    assert_eq!(parity_tags(&a.conn).album.as_deref(), Some("新专辑"));
}

/// 生效级别与置信度：L1 覆盖被拦/补空放行、置信度不足、低分差、冲突、
/// 低可信来源、歧义、按档降级 —— 交互式接受与 Policy 同一结果。
#[test]
fn interactive_accept_matches_policy_across_level_and_confidence_gates() {
    let overwrite_changes = vec![parity_change("title", Some("旧标题"), "新标题")];
    let fill_changes = vec![parity_change("album", None, "新专辑")];

    // L1 只补空：覆盖被拦、补空放行。
    let (a, _b, i, p) = parity_run(
        "l1-overwrite",
        |c| {
            parity_set_level(c, "1");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                }),
            );
        },
        overwrite_changes.clone(),
    );
    assert_skipped_reason(&i, "policy:L1_fill_only", "交互式-L1-覆盖");
    assert_skipped_reason(&p, "policy:L1_fill_only", "Policy-L1-覆盖");
    assert_eq!(parity_tags(&a.conn).title.as_deref(), Some("旧标题"));

    let (a, _b, i, p) = parity_run(
        "l1-fill",
        |c| {
            parity_set_level(c, "1");
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "proposals": [{"field": "album", "from": null, "to": "新专辑", "source": "discogs"}],
                }),
            );
        },
        fill_changes.clone(),
    );
    assert_eq!(i.outcome, "written");
    assert_eq!(p.outcome, "written");
    assert_eq!(parity_tags(&a.conn).album.as_deref(), Some("新专辑"));

    // 置信度不足（L2 门槛 0.90）。
    let (_a, _b, i, p) = parity_run(
        "low-confidence",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.86,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                }),
            );
        },
        overwrite_changes.clone(),
    );
    assert_skipped_prefix(&i, "policy:below_floor:", "交互式-置信度不足");
    assert_skipped_prefix(&p, "policy:below_floor:", "Policy-置信度不足");

    // 低于生效级别阈值（L3 门槛 0.85，score 0.80）。
    let (_a, _b, i, p) = parity_run(
        "l3-threshold",
        |c| {
            parity_set_level(c, "3");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.80,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                }),
            );
        },
        overwrite_changes.clone(),
    );
    assert_skipped_reason(&i, "low_confidence", "交互式-L3 阈值");
    assert_skipped_reason(&p, "low_confidence", "Policy-L3 阈值");

    // 覆盖分差不足（L2 允许覆盖，但 margin 0.03 < 0.10）。
    let (_a, _b, i, p) = parity_run(
        "low-margin",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.03,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                }),
            );
        },
        overwrite_changes.clone(),
    );
    assert_skipped_reason(&i, "policy:low_margin:0.03<0.10", "交互式-低分差");
    assert_skipped_reason(&p, "policy:low_margin:0.03<0.10", "Policy-低分差");

    // 多源冲突未解决：覆盖被拦。
    let (_a, _b, i, p) = parity_run(
        "conflict",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{
                        "field": "title",
                        "from": "旧标题",
                        "to": "新标题",
                        "source": "discogs",
                        "alternatives": [{"source": "qq", "to": "另一标题"}],
                    }],
                }),
            );
        },
        overwrite_changes.clone(),
    );
    assert_skipped_reason(&i, "policy:conflict_pending", "交互式-冲突");
    assert_skipped_reason(&p, "policy:conflict_pending", "Policy-冲突");

    // 低可信来源（文本源）不许覆盖已有值。
    let (_a, _b, i, p) = parity_run(
        "low-trust",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "qq"}],
                }),
            );
        },
        overwrite_changes.clone(),
    );
    assert_skipped_reason(&i, "policy:low_trust", "交互式-低可信来源");
    assert_skipped_reason(&p, "policy:low_trust", "Policy-低可信来源");

    // 歧义提案：即使补空也不写（以前 User 来源会绕过）。
    let (_a, _b, i, p) = parity_run(
        "ambiguous",
        |c| {
            parity_set_level(c, "2");
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "ambiguous": true,
                    "proposals": [{"field": "album", "from": null, "to": "新专辑", "source": "discogs"}],
                }),
            );
        },
        fill_changes.clone(),
    );
    assert_skipped_reason(&i, "policy:ambiguous", "交互式-歧义");
    assert_skipped_reason(&p, "policy:ambiguous", "Policy-歧义");

    // 按档降级（源 × 置信度段 × 文件类型）：交互式接受与自动写入同档。
    let (_a, _b, i, p) = parity_run(
        "band-degraded",
        |c| {
            parity_set_level(c, "2");
            c.execute(
                "INSERT INTO precision_stat (source_name, sample_count, correct_count, evaluated_at)
                 VALUES ('discogs|0.95-0.99|other', 30, 10, unixepoch())",
                [],
            )
            .unwrap();
            parity_seed_proposal(
                c,
                0.97,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "album", "from": null, "to": "新专辑", "source": "discogs"}],
                }),
            );
        },
        fill_changes,
    );
    assert_eq!(i.outcome, "skipped", "交互式-按档降级：{:?}", i.skipped);
    assert_eq!(p.outcome, "skipped", "Policy-按档降级：{:?}", p.skipped);
    assert!(
        i.skipped[0].reason.starts_with("policy:band_degraded:"),
        "原因应指出按档降级：{:?}",
        i.skipped
    );
    assert_eq!(i.skipped, p.skipped);
}

/// 请求声明的等级永远不超过库/生效级别：Policy 自报 L3 在每库 L2 下仍按 L2
/// 判定，与交互式接受（没有声明等级，同样取生效 L2）结果一致。
#[test]
fn request_declared_level_is_capped_by_effective_library_level() {
    let a = env("parity-cap-interactive");
    let b = env("parity-cap-policy");
    for e in [&a, &b] {
        crate::libraries::set_level(&e.conn, 1, "L2").unwrap();
        e.conn
            .execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
            .unwrap();
        // 0.86：L2 门槛 0.90 拦下；若请求自报的 L3 生效（门槛 0.85）就会放行。
        parity_seed_proposal(
            &e.conn,
            0.86,
            serde_json::json!({
                "margin": 0.5,
                "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
            }),
        );
    }
    let changes = vec![parity_change("title", Some("旧标题"), "新标题")];
    let interactive_req = PatchRequest {
        track_id: 1,
        changes: changes.clone(),
        source: ConfirmSourceDto::User,
        request_id: Some("cap-interactive".into()),
        confidence: None,
        margin: None,
        origin: Some("review".into()),
        batch_id: None,
    };
    let i = accept_proposal(&a.conn, &interactive_req, None).unwrap();
    let policy_req = PatchRequest {
        track_id: 1,
        changes,
        source: ConfirmSourceDto::Policy { level: 3 },
        request_id: Some("cap-policy".into()),
        confidence: Some(0.86),
        margin: Some(0.5),
        origin: None,
        batch_id: None,
    };
    let p =
        accept_proposal_with_conflicts(&b.conn, &policy_req, Some("scrape"), &[], None).unwrap();
    assert_skipped_prefix(&i, "policy:below_floor:", "交互式-库级别封顶");
    assert_skipped_prefix(&p, "policy:below_floor:", "Policy-请求 L3 被库 L2 封顶");
    assert_eq!(i.skipped, p.skipped);
}

/// 没有提案证据 / 没带置信度时两边都必须拦（`no_confidence`），不能因为
/// 交互式来源是 `User` 就写下去；客户端自报高分也不能抬高提案行里的分数。
#[test]
fn interactive_accept_cannot_forge_confidence() {
    let a = env("parity-no-confidence-interactive");
    let b = env("parity-no-confidence-policy");
    for e in [&a, &b] {
        parity_set_level(&e.conn, "1");
    }
    let changes = vec![parity_change("album", None, "新专辑")];
    let interactive_req = PatchRequest {
        track_id: 1,
        changes: changes.clone(),
        source: ConfirmSourceDto::User,
        request_id: Some("no-confidence-interactive".into()),
        confidence: None,
        margin: None,
        origin: Some("review".into()),
        batch_id: None,
    };
    let i = accept_proposal(&a.conn, &interactive_req, None).unwrap();
    let policy_req = PatchRequest {
        track_id: 1,
        changes,
        source: ConfirmSourceDto::Policy { level: 1 },
        request_id: Some("no-confidence-policy".into()),
        confidence: None,
        margin: None,
        origin: Some("review".into()),
        batch_id: None,
    };
    let p = accept_proposal_with_conflicts(&b.conn, &policy_req, None, &[], None).unwrap();
    assert_skipped_reason(&i, "no_confidence", "交互式-无置信度");
    assert_skipped_reason(&p, "no_confidence", "Policy-无置信度");
    assert_eq!(i.skipped, p.skipped);

    // 提案行 score=0.50，交互式请求自报 confidence=0.99：不得绕过（以库里分数为准）。
    let c = env("parity-forged-confidence");
    parity_set_level(&c.conn, "1");
    parity_seed_proposal(
        &c.conn,
        0.50,
        serde_json::json!({
            "proposals": [{"field": "album", "from": null, "to": "新专辑", "source": "discogs"}],
        }),
    );
    let forged = PatchRequest {
        track_id: 1,
        changes: vec![parity_change("album", None, "新专辑")],
        source: ConfirmSourceDto::User,
        request_id: Some("forged-confidence".into()),
        confidence: Some(0.99),
        margin: Some(0.5),
        origin: Some("review".into()),
        batch_id: None,
    };
    let out = accept_proposal(&c.conn, &forged, None).unwrap();
    assert_skipped_prefix(&out, "policy:below_floor:", "交互式-自报高分无效");
}

/// 可写时交互式接受与 Policy 结果一致，但审计仍能区分发起人：
/// 字段来源 `user` vs `policy-L2`、commit actor `user` vs `policy`、
/// 决策快照的 source / requested_level 不同，生效级别与门槛相同。
#[test]
fn interactive_and_policy_accept_agree_when_writable_and_audit_stays_distinguishable() {
    let changes = vec![parity_change("title", Some("旧标题"), "新标题")];
    let (a, b, i, p) = parity_run(
        "writable-audit",
        |c| {
            parity_set_level(c, "2");
            c.execute("INSERT INTO tag (track_id, title) VALUES (1, '旧标题')", [])
                .unwrap();
            parity_seed_proposal(
                c,
                0.99,
                serde_json::json!({
                    "margin": 0.5,
                    "proposals": [{"field": "title", "from": "旧标题", "to": "新标题", "source": "discogs"}],
                    "known": {"title": true},
                    "field_confidence": {"title": 0.97},
                }),
            );
        },
        changes,
    );
    assert_eq!(i.outcome, "written");
    assert_eq!(p.outcome, "written");
    assert_eq!(parity_tags(&a.conn).title.as_deref(), Some("新标题"));
    assert_eq!(parity_tags(&b.conn).title.as_deref(), Some("新标题"));

    let field_source = |conn: &Connection| -> String {
        conn.query_row(
            "SELECT source FROM tag_field_source WHERE track_id=1 AND field='title'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(field_source(&a.conn), "user", "交互式接受的字段来源是 user");
    assert_eq!(
        field_source(&b.conn),
        "policy-L2",
        "全部接受的字段来源是 policy-L2"
    );

    let actor = |conn: &Connection| -> String {
        conn.query_row(
            "SELECT c.actor FROM tag_version v JOIN commit_log c ON c.id=v.commit_id
             WHERE v.track_id=1 ORDER BY v.id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(actor(&a.conn), "user", "交互式接受的审计 actor 是发起人");
    assert_eq!(actor(&b.conn), "policy", "全部接受的审计 actor 是 policy");

    let di = latest_decision(&a.conn);
    let dp = latest_decision(&b.conn);
    assert_eq!(di["source"], "user", "交互式快照标记发起人：{di}");
    assert_eq!(di["requested_level"], serde_json::Value::Null);
    assert_eq!(di["level"], 2, "交互式接受按库生效级别 L2 判定：{di}");
    assert_eq!(di["threshold"], dp["threshold"], "同一套门槛：{di} vs {dp}");
    assert_eq!(di["floor"], dp["floor"], "同一套地板：{di} vs {dp}");
    assert_eq!(
        di["confidence"], dp["confidence"],
        "同一份置信度：{di} vs {dp}"
    );
    assert_eq!(di["margin"], dp["margin"], "同一份分差证据：{di} vs {dp}");
    assert_eq!(dp["source"], "policy-L2");
    assert_eq!(dp["requested_level"], 2);
    assert_eq!(dp["level"], 2);
}
