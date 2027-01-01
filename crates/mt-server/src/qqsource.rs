//! 文本源兜底：MusicBrainz 没结果时，用中文源（QQ 音乐 / 网易云）再试。
//!
//! 为什么需要它：真实库 70,736 首里 MB 只匹配到约 0.4%，中文流行在 MB 里
//! 覆盖极差。QQ 与网易云都不需要 key，且各返回标题/艺术家/专辑/时长。
//!
//! 与 `textsource` 一致：只产出 **Review 级** 提案（不自动写盘），
//! 分数来自 `textsearch::pick_best` 的打分；每条提案的 `source` 标明
//! `qq` 或 `netease`，写进 `tag_field_source` 后界面能看出是哪个源给的。

use mt_core::TrackMeta;
use rusqlite::{Connection, params};

// clippy::type_complexity：五元组在本文件多处出现，抽别名
use crate::musicbrainz::Proposal;
use crate::query_variants;
use crate::textsource::{Fallback, UnifiedHit};

/// 各源候选归一后的形状，供 `textsearch::pick_best` 统一打分。
pub struct Cand {
    title: String,
    artists: Vec<String>,
    album: Option<String>,
    year: Option<i32>,
    duration_sec: Option<u32>,
}

impl mt_sources::textsearch::TextHit for Cand {
    fn hit_title(&self) -> &str {
        &self.title
    }
    fn hit_artists(&self) -> &[String] {
        &self.artists
    }
    fn hit_duration_sec(&self) -> Option<u32> {
        self.duration_sec
    }
}

/// QQ 音乐兜底。
pub fn maybe(conn: &Connection, track_id: i64) -> Fallback {
    if !enabled(conn, "qq", track_id, "qq") {
        return Fallback::Disabled;
    }
    // QQ 在冷却中 → 直接跳过。QQ 的接口会整站返回 500（实测 2026-11-26），
    // 没有冷却的话每首曲目都要白等一次超时，匹配吞吐直接塌掉。
    if let Some(left) = rate_guard::cooling_secs("qq") {
        tracing::debug!(target: "mt_server::fallback", track_id, left,
            "fallback: QQ 源在冷却中，跳过");
        return Fallback::Failed(format!("QQ 音乐暂时不可用，{left} 秒后重试"));
    }
    rate_guard::pace("qq");
    // #1031 迭代 9：宿主统一由曲目位置构造路径上下文并传入派发（文本源忽略，
    // 若以后在 only 里加入文件源也能直接使用）。
    let ctx = crate::source_registry::context_for_track(conn, track_id);
    maybe_with(conn, track_id, "qq", |q, _limit| {
        registry_search(conn, "qq", q, ctx.as_ref())
    })
}

/// 网易云兜底（搜索接口不给年份，只补标题/艺术家/专辑）。
pub fn maybe_netease(conn: &Connection, track_id: i64) -> Fallback {
    if !enabled(conn, "netease", track_id, "netease") {
        return Fallback::Disabled;
    }
    // 被限流时**不能**当成「无匹配」：那会把成千上万首记成 failed/skip，
    // 而且永远不知道是源不可用。实测网易云连续请求约 25 次后开始返回空结果
    // （HTTP 200 + songs=[]），没有任何错误码。
    if let Some(left) = rate_guard::cooling_secs("netease") {
        tracing::debug!(target: "mt_server::fallback", track_id, left,
            "fallback: 源在冷却中，跳过");
        return Fallback::Failed(format!("网易云暂时不可用（疑似限流），{left} 秒后重试"));
    }
    rate_guard::pace("netease");
    let ctx = crate::source_registry::context_for_track(conn, track_id);
    let out = maybe_with(conn, track_id, "netease", |q, _limit| {
        registry_search(conn, "netease", q, ctx.as_ref())
    });
    // 空结果可能是「真没有」也可能是「被限流」。连续空到阈值就发一条**已知能搜到的**
    // 查询做探针：探针也空 → 判定为限流，进冷却；探针有结果 → 只是这首歌没有。
    if matches!(out, Fallback::NoHit) && rate_guard::note_empty("netease") {
        if rate_guard::canary_blocked(conn, "netease") {
            rate_guard::set_cooldown("netease", rate_guard::default_cooldown_secs());
            tracing::warn!(target: "mt_server::fallback", track_id,
                "fallback: 探针也搜不到，判定网易云被限流，冷却 15 分钟");
            return Fallback::Failed("网易云疑似被限流，已暂停 15 分钟".into());
        }
        rate_guard::reset_empty("netease");
    } else if matches!(out, Fallback::Hit(..)) {
        rate_guard::reset_empty("netease");
    }
    out
}

/// #1031 第 3b-1 片：后台刮削的 QQ/网易云文本源统一走 `SourceRegistry` 派发。
///
/// `term` 已由 `maybe_with` 的查询假设拼好（`title + " " + artist`），这里作为
/// `SearchQuery.title` 传入；适配器的 `term_from_query` 在 artist 为空时原样返回，
/// 与旧实现逐字一致。返回的 `SourceCandidate` 映射回 `Cand` 供 `textsearch::pick_best`
/// 打分——原有选优/分差/歌手守卫/专辑规则全部保持不变。
fn registry_search(
    conn: &Connection,
    id: &'static str,
    term: &str,
    ctx: Option<&mt_sources::SourceContext>,
) -> Result<Vec<Cand>, String> {
    let q = mt_sources::SearchQuery {
        title: term.to_string(),
        ..Default::default()
    };
    let outcomes = crate::source_registry::search_all_with_context(conn, &q, &[id], ctx);
    match outcomes.into_iter().find(|(sid, _)| sid == id) {
        Some((_, Ok(hits))) => Ok(hits.into_iter().map(cand_from_source).collect()),
        Some((_, Err(e))) => Err(e.to_string()),
        // 被熔断或配置同步关掉：按「暂时不可用」处理，不能当成「这首歌没有」。
        None => Err(format!("{id} 暂时不可用（未派发或熔断中）")),
    }
}

