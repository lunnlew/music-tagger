//! 从 `patches.rs` 拆出的内联测试模块 `write_file_safety_tests`（#1036，纯搬迁，行为零变更）。

use super::*;
use mt_api::FieldChangeDto;

/// 与其它测试模块同款的 wav 生成（各模块独立一份，避免跨模块耦合）。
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
        .join(format!("mt-wfsafe-{name}"));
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

/// 给文件写一个标签（模拟「文件里本来就有值」）。
fn write_file_tag(path: &Path, field: mt_core::Field, value: &str) {
    let cp = mt_core::ConfirmedPatch::new(
        mt_core::TagPatch {
            changes: vec![mt_core::FieldChange {
                field,
                from: None,
                to: Some(value.to_string()),
            }],
        },
        mt_core::ConfirmSource::User,
    );
    mt_tagger::write_tags(path, &cp, mt_tagger::write::WriteOptions::default()).unwrap();
}

fn file_tags(path: &Path) -> mt_core::TagSet {
    mt_tagger::read::read_file(path).unwrap().tags
}

fn write_file(env: &Env) -> Result<WriteResultDto, PatchError> {
    write_tags_to_file(
        &env.conn,
        &env.dir.join("data"),
        Some(&env.dir.join("root")),
        1,
        Some("write-file"),
        None,
    )
}

fn lock(conn: &Connection, kind: &str, effect: &str, scope: &str, key: Option<&str>) {
    conn.execute(
        "INSERT INTO lock (kind, effect, scope, target_key, owner)
         VALUES (?1,?2,?3,?4,'u')",
        params![kind, effect, scope, key],
    )
    .unwrap();
}

