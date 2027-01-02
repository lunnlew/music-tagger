//! MB 发行文本搜索兜底（后续实施路线 A）：
//!
//! 当 AcoustID 不可用（未配置 key、网络失败、指纹查不到）时，按
//! 「标题+艺术家」直接用 MusicBrainz 发行搜索兜底，给出 **Review 级**建议。
//!
//! 两条硬约束：
//! - 文本命中永远不进 Auto（前端按 ok=false 的提案展示、人工确认）；
//! - MusicBrainz 1 rps 限速由 mt-sources 内置，结果有内存 TTL 缓存。

use mt_core::TrackMeta;
use rusqlite::{Connection, params};

use crate::musicbrainz::{MbRecording, Proposal};

/// 统一候选：各数据源把「自己的命中」归一成这一形状，交给识别 seam 排序。
///
/// `score` 是该源自己的置信度（指纹命中率 / 文本相似度 / NFO 可信度），
/// 真正决定采纳的是 `meta` 经 `mt_core::recognize` 算出的综合分。
#[derive(Debug, Clone)]
pub struct UnifiedHit {
    pub source: String,
    pub score: f32,
    pub proposals: Vec<Proposal>,
    pub reason: String,
    pub meta: TrackMeta,
    /// AcoustID 没命中后走的文本召回：结果要标记，允许一次性重排。
    pub fingerprint_miss: bool,
}

/// 文本搜索候选（用于生成建议）。
pub struct TextCandidate<'a> {
    pub release_id: &'a str,
    pub title: &'a str,
    pub artist: Option<&'a str>,
    pub year: Option<i32>,
}

/// 当前本地标签（建议的对照基线）。
pub struct CurrentTags<'a> {
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub year: Option<i32>,
}

/// 供测试/诊断：候选 → 建议（纯函数，不碰网络）。
pub fn candidate_to_proposals(
    cand: &TextCandidate<'_>,
    current: &CurrentTags<'_>,
) -> Vec<Proposal> {
    let mb = MbRecording {
        recording_id: cand.release_id.to_string(),
        title: Some(cand.title.to_string()),
        artist: cand.artist.map(str::to_string),
        album: Some(cand.title.to_string()),
        year: cand.year,
    };
    crate::musicbrainz::proposals(
        &mb,
        current.title,
        current.artist,
        current.album,
        current.year,
    )
}

/// 文本兜底的结果：区分「命中 / 无标题 / 无结果 / 搜索失败」，便于向用户解释。
#[derive(Debug)]
pub enum Fallback {
    /// 命中：带候选元数据与建议，交给统一识别 seam 排序
    Hit(UnifiedHit),
    /// 关闭（文本兜底开关关闭，或 MusicBrainz 数据源被禁用）
    Disabled,
    /// 曲目没有标题，无法文本搜索
    NoTitle,
    /// 搜索成功但没有可用候选 / 与当前标签无差异
    NoHit,
    /// 网络/搜索错误
    Failed(String),
}

/// 文本兜底：有 title 才值得查；失败不掩盖原指纹错误，但结果可解释。
pub fn maybe_fallback(conn: &Connection, track_id: i64) -> Fallback {
    // MB 熔断期间**直接跳过**，不要去撞一次 503 再等 28 秒退避：
    // 实测 300 首抽样里 37 次 MB 文本搜索失败、每次都带「28 秒后自动重试」，
    // 整条匹配链被一个正在限流的源拖住（同一时间 QQ 也在 500 → 几乎全灭）。
    // 跳过之后立刻轮到下一个源（QQ / 网易云），源恢复后自动回到 MB。
    // 判定放在「确认有可用标题、确实要出网」之后：进程级 BUSY_UNTIL 不能把
    // 本来就不出网的无标题曲目误标成 Failed（并行测试下曾偶发失败）。
    maybe_fallback_with_busy(conn, track_id, crate::musicbrainz::busy_remaining, |q| {
        mt_sources::MusicBrainz::default()
            .search_release(q)
            .map_err(|e| e.to_string())
    })
}