/// `SourceCandidate` → 文本源统一候选。适配器把多个艺术家用 ` & ` 连接，
/// 这里拆回列表（`textsearch` 的集合语义需要每个艺术家独立）。
fn cand_from_source(c: mt_sources::SourceCandidate) -> Cand {
    let artists = c
        .artist
        .map(|a| {
            a.split(" & ")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Cand {
        title: c.title.unwrap_or_default(),
        artists,
        album: c.album,
        year: c.year,
        duration_sec: c.duration_sec,
    }
}

/// 文本源的节奏与熔断：限流保护。
///
/// 网易云与 QQ 都不公开限流规则，实测网易云在连续约 25 次请求后开始返回
/// 「HTTP 200 + 空结果」，与「这首歌真的不存在」无法从响应体区分——只能靠探针。
/// 不加这层保护的后果：整轮刮削把几万首记成「无匹配」，而且看起来一切正常。
pub(crate) mod rate_guard {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// 同一源两次请求的最小间隔（网易云约 0.8 次/秒也够用，太快必被限）
    const MIN_INTERVAL: Duration = Duration::from_millis(1200);
    /// 连续空结果达到这个数就发探针
    const EMPTY_PROBE_AT: u32 = 8;
    /// 冷却时长
    const COOLDOWN: Duration = Duration::from_secs(900);

    struct State {
        last_call: Option<Instant>,
        empties: u32,
        cool_until: Option<Instant>,
    }

    fn state() -> &'static Mutex<HashMap<&'static str, State>> {
        static S: std::sync::OnceLock<Mutex<HashMap<&'static str, State>>> =
            std::sync::OnceLock::new();
        S.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn with<R>(src: &'static str, f: impl FnOnce(&mut State) -> R) -> R {
        let mut m = state().lock().unwrap_or_else(|e| e.into_inner());
        f(m.entry(src).or_insert(State {
            last_call: None,
            empties: 0,
            cool_until: None,
        }))
    }

    /// 等到允许发下一个请求。
    pub fn pace(src: &'static str) {
        let wait = with(src, |s| {
            let now = Instant::now();
            let wait = s
                .last_call
                .map(|t| MIN_INTERVAL.saturating_sub(now.duration_since(t)))
                .filter(|d| !d.is_zero())
                .unwrap_or_default();
            s.last_call = Some(now + wait);
            wait
        });
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }

    /// 还剩多少秒冷却时间。到期的顺手清掉——调用方不需要额外维护状态。
    pub fn cooling_secs(src: &'static str) -> Option<u64> {
        with(src, |s| {
            let left = s.cool_until.and_then(|t| {
                t.checked_duration_since(Instant::now())
                    .map(|d| d.as_secs().max(1))
            });
            if left.is_none() {
                s.cool_until = None;
            }
            left
        })
    }

    /// 默认冷却时长（秒）
    pub fn default_cooldown_secs() -> u64 {
        COOLDOWN.as_secs()
    }

    pub fn set_cooldown(src: &'static str, secs: u64) {
        with(src, |s| {
            s.cool_until = Some(Instant::now() + Duration::from_secs(secs));
            s.empties = 0;
        });
    }

    /// 记一次空结果；返回「是否该发探针」。
    pub fn note_empty(src: &'static str) -> bool {
        with(src, |s| {
            s.empties += 1;
            s.empties >= EMPTY_PROBE_AT
        })
    }

    pub fn reset_empty(src: &'static str) {
        with(src, |s| s.empties = 0);
    }

    /// 探针：用一个**几乎必然有结果**的查询去问源。返回 true 表示源已不可用。
    pub fn canary_blocked(conn: &rusqlite::Connection, src: &'static str) -> bool {
        pace(src);
        // 中文流行里覆盖最广的几首之一，正常时一定有结果
        let empty = super::registry_search(conn, src, "陆云舟 麦浪", None).map(|h| h.is_empty());
        // 网络错误不算「被限流」，交给上层当失败处理
        matches!(empty, Ok(true))
    }

    #[cfg(test)]
    pub fn reset_all() {
        state().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    #[cfg(test)]
    pub fn empties_of(src: &'static str) -> u32 {
        with(src, |s| s.empties)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 这几条用例共用同一张**进程级**状态表（`state()`），而 `reset_all()` 会清空整张表。
        ///
        /// 并行跑时，兄弟用例的 `reset_all()` 可能正好落在本用例 `set_cooldown` 与
        /// `cooling_secs` 之间 ⇒ 冷却被清掉 ⇒ `cooldown_blocks_then_expires` 偶发红
        /// （2026-12-07 门禁复跑实测抓到一次：报「应剩余约 60 秒，实际 0」——
        /// 冷却被清空后 `cooling_secs` 返回 `None`，`unwrap_or(0)` 就是 0）。
        ///
        /// 用一把测试锁把它们串起来：代价只是这几条毫秒级的用例不并行，
        /// 换来门禁不再随机红。
        static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

        #[test]
        fn probe_triggers_after_eight_empties() {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            reset_all();
            for i in 1..EMPTY_PROBE_AT {
                assert!(!note_empty("t-probe"), "第 {i} 次空结果不该触发探针");
            }
            assert!(note_empty("t-probe"), "第 {EMPTY_PROBE_AT} 次应触发探针");
            reset_empty("t-probe");
            assert_eq!(
                empties_of("t-probe"),
                0,
                "探针判定为「只是这首歌没有」后应清零"
            );
        }

        #[test]
        fn cooldown_blocks_then_expires() {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            reset_all();
            assert!(cooling_secs("t-cool").is_none(), "初始不该在冷却");
            set_cooldown("t-cool", 60);
            let left = cooling_secs("t-cool").unwrap_or(0);
            assert!((59..=60).contains(&left), "应剩余约 60 秒，实际 {left}");
            assert!(cooling_secs("t-cool").is_some(), "未到期不该放行");
            // 到期：冷却时长设 0，下一秒就是过去时
            set_cooldown("t-cool", 0);
            assert!(cooling_secs("t-cool").is_none(), "到期应放行");
        }

        #[test]
        fn cooldown_resets_empty_counter() {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            reset_all();
            for _ in 0..EMPTY_PROBE_AT {
                note_empty("t-reset");
            }
            set_cooldown("t-reset", 60);
            assert_eq!(
                empties_of("t-reset"),
                0,
                "进冷却时计数器要清零，否则解除后立刻又触发"
            );
        }
    }
}

/// 该源是否启用（#102）：统一走 `source_enabled` 判定——读界面写入的活配置，
/// 再回落到环境变量与默认值；不再用 `config::cached` 的进程快照（可能过期）。
fn enabled(conn: &Connection, id: &str, track_id: i64, label: &str) -> bool {
    let on = crate::config::source_enabled(conn, id).unwrap_or(false);
    if !on {
        tracing::debug!(target: "mt_server::fallback", track_id, source = label,
            "fallback: 已关闭");
    }
    on
}

pub fn maybe_with<F>(
    conn: &Connection,
    track_id: i64,
    label: &'static str,
    mut search: F,
) -> Fallback
where
    F: FnMut(&str, u32) -> Result<Vec<Cand>, String>,
{
    let (title, artist, album, year, duration, rel_path) = conn
        .query_row(
            "SELECT g.title, g.artist, g.album, g.year, CAST(t.duration_sec AS INTEGER), t.rel_path
             FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
            params![track_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i32>>(3)?,
                    r.get::<_, Option<u32>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .unwrap_or((None, None, None, None, None, String::new()));
    // 库里没有歌手时的兜底线索：库根目录名往往就是歌手（`02.陆云舟 29张 wma…`）。
    // 没有它，绝大多数曲目（文件名只有曲名）就无从校验候选歌手，翻唱版会混进来。
    let artist_hint: Option<String> = known_artist(conn, track_id);

    let Some(title) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            "fallback: 曲目没有标题，跳过");
        return Fallback::NoTitle;
    };
    // 查询假设与手动匹配共用一套：整串查不到时按文件名读法再试。
    // 节奏/pacing 由调用方在进这个函数前做一次，不按假设次数放大。
    let variants =
        query_variants::build(Some(title), artist.as_deref(), album.as_deref(), &rel_path);
    let mut picked: Option<(String, Vec<Cand>)> = None;
    let mut last_error: Option<String> = None;
    for v in &variants {
        match search(&v.text, 10) {
            Ok(hits) if !hits.is_empty() => {
                picked = Some((v.text.clone(), hits));
                break;
            }
            Ok(_) => {}
            Err(e) => {
                last_error = Some(e);
                break;
            }
        }
    }
    let (query, hits) = match picked {
        Some(p) => p,
        None => {
            if let Some(e) = last_error {
                tracing::warn!(target: "mt_server::fallback", track_id, source = label,
                    error = %e, "fallback: 搜索失败");
                if e.contains("status code 5") {
                    let secs = rate_guard::default_cooldown_secs();
                    rate_guard::set_cooldown(label, secs);
                    tracing::warn!(source = label, secs, "fallback: 源返回 5xx，进入冷却");
                }
                return Fallback::Failed(e);
            }
            tracing::info!(target: "mt_server::fallback", track_id, source = label,
                variants = variants.len(), "fallback: 所有假设都无结果");
            return Fallback::NoHit;
        }
    };
    tracing::debug!(target: "mt_server::fallback", track_id, source = label,
        query = %query, hits = hits.len(), "fallback: 搜索返回");

    let Some((idx, score, margin)) = mt_sources::textsearch::pick_best_with_margin(
        // 打分用库里的原始标题：(Live)/(Remastered) 版本标记要参与比对，不能被查询串抹掉。
        title,
        artist.as_deref(),
        duration,
        &hits,
    ) else {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            query = %query, hits = hits.len(), "fallback: 无可用候选");
        return Fallback::NoHit;
    };
    // 分差太小说明还有一条几乎同样像的候选（同名不同版、Live 与录音室、feat 版本）。
    // 这时按第一名写下去就是在赌，宁可不给建议，交给人看。
    // 阈值 0.05 与 matcher::MIN_MARGIN 一致。
    if margin < 0.05 {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            query = %query, hit = %hits[idx].title, score, margin,
            "fallback: 两个候选太接近，判为不确定");
        return Fallback::NoHit;
    }
    let hit = &hits[idx];
    tracing::info!(target: "mt_server::fallback", track_id, source = label,
        query = %query, hit = %hit.title, artist = ?hit.artists.first(), score = score,
        "fallback: 命中");

    // 候选歌手与**已知歌手**矛盾时整条不采用。
    //
    // 实测错配：陆云舟《风铃草》命中 QQ 上的翻唱《阿豆-风铃草》（艺术家「小满」），
    // 标题完全相同 → 仅看标题相似度会以 1.0 分当作正确匹配。
    // 只要曲目自己已经有歌手（来自标签或文件名/目录推断），就要求候选歌手与之
    // 在「简繁归一后」相符；不符则判无命中，交给人看。
    //
    // #63：比较必须用候选的**完整**歌手集合，不能只看 first()。文件名推断的
    // 歌手串用 `_`/空格写合作歌手（`AIKA_Moon Jelly`），而检索源把同一批歌手
    // 拆成多个 artists（`AIKA` + `Moon Jelly`）。旧代码拿 first()=`AIKA` 与
    // known=`AIKA_Moon Jelly` 做原始串包含，`loses_artist_info` 误判成「会抹掉
    // 合作歌手」，把本该命中的候选整条丢掉。用 join(" & ") 后归一串相等，
    // 集合语义成立；真正从多人变单人（`陆云舟 许知夏` → `陆云舟`）仍会被挡。
    let cand_artist_full = join_artists(&hit.artists);
    if let Some(known) = artist_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !cand_artist_full.trim().is_empty()
        && (!same_artist(known, &cand_artist_full) || loses_artist_info(known, &cand_artist_full))
    {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            known, cand = %cand_artist_full, hit = %hit.title,
            "fallback: 候选歌手与已知歌手不符，或会抹掉合作歌手，不采用");
        return Fallback::NoHit;
    }
    // 现场 / 合辑 / 演唱会这类文件：检索源给的是「这首歌的录音室专辑」，
    // 不是这个文件所属的专辑。写进去会破坏专辑分组（实测 36/36 条专辑建议全错）。
    let skip_album = looks_live_or_compilation(&rel_path, title);

    let mut props = Vec::new();
    let mut push = |field: &str, from: Option<&str>, to: &str| {
        let to = to.trim();
        if to.is_empty() || from.map(str::trim) == Some(to) {
            return;
        }
        props.push(Proposal {
            field: field.to_string(),
            from: from.map(str::to_string),
            to: to.to_string(),
            source: label.to_string(),
            script_only: is_script_only(from, to),
            alternatives: Vec::new(),
        });
    };
    push("title", Some(title), &hit.title);
    push("artist", artist.as_deref(), cand_artist_full.trim());
    if let Some(a) = hit.album.as_deref() {
        if skip_album {
            tracing::info!(target: "mt_server::fallback", track_id, source = label,
                hit_album = %a, rel = %rel_path,
                "fallback: 现场/合辑文件，不使用检索源的录音室专辑");
        } else if !album_needs_source(album.as_deref()) {
            // 目录已经给了可信的专辑名（`远航 3CD`、`晨雾岭`）→ 以目录为准。
            // 源给的是「这首歌的录音室专辑」，两者不是一回事（实测 2 条错配）。
            tracing::info!(target: "mt_server::fallback", track_id, source = label,
                hit_album = %a, current = ?album,
                "fallback: 目录已有可信专辑名，不使用检索源的专辑");
        } else {
            push("album", album.as_deref(), a);
        }
    }
    if let Some(y) = hit.year {
        push(
            "year",
            year.map(|v| v.to_string()).as_deref(),
            &y.to_string(),
        );
    }
    if props.is_empty() {
        tracing::info!(target: "mt_server::fallback", track_id, source = label,
            hit = %hit.title, "fallback: 命中但与现有标签无差异");
        return Fallback::NoHit;
    }
    tracing::info!(target: "mt_server::fallback", track_id, source = label,
        fields = props.len(), "fallback: 产出提案");
    Fallback::Hit(UnifiedHit {
        source: label.to_string(),
        score,
        proposals: props,
        reason: format!("{}：{} 分 {:.2}", label_name(label), hit.title, score),
        meta: TrackMeta {
            title: Some(hit.title.clone()),
            artist: Some(join_artists(&hit.artists)),
            // 现场/合辑文件的源专辑不是这个文件所属的专辑：不让它参与打分。
            album: if skip_album { None } else { hit.album.clone() },
            // #39：候选自身的时长/年份才是独立证据；不能抄本地时长，
            // 也不能把已解析出的年份丢掉（否则统一识别少一个维度）。
            duration_sec: hit.duration_sec.unwrap_or(0),
            track_no: None,
            year: hit.year,
            source_trust: mt_sources::trust::source_trust(label),
            album_artist: None,
            disc_no: None,
        },
        fingerprint_miss: false,
    })
}

/// 把源返回的歌手列表拼成一个名字串：丢掉空白名、按首次出现去重（保留顺序）。
/// 源偶尔返回 `["陆云舟", ""]` 或重复名，直接 `join(" & ")` 会把空名/重复名
/// 一起写进提案值和 meta 表。
fn join_artists(artists: &[String]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in artists {
        let name = name.trim();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(" & ")
}

fn label_name(label: &str) -> &str {
    match label {
        "qq" => "QQ 音乐",
        "netease" => "网易云音乐",
        other => other,
    }
}

/// 只是繁体/简体写法不同（归一化后完全一致），不是真正的信息修正。
/// 两个歌手名是否「同一个人」：简繁/大小写/标点归一后相等，或一方包含另一方。
///
/// 用于「候选歌手与已知歌手矛盾 → 整条不采用」。空串一律放行（无法判断时不做限制）。
/// 曲目的「已知歌手」：优先用库里存的，退到**库根目录**推出来的线索。
///
/// 刮削校验候选歌手时统一用它——所有建议路径（qq/netease/MB 文本/声学）都要
/// 用同一套判断，否则总有几条路漏掉（实测 MB 路径漏了 7 条翻唱错配）。
pub(crate) fn known_artist(conn: &Connection, track_id: i64) -> Option<String> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT g.artist FROM track t LEFT JOIN tag g ON g.track_id = t.id WHERE t.id = ?1",
            params![track_id],
            |r| r.get(0),
        )
        .unwrap_or(None);
    if let Some(a) = stored
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(a);
    }
    let root: Option<String> = conn
        .query_row(
            "SELECT r.path FROM track t JOIN library_root r ON r.library_id = t.library_id \
             WHERE t.id = ?1 LIMIT 1",
            params![track_id],
            |r| r.get(0),
        )
        .unwrap_or(None);
    root.as_deref()
        .and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|n| n.to_str())
        .and_then(mt_core::infer::artist_hint_from_root)
}