/// **F1 回归**：DB 没有 title、文件有 title 时，写入文件后文件的 title 仍在。
///
/// 以前用 `diff(文件, DB)` 组补丁，DB 为空的字段会产出 `to: None` 的变更——
/// 写进文件就是**清空**那个标签。而 DB 的 tag 行本来就是稀疏的
/// （`set_pending_write` 没有 tag 行时会先建一行空的）。
#[test]
fn write_file_keeps_tags_the_db_does_not_have() {
    let e = env("keep-file-tags");
    let path = e.dir.join("root/a.wav");
    // 文件里本来有标题
    write_file_tag(&path, mt_core::Field::Title, "文件原标题");
    // 库里只有艺术家（tag 行稀疏：title 为空）
    e.conn
        .execute(
            "INSERT INTO tag (track_id, artist) VALUES (1, '陆云舟')",
            [],
        )
        .unwrap();

    let dto = write_file(&e).unwrap();
    assert_eq!(dto.outcome, "written", "应写入艺术家：{:?}", dto.skipped);

    let after = file_tags(&path);
    assert_eq!(
        after.title.as_deref(),
        Some("文件原标题"),
        "DB 没有 title，文件里的 title 不能被抹掉"
    );
    assert_eq!(
        after.artist.as_deref(),
        Some("陆云舟"),
        "DB 有的值要写进文件"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **F2**：业务锁（用户自己加的）对「写入文件」生效——曲目被跳过，文件不动。
///
/// 以前这条路径按 `manual=true` 判定，业务锁被整批绕过：
/// 用户锁住的曲目照样被重写音频文件。
#[test]
fn write_file_skips_business_locked_track() {
    let e = env("locked-track");
    let path = e.dir.join("root/a.wav");
    let bytes_before = std::fs::read(&path).unwrap();
    e.conn
        .execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
        .unwrap();
    // 用户加了业务锁：别让机器改这首
    lock(&e.conn, "business", "readonly", "track", Some("1"));

    let dto = write_file(&e).unwrap();
    assert_eq!(dto.outcome, "skipped", "被业务锁的曲目必须跳过");
    assert!(
        dto.skipped.iter().any(|s| s.reason == "locked:track"),
        "要回报原因：{:?}",
        dto.skipped
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes_before,
        "被锁的曲目文件不能被改"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **F2**：字段级锁只跳过那一个字段，其余字段照写；
/// 而且**被跳过的字段在库里的值不能被文件旧值抹掉**。
#[test]
fn write_file_field_lock_skips_only_that_field() {
    let e = env("locked-field");
    let path = e.dir.join("root/a.wav");
    write_file_tag(&path, mt_core::Field::Title, "文件旧标题");
    e.conn
        .execute(
            "INSERT INTO tag (track_id, title, artist) VALUES (1, '新标题', '陆云舟')",
            [],
        )
        .unwrap();
    // 标题被锁：机器不许覆盖
    lock(
        &e.conn,
        "business",
        "nooverwrite",
        "field",
        Some(&crate::locks::field_key(1, "title")),
    );

    let dto = write_file(&e).unwrap();
    assert_eq!(dto.outcome, "written");
    let after = file_tags(&path);
    assert_eq!(
        after.title.as_deref(),
        Some("文件旧标题"),
        "被锁的字段不能被改"
    );
    assert_eq!(after.artist.as_deref(), Some("陆云舟"), "没被锁的字段照写");
    // 库里被锁字段的值要保住（不能被文件旧值回灌）
    let db = mt_db::repo::current_tags_from_tag_row(&e.conn, TrackId(1))
        .unwrap()
        .unwrap();
    assert_eq!(
        db.title.as_deref(),
        Some("新标题"),
        "被锁字段的库值不能被抹掉"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **F2**：曲目级的 `nooverwrite`（禁覆盖）锁要能拦住「覆盖非空值」的写入。
///
/// 以前只查 scope=field 的锁，库/目录/专辑/曲目级的禁覆盖锁**从不生效**。
#[test]
fn write_file_respects_track_level_nooverwrite_lock() {
    let e = env("nooverwrite-track");
    let path = e.dir.join("root/a.wav");
    write_file_tag(&path, mt_core::Field::Title, "文件旧标题");
    e.conn
        .execute(
            "INSERT INTO tag (track_id, title, album) VALUES (1, '新标题', '晨雾岭')",
            [],
        )
        .unwrap();
    // 曲目级「禁覆盖」：文件里已有的值不许被覆盖
    lock(&e.conn, "business", "nooverwrite", "track", Some("1"));

    let dto = write_file(&e).unwrap();
    assert_eq!(dto.outcome, "written");
    let after = file_tags(&path);
    assert_eq!(
        after.title.as_deref(),
        Some("文件旧标题"),
        "禁覆盖：非空值不许被覆盖"
    );
    assert_eq!(
        after.album.as_deref(),
        Some("晨雾岭"),
        "禁覆盖只拦覆盖，空字段照写"
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **F2**：预演与执行必须是同一套判定——预演说「要写」，执行就真会写。
#[test]
fn preview_and_apply_agree() {
    let e = env("preview-apply");
    e.conn
        .execute("INSERT INTO tag (track_id, title) VALUES (1, '新标题')", [])
        .unwrap();
    let plan = plan_write_file(&e.conn, 1, Some(&e.dir.join("root"))).unwrap();
    assert_eq!(plan.writable.len(), 1, "预演应说要写标题");
    assert!(plan.locked.is_empty(), "没有锁就不该有跳过项");
    assert!(plan.track_block.is_none());

    let dto = write_file(&e).unwrap();
    assert_eq!(dto.outcome, "written");
    assert_eq!(
        file_tags(&e.dir.join("root/a.wav")).title.as_deref(),
        Some("新标题")
    );
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **F3（不变量 I6）**：接受建议的「tag 行 + 版本 + 待写盘位」必须**同一事务**。
///
/// 用触发器让版本插入失败：整笔必须回滚，不能留下「tag 行已改、没有版本」
/// 的库值——那既不可回退也不可对账。
#[test]
fn accept_proposal_is_atomic() {
    let e = env("accept-atomic");
    e.conn
        .execute(
            "CREATE TRIGGER fail_version BEFORE INSERT ON tag_version
             BEGIN SELECT RAISE(ABORT, 'boom'); END",
            [],
        )
        .unwrap();
    let r = PatchRequest {
        track_id: 1,
        changes: vec![FieldChangeDto {
            field: "title".into(),
            from: None,
            to: Some("新标题".into()),
        }],
        source: ConfirmSourceDto::User,
        request_id: None,
        confidence: None,
        margin: None,
        origin: None,
        batch_id: None,
    };
    let res = accept_proposal(&e.conn, &r, None);
    assert!(res.is_err(), "版本写不进去时整笔必须失败");

    let title: Option<String> = e
        .conn
        .query_row("SELECT title FROM tag WHERE track_id=1", [], |x| x.get(0))
        .ok();
    assert!(title.is_none(), "回滚后不能留下改过的 tag 行");
    assert!(
        !mt_db::repo::pending_write(&e.conn, TrackId(1)).unwrap(),
        "回滚后不能有「待写盘」位"
    );
    let n: i64 = e
        .conn
        .query_row("SELECT count(*) FROM tag_version", [], |x| x.get(0))
        .unwrap();
    assert_eq!(n, 0, "回滚后不能有版本行");
    let _ = std::fs::remove_dir_all(e.dir);
}

/// **F6**：分级门槛只有一份（`policy::decide` 那份），跳过原因不能写反。
#[test]
fn policy_skip_reason_follows_policy_threshold() {
    let tags = mt_core::TagSet {
        title: Some("已有标题".into()),
        ..Default::default()
    };
    let changes = vec![FieldChange {
        field: mt_core::Field::Title,
        from: None,
        to: Some("新标题".into()),
    }];
    // L2 门槛 0.90：0.87 不够 → 原因是「精度不够」，不是「不许覆盖」
    let (kept, skipped) = filter_by_policy_with_circuit(
        changes.clone(),
        &tags,
        Some(0.87),
        crate::policy::Level::L2,
        mt_core::CircuitState::Auto,
        0.0,
        None,
    );
    assert!(kept.is_empty());
    assert_eq!(
        skipped[0].1, "low_confidence",
        "L2 的门槛是 0.90（以 policy::decide 为准）"
    );
    // L3 门槛更松（0.85）：0.87 该写
    let (kept3, _) = filter_by_policy_with_circuit(
        changes,
        &tags,
        Some(0.87),
        crate::policy::Level::L3,
        mt_core::CircuitState::Auto,
        0.0,
        None,
    );
    assert_eq!(kept3.len(), 1, "L3 更松（0.85），0.87 该写");
}

/// **F5**：处置状态集合只有一份，且不含不可达的 `applied`。
#[test]
fn proposal_status_vocabulary_is_reachable() {
    assert!(
        PROPOSAL_STATUSES.contains(&"accepted"),
        "已接受是新语义下的处置状态（ADR-0001）"
    );
    assert!(
        !PROPOSAL_STATUSES.contains(&"applied"),
        "`applied` 在新语义下不可达，不能进过滤条件"
    );
    for s in PROPOSAL_STATUS_HANDLED {
        assert!(
            PROPOSAL_STATUSES.contains(s),
            "「已处理」集合必须是实际存在状态的子集：{s}"
        );
    }
    assert!(
        !PROPOSAL_STATUS_HANDLED.contains(&"failed"),
        "刮削失败的曲目还要重试，不算已处理"
    );
    let clause = proposal_status_in(PROPOSAL_STATUS_HANDLED);
    assert!(clause.contains("'accepted'"));
    assert!(!clause.contains("'applied'"));
}

/// 多根库解析：曲目绑定了哪个根就用哪个根；旧数据（root_id=NULL）**不再探测**
/// 文件系统（探测会握着全局 db 锁卡几十秒，2026-12-11 事故），按第一个活跃根解析；
/// 需要「到底哪个根上有这个文件」的探测只允许出现在后台 worker 里
/// （`routes::infra::backfill_track_roots`）。
#[test]
fn resolve_path_uses_track_root_then_falls_back_to_existing() {
    let base = std::env::current_dir()
        .unwrap()
        .join("target/tmp-test/resolve-multi-root");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("r2/album")).unwrap();
    std::fs::write(base.join("r2/album/song.flac"), b"x").unwrap();

    let conn = mt_db::open_migrated(":memory:").unwrap();
    conn.execute(
        "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO library_root (id, library_id, path) VALUES (1, 1, ?1), (2, 1, ?2)",
        params![
            base.join("r1").to_string_lossy().to_string(),
            base.join("r2").to_string_lossy().to_string()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO track (id, library_id, root_id, path_key, rel_path)
         VALUES (1, 1, 2, 'k1', 'album/song.flac'), (2, 1, NULL, 'k2', 'album/song.flac')",
        [],
    )
    .unwrap();

    let bound = resolve_path(&conn, 1, None).expect("绑定根可解析");
    assert_eq!(bound, base.join("r2/album/song.flac"));

    // 旧行没有 root_id：请求路径上只按第一个活跃根拼，**不碰盘**
    let legacy = resolve_path(&conn, 2, None).expect("旧行按首根解析");
    assert_eq!(legacy, base.join("r1/album/song.flac"));

    let _ = std::fs::remove_dir_all(base);
}

/// 结构侧守卫：`resolve_path` 一旦开始碰文件系统，就会有人握着全局 db 锁等网络盘
/// （2026-12-11：`Path::exists()` 卡 60~70 秒 → 全站接口超时 → 「下一首」点不动）。
/// 需要探测的场景只能放在后台 worker 里（`infra::backfill_track_roots`）。
#[test]
fn resolve_path_never_touches_filesystem() {
    let src = include_str!("patches.rs");
    let at = src
        .find("pub(crate) fn resolve_path(")
        .expect("resolve_path 必须存在");
    let tail = &src[at..];
    let body = &tail[..tail.find("\n}\n").unwrap_or(tail.len())];
    assert!(
        !body.contains(concat!(".exist", "s(")),
        "resolve_path 不得探测文件系统（网络盘会卡死全局锁）：\n{body}"
    );
    assert!(
        !body.contains(concat!("std::fs", "::")),
        "resolve_path 不得做任何文件 IO：\n{body}"
    );
}
