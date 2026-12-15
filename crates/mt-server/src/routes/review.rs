//! 复核（review）域：重复项、自动化状态、抽检裁决。
//!
//! review_item 表与 /api/review 已删除（Q9 裁决：生产代码无人写入、恒空，
//! 复核队列由 `scrape_proposal` 承担，见 SPEC-migrate-accept-semantics）。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api_err;
use crate::automation;
use crate::duplicates;

pub(crate) async fn api_duplicates(State(st): State<AppState>) -> Response {
    // #1036：只读查询走独立连接，扫描/写入持全局锁时不再排队。
    let Some(conn) = st.read_conn() else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, "数据库打不开");
    };
    // 用户标过「不重复」的组不再返回（#491 验收 2）——否则界面每次刷新又会把它们列出来。
    let ignored = duplicates::ignored(&conn);
    let keep = |key: &str| !ignored.iter().any(|k| k == key);
    match (
        duplicates::groups(&conn, 200),
        duplicates::exact_groups(&conn, 200),
        duplicates::acoustic_groups(&conn, 200),
    ) {
        (Ok(g), Ok(exact), Ok(acoustic)) => {
            let g: Vec<_> = g.into_iter().filter(|x| keep(&x.key)).collect();
            let exact: Vec<_> = exact.into_iter().filter(|x| keep(&x.key)).collect();
            let acoustic: Vec<_> = acoustic.into_iter().filter(|x| keep(&x.key)).collect();
            let total: i64 = g.iter().map(|x| x.count).sum();
            let exact_total: i64 = exact.iter().map(|x| x.count).sum();
            let acoustic_total: i64 = acoustic.iter().map(|x| x.count).sum();
            Json(serde_json::json!({
                "groups": g,
                "total": total,
                "exact": exact,
                "exact_total": exact_total,
                "acoustic": acoustic,
                "acoustic_total": acoustic_total,
                // 已忽略条数：界面要能说清「我标过的不见了」，而不是让用户以为数据丢了。
                // 组键一起给出（#573 第 3 项）：只给条数的话界面只能「全部恢复」，
                // 用户标错一组就得清空全部再重标其余组。组键是 `<档位>:<成员 id>`，
                // 不含路径/标题，原样给出去不泄露内容。
                "ignored_total": ignored.len(),
                "ignored_keys": ignored,
            }))
            .into_response()
        }
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string())
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct IgnoreDuplicatesReq {
    /// 组键（`meta:` / `exact:` / `acoustic:` + 成员 id），由 `/api/duplicates` 原样给出。
    keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RestoreDuplicatesReq {
    /// 要恢复的组键；空数组（或省略）= 全部恢复（界面的「全部恢复」入口）。
    #[serde(default)]
    keys: Vec<String>,
}

/// 「标记为不重复」（#491 验收 2）：只写一个偏好键，不动任何文件与曲目。
///
/// 为什么不是「写入某张表」：这是用户对**这一组**的判断，不是曲目的属性；
/// 组由成员 id 集合定义，副本增删后应重新提示。
///
/// 只读挂载不设 403（#313 / ADR-0003）：只读只拦「改音频文件」的写动作，
/// 这里只动偏好键，标签与文件一个都不碰。
pub(crate) async fn api_duplicates_ignore(
    State(st): State<AppState>,
    Json(req): Json<IgnoreDuplicatesReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match duplicates::ignore(&conn, &req.keys) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "added": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 撤销「标记为不重复」（#571 第 6 条）：把组键从忽略列表里删掉，组重新回到列表。
///
/// 与「标记」对称：只动展示偏好，不动文件、不动曲目、不碰标签；空 keys = 全部恢复。
/// 界面上「已忽略 N 组 · 恢复」就是这里的入口——忽略不能只加不撤。
/// 只读挂载同样不设 403（#313 / ADR-0003）。
pub(crate) async fn api_duplicates_restore(
    State(st): State<AppState>,
    Json(req): Json<RestoreDuplicatesReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match duplicates::unignore(&conn, &req.keys) {
        Ok(n) => Json(serde_json::json!({ "ok": true, "removed": n })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use rusqlite::params;
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    /// 走**真实路由**：`routes::build` 外面套着 AuthGate，无凭据一律 401，
    /// 所以这里开「设置了密码」的 Auth 并带匹配的 Bearer（与 e2e 同一条路径）。
    fn state(read_only: bool) -> AppState {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // read_conn 会按 db_path 另开连接；测试库必须是文件（`:memory:` 打不开同一份库）。
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!(
                "mt-review-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("t.db");
        let conn = mt_db::open_migrated(&db_path).unwrap();
        let db = Arc::new(Mutex::new(conn));
        AppState {
            data_dir: dir,
            db_path,
            music_dir: None,
            read_only,
            db: db.clone(),
            auth: Arc::new(crate::auth::Auth::new(Some("t".into()), None, false)),
            jobs: crate::jobs::JobHub::new(db),
            cancel: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// 两组确定重复 + 一组疑似重复：`(track_id, rel_path, fp, size, title)`。
    fn seed(st: &AppState) {
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/m')",
            [],
        )
        .unwrap();
        for (id, rel, size) in [
            (1, "lossless/晴天.flac", 3_000i64),
            (2, "mp3/晴天.mp3", 9_000),
            (3, "other/夜曲.flac", 4_000),
            (4, "other/夜曲 (1).flac", 4_000),
        ] {
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path, file_size)
                 VALUES (?1, 1, ?2, ?2, ?3)",
                params![id, rel, size],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tag (track_id, title, artist) VALUES (?1, ?2, '周杰伦')",
                params![id, if id <= 2 { "晴天" } else { "夜曲" }],
            )
            .unwrap();
        }
        // 晴天的两个副本：内容指纹相同（确定重复）
        conn.execute(
            "INSERT INTO fingerprint (track_id, kind, fp) VALUES (1, 'content', 'c:same'), (2, 'content', 'c:same')",
            [],
        )
        .unwrap();
        // 夜曲的两个副本：只有元数据相同（疑似重复）
        conn.execute(
            "INSERT INTO fingerprint (track_id, kind, fp) VALUES (3, 'content', 'c:x'), (4, 'content', 'c:y')",
            [],
        )
        .unwrap();
    }

    async fn get_dups(st: &AppState) -> serde_json::Value {
        let res = crate::routes::build(st.clone())
            .oneshot(
                axum::http::Request::get("/api/duplicates")
                    .header("authorization", "Bearer t")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 4_000_000).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    async fn post_ignore(st: &AppState, keys: &[&str]) -> Response {
        let body = serde_json::json!({ "keys": keys }).to_string();
        crate::routes::build(st.clone())
            .oneshot(
                axum::http::Request::post("/api/duplicates")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// 撤销「标记为不重复」：`{}` = 全部恢复（与界面「全部恢复」同一个入口）。
    async fn post_restore(st: &AppState, keys: &[&str]) -> Response {
        let body = if keys.is_empty() {
            "{}".to_string()
        } else {
            serde_json::json!({ "keys": keys }).to_string()
        };
        crate::routes::build(st.clone())
            .oneshot(
                axum::http::Request::post("/api/duplicates/restore")
                    .header("authorization", "Bearer t")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// #491 验收 1：每一组都要带**逐条成员**（A/B 路径、大小、格式）与「建议保留」。
    ///
    /// 断言的是响应字段，不是 SQL：只删掉 `members` 映射、或 `suggested_keep_track_id`
    /// 恒 None，用例都会红。
    #[tokio::test]
    async fn duplicates_expose_members_and_suggested_keep() {
        let st = state(false);
        seed(&st);
        let json = get_dups(&st).await;

        let exact = json["exact"].as_array().expect("exact 数组");
        assert_eq!(exact.len(), 1, "晴天的两个副本指纹相同：{json:?}");
        let group = &exact[0];
        let members = group["members"].as_array().expect("组内成员");
        assert_eq!(members.len(), 2, "A/B 对照必须有两条成员");

        let flac = members
            .iter()
            .find(|m| m["format"] == "flac")
            .expect("flac 成员");
        assert_eq!(flac["lossless"], true, "flac 是无损");
        assert_eq!(
            flac["file_size"].as_i64(),
            Some(3_000),
            "成员要带大小（用户据此判断差异）"
        );
        assert_eq!(
            flac["rel_path"], "lossless/晴天.flac",
            "成员要带可对照的相对路径"
        );

        assert_eq!(
            group["suggested_keep_track_id"].as_i64(),
            Some(1),
            "建议保留无损那条，而不是体积更大的 mp3：{group:?}"
        );
        assert!(
            group["key"].as_str().unwrap_or("").starts_with("exact:"),
            "组键要能回传给 POST /api/duplicates：{group:?}"
        );

        let meta = json["groups"].as_array().expect("疑似重复数组");
        assert_eq!(
            meta.len(),
            2,
            "晴天与夜曲各是一组疑似重复（晴天同时也在 exact 里）：{meta:?}"
        );
        assert!(
            meta.iter()
                .all(|g| g["members"].as_array().map(|a| a.len()) == Some(2)),
            "每个疑似重复组都要有两条成员（A/B 对照）：{meta:?}"
        );
    }

    /// #491 验收 2：「标记为不重复」之后，同一组不再出现在列表里，且计数如实反映。
    ///
    /// 这是**用户可见行为**：标记前列表有这组、标记后没有——不是「写了个偏好键」。
    #[tokio::test]
    async fn ignored_group_disappears_from_list() {
        let st = state(false);
        seed(&st);

        let before = get_dups(&st).await;
        let key = before["exact"][0]["key"]
            .as_str()
            .expect("组键")
            .to_string();
        assert_eq!(before["exact"].as_array().unwrap().len(), 1);

        let res = post_ignore(&st, &[key.as_str()]).await;
        assert_eq!(res.status(), StatusCode::OK, "标记不重复应成功");
        let body = to_bytes(res.into_body(), 100_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["added"].as_i64(), Some(1));

        let after = get_dups(&st).await;
        assert!(
            after["exact"].as_array().unwrap().is_empty(),
            "标记过的组不得再返回：{after:?}"
        );
        assert_eq!(
            after["exact_total"].as_i64(),
            Some(0),
            "计数要说同一个口径：0 组，不是「0 组但有 2 首」"
        );
        assert_eq!(
            after["ignored_total"].as_i64(),
            Some(1),
            "已忽略条数要能被界面说出来（用户要能确认标记生效）"
        );
        // 其它组不受影响：只追加，不整表覆盖；且组键带 kind，
        // 标记 `exact:1,2` 不会连带藏掉同一批曲目的 `meta:1,2`（两档口径要分开说）。
        assert_eq!(
            after["groups"].as_array().unwrap().len(),
            2,
            "标记 exact 组不该把疑似重复组一起藏掉：{after:?}"
        );
    }

    /// 只读挂载：标记「不重复」只写偏好键，不属于文件写入（#313 / ADR-0003）。
    ///
    /// 这条用例过去断言 403，是 #313 裁决前的口径。人类答复明确：
    /// 「只读只是针对库内的文件，其它的所有信息都是元数据信息都是可变更的」。
    /// 所以这里翻转为**允许**，并断言它真的落库——否则只读挂载下
    /// 用户连「这组我知道不是重复」都表达不了。
    #[tokio::test]
    async fn ignore_is_allowed_in_read_only_mode() {
        let st = state(true);
        seed(&st);
        let res = post_ignore(&st, &["exact:1,2"]).await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "只写偏好键的动作不碰文件，只读挂载下不得 403"
        );
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            crate::duplicates::ignored(&conn),
            vec!["exact:1,2".to_string()],
            "只读挂载下标记必须真的生效"
        );
    }

    /// 三档都要真的过一遍 `ignored` 过滤（#491 验证反例存活项）。
    ///
    /// 反例：只把 `acoustic` 那档的 `keep(...)` 删掉，用例若不覆盖这一档就全绿——
    /// 而用户会看到「标记过的不重复组又回来了」。这里给三个档各造一组、各标一次。
    #[tokio::test]
    async fn ignore_filters_all_three_tiers() {
        let st = state(false);
        seed(&st);
        {
            // 造一组 acoustic（Chromaprint 距离为 0 = 完全同一段音频）。
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            for (id, rel) in [(11, "cp/a.flac"), (12, "cp/b.flac")] {
                conn.execute(
                    "INSERT INTO track (id, library_id, path_key, rel_path, file_size)
                     VALUES (?1, 1, ?2, ?2, 1000)",
                    params![id, rel],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO tag (track_id, title, artist) VALUES (?1, '以父之名', '周杰伦')",
                    params![id],
                )
                .unwrap();
                // 40 个相同的 32bit word：汉明距离 0，必然 < 0.35
                let fp = std::iter::repeat_n("7".to_string(), 40)
                    .collect::<Vec<_>>()
                    .join(",");
                conn.execute(
                    "INSERT INTO fingerprint (track_id, kind, fp) VALUES (?1, 'chromaprint', ?2)",
                    params![id, fp],
                )
                .unwrap();
            }
        }

        let before = get_dups(&st).await;
        // 三档的**全部**组都要标（疑似档在夹具里有两组：晴天 + 以父之名）。
        let keys: Vec<String> = ["exact", "acoustic", "groups"]
            .iter()
            .flat_map(|tier| {
                before[*tier]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|g| g["key"].as_str().map(str::to_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(
            keys.len(),
            5,
            "夹具应有 1 exact + 1 acoustic + 3 疑似组：{before:?}"
        );

        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let res = post_ignore(&st, &refs).await;
        assert_eq!(res.status(), StatusCode::OK);

        let after = get_dups(&st).await;
        for (tier, name) in [
            ("exact", "确定重复"),
            ("acoustic", "同一录音"),
            ("groups", "疑似重复"),
        ] {
            assert!(
                after[tier].as_array().unwrap().is_empty(),
                "{name}档标记后必须被过滤（否则用户看到「标过的不重复组又回来了」）：{after:?}"
            );
        }
        assert_eq!(after["ignored_total"].as_i64(), Some(5));
    }

    /// #571 第 6 条：忽略不能只加不撤。
    ///
    /// 用户标错一组「不重复」后，唯一出路是这个接口；它必须让组**重新出现在列表里**
    /// （不是只删偏好行），并把 `ignored_total` 一起落回——否则界面会继续写「已忽略 1 组」。
    #[tokio::test]
    async fn ignored_group_can_be_restored() {
        let st = state(false);
        seed(&st);
        let before = get_dups(&st).await;
        let key = before["exact"][0]["key"]
            .as_str()
            .expect("组键")
            .to_string();

        assert_eq!(
            post_ignore(&st, &[key.as_str()]).await.status(),
            StatusCode::OK
        );
        let ignored = get_dups(&st).await;
        assert!(ignored["exact"].as_array().unwrap().is_empty());
        assert_eq!(ignored["ignored_total"].as_i64(), Some(1));

        let res = post_restore(&st, &[key.as_str()]).await;
        assert_eq!(res.status(), StatusCode::OK, "恢复应成功");
        let body = to_bytes(res.into_body(), 100_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["removed"].as_i64(), Some(1), "应报告真正删掉的条数");

        let after = get_dups(&st).await;
        assert_eq!(
            after["exact"].as_array().unwrap().len(),
            1,
            "恢复后这一组必须回到列表（用户要能再看到它）：{after:?}"
        );
        assert_eq!(
            after["ignored_total"].as_i64(),
            Some(0),
            "已忽略计数要跟着落回 0，否则界面还在说「已忽略 1 组」"
        );

        // 幂等：已经恢复过的键再恢复一次是空操作，不报错、不复活别的标记。
        let again = post_restore(&st, &[key.as_str()]).await;
        assert_eq!(again.status(), StatusCode::OK);
        let body = to_bytes(again.into_body(), 100_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["removed"].as_i64(), Some(0), "重复恢复不重复计数");
    }

    /// #573 第 3 项：逐组恢复只删**点名的**那一组，别的组保持在忽略里。
    ///
    /// 反例（改动前真实存在）：把 `duplicates::unignore(&conn, &req.keys)` 写成
    /// `unignore(&conn, &[])` —— 用户点名恢复一组，服务端把整张忽略清单清空，
    /// 别的组一起复活。三条老用例（各自只标一组）全都绿，钉不住这个错。
    ///
    /// 同时钉住 `ignored_keys`：界面拿不到组键时只能「全部恢复」，
    /// 标错一组就得清空全部再重标其余组（那才是本条要治的体验）。
    #[tokio::test]
    async fn restoring_one_group_keeps_the_other_groups_ignored() {
        let st = state(false);
        seed(&st);
        let before = get_dups(&st).await;
        let exact = before["exact"][0]["key"].as_str().unwrap().to_string();
        let meta = before["groups"][0]["key"].as_str().unwrap().to_string();
        assert_eq!(
            post_ignore(&st, &[exact.as_str(), meta.as_str()])
                .await
                .status(),
            StatusCode::OK
        );

        let ignored = get_dups(&st).await;
        assert_eq!(ignored["ignored_total"].as_i64(), Some(2));
        let mut keys: Vec<String> = ignored["ignored_keys"]
            .as_array()
            .expect("界面要拿到组键才能逐组恢复")
            .iter()
            .map(|k| k.as_str().unwrap_or_default().to_string())
            .collect();
        keys.sort();
        let mut want = vec![exact.clone(), meta.clone()];
        want.sort();
        assert_eq!(keys, want, "忽略清单要原样给出被标的两组");

        let res = post_restore(&st, &[exact.as_str()]).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 100_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["removed"].as_i64(), Some(1), "只删点名的那一组");

        let after = get_dups(&st).await;
        assert_eq!(
            after["ignored_total"].as_i64(),
            Some(1),
            "另一组必须仍在忽略里：{after:?}"
        );
        assert_eq!(
            after["ignored_keys"].as_array().unwrap().len(),
            1,
            "剩下的组键要跟着回落"
        );
        assert_eq!(
            after["ignored_keys"][0].as_str(),
            Some(meta.as_str()),
            "剩下的是没被点名的那一组"
        );
        assert!(
            after["groups"]
                .as_array()
                .unwrap()
                .iter()
                .all(|g| g["key"].as_str() != Some(meta.as_str())),
            "仍被忽略的组不得回到列表：{after:?}"
        );
    }

    /// 「全部恢复」：空 keys 清空整张忽略清单（界面上「已忽略 N 组 · 恢复」）。
    #[tokio::test]
    async fn restore_all_clears_every_ignored_group() {
        let st = state(false);
        seed(&st);
        let before = get_dups(&st).await;
        let exact = before["exact"][0]["key"].as_str().unwrap().to_string();
        let meta = before["groups"][0]["key"].as_str().unwrap().to_string();
        assert_eq!(
            post_ignore(&st, &[exact.as_str(), meta.as_str()])
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(get_dups(&st).await["ignored_total"].as_i64(), Some(2));

        let res = post_restore(&st, &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 100_000).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["removed"].as_i64(), Some(2), "全部恢复要一次清干净");

        let after = get_dups(&st).await;
        assert_eq!(after["ignored_total"].as_i64(), Some(0));
        assert_eq!(
            after["exact"].as_array().unwrap().len() + after["groups"].as_array().unwrap().len(),
            3,
            "被标过的组全部回来（1 组确定重复 + 3 组疑似重复里被标的那组）：{after:?}"
        );
    }

    /// 只读挂载：恢复也只改偏好键，同为元数据动作（#313 / ADR-0003）。
    #[tokio::test]
    async fn restore_is_allowed_in_read_only_mode() {
        let st = state(true);
        seed(&st);
        {
            let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
            crate::duplicates::ignore(&conn, &["exact:1,2".to_string()]).unwrap();
        }
        let res = post_restore(&st, &["exact:1,2"]).await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "恢复只动展示偏好，不碰文件，只读挂载下不得 403"
        );
        let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            crate::duplicates::ignored(&conn).is_empty(),
            "只读挂载下恢复必须真的生效（标记要被撤掉）"
        );
    }
}

pub(crate) async fn automation_state(State(st): State<AppState>) -> Response {
    // state_after 会把新状态写回偏好表（状态机迁移），所以这里仍需写锁；
    // #1036 只迁纯读 handler（api_duplicates）。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::state_after(&conn) {
        Ok(snap) => {
            // 全局快照 + 分源/分档明细（#10 AC1/AC3）：设置页据此定位
            // 「哪个源 / 哪一档在失准」，而不是只看一个全局数字。
            let mut body = serde_json::to_value(snap).unwrap_or_default();
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "breakdown".to_string(),
                    serde_json::to_value(automation::breakdown(&conn)).unwrap_or_default(),
                );
                // 已降级档（#10 AC3 选项 A / #474-5）：直接回服务端的判定结果，
                // 客户端不再自己复算「样本够 + Wilson 下界跌破阈值」——
                // 阈值与 `BreakCfg` 只该有一处定义，页面只负责展示。
                obj.insert(
                    "degraded".to_string(),
                    serde_json::to_value(automation::degraded_strata(&conn)).unwrap_or_default(),
                );
            }
            Json(body).into_response()
        }
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 待抽检列表：自动写入里被抽中的那些曲目，人工判「对/错」。
///
/// 闭环：自动写入（每 N 次抽一条）→ 这里列出 → 用户判定 →
/// precision_stat → Wilson 下界 → 熔断状态机 → 反过来拦住自动写入。
pub(crate) async fn api_audit_pending(State(st): State<AppState>) -> Response {
    // pending_audit 会先把过期的在途批次落成待办（写），不能用只读连接。
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    let items = automation::pending_audit(&conn);
    let snap = automation::state_after(&conn).ok();
    Json(serde_json::json!({ "items": items, "state": snap })).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuditVerdictReq {
    track_id: i64,
    /// true = 这条自动写入是对的
    correct: bool,
}

pub(crate) async fn api_audit_verdict(
    State(st): State<AppState>,
    Json(req): Json<AuditVerdictReq>,
) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::judge(&conn, req.track_id, req.correct) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 人工确认一批抽检：`Suspended` 靠它攒够批次数才能进 `Probation`。
///
/// 设置页的「确认恢复资格」按钮一直 POST 这个路径，但路由表里从来没有它 ——
/// 按钮恒定 404，而 `circuit.manual_required` 默认是开的，于是**一旦熔断，
/// 自动写入就再也恢复不了**，界面上也没有第二个入口。这里把 handler 补上。
pub(crate) async fn api_automation_manual_check(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::record_manual_check(&conn) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

/// 人工「立即熔断」：不用等抽检精度跌破阈值，也不用把级别降到 L1。
///
/// 与 `manual-check`（恢复）互为对偶：#1 §10/§14 要求两个写入口都在，但
/// `automation::force_suspend` 之前只有库函数与单测，**路由表里没有它** ——
/// 用户在界面上没有任何「现在立刻停止自动写入」的入口，只能等阈值自己跌破
/// 或者把级别降到 L1（而 L1 仍然会补空字段）。
pub(crate) async fn api_automation_force_suspend(State(st): State<AppState>) -> Response {
    let conn = st.db.lock().unwrap_or_else(|e| e.into_inner());
    match automation::force_suspend(&conn) {
        Ok(snap) => Json(serde_json::json!({ "ok": true, "state": snap })).into_response(),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, 1, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ExportReq {
    pub(crate) format: String,
    /// #901：导出页的列勾选以前是纯摆设（后端恒用 CSV_FIELDS）。
    /// 缺省 / 空数组 ⇒ 全部列（老调用方不受影响）；每项必须是 `io::CSV_FIELDS` 的键，
    /// 未知键由路由层转 400；列序按 `CSV_FIELDS` 归一，不按请求顺序。
    #[serde(default)]
    pub(crate) fields: Option<Vec<String>>,
}
