//! 专辑级 MusicBrainz 发行查询（路线 B 的缓存基础）：
//!
//! 一张 13 首的专辑如果逐曲查 MB，受 1 rps 强限速约束 ≈ 14 s；
//! 而 album/year 是**专辑级**字段，只需一次发行搜索就能服务整张专辑。
//!
//! 本模块把「专辑名 + 艺术家 → 发行信息」缓存进 preference 表
//! （键 `mb.release.v2.<hash>`，30 天有效），同一专辑内所有曲目共享一次网络请求。

use rusqlite::{Connection, params};

use crate::musicbrainz::Proposal;

/// 一次发行查询的结果（只保留对建议有用的字段）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ReleaseInfo {
    pub release_id: String,
    pub album: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
}

const TTL_SECS: i64 = 30 * 24 * 3600;

fn cache_key(album: &str, artist: Option<&str>) -> String {
    // 简单稳定 hash：FNV-1a 64，避免把长中文名拼进 preference 键
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |s: &str| {
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed(&normalize(album));
    feed("\u{1}");
    feed(&normalize(artist.unwrap_or("")));
    format!("mb.release.v2.{h:016x}")
}

/// 归一化：小写、去空白与标点，只留字母/数字/CJK（专辑名常有空格与括号差异）。
fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn cached(conn: &Connection, key: &str) -> Option<ReleaseInfo> {
    let (raw, updated): (String, i64) = conn
        .query_row(
            "SELECT value, updated_at FROM preference WHERE key = ?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if now - updated > TTL_SECS {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

fn store(conn: &Connection, key: &str, info: &ReleaseInfo) -> Result<(), rusqlite::Error> {
    let raw = serde_json::to_string(info).unwrap_or_default();
    conn.execute(
        "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = unixepoch()",
        params![key, raw],
    )?;
    Ok(())
}

/// 在 MB release 搜索结果里挑最匹配的一个：标题相似度为主、艺术家相似度为辅。
/// 明显不匹配的候选直接排除；同分/近分不猜，返回 None 让结果留在人工侧（也不写缓存）。
///
/// 年份刻意不是选择信号（F-71-4 / #221）：`Candidate.year` 不参与下面的打分。
/// 因此「同标题 + 同艺术家、只有年份不同」的两条候选会并列，近分门闩返回 None，
/// 把「选哪一年」留给人工侧；单个候选的年份也不作为接受/拒绝条件。是否把调用方
/// 年份（scrape.rs 的 `TrackCtx.year`）纳入重排属产品/设计决策，必须走 `needs-decision`
/// 产品决策闸门（见自动化公共契约「必须停下 #1：产品/设计决策」）；闸门裁决前
/// 不得在此实现 year-aware ranking。
fn pick_best_release(
    album: &str,
    artist: Option<&str>,
    cands: &[mt_sources::Candidate],
) -> Option<mt_sources::Candidate> {
    let mut scored: Vec<(f32, &mt_sources::Candidate)> = Vec::new();
    for c in cands {
        let title_sim = mt_core::score::text_similarity(album, &c.title);
        if title_sim < 0.6 {
            continue;
        }
        // F-71-1：Some("")/纯空白视作缺失，避免拿空串硬比让 text_similarity=0 误杀所有候选。
        let want = artist.map(str::trim).filter(|s| !s.is_empty());
        let got = c.artist.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let artist_sim = match (want, got) {
            (Some(want), Some(got)) => {
                // 与 disambiguate / matcher 同一口径：集合相似度，VA/群星给中性分。
                let a = mt_core::artist_set_similarity(want, got);
                // 两侧都有艺术家但明显不同 → 同名不同专辑/翻唱，不选
                if a < 0.5 {
                    continue;
                }
                a
            }
            // 一侧未知：不奖不罚
            _ => 0.5,
        };
        scored.push((title_sim * 0.7 + artist_sim * 0.3, c));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best, cand) = scored.first()?;
    if *best < 0.6 {
        return None;
    }
    // 并列/近分时不静默取第一条
    if scored
        .get(1)
        .is_some_and(|(second, _)| best - second < 0.05)
    {
        return None;
    }
    Some((*cand).clone())
}

/// 专辑级查询：先查缓存，再走 `search`（真网络由调用方注入）。
/// 无专辑名时直接返回 Ok(None)（没有可查的键）。
pub fn lookup_with(
    conn: &Connection,
    album: &str,
    artist: Option<&str>,
    search: impl FnOnce(
        &mt_sources::musicbrainz::ReleaseQuery,
    ) -> Result<Vec<mt_sources::Candidate>, String>,
) -> Result<Option<ReleaseInfo>, String> {
    let album = album.trim();
    if album.is_empty() {
        return Ok(None);
    }
    let key = cache_key(album, artist);
    if let Some(hit) = cached(conn, &key) {
        return Ok(Some(hit));
    }
    // issue #102：用户在 /api/sources 关闭 MusicBrainz 后，不再发起新的专辑级发行查询。
    // 放在缓存命中之后：只挡出网，不擅自改变已有 30 天缓存的既有建议语义（产品口径
    // 若日后要"关闭即清空 MB 建议"另案处理）。读活配置，不是进程缓存快照；
    // 判定统一走 `config::mb_source_enabled`（#102 AC1 的唯一真值入口）。
    if !crate::config::mb_source_enabled(conn) {
        tracing::debug!(target: "mt_server::album", album, "album: MusicBrainz 已关闭，跳过发行查询");
        return Ok(None);
    }
    let q = mt_sources::musicbrainz::ReleaseQuery {
        title: album.to_string(),
        artist: artist.map(str::to_string),
    };
    let hits = search(&q)?;
    let Some(c) = pick_best_release(album, artist, &hits) else {
        return Ok(None);
    };
    let info = ReleaseInfo {
        release_id: c.release_id,
        album: c.title,
        artist: c.artist,
        year: c.year,
        track_count: c.track_count,
    };
    let _ = store(conn, &key, &info);
    Ok(Some(info))
}

/// 真实网络版本。
pub fn lookup(
    conn: &Connection,
    album: &str,
    artist: Option<&str>,
) -> Result<Option<ReleaseInfo>, String> {
    lookup_with(conn, album, artist, |q| {
        mt_sources::MusicBrainz::default()
            .search_release(q)
            .map_err(|e| e.to_string())
    })
}

/// 由发行信息生成**专辑级**建议：只出 album / year / artist。
/// 复用 `musicbrainz::proposals`（含 script_only 判定），再按专辑级语义过滤。
pub fn proposals(
    info: &ReleaseInfo,
    current_album: Option<&str>,
    current_artist: Option<&str>,
    current_year: Option<i32>,
) -> Vec<Proposal> {
    let mb = crate::musicbrainz::MbRecording {
        recording_id: info.release_id.clone(),
        // 只关心专辑级字段：title 传 None，避免产出曲目级 title 建议
        title: None,
        artist: info.artist.clone(),
        album: Some(info.album.clone()),
        year: info.year,
    };
    let album_missing = current_album.map(|a| a.trim().is_empty()).unwrap_or(true);
    crate::musicbrainz::proposals(&mb, None, current_artist, current_album, current_year)
        .into_iter()
        // 已有专辑名时不改专辑：发行名可能是单曲/合集，误改代价高
        .filter(|p| p.field != "album" || album_missing)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE preference(key TEXT PRIMARY KEY, value TEXT, updated_at INTEGER);",
        )
        .unwrap();
        c
    }

    fn cand(id: &str, title: &str) -> mt_sources::Candidate {
        mt_sources::Candidate {
            source: Some("musicbrainz".into()),
            release_id: id.into(),
            title: title.into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            track_count: Some(13),
            extra: Default::default(),
        }
    }

    #[test]
    fn second_lookup_hits_cache_without_network() {
        let c = mem();
        let mut calls = 0;
        let first = lookup_with(&c, "风暴夜", Some("Echowave"), |q| {
            calls += 1;
            assert_eq!(q.title, "风暴夜");
            Ok(vec![cand("rel-1", "风暴夜")])
        })
        .unwrap()
        .unwrap();
        assert_eq!(first.year, Some(1993));
        assert_eq!(calls, 1);

        let second = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            panic!("第二次必须命中缓存，不应再发请求")
        })
        .unwrap()
        .unwrap();
        assert_eq!(second, first);

        // 归一化后同键：空格与大小写差异也算同一张专辑
        let third = lookup_with(&c, " 风暴夜 ", Some("echowave"), |_| {
            panic!("归一化后应命中缓存")
        })
        .unwrap();
        assert!(third.is_some());
    }

    // F-71-3 / issue #40：发行排序口径已改，旧的 `mb.release.<hash>` 键会让旧排序
    // 结果继续命中 30 天缓存。新写入必须落在 `mb.release.v2.<hash>`，且旧键条目
    // 一律不读（自然 miss 后重新查询）。本测试独立于实现的 cache_key 自行算键，
    // 因此修复前后测试代码不变：修复前 RED，修复后 GREEN。
    #[test]
    fn v2_cache_key_is_used_and_legacy_key_is_ignored() {
        let c = mem();
        let album = "风暴夜";
        let artist = Some("Echowave");

        // 按旧口径独立算出 legacy 键（FNV-1a 64 + normalize），据此构造 v2 键。
        let legacy_key = {
            let mut h: u64 = 0xcbf29ce484222325;
            let mut feed = |s: &str| {
                for b in s.as_bytes() {
                    h ^= *b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
            };
            feed(&normalize(album));
            feed("\u{1}");
            // artist = Some("Echowave")，unwrap_or("") 结果与字面量 "Echowave" 相同；
            // 直接用字面量避免 clippy::unnecessary_literal_unwrap。
            feed(&normalize("Echowave"));
            format!("mb.release.{h:016x}")
        };
        let v2_key = legacy_key.replacen("mb.release.", "mb.release.v2.", 1);

        // 在旧键下塞一条旧排序口径的脏缓存：年份是错误的 1990。
        let stale = ReleaseInfo {
            release_id: "rel-stale".into(),
            album: album.into(),
            artist: artist.map(str::to_string),
            year: Some(1990),
            track_count: Some(10),
        };
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())",
            params![legacy_key, serde_json::to_string(&stale).unwrap()],
        )
        .unwrap();

        // 查询必须忽略旧键、真的走注入的 search，并采纳新排序结果。
        let mut calls = 0;
        let fresh = lookup_with(&c, album, artist, |_| {
            calls += 1;
            Ok(vec![cand("rel-fresh", album)])
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, 1, "旧 mb.release 键必须被忽略，应重新查询网络");
        assert_eq!(fresh.release_id, "rel-fresh");
        assert_eq!(fresh.year, Some(1993), "不得返回旧键里的过期排序结果");

        // 新结果必须写在 v2 键下，且能被下一次查询直接命中。
        let v2_raw: String = c
            .query_row(
                "SELECT value FROM preference WHERE key = ?1",
                params![v2_key],
                |r| r.get(0),
            )
            .expect("新结果必须写在 mb.release.v2. 键下");
        let stored: ReleaseInfo = serde_json::from_str(&v2_raw).unwrap();
        assert_eq!(stored.release_id, "rel-fresh");
    }

    #[test]
    fn empty_album_returns_none_without_network() {
        let c = mem();
        assert!(
            lookup_with(&c, "   ", None, |_| panic!("不应查网络"))
                .unwrap()
                .is_none()
        );
    }

    // issue #102：用户在 /api/sources 关闭 MusicBrainz 后，专辑级发行查询也不得出网。
    // 用注入的 search 计数观察 seam；门闩缺失时 calls=1 且有候选 → 测试失败。
    #[test]
    fn mb_disabled_skips_album_release_lookup_without_request() {
        let c = mem();
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .unwrap()
            .enabled = false;
        crate::sources::save(&c, &list).unwrap();

        let mut calls = 0;
        let got = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            calls += 1;
            Ok(vec![cand("rel-1", "风暴夜")])
        })
        .unwrap();
        assert!(got.is_none(), "MB 关闭后不得给出专辑级候选：{got:?}");
        assert_eq!(calls, 0, "MB 关闭后不得发起发行查询");
    }

    #[test]
    fn no_hits_returns_none() {
        let c = mem();
        assert!(
            lookup_with(&c, "不存在", None, |_| Ok(vec![]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn release_candidates_are_reranked_before_selection() {
        let c = mem();
        // F-71-2：旧夹具的 "风暴夜 (Live)" 会在 :88-90 的标题闸门被直接淘汰
        // （版本标记因子 0.5），sort_by 根本没被走到。换成两个都过闸门的候选：
        // 差一个字的版本先到、完全一致的高分版本后到，逼实现真的重排。
        let lower = cand("rel-near", "风暴忍");
        let higher = cand("rel-exact", "风暴夜");
        let lower_sim = mt_core::score::text_similarity("风暴夜", &lower.title);
        let higher_sim = mt_core::score::text_similarity("风暴夜", &higher.title);
        let lower_score = lower_sim * 0.7 + 0.3; // 两侧艺术家都是 Echowave → artist_sim = 1.0
        let higher_score = higher_sim * 0.7 + 0.3;
        assert!(
            lower_sim >= 0.6 && higher_sim >= 0.6,
            "两个候选都必须通过标题相似度闸门：{lower_sim} / {higher_sim}"
        );
        assert!(
            higher_score - lower_score >= 0.05,
            "分数必须拉开，确保不会被近分门闩提前返回 None：{lower_score} / {higher_score}"
        );

        let mut calls = 0;
        let first = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            calls += 1;
            Ok(vec![lower, higher.clone()])
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(first.release_id, "rel-exact", "后到的高分候选应当胜出");

        // 重排后选中的结果应被缓存，第二次不再查询
        let second = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            panic!("第二次必须命中缓存，不应再发请求")
        })
        .unwrap()
        .unwrap();
        assert_eq!(second, first);
    }

    #[test]
    fn mismatched_artist_and_near_tie_return_none_without_cache() {
        let c = mem();
        let other_artist = mt_sources::Candidate {
            artist: Some("Others".into()),
            ..cand("rel-other", "风暴夜")
        };
        assert!(
            lookup_with(&c, "风暴夜", Some("Echowave"), |_| Ok(vec![
                other_artist
            ]))
            .unwrap()
            .is_none(),
            "同名不同艺术家不应被选中"
        );

        let c2 = mem();
        let a = cand("rel-a", "风暴夜");
        let b = cand("rel-b", "风暴夜");
        assert!(
            lookup_with(&c2, "风暴夜", None, |_| Ok(vec![a, b]))
                .unwrap()
                .is_none(),
            "同分候选不应静默选第一条"
        );
        // 不确定不应写缓存：下一次仍会真正查询
        let mut calls = 0;
        let _ = lookup_with(&c2, "风暴夜", None, |_| {
            calls += 1;
            Ok(vec![])
        })
        .unwrap();
        assert_eq!(calls, 1, "不确定结果不得写入长期缓存");
    }

    // F-71-4 / #221：年份不是选择信号。同标题 + 同艺术家、只有年份不同的两条候选
    // 必然并列 → 近分门闩返回 None，「选哪一年」留给人工侧；year-aware ranking 属
    // 产品决策，须走 needs-decision 闸门（见 pick_best_release 文档注释）。
    #[test]
    fn different_years_with_same_title_artist_are_a_tie_and_return_none() {
        let older = mt_sources::Candidate {
            year: Some(1983),
            ..cand("rel-old", "风暴夜")
        };
        let newer = mt_sources::Candidate {
            year: Some(2013),
            ..cand("rel-new", "风暴夜")
        };

        // 两条候选除年份外完全一致：打分只取 title/artist，必然同分。
        let c = mem();
        let got = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            Ok(vec![older.clone(), newer.clone()])
        })
        .unwrap();
        assert!(
            got.is_none(),
            "同标题/艺术家、仅年份不同的候选必须并列返回 None（年份不得参与选择）：{got:?}"
        );

        // 反转顺序同样 None：结果不依赖候选顺序，也不依赖哪个年份更大。
        let c2 = mem();
        let got2 = lookup_with(&c2, "风暴夜", Some("Echowave"), |_| {
            Ok(vec![newer, older])
        })
        .unwrap();
        assert!(got2.is_none(), "反转候选顺序也不得靠年份打破并列：{got2:?}");

        // 不确定结果不得写缓存：下一次查询仍会真的走 search。
        let mut calls = 0;
        let _ = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            calls += 1;
            Ok(vec![])
        })
        .unwrap();
        assert_eq!(calls, 1, "年份并列的不确定结果不得写入长期缓存");
    }

    // R59 Low / R227-L2 / #232：上一版并列守卫只经 lookup_with 验证，受默认配置
    // （MB 源是否启用）影响，可能在 source_enabled=false 时"空过"。这里直接调用
    // pick_best_release，完全绕开 lookup_with 与默认配置，锁住"同标题 + 同艺术家、
    // 仅年份不同 → None"这一判定本身。判定不接 conn，故不在这里另建空 DB 查
    // COUNT——那样与被测调用无关，必然为 0。
    #[test]
    fn year_tie_guard_is_direct_and_config_free() {
        let older = mt_sources::Candidate {
            year: Some(1983),
            ..cand("rel-old", "风暴夜")
        };
        let newer = mt_sources::Candidate {
            year: Some(2013),
            ..cand("rel-new", "风暴夜")
        };

        // 直接调私有判定函数：不经 lookup_with、不读任何 source 配置。
        assert!(
            pick_best_release("风暴夜", Some("Echowave"), &[older.clone(), newer.clone()])
                .is_none(),
            "同标题/艺术家、仅年份不同（旧→新）必须并列返回 None"
        );
        assert!(
            pick_best_release("风暴夜", Some("Echowave"), &[newer, older]).is_none(),
            "反转顺序（新→旧）也必须并列返回 None，判定不得依赖年份或候选顺序"
        );
    }

    // R59 Low / R227-L2 / #232：无缓存副作用必须在被测查询使用的同一个 Connection 上观测。
    // 旧断言另建空 DB 查 COUNT，与被测 lookup_with 没有任何连接，COUNT 必然为 0，
    // 是真空断言；这里在同一 DB 上查询，并用 search 计数确保真的走到并列判定。
    #[test]
    fn year_tie_lookup_with_writes_no_preference_cache() {
        let older = mt_sources::Candidate {
            year: Some(1983),
            ..cand("rel-old", "风暴夜")
        };
        let newer = mt_sources::Candidate {
            year: Some(2013),
            ..cand("rel-new", "风暴夜")
        };
        let c = mem();

        let mut calls = 0;
        let got = lookup_with(&c, "风暴夜", Some("Echowave"), |q| {
            calls += 1;
            assert_eq!(q.title, "风暴夜");
            Ok(vec![older.clone(), newer.clone()])
        })
        .unwrap();
        assert!(
            got.is_none(),
            "同标题/艺术家、仅年份不同的候选必须并列返回 None：{got:?}"
        );
        assert_eq!(calls, 1, "首次查询必须真的走 search，不能因配置关闭而空过");

        let mut reversed_calls = 0;
        let got_reversed = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
            reversed_calls += 1;
            Ok(vec![newer, older])
        })
        .unwrap();
        assert!(
            got_reversed.is_none(),
            "反转顺序也不得靠年份打破并列：{got_reversed:?}"
        );
        assert_eq!(
            reversed_calls, 1,
            "反转顺序仍须重新查询，不得命中并列结果缓存"
        );
        assert_eq!(
            preference_count(&c),
            0,
            "年份并列的 lookup_with 不得写 preference 缓存"
        );
    }

    fn preference_count(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM preference", params![], |r| r.get(0))
            .unwrap()
    }

    // F-71-1：请求侧艺术家为 Some("") / 纯空白时，不能因为 text_similarity=0
    // 把每个候选都判成「同名不同艺术家」而全部淘汰。空白应视作缺失（中性 0.5）。
    #[test]
    fn blank_request_artist_is_treated_as_missing() {
        for want in ["", "   ", "\t\n"] {
            let c = mem();
            let got = lookup_with(&c, "风暴夜", Some(want), |_| {
                Ok(vec![cand("rel-1", "风暴夜")])
            })
            .unwrap();
            assert!(
                got.is_some(),
                "空白请求艺术家 {want:?} 应视为缺失，候选应入选：{got:?}"
            );
        }
    }

    // 同样地，候选侧艺术家为空白也不能误杀（一侧未知 → 不奖不罚）。
    #[test]
    fn blank_candidate_artist_is_treated_as_missing() {
        for blank in ["", "  "] {
            let c = mem();
            let blank_artist = mt_sources::Candidate {
                artist: Some(blank.into()),
                ..cand("rel-1", "风暴夜")
            };
            let got = lookup_with(&c, "风暴夜", Some("Echowave"), |_| {
                Ok(vec![blank_artist])
            })
            .unwrap();
            assert!(
                got.is_some(),
                "空白候选艺术家 {blank:?} 应视为缺失：{got:?}"
            );
        }
    }

    // VA/群星/合辑是合辑标记，不能拿单人艺术家硬比而否掉全部候选；
    // 统一走 artist_set_similarity 给出中性 0.5。
    #[test]
    fn va_artist_is_neutral_not_mismatch() {
        for va in ["VA", "Various Artists", "群星", "合辑"] {
            let c = mem();
            let va_cand = mt_sources::Candidate {
                artist: Some(va.into()),
                ..cand("rel-1", "风暴夜")
            };
            let got = lookup_with(&c, "风暴夜", Some("Echowave"), |_| Ok(vec![va_cand])).unwrap();
            assert!(got.is_some(), "VA 候选 {va:?} 应中性入选：{got:?}");

            let c2 = mem();
            let got2 = lookup_with(&c2, "风暴夜", Some(va), |_| {
                Ok(vec![cand("rel-1", "风暴夜")])
            })
            .unwrap();
            assert!(got2.is_some(), "VA 请求艺术家 {va:?} 应中性入选：{got2:?}");
        }
    }

    #[test]
    fn album_only_filled_when_missing() {
        let info = ReleaseInfo {
            release_id: "r1".into(),
            album: "风暴夜".into(),
            artist: Some("Echowave".into()),
            year: Some(1993),
            track_count: Some(13),
        };
        // 已有专辑名 → 不出 album 建议（避免把单曲名当专辑）
        let p = super::proposals(
            &info,
            Some("程远山原作精选集"),
            Some("Echowave"),
            Some(1993),
        );
        assert!(
            p.iter().all(|x| x.field != "album"),
            "已有专辑名不应改：{p:?}"
        );
        // 专辑名缺失 → 补
        let p = super::proposals(&info, Some(""), Some("Echowave"), None);
        assert!(p.iter().any(|x| x.field == "album" && x.to == "风暴夜"));
        assert!(p.iter().any(|x| x.field == "year" && x.to == "1993"));
        // 全都一致 → 无建议
        let p = super::proposals(&info, Some("风暴夜"), Some("Echowave"), Some(1993));
        assert!(p.is_empty(), "一致不应有建议：{p:?}");
    }
}