/// 可注入搜索器的版本（测试用 fake，避免真网络）。不检查 MB 熔断，
/// 但仍检查统一数据源开关（生产路径统一走 maybe_fallback_with_busy）。
// 生产路径统一走 maybe_fallback_with_busy（注入真实 busy 判定）；
// 本入口保留给测试与未来的外部注入调用方，故显式豁免 dead_code。
#[allow(dead_code)]
pub fn maybe_fallback_with(
    conn: &Connection,
    track_id: i64,
    search: impl FnMut(
        &mt_sources::musicbrainz::ReleaseQuery,
    ) -> Result<Vec<mt_sources::Candidate>, String>,
) -> Fallback {
    maybe_fallback_with_busy(conn, track_id, || None, search)
}

/// 统一实现：`busy` 可注入，便于确定性验证「熔断不掩盖无标题」。
fn maybe_fallback_with_busy(
    conn: &Connection,
    track_id: i64,
    busy: impl FnOnce() -> Option<u64>,
    mut search: impl FnMut(
        &mt_sources::musicbrainz::ReleaseQuery,
    ) -> Result<Vec<mt_sources::Candidate>, String>,
) -> Fallback {
    // issue #102：统一走 source_enabled 合成门闩——MB 在 /api/sources 里被关掉，
    // 或 scrape.text_fallback 被显式关闭，都不发文本兜底请求。
    // #102 必须改用 mb_text_fallback_enabled()，不得只用 source_enabled("musicbrainz")。
    // 不能只读缓存里的 scrape.text_fallback：那只反映文本兜底开关，漏掉整个数据源关闭。
    if !crate::config::mb_text_fallback_enabled(conn) {
        return Fallback::Disabled;
    }
    let (title, artist, album, year): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
    ) = conn
        .query_row(
            "SELECT title, artist, album, year FROM tag WHERE track_id = ?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((None, None, None, None));
    // rel_path 可能在精简测试库里不存在；拿不到就只用标签，不连表。
    let rel_path: String = conn
        .query_row(
            "SELECT rel_path FROM track WHERE id = ?1",
            params![track_id],
            |r| r.get(0),
        )
        .unwrap_or_default();

    let Some(title) = title.filter(|t| !t.trim().is_empty()) else {
        return Fallback::NoTitle;
    };
    // 只有真的要出网时才让熔断短路；无标题曲目不请求网络，不能被全局标志误判。
    if let Some(left) = busy() {
        tracing::debug!(track_id, left, "MB 熔断中，跳过文本兜底");
        return Fallback::Failed(format!("MusicBrainz 繁忙，{left} 秒后重试"));
    }
    let variants =
        crate::query_variants::build(Some(&title), artist.as_deref(), album.as_deref(), &rel_path);
    let mut picked: Option<(
        mt_sources::musicbrainz::ReleaseQuery,
        Vec<mt_sources::Candidate>,
    )> = None;
    let mut last_error: Option<String> = None;
    let mut attempted: Vec<mt_sources::musicbrainz::ReleaseQuery> = Vec::new();
    for v in &variants {
        // 同一曲目的多个文本变体常拼出**同一条** MB release 查询（标题+歌手 /
        // 歌手+标题 / 标题+专辑 对 MB 都是 release+artist）。结果非空时靠 1h TTL
        // 缓存挡住重复 HTTP；404/空响应不缓存，不去重就会每个变体各烧一次 1 rps 配额。
        // 相同查询的结果必然相同，跳过不会改变结果（首个非空命中仍按原顺序取）。
        if attempted.contains(&v.release) {
            continue;
        }
        attempted.push(v.release.clone());
        match search(&v.release) {
            Ok(hits) if !hits.is_empty() => {
                picked = Some((v.release.clone(), hits));
                break;
            }
            Ok(_) => {}
            Err(e) => {
                last_error = Some(e);
                break;
            }
        }
    }
    let (_q, hits) = match picked {
        Some(p) => p,
        None => {
            return if let Some(e) = last_error {
                tracing::warn!(track_id, error = %e, "MB 文本兜底搜索失败");
                Fallback::Failed(e)
            } else {
                Fallback::NoHit
            };
        }
    };
    let Some(cand) = hits.first() else {
        return Fallback::NoHit;
    };

    // 候选歌手与**已知歌手**矛盾时整条不采用。
    // 实测错配：《屋檐-陆云舟_苏晚》被建议成艺术家「蘇晚」（对唱的另一位），
    // 而曲目本来就有歌手「陆云舟」——没有这条守卫，文本兜底会拿第一名硬写。
    // 已知歌手：库里存的，或库根目录推出来的（很多曲目文件名里没有歌手）
    let known_artist = crate::qqsource::known_artist(conn, track_id);
    if let Some(known) = known_artist
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(cand_artist) = cand.artist.as_deref().map(str::trim)
        && (!crate::qqsource::same_artist(known, cand_artist)
            || crate::qqsource::loses_artist_info(known, cand_artist))
    {
        tracing::info!(track_id, known, cand = cand_artist, hit = %cand.title,
            "MB 文本兜底：候选歌手不符或会抹掉合作歌手，不采用");
        return Fallback::NoHit;
    }

    // 文本搜索返回的 release 名常是单曲/合集名，当作专辑建议误改代价高：只推 title/artist/year。
    let props: Vec<Proposal> = candidate_to_proposals(
        &TextCandidate {
            release_id: &cand.release_id,
            title: &cand.title,
            artist: cand.artist.as_deref(),
            year: cand.year,
        },
        &CurrentTags {
            title: Some(title.as_str()),
            artist: artist.as_deref(),
            album: album.as_deref(),
            year,
        },
    )
    .into_iter()
    .filter(|p| p.field != "album")
    .collect();
    if props.is_empty() {
        return Fallback::NoHit;
    }
    let reason = format!(
        "AcoustID 不可用，已用 MusicBrainz 文本搜索兜底（候选「{}」，待人工确认）",
        cand.title
    );
    tracing::info!(target: "mt_server::textsource", track_id, fields = props.len(),
        "textsource: MB 文本搜索命中");
    Fallback::Hit(UnifiedHit {
        source: "musicbrainz".into(),
        // 文本搜索没有源内相似度：0.5 只表示弱猜测，最终分数由识别 seam 算。
        score: 0.5,
        proposals: props,
        reason,
        meta: TrackMeta {
            title: Some(cand.title.clone()),
            artist: cand.artist.clone(),
            album: None,
            duration_sec: 0,
            track_no: None,
            year: cand.year,
            source_trust: mt_sources::trust::source_trust("musicbrainz"),
            album_artist: None,
            disc_no: None,
        },
        fingerprint_miss: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_candidate_generates_review_proposals() {
        // 当前标签缺艺术家/年份 → 应补建议
        let p = candidate_to_proposals(
            &TextCandidate {
                release_id: "mb-1",
                title: "风暴夜",
                artist: Some("Echowave"),
                year: Some(1993),
            },
            &CurrentTags {
                title: Some("风暴夜"),
                artist: None,
                album: None,
                year: None,
            },
        );
        assert!(p.iter().any(|x| x.field == "artist" && x.to == "Echowave"));
        assert!(p.iter().any(|x| x.field == "year" && x.to == "1993"));
        assert!(p.iter().all(|x| x.source == "musicbrainz"));
    }

    #[test]
    fn text_candidate_no_dup_when_identical() {
        let p = candidate_to_proposals(
            &TextCandidate {
                release_id: "mb-2",
                title: "风暴夜",
                artist: Some("Echowave"),
                year: Some(1993),
            },
            &CurrentTags {
                title: Some("风暴夜"),
                artist: Some("Echowave"),
                album: Some("风暴夜"),
                year: Some(1993),
            },
        );
        // 与当前标签完全一致 → 无建议
        assert!(p.is_empty(), "一致不应产生建议，实际 {p:?}");
    }

    #[test]
    fn fallback_never_suggests_album() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(3, '划破长夜', 'Echowave', '程远山原作精选集', 1993);",
        )
        .unwrap();
        let hit = mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: "rel-3".into(),
            title: "劃破長夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            track_count: Some(1),
            extra: Default::default(),
        };
        let out = maybe_fallback_with(&conf, 3, move |_| Ok(vec![hit.clone()]));
        let Fallback::Hit(hit) = &out else {
            panic!("应命中: {out:?}");
        };
        assert!(
            hit.proposals.iter().all(|p| p.field != "album"),
            "不得建议改专辑"
        );
    }

    #[test]
    fn fallback_builds_review_proposals_from_text_hit() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(1, '晚风', NULL, NULL, NULL);",
        )
        .unwrap();
        let hit = mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: "rel-1".into(),
            title: "晨雾岭".into(),
            artist: Some("陆云舟".into()),
            year: Some(2003),
            track_count: Some(11),
            extra: Default::default(),
        };
        let out = maybe_fallback_with(&conf, 1, move |q| {
            assert_eq!(q.title, "晚风");
            Ok(vec![hit.clone()])
        });
        let Fallback::Hit(hit) = &out else {
            panic!("应有兜底建议: {out:?}");
        };
        assert!(hit.score < 0.85, "文本兜底源内置信度必须是 Review 级");
        assert_eq!(
            hit.meta.source_trust,
            mt_sources::trust::source_trust("musicbrainz"),
            "MB 文本兜底的打分可信度必须取共享信任表（0.9）"
        );
        assert!(
            hit.proposals
                .iter()
                .any(|x| x.field == "artist" && x.to == "陆云舟")
        );
        assert!(
            hit.proposals.iter().all(|x| x.field != "album"),
            "release 名不作为专辑建议"
        );
        assert!(hit.reason.contains("文本搜索兜底"));
    }

    /// 同一曲目的多个文本变体常拼出**同一条** MB release 查询：
    /// 「标题+歌手」「歌手+标题」「标题+专辑」对 MB 都是 `release:<标题> AND artist:<歌手>`。
    /// 结果非空时靠 1h TTL 缓存挡住重复 HTTP；404/空响应不缓存，
    /// 不去重就会每个变体各烧一次 1 rps 配额。同一曲目内相同查询只应尝试一次，
    /// 结果与逐个尝试一致（仍然是 NoHit）。
    #[test]
    fn identical_mb_release_queries_within_one_recall_are_attempted_once() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(1, '晚风', '陆云舟', '晨雾岭', NULL);",
        )
        .unwrap();
        let mut calls: Vec<mt_sources::musicbrainz::ReleaseQuery> = Vec::new();
        let out = maybe_fallback_with(&conf, 1, |q| {
            calls.push(q.clone());
            Ok(vec![])
        });
        assert!(
            matches!(out, Fallback::NoHit),
            "空结果仍是 NoHit，实际 {out:?}"
        );
        let variants =
            crate::query_variants::build(Some("晚风"), Some("陆云舟"), Some("晨雾岭"), "");
        assert_eq!(variants.len(), 3, "三个变体拼出同一条 release 查询（前提）");
        assert!(
            variants.iter().all(|v| v.release == variants[0].release),
            "前提：三个变体的 release 查询完全相同"
        );
        assert_eq!(
            calls.len(),
            1,
            "同一曲目内相同的 MB release 查询只发一次，实际 {:?}",
            calls
        );
        assert_eq!(calls[0].title, "晚风");
        assert_eq!(calls[0].artist.as_deref(), Some("陆云舟"));
    }

    #[test]
    fn fallback_returns_none_on_search_error() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(2, '冷门曲', NULL, NULL, NULL);",
        )
        .unwrap();
        let out = maybe_fallback_with(&conf, 2, |_| Err("offline".into()));
        assert!(
            matches!(out, Fallback::Failed(_)),
            "搜索失败应返回 Failed: {out:?}"
        );
    }

    #[test]
    fn fallback_returns_none_without_title() {
        // 库里没有该曲目（无 title）→ 不应触发任何网络，直接 None
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        assert!(matches!(maybe_fallback(&conf, 1), Fallback::NoTitle));
    }

    /// issue #102：用户在 /api/sources 关掉 MusicBrainz 后，文本兜底入口不得再发 MB 请求。
    #[test]
    fn musicbrainz_off_skips_text_fallback_without_search() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                      updated_at INTEGER NOT NULL);
             CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(1, '晚风', NULL, NULL, NULL);",
        )
        .unwrap();
        let mut list = crate::sources::defaults();
        let mb = list
            .iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz");
        mb.enabled = false; // 显式关闭 MusicBrainz 数据源
        crate::sources::save(&conf, &list).unwrap();

        let out = maybe_fallback_with(&conf, 1, |_| panic!("MusicBrainz 已关闭，不应发起任何搜索"));
        assert!(
            matches!(out, Fallback::Disabled),
            "MB 关闭时文本兜底必须 Disabled: {out:?}"
        );
    }

    #[test]
    fn mb_busy_does_not_mask_missing_title() {
        // 全局 MB 熔断不能把「本来就不出网的无标题曲目」误标成 Failed。
        // 用注入的 busy 判定，避免测试互相串扰全局 BUSY_UNTIL。
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        let out =
            maybe_fallback_with_busy(&conf, 1, || Some(60), |_| panic!("无标题不应发起任何搜索"));
        assert!(
            matches!(out, Fallback::NoTitle),
            "无标题应先判 NoTitle：{out:?}"
        );
    }

    /// issue #14 AC1：「启用 MB 文本兜底」开关（统一判定里的 `text-fallback` 源 id）
    /// 显式关闭后，文本兜底入口必须**零请求**。
    ///
    /// 观测方式：`maybe_fallback_with` 的可注入 seam 在门闩**之上**，门闩命中时
    /// 根本不会调用它——于是「fake 被调用了几次」就是「请求发了几次」的直接证据，
    /// 不是「没报错」当证据。对照组（开关打开）必须真的调用一次，
    /// 证明这个 0 不是「这条 seam 本来就不会被调用」的真空断言。
    ///
    /// 与既有的 `musicbrainz_off_skips_text_fallback_without_search` 分工：
    /// 那条钉的是**整源**（`musicbrainz`）这道门闩；这里钉的是**文本兜底自己**
    /// （`text-fallback`）那道——两者在 `mb_text_fallback_enabled` 里是「与」的关系，
    /// 少一道都不行。
    #[test]
    fn text_fallback_switch_off_makes_zero_search_requests() {
        let conf = rusqlite::Connection::open_in_memory().unwrap();
        conf.execute_batch(
            "CREATE TABLE preference (key TEXT PRIMARY KEY, value TEXT NOT NULL,
                                      updated_at INTEGER NOT NULL);
             CREATE TABLE tag(track_id INTEGER, title TEXT, artist TEXT, album TEXT, year INTEGER);
             INSERT INTO tag VALUES(1, '晚风', NULL, NULL, NULL);",
        )
        .unwrap();
        // MB 整源保持**开启**：这里要单独验证 text-fallback 这道开关，
        // 不能用「MB 关掉」顺带证明（那是另一个源 id 的门闩）。
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz")
            .enabled = true;
        crate::sources::save(&conf, &list).unwrap();
        assert_eq!(
            crate::config::source_enabled(&conf, "musicbrainz"),
            Some(true),
            "前置条件：MB 整源必须开着，否则证明的是另一道门闩"
        );

        // 用户在设置里显式关闭「启用 MB 文本兜底」。
        crate::config::save(&conf, "scrape.text_fallback", Some("0")).unwrap();
        assert_eq!(
            crate::config::source_enabled(&conf, "text-fallback"),
            Some(false),
            "统一判定必须读到界面刚写入的关闭值"
        );
        assert!(
            !crate::config::mb_text_fallback_enabled(&conf),
            "合成门闩（MB 整源 ∧ 文本兜底）必须为关"
        );

        let calls = std::cell::Cell::new(0);
        let out = maybe_fallback_with(&conf, 1, |_| {
            calls.set(calls.get() + 1);
            Ok(Vec::new())
        });
        assert_eq!(
            calls.get(),
            0,
            "文本兜底开关关闭后不得发起任何 MB 文本搜索请求"
        );
        assert!(
            matches!(out, Fallback::Disabled),
            "开关关闭时必须 Disabled（既有「源关闭 → 跳过」语义）：{out:?}"
        );

        // 对照组：同一夹具把开关打开，同一条 seam 必须真的被调用一次。
        crate::config::save(&conf, "scrape.text_fallback", Some("1")).unwrap();
        assert_eq!(
            crate::config::source_enabled(&conf, "text-fallback"),
            Some(true),
            "重新打开后统一判定必须立刻恢复"
        );
        let on_calls = std::cell::Cell::new(0);
        let out_on = maybe_fallback_with(&conf, 1, |_| {
            on_calls.set(on_calls.get() + 1);
            Ok(Vec::new())
        });
        assert_eq!(
            on_calls.get(),
            1,
            "对照组：开关打开后同一条 seam 必须被调用一次（证明上面的 0 不是真空断言）"
        );
        assert!(
            matches!(out_on, Fallback::NoHit),
            "对照组：搜索无结果应 NoHit：{out_on:?}"
        );
    }
}