/// 新歌手值是不是「现有歌手的一部分」——即这次改动会让信息**变少**。
///
/// `陆云舟 许知夏` → `陆云舟`：合作者被抹掉，不该作为建议；
/// 反向（`陆云舟` → `陆云舟 许知夏`）是补全，允许。
pub(crate) fn loses_artist_info(current: &str, new: &str) -> bool {
    let cur = mt_core::search::normalized(current.trim());
    let nw = mt_core::search::normalized(new.trim());
    !cur.is_empty() && !nw.is_empty() && cur.len() > nw.len() && cur.contains(&nw)
}

/// 现有专辑名是否「不可用」，只有不可用才值得采用检索源的专辑。
///
/// 这条规矩是为了守住「专辑 = 这个文件所属的那张专辑」：
/// 现场/合辑/自建整理目录的名字本身就是权威，源给的录音室专辑盖上去会打乱分组
/// （实测 18 条专辑建议全是把演唱会目录改成了录音室专辑）。
/// 真正的杂项目录（其他单曲/未分类）和只是分片名的 CD1/Disc 2 才算「不可用」。
pub(crate) fn album_needs_source(current: Option<&str>) -> bool {
    let Some(a) = current.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let lower = a.to_lowercase();
    const CATCHALL: &[&str] = &[
        "其他",
        "未分类",
        "单曲",
        "杂项",
        "未命名",
        "unknown",
        "undefined",
    ];
    if CATCHALL.iter().any(|k| lower.contains(k)) {
        return true;
    }
    // 只是分片目录名：CD1 / Disc 2 / Disk3 / 第1碟
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    let head_alpha: usize = compact.chars().take_while(|c| c.is_alphabetic()).count();
    (compact.starts_with("cd") || compact.starts_with("disc") || compact.starts_with("disk"))
        && compact.chars().any(|c| c.is_ascii_digit())
        && head_alpha <= 5
        && compact.len() <= head_alpha + 3
}

pub(crate) fn same_artist(a: &str, b: &str) -> bool {
    if a.trim().is_empty() || b.trim().is_empty() {
        return true;
    }
    // 集合比较：feat./合作歌手不算矛盾；VA/群星单独处理（中性，不按单人比）。
    mt_core::artist_set_similarity(a, b) >= 0.7
}

/// 这份文件是不是「现场 / 合辑 / 演唱会」这类。
///
/// 这类文件的专辑是**这台演出/这张合辑**，而检索源给的是「这首歌的录音室专辑」。
/// 实测：434 首的库里 36 条专辑建议 36 条全错（《有点闲》《四季新作》写进了
/// 远航演唱会目录）——写进去会把专辑分组搞乱。
pub(crate) fn looks_live_or_compilation(rel_path: &str, title: &str) -> bool {
    const MARKERS: &[&str] = &[
        "live",
        "concert",
        "演唱会",
        "现场",
        "合辑",
        "精选",
        "巡回",
        "纪念",
    ];
    let hay = format!("{rel_path} {title}").to_lowercase();
    MARKERS.iter().any(|m| hay.contains(m))
}

pub(crate) fn is_script_only(from: Option<&str>, to: &str) -> bool {
    match from {
        Some(f) => {
            let a = mt_core::search::normalized(f.trim());
            let b = mt_core::search::normalized(to.trim());
            // 只有真正的简繁差异才算：`Echowave`→`ECHOWAVE` 只是大小写，
            // 标成 script_only 会让界面默认跳过它，等于丢了一次修正。
            !a.is_empty()
                && a == b
                && f.trim() != to.trim()
                && f.to_lowercase() != to.to_lowercase()
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with(title: &str, artist: &str) -> Connection {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1,'t','/m')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, rel_path, path_key, status, duration_sec)
             VALUES (1,1,'a.flac','k1','active',223)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tag (track_id, title, artist, album, year) VALUES (1,?1,?2,NULL,1992)",
            params![title, artist],
        )
        .unwrap();
        conn
    }

    fn cand(title: &str, artist: &str, album: Option<&str>, year: Option<i32>) -> Cand {
        Cand {
            title: title.into(),
            artists: vec![artist.into()],
            album: album.map(str::to_string),
            year,
            duration_sec: Some(223),
        }
    }

    /// #39：候选的时长/年份必须作为独立证据进入 meta，不能抄本地时长、丢掉年份。
    /// 表驱动覆盖有/无时长、有/无年份。
    ///
    /// F-68-1：原第二行 `(None, None, ..)` 没有差异提案 → `NoHit`，meta 断言不执行；
    /// `NoHit` 分支又只断言输入，等于自证。补一行「候选无时长、但年份与本地
    /// 1992 不同」的 `Hit` 用例，并显式断言每行的命中预期，缺失时长那行才真正
    /// 验证 `meta.duration_sec == 0` 而不是悄悄借走本地的 223。
    #[test]
    fn candidate_duration_and_year_are_carried_into_meta_table() {
        for (cand_duration, cand_year, want_duration, want_year, want_hit) in [
            (Some(215), Some(2008), 215, Some(2008), true),
            (None, None, 0, None, false),
            // 候选无时长（选队按 d_sim=0.5 仍会给约 0.925 分），但年份 2008
            // 与本地 1992 有差异 → 有提案 → Hit；此时 meta 的时长必须是 0。
            (None, Some(2008), 0, Some(2008), true),
        ] {
            let conn = db_with("麦浪", "陆云舟"); // 本地时长 223，本地年份 1992
            let f = maybe_with(&conn, 1, "qq", |_q, _n| {
                Ok(vec![Cand {
                    title: "麦浪".into(),
                    artists: vec!["陆云舟".into()],
                    album: None,
                    year: cand_year,
                    duration_sec: cand_duration,
                }])
            });
            assert_eq!(
                matches!(&f, Fallback::Hit(_)),
                want_hit,
                "候选时长={cand_duration:?} 年份={cand_year:?} 的命中预期不符：{f:?}"
            );
            match f {
                Fallback::Hit(hit) => {
                    assert_eq!(
                        hit.meta.duration_sec, want_duration,
                        "候选时长不能被本地 223 顶替"
                    );
                    assert_eq!(hit.meta.year, want_year, "候选年份应进入证据");
                }
                Fallback::NoHit => {
                    // 候选与本地标签无差异 → `props.is_empty()` → 无提案，
                    // 这一行不产出 meta；命中预期已在上方断言，避免自证。
                    assert!(!want_hit);
                }
                other => panic!("意外的兜底结果：{other:?}"),
            }
        }
    }

    #[test]
    fn collab_artist_is_not_killed_by_known_artist_containment() {
        // #63：文件名推断的歌手串用 `_`/空格写合作歌手（`AIKA_Moon Jelly`），
        // 而检索源把同一批歌手拆成多个 artists（`["AIKA","Moon Jelly"]`）。
        // 守卫必须比较候选的**完整**歌手集合，不能拿 first() 的原始串包含关系
        // 一票否决；但真的从多人变单人仍要挡住。
        struct Case {
            known: &'static str,
            cand: &'static [&'static str],
            expect_hit: bool,
            why: &'static str,
        }
        let cases = [
            Case {
                known: "AIKA_Moon Jelly",
                cand: &["AIKA", "Moon Jelly"],
                expect_hit: true,
                why: "合作歌手集合互补，不应误判为抹掉 Moon Jelly",
            },
            Case {
                known: "Adam Pearce_glasscat",
                cand: &["Adam Pearce", "glasscat"],
                expect_hit: true,
                why: "下划线写法的合作歌手，候选集合相等",
            },
            Case {
                known: "陆云舟 许知夏",
                cand: &["陆云舟"],
                expect_hit: false,
                why: "真的从多人变单人，仍要拒绝",
            },
            Case {
                known: "陆云舟",
                cand: &["小满"],
                expect_hit: false,
                why: "翻唱错配，仍要拒绝",
            },
        ];
        for c in cases {
            let conn = db_with("同一首歌", c.known);
            let artists: Vec<String> = c.cand.iter().map(|s| s.to_string()).collect();
            let f = maybe_with(&conn, 1, "qq", |_q, _n| {
                Ok(vec![Cand {
                    title: "同一首歌".into(),
                    artists: artists.clone(),
                    album: None,
                    year: None,
                    duration_sec: Some(223),
                }])
            });
            assert_eq!(
                matches!(f, Fallback::Hit(_)),
                c.expect_hit,
                "{}（known={} cand={:?}）实际 {f:?}",
                c.why,
                c.known,
                c.cand
            );
            if c.expect_hit {
                let Fallback::Hit(hit) = f else {
                    continue;
                };
                let artist = hit
                    .proposals
                    .iter()
                    .find(|p| p.field == "artist")
                    .map(|p| p.to.as_str());
                assert_eq!(
                    artist,
                    Some(c.cand.join(" & ").as_str()),
                    "合作歌手提案不能只写第一个歌手"
                );
            }
        }
    }

    /// F-66-3：现有 `陆云舟`/`小满` 反例在 `a_sim < 0.35` 处就被召回过滤，
    /// 削弱歌手守卫也不会让测试变红。这里把四个已知歌手中的一个替换掉：
    /// 集合相似度 0.6 足以通过召回，却仍不满足 `same_artist` 的 0.7 门槛。
    #[test]
    fn same_artist_guard_rejects_recall_surviving_artist_mismatch() {
        use std::fmt;
        use std::sync::{Arc, Mutex};
        use tracing::field::{Field, Visit};
        use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

        const TITLE: &str = "同一首歌";
        const KNOWN: &str = "陆云舟 & 许知夏 & 沈听澜 & 叶知秋";
        let candidate_artists = vec![
            "陆云舟".to_string(),
            "许知夏".to_string(),
            "沈听澜".to_string(),
            "极光乐队".to_string(),
        ];
        let cand_full = join_artists(&candidate_artists);
        let make_hits = || {
            vec![Cand {
                title: TITLE.to_string(),
                artists: candidate_artists.clone(),
                album: None,
                year: None,
                duration_sec: Some(223),
            }]
        };

        // 先证明反例活过了召回与分差过滤；否则 NoHit 可能来自更早的门槛。
        let hits = make_hits();
        let picked =
            mt_sources::textsearch::pick_best_with_margin(TITLE, Some(KNOWN), Some(223), &hits);
        assert!(
            picked.is_some(),
            "反例必须先通过召回/分差过滤，才能证明是歌手守卫拒绝：{picked:?}"
        );
        assert!(
            !same_artist(KNOWN, &cand_full) && !loses_artist_info(KNOWN, &cand_full),
            "反例应只命中 `!same_artist` 分支，而不是「抹掉合作歌手」分支"
        );

        #[derive(Default, Debug)]
        struct Fields {
            message: Option<String>,
            known: Option<String>,
            cand: Option<String>,
        }

        impl Fields {
            fn set(&mut self, field: &Field, value: String) {
                match field.name() {
                    "message" => self.message = Some(value),
                    "known" => self.known = Some(value),
                    "cand" => self.cand = Some(value),
                    _ => {}
                }
            }
        }

        impl Visit for Fields {
            fn record_str(&mut self, field: &Field, value: &str) {
                self.set(field, value.to_string());
            }
            fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
                self.set(field, format!("{value:?}"));
            }
        }

        struct Capture(Arc<Mutex<Vec<Fields>>>);
        impl<S: tracing::Subscriber> Layer<S> for Capture {
            fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
                if event.metadata().target() != "mt_server::fallback" {
                    return;
                }
                let mut fields = Fields::default();
                event.record(&mut fields);
                self.0
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(fields);
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let conn = db_with(TITLE, KNOWN);
        // tracing-core 的 callsite interest 缓存有竞态（macOS / Windows 并行用例实测偶发）：
        // 某个 callsite 若在**别的线程**上第一次命中，且进程里只有一个存活 Dispatch，
        // 兴趣会按那个线程的 dispatcher（无订阅者 / misc 的全局 fmt WARN）算成 Never——
        // 那个 callsite 之后在本线程就再也发不出事件（events 只剩第一条或为空）。
        // 重试几次即可收敛：第一次尝试会把用到的 callsite 全部注册掉；之后每次先进入
        // 本线程订阅者并 rebuild_interest_cache()，已注册 callsite 的兴趣稳定由本线程
        // 的捕获层判定，不会再被别的线程改写。
        for _ in 0..5 {
            events.lock().unwrap_or_else(|e| e.into_inner()).clear();
            let subscriber = tracing_subscriber::registry().with(Capture(events.clone()));
            let fallback = tracing::subscriber::with_default(subscriber, || {
                tracing::callsite::rebuild_interest_cache();
                maybe_with(&conn, 1, "qq", |_q, _n| Ok(make_hits()))
            });
            assert!(
                matches!(fallback, Fallback::NoHit),
                "召回已通过的错配候选必须被拒绝：{fallback:?}"
            );
            let got = events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|e| {
                    e.message
                        .as_deref()
                        .is_some_and(|m| m.contains("候选歌手与已知歌手不符"))
                });
            if got {
                break;
            }
        }

        let events = events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard_events: Vec<_> = events
            .iter()
            .filter(|e| {
                e.message
                    .as_deref()
                    .is_some_and(|m| m.contains("候选歌手与已知歌手不符"))
            })
            .collect();
        assert_eq!(
            guard_events.len(),
            1,
            "应恰好有一条歌手守卫拒绝日志：{events:?}"
        );
        let guard = guard_events[0];
        assert!(
            guard.known.as_deref().is_some_and(|v| v.contains("叶知秋")),
            "拒绝日志应记录完整已知歌手集合：{guard:?}"
        );
        assert!(
            guard
                .cand
                .as_deref()
                .is_some_and(|v| v.contains("极光乐队")),
            "拒绝日志应记录完整候选歌手集合：{guard:?}"
        );
    }

    /// F-59-3：源返回空名/重名时，提案值和 meta 表都不能带垃圾。
    #[test]
    fn join_artists_drops_blank_names_and_deduplicates() {
        assert_eq!(join_artists(&["陆云舟".into(), "".into()]), "陆云舟");
        assert_eq!(
            join_artists(&[" ".into(), "陆云舟".into(), "\t".into()]),
            "陆云舟"
        );
        assert_eq!(
            join_artists(&[
                "陆云舟".into(),
                "陆云舟".into(),
                "许知夏".into(),
                "陆云舟".into()
            ]),
            "陆云舟 & 许知夏",
            "去重保留首次出现顺序"
        );
        assert_eq!(join_artists(&[]), "");
    }

    /// F-59-3：两处 join 都必须走清洗后的歌手串——提案值与 meta 表同时验证。
    #[test]
    fn blank_and_duplicate_artist_names_cleaned_at_both_join_sites() {
        // 本地没有歌手，提案才会真正产出（有歌手且与清洗值相等时 push 会跳过）。
        let conn = db_with("麦浪", "");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| {
            Ok(vec![Cand {
                title: "麦浪".into(),
                artists: vec!["陆云舟".into(), "".into(), "  ".into(), "陆云舟".into()],
                album: None,
                year: None,
                duration_sec: Some(223),
            }])
        });
        let Fallback::Hit(hit) = f else {
            panic!("应命中：{f:?}");
        };
        let proposal = hit
            .proposals
            .iter()
            .find(|p| p.field == "artist")
            .map(|p| p.to.as_str());
        assert_eq!(proposal, Some("陆云舟"), "提案值不能含空白名/重名");
        assert_eq!(
            hit.meta.artist.as_deref(),
            Some("陆云舟"),
            "meta 表不能含空白名/重名"
        );
    }

    #[test]
    fn tries_artist_title_hypothesis_when_first_is_empty() {
        let conn = db_with("麦浪", "陆云舟");
        let mut calls = Vec::new();
        let f = maybe_with(&conn, 1, "qq", |q, _n| {
            calls.push(q.to_string());
            if q == "陆云舟 麦浪" {
                Ok(vec![cand("麦浪", "陆云舟", None, Some(2008))])
            } else {
                Ok(vec![])
            }
        });
        assert!(matches!(f, Fallback::Hit(_)), "第二个假设应命中：{calls:?}");
        assert_eq!(calls, vec!["麦浪 陆云舟", "陆云舟 麦浪"]);
    }

    #[test]
    fn search_error_after_empty_variant_is_reported() {
        let conn = db_with("麦浪", "陆云舟");
        let f = maybe_with(&conn, 1, "qq", |q, _n| {
            if q == "麦浪 陆云舟" {
                Ok(vec![])
            } else {
                Err("status code 5".into())
            }
        });
        assert!(
            matches!(f, Fallback::Failed(ref e) if e.contains("status code 5")),
            "源错误不能被当成无结果：{f:?}"
        );
    }

    #[test]
    fn produces_proposals_tagged_with_source() {
        let conn = db_with("麦浪", "陆云舟");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| {
            Ok(vec![cand("麦浪", "陆云舟", Some("幻月阁"), Some(2008))])
        });
        let Fallback::Hit(hit) = f else {
            panic!("应命中");
        };
        assert!(hit.score > 0.9);
        assert_eq!(
            hit.meta.source_trust,
            mt_sources::trust::source_trust("qq"),
            "QQ 候选打分可信度必须取共享信任表（0.55）"
        );
        assert!(hit.reason.contains("QQ"));
        let album = hit.proposals.iter().find(|p| p.field == "album").unwrap();
        assert_eq!(album.to, "幻月阁");
        assert_eq!(album.source, "qq");
        let year = hit.proposals.iter().find(|p| p.field == "year").unwrap();
        assert_eq!(year.to, "2008");
    }

    #[test]
    fn source_label_is_carried_for_netease() {
        let conn = db_with("麦浪", "陆云舟");
        let f = maybe_with(&conn, 1, "netease", |_q, _n| {
            Ok(vec![cand("麦浪", "陆云舟", Some("幻月阁"), None)])
        });
        let Fallback::Hit(hit) = f else {
            panic!("应命中");
        };
        assert!(hit.reason.contains("网易云"));
        assert_eq!(
            hit.meta.source_trust,
            mt_sources::trust::source_trust("netease"),
            "网易云候选打分可信度必须取共享信任表（0.6）"
        );
        assert!(hit.proposals.iter().all(|p| p.source == "netease"));
    }

    #[test]
    fn no_hit_when_candidate_unrelated() {
        let conn = db_with("麦浪", "陆云舟");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| {
            Ok(vec![cand("完全无关", "别人", None, None)])
        });
        assert!(matches!(&f, Fallback::NoHit), "实际 {f:?}");
    }

    #[test]
    fn search_error_is_reported() {
        let conn = db_with("麦浪", "陆云舟");
        let f = maybe_with(&conn, 1, "qq", |_q, _n| Err("网络错误: 超时".into()));
        assert!(
            matches!(&f, Fallback::Failed(e) if e.contains("超时")),
            "实际 {f:?}"
        );
    }

    #[test]
    fn case_only_difference_is_not_script_only() {
        assert!(!is_script_only(Some("Echowave"), "ECHOWAVE"));
        assert!(is_script_only(Some("念歸期"), "念归期"));
    }

    #[test]
    fn same_artist_tolerates_script_and_suffix() {
        assert!(same_artist("陆云舟", "陆云舟"));
        assert!(same_artist("陆云舟", "陸雲舟"), "简繁差异是同一个人");
        assert!(
            same_artist("陆云舟", "陆云舟 (Lu Yunzhou)"),
            "带英文后缀仍是同一人"
        );
        assert!(same_artist("ECHOWAVE", "Echowave"));
        assert!(same_artist("", "某某"), "空串无法判断时不拦");
    }

    #[test]
    fn same_artist_rejects_different_artist() {
        // 实测错配：陆云舟《风铃草》命中翻唱《阿豆-风铃草》（艺术家「小满」）
        assert!(!same_artist("陆云舟", "小满"));
        assert!(!same_artist("陆云舟", "K.O.Z."));
        assert!(!same_artist("陆云舟", "Tinselbox"));
    }

    #[test]
    fn live_or_compilation_is_detected_from_path_and_title() {
        assert!(looks_live_or_compilation(
            r"2016.05.10 - 远航世界巡回演唱会 2CD\CD1\05. 青瓷盏(Live).wma",
            "青瓷盏"
        ));
        assert!(looks_live_or_compilation(r"合辑\某某.wma", "某某"));
        assert!(looks_live_or_compilation(r"album\01. x.flac", "x (Live)"));
        assert!(
            !looks_live_or_compilation(r"晨雾岭\01. 长夜将明.flac", "长夜将明"),
            "正常录音室专辑不该被拦"
        );
    }

    #[test]
    fn loses_artist_info_detects_downgrade() {
        // 合作歌手列表被主歌手覆盖 = 信息变少，不该建议
        assert!(loses_artist_info("陆云舟 许知夏", "陸雲舟"));
        assert!(loses_artist_info("陆云舟 方知远", "陆云舟"));
        assert!(loses_artist_info("ECHOWAVE 程远山", "Echowave"));
        // 反向补全是允许的
        assert!(!loses_artist_info("陆云舟", "陆云舟 许知夏"));
        // 完全不同的名字不归这条管（由 same_artist 拦）
        assert!(!loses_artist_info("陆云舟", "蘇晚"));
        assert!(!loses_artist_info("", "陆云舟"));
    }

    #[test]
    fn album_needs_source_only_for_unusable_dirs() {
        // 目录就是权威：现场专辑、合辑、自建整理目录都不能被源覆盖
        assert!(!album_needs_source(Some("2015.08.18 - 远航 3CD")));
        assert!(!album_needs_source(Some("晨雾岭")));
        assert!(!album_needs_source(Some("有点闲")));
        // 杂项 / 只是分片名 → 源的专辑更有用
        assert!(album_needs_source(Some("陆云舟 - 其他单曲")));
        assert!(album_needs_source(Some("未分类")));
        assert!(album_needs_source(Some("CD1")));
        assert!(album_needs_source(Some("Disc 2")));
        assert!(album_needs_source(None));
        assert!(album_needs_source(Some("  ")));
    }

    /// #102：QQ / 网易云的运行时开关必须读统一判定（活的 preference），
    /// 不能只看进程缓存的默认值——否则界面写入 `qq.fallback=0` 后仍会出网。
    /// 用没有曲目行的空库：一旦门闩没生效，就会继续查库并返回 `NoTitle` 而不是 `Disabled`。
    #[test]
    fn closing_fallback_source_yields_disabled_without_request() {
        for (key, label) in [("qq.fallback", "qq"), ("netease.fallback", "netease")] {
            let conn = mt_db::open_migrated(":memory:").unwrap();
            crate::config::save(&conn, key, Some("0")).unwrap();
            assert_eq!(
                crate::config::source_enabled(&conn, label),
                Some(false),
                "统一判定必须读到界面刚写入的关闭值"
            );
            let got = if label == "qq" {
                maybe(&conn, 1)
            } else {
                maybe_netease(&conn, 1)
            };
            assert!(
                matches!(got, Fallback::Disabled),
                "{label} 关闭后不得继续走请求路径，实际={got:?}"
            );
        }
    }

    /// issue #14 AC1：QQ / 网易云兜底开关（统一判定里的 `qq` / `netease` 源 id）
    /// 显式关闭后，两个文本兜底源都必须**零请求**。
    ///
    /// 与既有的 `closing_fallback_source_yields_disabled_without_request` 分工：
    /// 那条用**空库**触发，`Disabled` 只证明「门闩在查库之前」；
    /// 这里用**有标题的曲目**触发，并加上「开关打开」的对照组：
    /// 关闭时 `maybe` / `maybe_netease` 立刻 `Fallback::Disabled`
    /// （在冷却检查、节奏控制、查库、构造客户端**之前**返回 ⇒ 一次请求都没有），
    /// 打开时同一个夹具会真的走到出网路径——出网被改道到「已关闭的回环端口」，
    /// 连接立刻被拒绝 → `Fallback::Failed`。这证明 `Disabled` 是**开关**造成的。
    #[test]
    fn qq_and_netease_switch_off_make_zero_requests() {
        // 整条用例都在「出网被改道到已关闭的回环端口」下跑：万一门闩被绕过，
        // 请求也只会撞上本机一个立刻拒绝连接的端口，不会真的打到 QQ / 网易云。
        // 守卫在循环外拿一次：`set_overrides` 是整张替换，Drop 时恢复原值。
        let _overrides = crate::tests::ProxyOverridesGuard::acquire();
        for (key, label) in [("qq.fallback", "qq"), ("netease.fallback", "netease")] {
            crate::tests::block_source_egress(label);
            let conn = mt_db::open_migrated(":memory:").unwrap();
            conn.execute(
                "INSERT INTO library (id, name, base_dir) VALUES (1, 'L', '/x')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1, 1, 'k', 'x.mp3')",
                [],
            )
            .unwrap();
            // 标题每次运行都不同：进程级 QQ / 网易云缓存按查询 URL 共享，
            // 固定标题会命中别的用例留下的缓存，让「开关打开时真的出网」这条对照失效。
            // 名字里也带上源名，两个源的探针 URL 不会互相命中。
            let title = format!(
                "srcoff-{label}-probe-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            );
            conn.execute(
                "INSERT INTO tag (track_id, title, artist) VALUES (1, ?1, '探针歌手')",
                params![title],
            )
            .unwrap();

            crate::config::save(&conn, key, Some("0")).unwrap();
            assert_eq!(
                crate::config::source_enabled(&conn, label),
                Some(false),
                "{label} 统一判定必须读到界面刚写入的关闭值"
            );
            let off = if label == "qq" {
                maybe(&conn, 1)
            } else {
                maybe_netease(&conn, 1)
            };
            assert!(
                matches!(off, Fallback::Disabled),
                "{label} 关闭后不得发起任何请求（门闩在构造客户端之前），实际={off:?}"
            );

            // 对照组：开关打开 → 同一夹具会真的出网（改道到已关闭的回环端口 → 连接被拒）。
            crate::config::save(&conn, key, Some("1")).unwrap();
            assert_eq!(
                crate::config::source_enabled(&conn, label),
                Some(true),
                "{label} 重新打开后统一判定必须立刻恢复"
            );
            let on = if label == "qq" {
                maybe(&conn, 1)
            } else {
                maybe_netease(&conn, 1)
            };
            assert!(
                !matches!(on, Fallback::Disabled),
                "对照组：{label} 开关打开后不得仍是 Disabled（否则上面的 Disabled 是真空断言）"
            );
            assert!(
                matches!(on, Fallback::Failed(_)),
                "对照组：{label} 开关打开后必须真的走到出网路径（离线桩 → 连接被拒 → Failed），实际={on:?}"
            );
        }
    }
}
