//! 匹配（/api/match）：用 MusicBrainz 真查候选，按标题/艺术家相似度打分。
//!
//! 说明：网络调用是阻塞的（mt-sources 用 ureq），handler 里放 spawn_blocking。

use rusqlite::{Connection, params};

use mt_core::score::{ScoreBreakdown, TrackMeta, Weights};
use mt_sources::fuse::{ConfidenceTier, Current as FuseCurrent, FusedProposal, confidence_tier};
use mt_sources::provider::SourceCandidate;
use mt_sources::{HttpGet, MusicBrainz, ReleaseQuery, UreqClient};

#[derive(Debug, Clone, serde::Serialize)]
pub struct MatchCand {
    pub source: String,
    pub release_id: String,
    pub title: String,
    pub artist: Option<String>,
    /// 专辑（只有指纹/MusicBrainz 那条链路拿得到，文本源没有）
    #[serde(default)]
    pub album: Option<String>,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    pub score: f64,
    /// 时长（文本源有；MusicBrainz 的 release 候选没有）
    #[serde(default)]
    pub duration_sec: Option<u32>,
    /// 曲序
    #[serde(default)]
    pub track_no: Option<u32>,
    /// 打分逐项构成：界面要能回答「为什么是它」（可解释性是硬要求）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown: Option<ScoreBreakdown>,
    /// #1031 第 3b-2 片：多源融合证据/置信度分档（+ 迭代 8 信任校准决策）。
    /// 只有经 `SourceRegistry` 多源派发得到的文本源候选会带；MB 主链路/指纹
    /// 候选可缺席（`None`），旧消费方无需改。
    /// `/api/match` 仍不拿它参与 `pick`/采纳判定；后台刮削的自动采纳另走
    /// `ProposeOutcome` 的 `fusion.calibrated_decision` 闸门（见 `routes/scrape.rs`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fusion: Option<CandidateFusion>,
}

/// 单个字段的多源融合证据（#1031 第 3b-2 片 + 迭代 8 信任校准）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusedFieldView {
    pub field: String,
    pub value: String,
    pub from: Option<String>,
    pub sources: Vec<String>,
    pub alternatives: Vec<FusionAlternative>,
    pub confidence: f32,
    pub tier: String,
    pub tier_label: String,
    /// 胜出源里最高的来源信任度（生产信任表；未知源/非有限 fail-closed 为 0）。
    #[serde(default)]
    pub winner_trust: Option<f32>,
    /// 反对源（`alternatives`）里最高的来源信任度；无备选为 `None`。
    #[serde(default)]
    pub dissent_trust: Option<f32>,
    /// 信任冲突：存在信任严格高于胜出源的反对源。
    #[serde(default)]
    pub trust_conflict: bool,
    /// 信任校准后的单条决策：`auto` | `review` | `none`（共享口径见 `mt_sources::trust`）。
    #[serde(default)]
    pub calibrated_decision: String,
}

/// 冲突备选（另一源给出的不同值）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FusionAlternative {
    pub source: String,
    pub value: String,
}

/// 候选级融合视图：该候选命中的字段融合证据 + 最高置信度档位 + 校准决策。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CandidateFusion {
    pub confidence: f32,
    pub tier: String,
    pub tier_label: String,
    /// 该候选的信任校准决策（各字段保守聚合；有冲突字段时最多 review）。
    #[serde(default)]
    pub calibrated_decision: String,
    pub fields: Vec<FusedFieldView>,
}

const MB_BASE: &str = "https://musicbrainz.org";

/// 采纳判定：**第一名领先第二名不够多就不认**。
///
/// 出处：Picard 的 `find_best_match_with_margin`、beets 的 `rec_gap_thresh`。
/// 它们的共同结论是：相似度阈值只能挡住「明显不像」，挡不住「两个都很像」——
/// 同名不同歌手、Live 与录音室版、同专辑的不同版次都是这种情况。
/// 那时猜第一名就是在赌，正确做法是标成「不确定」交给人工。
///
/// 实现放在 `mt_core::recognize`（纯函数），这里只是服务侧的薄封装。
pub use mt_core::recognize::MIN_MARGIN;
pub use mt_core::recognize::MIN_SCORE;

/// 采纳判定结果。
pub use mt_core::recognize::Pick;

/// 从已排好序（分数降序）的候选里挑一个。
pub fn pick(sorted: &[MatchCand]) -> Pick {
    let scores: Vec<f32> = sorted.iter().map(|c| c.score as f32).collect();
    mt_core::recognize::pick_by_margin(&scores, MIN_SCORE, MIN_MARGIN)
}

/// 复核队列的风险分：越大越该先看。
///
/// 复核队列原来按 `score DESC` 排——**置信度高的排最前面**，也就是最安全的排最前，
/// 用户要先淌过几千条「补个空字段」才碰到真正有风险的条目。改成按风险排：
///
/// | 因素 | 风险 |
/// |---|---|
/// | 置信度低 | 高（1 − score） |
/// | 覆盖已有非空值 | 显著更高（写错就抹掉原本正确的信息） |
/// | 改的是关键字段（artist / album > title > 其余） | 更高（写错 artist 抹掉歌手，写错 year 危害小得多） |
/// | 来源是文本源（网易云/QQ） | 更高（没有指纹背书） |
/// | 已在待确认里标记过「不确定」 | 更高 |
///
/// 分数落在 0..1，便于排序与展示优先级。
pub fn review_risk(score: Option<f64>, proposals: &[serde_json::Value], ambiguous: bool) -> f64 {
    let base = 1.0 - score.unwrap_or(0.0).clamp(0.0, 1.0);
    let mut risk = base * 0.6;
    risk += field_criticality(proposals);
    let overwrites = proposals.iter().any(|p| {
        p.get("from")
            .and_then(|f| f.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    });
    if overwrites {
        risk += 0.25;
    }
    let from_text_source = proposals.iter().any(|p| {
        matches!(
            p.get("source").and_then(|s| s.as_str()),
            Some("netease") | Some("qq")
        )
    });
    if from_text_source {
        risk += 0.1;
    }
    if ambiguous {
        risk += 0.15;
    }
    risk.clamp(0.0, 1.0)
}

/// 字段关键度：写错这个字段会抹掉多重要的信息（#1 §9：artist/album 高于 year）。
///
/// 之前风险分只看「覆盖已有值」而不看「改的是哪个字段」：同一个 `score` 下，
/// 改 artist（写错就抹掉歌手）与改 year（写错危害小得多）拿到的风险分分毫不差，
/// 队列按风险排序时分不出轻重。
///
/// 取提案里的**最高档**、不叠加 —— 一条建议带好几个字段，不该因此把风险刷满。
/// 缺 `field`（旧 payload）按最低档，与 `ambiguous` 缺键按 `false` 同一口径：
/// 没有证据不等于高风险，但也不比「改 year」更安全。
fn field_criticality(proposals: &[serde_json::Value]) -> f64 {
    proposals
        .iter()
        .filter_map(|p| p.get("field").and_then(|f| f.as_str()))
        .map(|f| match f {
            // 写错就抹掉人声 / 合辑归属
            "artist" | "album" | "album_artist" => 0.06,
            "title" => 0.04,
            _ => 0.02,
        })
        .fold(0.02, f64::max)
}

/// 从曲目标签里取查询条件（album 优先，退回 title；artist 同取）。
pub fn query_for(conn: &Connection, track_id: i64) -> Result<ReleaseQuery, String> {
    let (title, album, artist): (Option<String>, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT title, album, artist FROM tag WHERE track_id=?1",
            params![track_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| "曲目没有标签，无法匹配".to_string())?;
    let q = album.or(title).filter(|s| !s.trim().is_empty());
    match q {
        Some(t) => Ok(ReleaseQuery { title: t, artist }),
        None => Err("缺少专辑/标题，无法匹配".into()),
    }
}

/// 候选去重用的归一化键：与识别链路的归一化**同一份**。
///
/// 之前这里自己写了一份（只保留字母数字、不做简繁），于是同一个候选
/// 在繁体/简体两种写法下会被当成两条不同的歌，重复出现在列表里。
fn norm(s: &str) -> String {
    mt_core::search::normalized(s)
}

/// 文档 §7.3 的七维权重（标题/艺术家/专辑/时长/曲序/源信任/年份）。
///
/// 以前服务侧另写了一套只有「标题 0.6 + 艺术家 0.35」的简化打分，
/// 文档写的公式、代码的实际行为、`matcher` 自己的实现三处对不上；
/// 现在统一到 mt-core 的那一份（专辑级对齐与候选评分共用同一套）。
fn weights() -> Weights {
    Weights::default()
}

/// 发行级打分：本地只有「专辑名 + 艺术家」，候选是 MusicBrainz 的 release。
///
/// 候选的专辑维度留空 → 该维度按「未知」记 0.5（中性），不奖不罚。
pub fn score_detail(
    title: &str,
    artist: Option<&str>,
    cand_year: Option<i32>,
    q: &ReleaseQuery,
) -> (f64, ScoreBreakdown) {
    let local = TrackMeta {
        title: Some(q.title.clone()),
        artist: q.artist.clone(),
        album: None,
        duration_sec: 0,
        track_no: None,
        year: None,
        source_trust: 1.0,
        album_artist: None,
        disc_no: None,
    };
    let cand = TrackMeta {
        title: Some(title.to_string()),
        artist: artist.map(|s| s.to_string()),
        album: None,
        duration_sec: 0,
        track_no: None,
        year: cand_year,
        // 来源可信度统一取共享信任表 `mt_sources::trust`（MusicBrainz = 0.9）
        source_trust: mt_sources::trust::source_trust("musicbrainz"),
        album_artist: None,
        disc_no: None,
    };
    let (total, breakdown) = mt_core::recognize::score_pair(&local, &cand, &weights());
    (total as f64, breakdown)
}

#[cfg(test)]
pub fn score(title: &str, artist: Option<&str>, q: &ReleaseQuery) -> f64 {
    score_detail(title, artist, None, q).0
}

/// 曲目级打分：本地有完整标签（标题/艺术家/专辑/时长/曲序/年份），
/// 候选来自文本源（网易云 / QQ），时长与专辑这时是真信号。
///
/// 生产路径统一走 `rank_by_engine`；保留给测试断言单对打分边界。
#[cfg(test)]
pub fn score_track(local: &TrackMeta, cand: &TrackMeta) -> (f64, ScoreBreakdown) {
    let (total, breakdown) = mt_core::recognize::score_pair(local, cand, &weights());
    (total as f64, breakdown)
}

/// 从库里取本地曲目的元数据（打分的「本地」一侧）。
pub fn local_meta(conn: &Connection, track_id: i64) -> TrackMeta {
    let (title, artist, album, year, track_no, duration, disc_no, album_artist) = conn
        .query_row(
            "SELECT g.title, g.artist, g.album, g.year, g.track_no, t.duration_sec, g.disc_no, g.album_artist
             FROM track t LEFT JOIN tag g ON g.track_id = t.id
             WHERE t.id = ?1",
            params![track_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i32>>(3)?,
                    r.get::<_, Option<u32>>(4)?,
                    r.get::<_, Option<u32>>(5)?,
                    r.get::<_, Option<u32>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            },
        )
        .unwrap_or((None, None, None, None, None, None, None, None));
    TrackMeta {
        title,
        artist,
        album,
        duration_sec: duration.unwrap_or(0),
        track_no,
        year,
        source_trust: 1.0,
        album_artist,
        disc_no,
    }
}

/// 发行级的「本地」一侧：只有专辑名/标题 + 艺术家。
///
/// 候选的专辑/时长/曲序留空 → 这些维度按「未知」记 0.5（中性），不奖不罚。
fn release_local(q: &ReleaseQuery) -> TrackMeta {
    TrackMeta {
        title: Some(q.title.clone()),
        artist: q.artist.clone(),
        album: None,
        duration_sec: 0,
        track_no: None,
        year: None,
        source_trust: 1.0,
        album_artist: None,
        disc_no: None,
    }
}

/// 用识别引擎排序候选：**唯一的排序入口**。
///
/// `metas` 与 `cands` 一一对应；返回时按引擎给出的分数降序，
/// 并把 breakdown 一起带上（界面「为什么是它」用）。
fn rank_by_engine(
    local: &TrackMeta,
    cands: Vec<MatchCand>,
    metas: Vec<TrackMeta>,
) -> Vec<MatchCand> {
    let rec = mt_core::recognize::recognize(local, &metas, &weights(), MIN_SCORE, MIN_MARGIN);
    rec.ranked
        .iter()
        .filter_map(|s| {
            let mut c = cands.get(s.index)?.clone();
            c.score = s.score as f64;
            c.breakdown = Some(s.breakdown.clone());
            Some(c)
        })
        .collect()
}

/// release 搜索的 MusicBrainz 客户端工厂：按 `musicbrainz` 源解析代理。
/// 回归测试直接断言它解析到该源代理，防止调用点接回 `default()`（直连）。
fn mb_client() -> UreqClient {
    UreqClient::for_source("musicbrainz")
}

/// 生产 release 搜索客户端：必须走共享限流/缓存（`with_client` 只用于测试隔离）。
fn production_mb() -> MusicBrainz {
    MusicBrainz::with_client_shared(
        Box::new(mb_client()) as Box<dyn HttpGet>,
        MB_BASE.into(),
        mt_sources::musicbrainz::MB_USER_AGENT.into(),
    )
}

pub fn search(conn: &Connection, q: &ReleaseQuery) -> Result<Vec<MatchCand>, String> {
    // MB 客户端在闭包里惰性构造：门闩挡下时连客户端都不建（#102 AC1）。
    search_gated_with(conn, q, |query| {
        production_mb()
            .search_release(query)
            .map_err(|e| e.to_string())
    })
}

/// 带 **MB 整源门闩** 的发行搜索（#102 AC1）：生产 `/api/match` 只走这一条入口。
///
/// 用户在 `/api/sources` 关掉 MusicBrainz 后，这里在构造任何 MB 客户端之前就返回，
/// 因此不会被调用点顺序/超时逻辑绕过。
///
/// 关闭时返回 `Ok(vec![])`（= 本源这次没给候选）而不是 `Err`：这正是
/// `albumsource::lookup_with` 的「源关闭 → 跳过」口径 —— 调用方照既有降级路径
/// 转文本源/指纹，不会变成 500；也**不能**用 `Err`，否则 `api_match` 会把这条
/// 错误当成「MB 连不上」并 `mark_busy(120)`，等于用户关掉一个源却让整个进程
/// 把 MB 熔断两分钟（重新开启后还会继续静默跳过）。
///
/// 搜索器可注入：测试用计数 fake 观察「关闭后零请求」，与本仓既有
/// `albumsource::lookup_with` / `textsource::maybe_fallback_with` 同一手法。
pub fn search_gated_with<F>(
    conn: &Connection,
    q: &ReleaseQuery,
    search: F,
) -> Result<Vec<MatchCand>, String>
where
    F: FnMut(&ReleaseQuery) -> Result<Vec<mt_sources::Candidate>, String>,
{
    if !crate::config::mb_source_enabled(conn) {
        tracing::debug!("matcher: MusicBrainz 已关闭，跳过发行搜索");
        return Ok(Vec::new());
    }
    search_with(q, search)
}

/// 可注入搜索器的排序包装（不在此处展开 query 假设；那是 search_multi 的职责）。
pub fn search_with<F>(q: &ReleaseQuery, mut search: F) -> Result<Vec<MatchCand>, String>
where
    F: FnMut(&ReleaseQuery) -> Result<Vec<mt_sources::Candidate>, String>,
{
    let hits = search(q)?;
    let metas: Vec<TrackMeta> = hits
        .iter()
        .map(|c| TrackMeta {
            title: Some(c.title.clone()),
            artist: c.artist.clone(),
            album: None,
            duration_sec: 0,
            track_no: None,
            year: c.year,
            // 来源可信度统一取共享信任表 `mt_sources::trust`（MusicBrainz = 0.9）
            source_trust: mt_sources::trust::source_trust("musicbrainz"),
            album_artist: None,
            disc_no: None,
        })
        .collect();
    let out: Vec<MatchCand> = hits
        .into_iter()
        .map(|c| MatchCand {
            source: c.source.unwrap_or_else(|| "musicbrainz".into()),
            score: 0.0,
            release_id: c.release_id,
            title: c.title,
            artist: c.artist,
            album: None,
            year: c.year,
            track_count: c.track_count,
            duration_sec: None,
            track_no: None,
            breakdown: None,
            fusion: None,
        })
        .collect();
    Ok(rank_by_engine(&release_local(q), out, metas))
}

/// 曲目的相对路径（用来从文件名生成查询假设）。取不到就返回空串。
pub fn rel_path_of(conn: &Connection, track_id: i64) -> String {
    conn.query_row(
        "SELECT rel_path FROM track WHERE id=?1",
        params![track_id],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_default()
}

/// 曲目标题与艺术家（文本源兜底用）。
pub fn tag_of(conn: &Connection, track_id: i64) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT title, artist FROM tag WHERE track_id=?1",
        params![track_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((None, None))
}

/// 指纹候选：**按声音认歌**，是整条链路里最准的一层。
///
/// `score` 是 **AcoustID 置信度**（0..1），不是识别 seam 的七维归一化分：
/// `routes/misc.rs api_match` 的 `score >= 0.9` 快路径就是按这个口径标定的。
/// 若拿 `score_pair` 覆盖它，本地标签稀疏（约 86% 未打标）时分母只剩恒已知的
/// `source_trust`，分数会恒等于 1.0，低置信指纹被当成确定匹配、跳过其他数据源。
/// 同理不挂 `breakdown`：七维贡献加总不等于 AcoustID 置信度，界面会对不上分。
///
/// 实测（真实曲目、已配 AcoustID key）：两首分别拿到 0.98 / 0.99 分，
/// 而且文件名怎么写都不影响——「一千个开心的借口-陈景明-岁月留痕.mp3」
/// 这种整串文件名，文本搜索一条都查不到，指纹直接认出「一千個開心的藉口 / 陳景明」。
///
/// 有 `recording_id` 时再用 MusicBrainz 补专辑/年份（AcoustID 只给标题和艺术家，
/// 且常是繁体）。MB 不可达就退回 AcoustID 自己给的那两个字段。
pub fn fingerprint_cand(conn: &Connection, track_id: i64) -> Option<MatchCand> {
    let hit = crate::acoustid::lookup(conn, track_id, false).ok()?;
    if hit.score < 0.5 {
        return None;
    }
    let mut title = hit.title.clone().unwrap_or_default();
    let mut artist = hit.artist.clone();
    let mut album = hit.album.clone();
    let mut year = hit.year;

    // AcoustID 已经给了专辑就不查 MusicBrainz（MB 1 请求/秒，一次几秒）。
    // 它没给时才回退查一次，补专辑/年份。
    if album.is_none()
        && let Some(rid) = hit.recording_id.as_deref()
        && let Ok(mb) = crate::musicbrainz::recording(conn, rid)
    {
        if let Some(t) = mb.title.clone().filter(|t| !t.trim().is_empty()) {
            title = t;
        }
        artist = mb.artist.clone().or(artist);
        album = mb.album.clone();
        year = mb.year;
    }
    if title.trim().is_empty() {
        return None;
    }

    let release_id = hit.recording_id.clone().unwrap_or_default();
    Some(MatchCand {
        source: "acoustid".into(),
        release_id,
        title,
        artist,
        album,
        year,
        track_count: None,
        // 保留 AcoustID 置信度；快路径与展示都按这个口径，不能被文本相似度归一化覆盖。
        score: hit.score,
        duration_sec: None,
        track_no: None,
        breakdown: None,
        fusion: None,
    })
}

/// 文本源兜底候选：MusicBrainz 连不上或没结果时，用**免 key** 的中文源。
///
/// 为什么重要：MusicBrainz 对中文流行覆盖极差（本库实测只匹配到 0.4%），
/// 而且它本身会整站 503/不可达。网易云搜索实测 146ms 就能精确命中
/// （「山河 / 季宁 / 山河」），QQ 音乐接口目前返回 500，所以两者都试、谁通用谁。
///
/// 返回的候选 `source` 标 `netease` / `qq`，界面据此显示来源；
/// `release_id` 放站内 id（没有就是空串），不会和 MusicBrainz 的 release 混淆。
/// 没有本地完整标签时的入口（只有标题/艺术家）。
#[allow(dead_code)]
pub fn search_text(title: &str, artist: Option<&str>) -> Vec<MatchCand> {
    let local = TrackMeta {
        title: Some(title.to_string()),
        artist: artist.map(|s| s.to_string()),
        ..Default::default()
    };
    search_text_against(None, &local, title, artist)
}

/// #102：手动匹配的文本源开关判定（QQ / 网易云）。
/// 没有数据库连接时无法确认用户是否开过开关；此时必须按「关闭」处理（fail-closed），
/// 否则 DB 打不开就会静默绕过开关出网，违背 #102「关闭后零请求」的验收语义。
fn text_source_on(conn: Option<&rusqlite::Connection>, id: &str) -> bool {
    match conn {
        Some(c) => crate::config::source_enabled(c, id).unwrap_or(false),
        None => {
            tracing::warn!(source = id, "配置库不可用，文本源按关闭处理（fail-closed）");
            false
        }
    }
}

/// 文本源兜底候选：用**本地曲目的完整标签**打分（时长、专辑这时是真信号）。
pub fn search_text_against(
    conn: Option<&rusqlite::Connection>,
    local: &TrackMeta,
    title: &str,
    artist: Option<&str>,
) -> Vec<MatchCand> {
    let title = title.trim();
    if title.is_empty() {
        return Vec::new();
    }
    let mut term = title.to_string();
    if let Some(a) = artist.filter(|a| !a.trim().is_empty()) {
        term.push(' ');
        term.push_str(a.trim());
    }

    let mut out: Vec<MatchCand> = Vec::new();
    let mut metas: Vec<TrackMeta> = Vec::new();

    // 两个文本源的返回结构不同，但进入识别 seam 前的形状完全一致：
    // 先归一成 (TrackMeta, MatchCand) 对，再交给 rank_by_engine 排序。
    let push_hit = |source: &str,
                    release_id: String,
                    title: String,
                    artist: String,
                    album: Option<String>,
                    duration_sec: Option<u32>,
                    cands: &mut Vec<MatchCand>,
                    metas: &mut Vec<TrackMeta>| {
        metas.push(TrackMeta {
            title: Some(title.clone()),
            artist: Some(artist.clone()),
            album: album.clone(),
            duration_sec: duration_sec.unwrap_or(0),
            track_no: None,
            year: None,
            // 来源可信度统一取共享信任表：netease 0.6 / qq 0.55（低于指纹与发行库）
            source_trust: mt_sources::trust::source_trust(source),
            album_artist: None,
            disc_no: None,
        });
        cands.push(MatchCand {
            source: source.into(),
            release_id,
            title,
            artist: Some(artist),
            album,
            year: None,
            track_count: None,
            score: 0.0,
            duration_sec,
            track_no: None,
            breakdown: None,
            fusion: None,
        });
    };

    // #102：手动匹配也必须遵守统一数据源开关——关闭后不发请求。
    // 与刮削路径共用同一套节奏/熔断：手动点「匹配」也是打同一个源。
    // 被限流时宁可少给候选，也不能把「源不可用」当成「没有这个人」。
    let source_on = |id: &str| text_source_on(conn, id);
    let netease_ok =
        source_on("netease") && crate::qqsource::rate_guard::cooling_secs("netease").is_none();
    if netease_ok {
        crate::qqsource::rate_guard::pace("netease");
        if let Ok(hits) = mt_sources::NetEase::default().search_tracks(&term, 8) {
            for h in hits {
                push_hit(
                    "netease",
                    h.song_id.unwrap_or_default(),
                    h.title,
                    h.artists.join(" & "),
                    h.album,
                    h.duration_sec,
                    &mut out,
                    &mut metas,
                );
            }
        }
    }
    let mut out = rank_by_engine(local, out, std::mem::take(&mut metas));

    // 网易云已经给出像样答案就不必再等 QQ：QQ 的搜索接口目前返回 500，
    // 每次都要走完重试才放弃，白白拖几秒。
    let netease_good = out.first().map(|c| c.score).unwrap_or(0.0) >= 0.6;
    if !netease_good
        && source_on("qq")
        && let Ok(hits) = mt_sources::QQMusic::default().search_tracks(&term, 8)
    {
        let mut qq_out: Vec<MatchCand> = Vec::new();
        let mut qq_metas: Vec<TrackMeta> = Vec::new();
        for h in hits {
            push_hit(
                "qq",
                String::new(),
                h.title,
                h.artists.join(" & "),
                h.album,
                h.duration_sec,
                &mut qq_out,
                &mut qq_metas,
            );
        }
        out.extend(rank_by_engine(local, qq_out, qq_metas));
    }

    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    // 同一首歌会被不同站内 id 重复返回（伴奏/翻唱除外，标题不同自然留得下）
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| {
        let key = format!(
            "{}|{}",
            norm(&c.title),
            norm(c.artist.as_deref().unwrap_or_default())
        );
        seen.insert(key)
    });
    out.truncate(12);
    out
}

/// `/api/match` 兜底分支经 `SourceRegistry` 派发的源：文本源（网易云/QQ）+
/// 本地侧车文件源（注册 id `nfo`，候选 `source_id` 为 `nfo` / `mt.json`）。
/// MB 主链路在 `api_match` 已单独查，不重复。
const MATCH_REGISTRY_SOURCES: &[&str] = &["netease", "qq", "nfo"];

/// 候选的 `source_id` 是否属于 `/api/match` 兜底分支的源。
fn is_registry_match_source(source_id: &str) -> bool {
    matches!(source_id, "netease" | "qq" | "nfo" | "mt.json")
}

/// #1031 第 3b-2b 片（迭代 9 扩展本地侧车）：候选统一走 `SourceRegistry` 派发。
///
/// 与 `search_text_against` 的区别：不手写网易云/QQ，而是经 `source_registry` 派发
/// enabled 且未熔断的源：文本源（网易云/QQ）+ 本地侧车文件源（`nfo`）。本地文件源
/// 需要曲目路径上下文——这里用 `track_id` 从库里的曲目位置构造
/// `SourceContext` 注入派发（文本源忽略它）。候选映射成 `MatchCand` 后由
/// `rank_by_engine` 按本地元数据评分。`search_text_against` 保留（既有调用方仍用），
/// 此函数供 `/api/match` 兜底分支使用。
///
/// 第 3b-2 片：候选还会得到 `fusion`（多源融合置信度 + 档位 + 可解释字段），
/// 仅作展示；排序/采纳判定仍走 `rank_by_engine` + 安全阈值（0.85 / `MIN_MARGIN`）。
pub fn registry_text_candidates(
    conn: &Connection,
    track_id: i64,
    local: &TrackMeta,
    title: &str,
    artist: Option<&str>,
) -> Vec<MatchCand> {
    let ctx = crate::source_registry::context_for_track(conn, track_id);
    registry_text_candidates_with(local, title, artist, |q| {
        crate::source_registry::search_all_with_context(
            conn,
            q,
            MATCH_REGISTRY_SOURCES,
            ctx.as_ref(),
        )
    })
}

/// 可注入搜索器的 `registry_text_candidates`（测试用受控候选，不触网）。
pub(crate) fn registry_text_candidates_with<F>(
    local: &TrackMeta,
    title: &str,
    artist: Option<&str>,
    search: F,
) -> Vec<MatchCand>
where
    F: FnOnce(
        &mt_sources::SearchQuery,
    ) -> Vec<(
        String,
        Result<Vec<SourceCandidate>, mt_sources::SourceError>,
    )>,
{
    let title = title.trim();
    if title.is_empty() {
        return Vec::new();
    }
    let q = mt_sources::SearchQuery {
        title: title.to_string(),
        artist: artist
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty()),
        album: local.album.clone(),
        year: local.year,
        duration_ms: if local.duration_sec > 0 {
            Some(local.duration_sec as u64 * 1000)
        } else {
            None
        },
        isrc: None,
    };
    let outcomes = search(&q);

    let mut cands: Vec<MatchCand> = Vec::new();
    let mut metas: Vec<TrackMeta> = Vec::new();
    for (_id, result) in outcomes {
        let Ok(hits) = result else { continue };
        for c in hits {
            // 只取文本源（网易云/QQ）与本地侧车文件源（nfo/mt.json）；
            // MB 候选在 `api_match` 主链路，不重复。
            if !is_registry_match_source(&c.source_id) {
                continue;
            }
            // album.nfo 没有曲目标题：此时标题维度按未知处理（meta.title = None），
            // 候选行用本地现值标题占位，避免空标题行。
            let meta_title = c.title.clone().filter(|t| !t.trim().is_empty());
            let display_title = meta_title
                .clone()
                .or_else(|| local.title.clone())
                .unwrap_or_default();
            if display_title.trim().is_empty() {
                continue;
            }
            let track_no = c
                .raw
                .get("track_no")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok());
            // 来源可信度统一取共享信任表 `mt_sources::trust`：
            // netease 0.6 / qq 0.55 / nfo 0.95 / mt.json 1.0（未知源 0.0 fail-closed）。
            let source_trust = mt_sources::trust::source_trust(&c.source_id);
            metas.push(TrackMeta {
                title: meta_title,
                artist: c.artist.clone(),
                album: c.album.clone(),
                duration_sec: c.duration_sec.unwrap_or(0),
                track_no,
                year: c.year,
                source_trust,
                album_artist: None,
                disc_no: None,
            });
            cands.push(MatchCand {
                source: c.source_id,
                release_id: c.external_id,
                title: display_title,
                artist: c.artist,
                album: c.album,
                year: c.year,
                track_count: c.track_count,
                score: 0.0,
                duration_sec: c.duration_sec,
                track_no,
                breakdown: None,
                fusion: None,
            });
        }
    }

    let mut out = rank_by_engine(local, cands, metas);
    out.sort_by(|a, b| b.score.total_cmp(&a.score));

    // 多源融合的投票单位是「源」而不是「命中」：每个源取排序最高的候选作为
    // 该源的代表投票，避免同源多条命中互相稀释/重复计票（fuse_candidates 按
    // source_id 去重计票，但会把同源其它候选的不同值也当成别的值组）。
    let mut seen_sources = std::collections::HashSet::new();
    let reps: Vec<MatchCand> = out
        .iter()
        .filter(|c| seen_sources.insert(c.source.clone()))
        .cloned()
        .collect();
    let fused = fuse_match_candidates(&reps, &FuseCurrent::default());

    let mut seen = std::collections::HashSet::new();
    out.retain(|c| {
        let key = format!(
            "{}|{}",
            norm(&c.title),
            norm(c.artist.as_deref().unwrap_or_default())
        );
        seen.insert(key)
    });
    out.truncate(12);
    for c in &mut out {
        c.fusion = Some(candidate_fusion_for(c, &fused));
    }
    out
}

/// 当前本地标签 → 融合同的 `Current`（只取融合关心的四个字段）。
pub fn current_from_meta(local: &TrackMeta) -> FuseCurrent {
    FuseCurrent {
        title: local.title.clone(),
        artist: local.artist.clone(),
        album: local.album.clone(),
        year: local.year,
    }
}

/// 对 `MatchCand` 列表跑多源融合（#1031 第 3b-2 片）。
///
/// 纯展示用途：输出逐字段 `FusedProposal`（含 confidence / sources / alternatives），
/// 不改候选分数、不参与 `pick`/采纳判定。
pub fn fuse_match_candidates(cands: &[MatchCand], current: &FuseCurrent) -> Vec<FusedProposal> {
    let source_cands: Vec<SourceCandidate> = cands
        .iter()
        .map(|c| SourceCandidate {
            source_id: c.source.clone(),
            external_id: c.release_id.clone(),
            title: Some(c.title.clone()).filter(|t| !t.trim().is_empty()),
            artist: c.artist.clone(),
            album: c.album.clone(),
            year: c.year,
            track_count: c.track_count,
            duration_sec: c.duration_sec,
            isrc: None,
            cover_urls: Vec::new(),
            score_hint: 0.0,
            raw: serde_json::Value::Null,
        })
        .collect();
    fuse_source_candidates(&source_cands, current)
}

/// 对统一候选跑多源融合（供 `/api/match` 与后台刮削共用）。
pub fn fuse_source_candidates(
    cands: &[SourceCandidate],
    current: &FuseCurrent,
) -> Vec<FusedProposal> {
    mt_sources::fuse::fuse_candidates(cands, current)
}

/// `FusedProposal` → 可序列化字段视图（含档位字符串、中文标签与信任校准证据）。
pub fn fused_field_views(fields: &[FusedProposal]) -> Vec<FusedFieldView> {
    fields
        .iter()
        .map(|p| {
            let tier = confidence_tier(p.confidence);
            let cal = mt_sources::trust::calibrate_proposal(p);
            FusedFieldView {
                field: p.field.clone(),
                value: p.value.clone(),
                from: p.from.clone(),
                sources: p.sources.clone(),
                alternatives: p
                    .alternatives
                    .iter()
                    .map(|(source, value)| FusionAlternative {
                        source: source.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                confidence: p.confidence,
                tier: tier.as_str().to_string(),
                tier_label: tier.label_zh().to_string(),
                winner_trust: cal.winner_trust,
                dissent_trust: cal.dissent_trust,
                trust_conflict: cal.trust_conflict,
                calibrated_decision: cal.decision.to_string(),
            }
        })
        .collect()
}

/// 融合字段的最高置信度 → 总体档位；空字段按未匹配处理。
pub fn overall_fusion_tier(fields: &[FusedFieldView]) -> ConfidenceTier {
    fields
        .iter()
        .map(|f| f.confidence)
        .fold(None, |acc: Option<f32>, c| {
            Some(acc.map_or(c, |a| a.max(c)))
        })
        .map(confidence_tier)
        .unwrap_or(ConfidenceTier::Unmatched)
}

/// 融合字段视图 → 保守聚合后的信任校准决策（任一 review → review；全 auto → auto；
/// 空 → none）。与评估侧 `conservative_item_decision` 同一份共享实现。
pub fn overall_calibrated_decision(fields: &[FusedFieldView]) -> &'static str {
    let decisions: Vec<&str> = fields
        .iter()
        .map(|f| f.calibrated_decision.as_str())
        .collect();
    mt_sources::trust::conservative_item_decision(&decisions)
}

/// 用合并后的 `sources`/`alternatives`/`confidence` 重新计算信任校准证据。
fn recalibrate_view(view: &mut FusedFieldView) {
    let alt_sources: Vec<String> = view.alternatives.iter().map(|a| a.source.clone()).collect();
    let cal = mt_sources::trust::calibrate_sources_with(
        view.confidence,
        &view.sources,
        &alt_sources,
        mt_sources::trust::source_trust,
    );
    view.winner_trust = cal.winner_trust;
    view.dissent_trust = cal.dissent_trust;
    view.trust_conflict = cal.trust_conflict;
    view.calibrated_decision = cal.decision.to_string();
}

/// 汇总候选上的融合字段（同字段同值合并来源/备选，置信度取最高），
/// 供 `/api/match` 顶层 `fusion` 展示。合并后按全体来源重新校准信任证据，
/// 避免「首条候选单源 review、合并后多源一致仍停在 review」的展示漂移。
pub fn merge_candidate_fusion_fields(cands: &[MatchCand]) -> Vec<FusedFieldView> {
    let mut out: Vec<FusedFieldView> = Vec::new();
    for cand in cands {
        let Some(fusion) = &cand.fusion else { continue };
        for fv in &fusion.fields {
            if let Some(existing) = out
                .iter_mut()
                .find(|e| e.field == fv.field && norm(&e.value) == norm(&fv.value))
            {
                for s in &fv.sources {
                    if !existing.sources.contains(s) {
                        existing.sources.push(s.clone());
                    }
                }
                for a in &fv.alternatives {
                    if !existing
                        .alternatives
                        .iter()
                        .any(|x| x.source == a.source && x.value == a.value)
                    {
                        existing.alternatives.push(a.clone());
                    }
                }
                if fv.confidence > existing.confidence {
                    existing.confidence = fv.confidence;
                    existing.tier = fv.tier.clone();
                    existing.tier_label = fv.tier_label.clone();
                    existing.from = fv.from.clone();
                }
                recalibrate_view(existing);
            } else {
                out.push(fv.clone());
            }
        }
    }
    out.sort_by_key(|f| match f.field.as_str() {
        "title" => 0,
        "artist" => 1,
        "album" => 2,
        "year" => 3,
        _ => 9,
    });
    out
}

fn candidate_field_value<'a>(
    cand: &'a MatchCand,
    field: &str,
) -> Option<std::borrow::Cow<'a, str>> {
    match field {
        "title" => Some(std::borrow::Cow::Borrowed(cand.title.as_str())),
        "artist" => cand.artist.as_deref().map(std::borrow::Cow::Borrowed),
        "album" => cand.album.as_deref().map(std::borrow::Cow::Borrowed),
        "year" => cand.year.map(|y| std::borrow::Cow::Owned(y.to_string())),
        _ => None,
    }
}

/// 单个候选在融合结果里的视图：只收集该候选**与融合胜出值一致**的字段，
/// 置信度取该候选所有有值字段的融合置信度**平均值**（与融合胜出值冲突的
/// 字段按 0 计，缺值不参与平均）——避免「标题冲突但歌手/专辑一致」被误报成
/// 高置信，也避免单源缺失的年份把多数一致的核心字段整体拖到低档。
/// 候选没有任何可比较字段时置信度 0（未匹配）。
pub fn candidate_fusion_for(cand: &MatchCand, fused: &[FusedProposal]) -> CandidateFusion {
    let mut views = Vec::new();
    let mut sum = 0.0_f32;
    let mut count = 0usize;
    for p in fused {
        let Some(cand_value) = candidate_field_value(cand, &p.field) else {
            continue;
        };
        let cand_value = cand_value.trim();
        if cand_value.is_empty() {
            continue;
        }
        let field_conf = if norm(cand_value) == norm(&p.value) {
            if let Some(view) = fused_field_views(std::slice::from_ref(p))
                .into_iter()
                .next()
            {
                views.push(view);
            }
            p.confidence
        } else {
            // 候选给了不同的值：该字段不支持融合胜出值，按 0 计。
            0.0
        };
        sum += field_conf;
        count += 1;
    }
    let confidence = if count == 0 { 0.0 } else { sum / count as f32 };
    let tier = confidence_tier(confidence);
    // 冲突字段按「不支持融合胜出值」保守计为 none，再与命中字段一起保守聚合。
    let mut decisions: Vec<&str> = views
        .iter()
        .map(|v| v.calibrated_decision.as_str())
        .collect();
    if count > views.len() {
        decisions.push("none");
    }
    let calibrated_decision = mt_sources::trust::conservative_item_decision(&decisions).to_string();
    CandidateFusion {
        confidence,
        tier: tier.as_str().to_string(),
        tier_label: tier.label_zh().to_string(),
        calibrated_decision,
        fields: views,
    }
}

/// 多假设匹配：一次查询不行就换几种读法再查，取分最高的候选。
///
/// 为什么需要：本库 86% 的音频平铺在根目录、标签为空，标题是从文件名推断的。
/// 实测 18 个「整串标题查不到」的曲目，按 `歌名-歌手-专辑` 拆开后 7 个拿到满分命中
/// （`一千个开心的借口-陈景明-岁月留痕` 这类下载工具的命名习惯）。
///
/// 成本控制：只在第一次查询没有像样候选时才继续试，最多试 4 种假设；
/// MusicBrainz 每秒 1 次的限流由 `MusicBrainz` 客户端自己保证。
pub fn search_multi(
    base: &ReleaseQuery,
    rel: &str,
    search_one: &mut dyn FnMut(&ReleaseQuery) -> Result<Vec<MatchCand>, String>,
) -> Result<Vec<MatchCand>, String> {
    const GOOD_ENOUGH: f64 = 0.6;
    const MAX_TRIES: usize = 4;

    let mut first = search_one(base)?;
    first.sort_by(|a, b| b.score.total_cmp(&a.score));
    if first.first().map(|c| c.score).unwrap_or(0.0) >= GOOD_ENOUGH {
        return Ok(first);
    }

    let mut all = first;
    let mut tried = 1usize;
    let variants =
        crate::query_variants::build(Some(&base.title), base.artist.as_deref(), None, rel);
    for v in variants.iter().skip(1) {
        if tried >= MAX_TRIES {
            break;
        }
        // MB 的 query 只有 release+artist：文本读法的交换/专辑变体在这里会与 base 同形，直接跳过。
        if v.release == *base {
            continue;
        }
        let q = &v.release;
        let Ok(mut cands) = search_one(q) else {
            continue;
        };
        tried += 1;
        // 用**这条假设**给候选打分：候选是冲着这个查询来的，得按它评。
        // breakdown 也要一起更新，否则界面展示的「为什么是它」会停留在上一条假设。
        for c in cands.iter_mut() {
            let (s, breakdown) = score_detail(&c.title, c.artist.as_deref(), c.year, q);
            c.score = s;
            c.breakdown = Some(breakdown);
        }
        all.append(&mut cands);
        if all.iter().map(|c| c.score).fold(0.0, f64::max) >= GOOD_ENOUGH {
            break;
        }
    }

    // 同一个 release 只留最高分那条
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = std::collections::HashSet::new();
    all.retain(|c| seen.insert(c.release_id.clone()));
    all.truncate(20);
    Ok(all)
}

/// 一个字段的来源证据（issue #7）：独立数据源之间的一致/冲突计数。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FieldEvidence {
    pub field: String,
    pub agree: usize,
    pub conflict: usize,
}

/// 统计 `selected` 每个字段在**其他数据源**里得到的一致/冲突票数。
///
/// - 同一来源的多个候选不是独立佐证（同一家重复返回不该算两票）；
/// - 缺值既不证实也不反驳（不把「没人说」当成「大家都说」）；
/// - 比较走 `norm`（与打分共用归一化），繁简/全半角差异不制造假冲突。
pub fn field_evidence(selected: &MatchCand, all: &[MatchCand]) -> Vec<FieldEvidence> {
    let fields: [(&str, Option<String>); 4] = [
        ("title", Some(selected.title.clone())),
        ("artist", selected.artist.clone()),
        ("album", selected.album.clone()),
        ("year", selected.year.map(|y| y.to_string())),
    ];
    let mut out = Vec::new();
    for (field, value) in fields {
        let Some(value) = value else { continue };
        let key = norm(value.trim());
        if key.is_empty() {
            continue;
        }
        // 立场按**来源**归并：一家返回了多个值时，只要出现过冲突值就记这一家冲突，
        // 不能同时进 agree 与 conflict（那等于把一家算成两票）。
        let mut stances: std::collections::HashMap<&str, bool> = std::collections::HashMap::new();
        for c in all {
            if c.source == selected.source {
                continue;
            }
            let other = match field {
                "title" => Some(c.title.clone()),
                "artist" => c.artist.clone(),
                "album" => c.album.clone(),
                "year" => c.year.map(|y| y.to_string()),
                _ => None,
            };
            let Some(other) = other else { continue };
            let other_key = norm(other.trim());
            if other_key.is_empty() {
                continue;
            }
            if other_key == key {
                stances.entry(c.source.as_str()).or_insert(true);
            } else {
                stances.insert(c.source.as_str(), false);
            }
        }
        let agree = stances.values().filter(|v| **v).count();
        let conflict = stances.values().filter(|v| !**v).count();
        out.push(FieldEvidence {
            field: field.to_string(),
            agree,
            conflict,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #102：手动匹配里的 QQ / 网易云兜底必须遵守统一开关；
    /// 两个源都关闭时不应发起请求，直接返回空候选（空库避免误命中真实网络）。
    #[test]
    fn manual_match_text_fallback_respects_source_switches() {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        crate::config::save(&conn, "qq.fallback", Some("0")).unwrap();
        crate::config::save(&conn, "netease.fallback", Some("0")).unwrap();
        let local = TrackMeta {
            title: Some("晚风".to_string()),
            artist: Some("陆云舟".to_string()),
            ..Default::default()
        };
        assert!(
            search_text_against(Some(&conn), &local, "晚风", Some("陆云舟")).is_empty(),
            "关闭两个文本源后手动匹配不得再发请求"
        );
    }

    /// 迭代 12：文本源与本地 sidecar 候选进入打分时，`source_trust` 必须取共享
    /// 信任表 `mt_sources::trust::source_trust`，不再各路径硬编码 0.7/0.8/0.9/1.0。
    #[test]
    fn registry_text_candidates_source_trust_uses_shared_table() {
        for (source_id, expected) in [
            ("netease", 0.6_f32),
            ("qq", 0.55),
            ("nfo", 0.95),
            ("mt.json", 1.0),
        ] {
            let local = TrackMeta {
                title: Some("占位曲目".into()),
                artist: Some("占位歌手".into()),
                album: Some("占位专辑".into()),
                duration_sec: 269,
                track_no: None,
                year: Some(2003),
                source_trust: 1.0,
                album_artist: None,
                disc_no: None,
            };
            let outcomes = vec![(
                source_id.to_string(),
                Ok(vec![SourceCandidate {
                    source_id: source_id.to_string(),
                    external_id: "ext-1".into(),
                    title: Some("占位曲目".into()),
                    artist: Some("占位歌手".into()),
                    album: Some("占位专辑".into()),
                    year: Some(2003),
                    track_count: None,
                    duration_sec: Some(269),
                    isrc: None,
                    cover_urls: Vec::new(),
                    score_hint: 0.0,
                    raw: serde_json::Value::Null,
                }]),
            )];
            let cands = registry_text_candidates_with(
                &local,
                "占位曲目",
                Some("占位歌手"),
                move |_| outcomes,
            );
            assert_eq!(cands.len(), 1, "{source_id} 候选应保留：{cands:?}");
            assert_eq!(cands[0].source, source_id);
            let breakdown = cands[0].breakdown.as_ref().expect("候选必须带 breakdown");
            assert_eq!(
                breakdown.trust, expected,
                "{source_id} 打分可信度应取共享信任表"
            );
            assert_eq!(
                breakdown.trust,
                mt_sources::trust::source_trust(source_id),
                "{source_id} 必须与共享信任表逐值一致"
            );
        }
    }

    /// `score_detail`（MB 发行候选打分入口）的 `source_trust` 同样来自共享信任表。
    #[test]
    fn score_detail_source_trust_uses_shared_table() {
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
        };
        let (_, breakdown) = score_detail("晚风", Some("陆云舟"), None, &q);
        assert_eq!(
            breakdown.trust,
            mt_sources::trust::source_trust("musicbrainz"),
            "MB 打分可信度必须取共享信任表（0.9）"
        );
    }

    /// issue #102 AC1：`/api/match` 的 **MB 发行搜索**在 MB 被关掉后必须零请求。
    ///
    /// 观测方式是注入的计数 fake（与本仓 `albumsource::lookup_with` 的 disabled 用例
    /// 同一手法），不是「没报错」当证据；对照组（MB 开启）必须真的调用 fake 一次，
    /// 证明这个 0 不是「这条 seam 本来就不会被调用」的真空断言。
    #[test]
    fn mb_off_skips_release_search_without_request() {
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
        };
        let cands = || {
            vec![mt_sources::Candidate {
                source: Some("musicbrainz".into()),
                release_id: "rel-off-probe".into(),
                title: "晚风".into(),
                artist: Some("陆云舟".into()),
                year: Some(2003),
                track_count: Some(11),
                extra: Default::default(),
            }]
        };

        // MB 关闭（/api/sources 里的开关）
        let off = mt_db::open_migrated(":memory:").unwrap();
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz")
            .enabled = false;
        crate::sources::save(&off, &list).unwrap();
        assert_eq!(
            crate::config::source_enabled(&off, "musicbrainz"),
            Some(false)
        );

        let mut calls = 0;
        let out = search_gated_with(&off, &q, |_| {
            calls += 1;
            Ok(cands())
        });
        assert_eq!(calls, 0, "MB 关闭后 /api/match 不得发起发行搜索");
        let off_out = out.expect("源关闭不得变成错误（既有「源关闭 → 跳过」降级语义）");
        assert!(
            off_out.is_empty(),
            "源关闭必须跳过 MB 搜索（空候选交给文本源/指纹降级）：{off_out:?}"
        );

        // 对照组：MB 开启时同一 seam 必须真的请求一次
        let on = mt_db::open_migrated(":memory:").unwrap();
        assert_eq!(
            crate::config::source_enabled(&on, "musicbrainz"),
            Some(true)
        );
        let mut on_calls = 0;
        let got = search_gated_with(&on, &q, |_| {
            on_calls += 1;
            Ok(cands())
        })
        .expect("MB 开启时必须返回候选");
        assert_eq!(
            on_calls, 1,
            "对照组：MB 开启后 fake 源必须请求一次，证明上面的 0 不是真空断言"
        );
        assert!(
            !got.is_empty(),
            "对照组必须真的拿到候选（否则也算真空）：{got:?}"
        );
        let breakdown = got[0].breakdown.as_ref().expect("MB 候选必须带 breakdown");
        assert_eq!(
            breakdown.trust,
            mt_sources::trust::source_trust("musicbrainz"),
            "MB 发行搜索候选的打分可信度必须取共享信任表（0.9）"
        );
    }

    /// 评审 R37-F119-2：DB 不可用时无法核对开关，必须 fail-closed 而不是静默出网。
    #[test]
    fn text_source_without_db_fails_closed() {
        assert!(!text_source_on(None, "qq"), "无连接时 QQ 必须视为关闭");
        assert!(
            !text_source_on(None, "netease"),
            "无连接时网易云必须视为关闭"
        );
    }

    /// issue #365 关联项：`matcher::search` 是 `/api/match` 的生产发行搜索入口
    /// （既有用例都从 `search_gated_with` 或 handler 侧进，入口本身没被单独钉住）。
    /// 用户在 `/api/sources` 关掉 MB 后，入口必须零请求、返回空候选且不是错误。
    #[test]
    fn production_search_entry_is_gated_by_mb_switch() {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        let mut list = crate::sources::defaults();
        list.iter_mut()
            .find(|s| s.id == "musicbrainz")
            .expect("defaults 含 MusicBrainz")
            .enabled = false;
        crate::sources::save(&conn, &list).unwrap();
        assert_eq!(
            crate::config::source_enabled(&conn, "musicbrainz"),
            Some(false)
        );

        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
        };
        let out = search(&conn, &q).expect("源关闭 → 跳过，不得变成错误");
        assert!(
            out.is_empty(),
            "MB 关闭后生产入口必须跳过发行搜索（交给文本源/指纹降级）：{out:?}"
        );
    }

    #[test]
    fn production_search_uses_the_shared_mb_rate_budget() {
        let mb = production_mb();
        assert!(
            std::sync::Arc::ptr_eq(mb.rate(), &mt_sources::musicbrainz::shared_rate()),
            "生产 release 搜索不能新建独立限流器，必须与 recording 共用 1 req/s 预算"
        );
    }

    #[test]
    fn search_client_resolves_musicbrainz_proxy() {
        let _overrides_guard = crate::tests::ProxyOverridesGuard::acquire();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "musicbrainz".to_string(),
            "http://proxy.mb.test:3".to_string(),
        );
        mt_sources::proxy::set_overrides(map);
        assert_eq!(
            mb_client().proxy(),
            Some("http://proxy.mb.test:3"),
            "search() 的 MusicBrainz 客户端必须按源解析代理"
        );
    }

    #[test]
    fn search_multi_uses_shared_variants_and_stops_on_hit() {
        let q = ReleaseQuery {
            title: "晚风-陆云舟-晨雾岭".into(),
            artist: None,
        };
        let rel = "陆云舟 - 晚风.flac";
        let mut calls = Vec::new();
        let out = search_multi(&q, rel, &mut |qq| {
            calls.push(qq.clone());
            if qq.title == "晚风" {
                Ok(vec![MatchCand {
                    source: "musicbrainz".into(),
                    release_id: "r1".into(),
                    title: "晚风".into(),
                    artist: Some("陆云舟".into()),
                    album: None,
                    year: None,
                    track_count: None,
                    score: 0.0,
                    duration_sec: None,
                    track_no: None,
                    breakdown: None,
                    fusion: None,
                }])
            } else {
                Ok(vec![])
            }
        })
        .unwrap();
        assert_eq!(
            calls.len(),
            2,
            "整串空结果后按文件名假设再查一次：{calls:?}"
        );
        assert_eq!(calls[1].title, "晚风");
        assert_eq!(out[0].release_id, "r1");
        assert!(out[0].breakdown.is_some());
    }

    #[test]
    fn scoring_prefers_exact() {
        let q = ReleaseQuery {
            title: "晨雾岭".into(),
            artist: Some("陆云舟".into()),
        };
        // 七维公式：标题 0.32 + 艺术家 0.18 + 其余中性项约 0.2，
        // 所以「都对」约 0.77，「只对标题」约 0.59，「都不对」约 0.36
        let exact = score("晨雾岭", Some("陆云舟"), &q);
        let wrong_artist = score("晨雾岭", Some("白露"), &q);
        let other_album = score("星海集", Some("陆云舟"), &q);
        assert!(exact > 0.7, "exact={exact}");
        assert!(wrong_artist < exact, "{wrong_artist} < {exact}");
        assert!(other_album < wrong_artist, "{other_album} < {wrong_artist}");
        assert!(other_album < 0.5, "other={other_album}");
    }

    fn cand(id: &str, title: &str, artist: &str, sc: f64) -> MatchCand {
        MatchCand {
            source: "musicbrainz".into(),
            release_id: id.into(),
            title: title.into(),
            artist: Some(artist.into()),
            album: None,
            year: None,
            track_count: None,
            score: sc,
            duration_sec: None,
            track_no: None,
            breakdown: None,
            fusion: None,
        }
    }

    /// 场景化评估：这些是真实库里最容易认错的几种情况。
    /// 参照 Picard 的 `scripts/eval_matching`（场景 + 退化 + 期望结果），
    /// 只保留我们这条链路（标题/艺术家相似度）能验证的部分。
    fn scenarios() -> Vec<(&'static str, Vec<MatchCand>, Option<usize>, bool)> {
        vec![
            // (场景, 候选（已按分数降序）, 期望采纳下标, 期望是否「不确定」)
            (
                "同名不同歌手：第一名明显领先",
                vec![
                    cand("a", "Glimmer", "Harlow", 0.95),
                    cand("b", "Glimmer", "Mason Reed", 0.60),
                ],
                Some(0),
                false,
            ),
            (
                "Live 与录音室版几乎同分 → 不该猜",
                vec![
                    cand("a", "Song", "X", 0.62),
                    cand("b", "Song (Live)", "X", 0.60),
                ],
                Some(0),
                true,
            ),
            (
                "feat 版本与正版几乎同分 → 不该猜",
                vec![
                    cand("a", "Song", "A", 0.70),
                    cand("b", "Song feat. B", "A", 0.68),
                ],
                Some(0),
                true,
            ),
            (
                "两个候选同分 → 不该猜",
                vec![cand("a", "Song", "A", 0.80), cand("b", "Song", "A", 0.80)],
                Some(0),
                true,
            ),
            (
                "只有一个像样候选 → 直接采纳",
                vec![cand("a", "Song", "A", 0.80), cand("b", "别的歌", "B", 0.05)],
                Some(0),
                false,
            ),
            (
                "全都低于阈值 → 不采纳",
                vec![cand("a", "Song", "A", 0.40), cand("b", "Other", "B", 0.30)],
                None,
                false,
            ),
            ("空候选 → 不采纳", vec![], None, false),
        ]
    }

    #[test]
    fn scenario_eval_matches_expectations() {
        let mut failures = Vec::new();
        for (name, cands, want_best, want_ambiguous) in scenarios() {
            let p = pick(&cands);
            let ok = p.best == want_best && p.ambiguous == want_ambiguous;
            if !ok {
                failures.push(format!(
                    "{name}: 期望 best={want_best:?} ambiguous={want_ambiguous}，实际 best={:?} ambiguous={} margin={:.3}",
                    p.best, p.ambiguous, p.margin
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "场景评估有 {} 个不符合预期：\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    fn meta(title: &str, artist: &str, album: &str, dur: u32, no: u32, year: i32) -> TrackMeta {
        TrackMeta {
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: Some(album.into()),
            duration_sec: dur,
            track_no: Some(no),
            year: Some(year),
            source_trust: 0.8,
            album_artist: None,
            disc_no: None,
        }
    }

    /// 接上七维公式的意义：标题和艺术家一样时，**时长能把版本分开**。
    /// 旧实现只比标题+艺术家，同名不同版（Live / 加长版）永远打平。
    #[test]
    fn duration_breaks_ties_between_same_title_and_artist() {
        let local = TrackMeta {
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
            ..meta("晚风", "陆云舟", "晨雾岭", 269, 3, 2003)
        };
        let right = meta("晚风", "陆云舟", "晨雾岭", 270, 3, 2003);
        let wrong_len = meta("晚风", "陆云舟", "晨雾岭", 400, 3, 2003);
        let (a, _) = score_track(&local, &right);
        let (b, _) = score_track(&local, &wrong_len);
        assert!(a > b, "时长对上的应该更高：{a} vs {b}");
        assert!(a > 0.95, "全都对上应接近 1.0：{a}");
    }

    /// 专辑名不同（同名单曲 vs 合辑）应当扣分。
    #[test]
    fn album_mismatch_lowers_score() {
        let local = TrackMeta {
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
            ..meta("晚风", "陆云舟", "晨雾岭", 269, 3, 2003)
        };
        let right = meta("晚风", "陆云舟", "晨雾岭", 269, 3, 2003);
        let other = meta("晚风", "陆云舟", "全部精选", 269, 3, 2003);
        assert!(score_track(&local, &right).0 > score_track(&local, &other).0);
    }

    /// 本地缺专辑/年份时，不该被「中性 0.5」把分数拉低——
    /// 否则 86% 平铺、没有专辑信息的库会被系统性低估。
    #[test]
    fn unknown_dimensions_do_not_dilute() {
        let local = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: None,
            duration_sec: 0,
            track_no: None,
            year: None,
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        };
        let cand = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: None,
            duration_sec: 0,
            track_no: None,
            year: None,
            source_trust: 0.9,
            album_artist: None,
            disc_no: None,
        };
        let (s, b) = score_track(&local, &cand);
        assert!(s > 0.95, "已知项都对上应接近 1.0，实际 {s}");
        assert_eq!(b.title, 1.0);
        assert_eq!(b.artist, 1.0);
    }

    /// 在 golden 集上量「时长」这一维的实际区分力。
    ///
    /// 要测的**不是** Live 版（标题带后缀，旧的字符串打分本来就能分开），
    /// 而是元数据完全一样、**只有时长不同**的两个候选——不同母带/不同版次
    /// 就是这种情况。旧打分（只比标题+艺术家）给这两条**完全相同的分数**，
    /// 分差恒为 0，只能判「不确定」；新打分靠时长把它们分开。
    #[test]
    fn duration_separates_same_metadata_candidates_on_golden_set() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/golden/v1/known-good.jsonl"
        );
        let Ok(text) = std::fs::read_to_string(path) else {
            eprintln!("跳过：读不到 golden 集 {path}");
            return;
        };
        let mut n = 0;
        let mut separated = 0;
        let mut margins = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let artist = v["artist"].as_str().unwrap_or("");
            let album = v["album"].as_str().unwrap_or("");
            let year = v["year"].as_i64().unwrap_or(0) as i32;
            let Some(tracks) = v["tracks"].as_array() else {
                continue;
            };
            for t in tracks {
                let title = t["title"].as_str().unwrap_or("");
                let dur = t["duration_sec"].as_u64().unwrap_or(0) as u32;
                if title.is_empty() || dur == 0 {
                    continue;
                }
                let local = TrackMeta {
                    title: Some(title.into()),
                    artist: Some(artist.into()),
                    album: Some(album.into()),
                    duration_sec: dur,
                    track_no: None,
                    year: Some(year),
                    source_trust: 1.0,
                    album_artist: None,
                    disc_no: None,
                };
                // 两条候选的标题/艺术家/专辑**完全一样**，只有时长不同
                let right = TrackMeta {
                    source_trust: 0.9,
                    album_artist: None,
                    disc_no: None,
                    ..local.clone()
                };
                let wrong_len = TrackMeta {
                    duration_sec: dur + 40,
                    source_trust: 0.9,
                    album_artist: None,
                    disc_no: None,
                    ..local.clone()
                };
                let (a, _) = score_track(&local, &right);
                let (b, _) = score_track(&local, &wrong_len);
                let margin = a - b;
                margins.push(margin);
                n += 1;
                if margin >= MIN_MARGIN {
                    separated += 1;
                }
            }
        }
        margins.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        let median = margins.get(margins.len() / 2).copied().unwrap_or(0.0);
        let min = margins.first().copied().unwrap_or(0.0);
        println!(
            "golden 集 {n} 首：元数据相同、时长差 40 秒的两条候选，分差中位 {median:.3}、\
             最小 {min:.3}；≥MIN_MARGIN({MIN_MARGIN}) 的 {separated}/{n}（旧打分全是 0.000）"
        );
        assert!(n > 0, "golden 集应有曲目");
        assert_eq!(separated, n, "每一首都应靠时长分开");
    }

    /// 复核队列的风险分：覆盖已有值 + 低置信度 → 风险更高（排更前）。
    #[test]
    fn review_risk_prefers_overwriting_low_confidence() {
        let fill_empty =
            vec![serde_json::json!({ "field": "album", "from": null, "to": "晨雾岭" })];
        let overwrite = vec![
            serde_json::json!({ "field": "album", "from": "晨雾岭", "to": "晨雾岭（ remastered ）" }),
        ];

        let safe = review_risk(Some(0.95), &fill_empty, false);
        let risky = review_risk(Some(0.72), &overwrite, false);
        assert!(risky > safe, "风险 {risky} 应大于安全 {safe}");

        // 同样的分数下，覆盖已有值更危险
        let fill2 = review_risk(Some(0.8), &fill_empty, false);
        let over2 = review_risk(Some(0.8), &overwrite, false);
        assert!(over2 > fill2);

        // 文本源没有指纹背书 → 再加一点风险
        let text_src = vec![
            serde_json::json!({ "field": "album", "from": null, "to": "x", "source": "netease" }),
        ];
        assert!(review_risk(Some(0.8), &text_src, false) > fill2);

        // 「不确定」也算风险
        assert!(review_risk(Some(0.8), &fill_empty, true) > fill2);

        // 分数在 0..1
        for r in [safe, risky] {
            assert!((0.0..=1.0).contains(&r), "风险分应在 0..1：{r}");
        }
    }

    /// #1 用户故事 28 / §9：风险分要看「改的是哪个字段」。
    ///
    /// 同一个 `score`、同一来源、同样只是补空时，改 `artist`（写错抹掉歌手）
    /// 必须比改 `year`（写错危害小得多）风险高，队列才会把它排在前面。
    /// 缺 `field` 的旧 payload 按最低档，不比「改 year」更高。
    #[test]
    fn review_risk_prefers_critical_fields() {
        let artist = vec![serde_json::json!({ "field": "artist", "from": null, "to": "陆云舟" })];
        let title = vec![serde_json::json!({ "field": "title", "from": null, "to": "晚风" })];
        let year = vec![serde_json::json!({ "field": "year", "from": null, "to": 2003 })];
        // 旧 payload：提案里没有 `field` 键
        let no_field = vec![serde_json::json!({ "from": null, "to": "x" })];

        let r_artist = review_risk(Some(0.8), &artist, false);
        let r_title = review_risk(Some(0.8), &title, false);
        let r_year = review_risk(Some(0.8), &year, false);
        let r_none = review_risk(Some(0.8), &no_field, false);
        assert!(
            r_artist > r_title,
            "artist 的风险 {r_artist} 应高于 title 的 {r_title}"
        );
        assert!(
            r_title > r_year,
            "title 的风险 {r_title} 应高于 year 的 {r_year}"
        );
        assert_eq!(r_none, r_year, "缺 field 按最低档，与改 year 同一档");

        // 取最高档、不叠加：多字段提案不该把风险刷满
        let multi = vec![
            serde_json::json!({ "field": "year", "from": null, "to": 2003 }),
            serde_json::json!({ "field": "title", "from": null, "to": "晚风" }),
            serde_json::json!({ "field": "artist", "from": null, "to": "陆云舟" }),
        ];
        assert_eq!(
            review_risk(Some(0.8), &multi, false),
            r_artist,
            "多条建议只取最高档，不逐条累加"
        );
    }

    #[test]
    fn threshold_and_margin_are_documented() {
        // 阈值/分差是产品决策，改动必须显式：这里锁住语义
        assert!((MIN_SCORE - 0.6).abs() < 1e-9);
        assert!((MIN_MARGIN - 0.05).abs() < 1e-9);
    }

    #[test]
    fn multi_search_falls_back_to_hypotheses() {
        // 整串标题查不到，拆成 歌名-歌手-专辑 之后命中
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let mut search = |q: &ReleaseQuery| -> Result<Vec<MatchCand>, String> {
            calls.borrow_mut().push(format!(
                "{}|{}",
                q.title,
                q.artist.clone().unwrap_or_default()
            ));
            if q.title == "一千个开心的借口" && q.artist.as_deref() == Some("陈景明") {
                Ok(vec![cand("rel-1", "一千个开心的借口", "陈景明", 0.0)])
            } else {
                Ok(Vec::new())
            }
        };
        let base = ReleaseQuery {
            title: "一千个开心的借口-陈景明-岁月留痕".into(),
            artist: None,
        };
        let out = search_multi(&base, "陈景明 - 一千个开心的借口.flac", &mut search).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].release_id, "rel-1");
        assert!(out[0].score > 0.9, "候选应按命中它那条假设评分");
        assert!(calls.borrow().len() > 1, "应该试过不止一种假设");
    }

    #[test]
    fn multi_search_short_circuits_on_good_first_hit() {
        let calls = std::cell::RefCell::new(0usize);
        let mut search = |_q: &ReleaseQuery| -> Result<Vec<MatchCand>, String> {
            *calls.borrow_mut() += 1;
            Ok(vec![cand("rel-9", "晨雾岭", "陆云舟", 1.0)])
        };
        let base = ReleaseQuery {
            title: "晨雾岭".into(),
            artist: Some("陆云舟".into()),
        };
        let out = search_multi(&base, "陆云舟/晨雾岭/01 - 长夜将明.flac", &mut search).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(*calls.borrow(), 1, "第一次就够好，不该再查");
    }

    /// 简繁混用：本地简体、候选繁体，正确候选必须胜出。
    ///
    /// 这是本轮改动的主要动机：以前七维打分的归一化不做简繁转换，
    /// 「風暴夜」和「风暴夜」是完全不同的字符串，正确候选直接被淘汰。
    #[test]
    fn traditional_candidate_is_not_rejected() {
        let q = ReleaseQuery {
            title: "风暴夜".into(),
            artist: Some("陆云舟".into()),
        };
        let traditional = score("風暴夜", Some("陸雲舟"), &q);
        let unrelated = score("完全不同的歌", Some("完全不同的歌手"), &q);
        assert!(traditional > 0.9, "简繁一致的候选应得高分：{traditional}");
        assert!(
            traditional > unrelated,
            "简繁一致的候选应胜过无关候选：{traditional} vs {unrelated}"
        );
    }

    /// 全角/标点差异不该影响识别。
    #[test]
    fn fullwidth_and_punctuation_variants_are_matched() {
        let q = ReleaseQuery {
            title: "hello world".into(),
            artist: Some("echowave".into()),
        };
        let s = score("ＨＥＬＬＯ，World!", Some("ECHOWAVE"), &q);
        assert!(s > 0.95, "全角/标点/大小写差异不该失分：{s}");
    }

    /// 两三个字的短标题：错一个字不该判成完全不同的歌。
    #[test]
    fn short_cjk_title_tolerates_one_character() {
        let q = ReleaseQuery {
            title: "晚风".into(),
            artist: Some("陆云舟".into()),
        };
        let one_off = score("晚雨", Some("陆云舟"), &q);
        let unrelated = score("完全无关的歌", Some("完全无关的歌手"), &q);
        assert!(
            one_off > unrelated,
            "错一个字应比完全无关更接近：{one_off} vs {unrelated}"
        );
    }

    /// 空串是「没有值」：不该按 0 分惩罚，也不该进归一化分母。
    #[test]
    fn empty_local_artist_is_treated_as_missing() {
        let q = ReleaseQuery {
            title: "晨雾岭".into(),
            artist: Some(String::new()),
        };
        let s = score("晨雾岭", Some("陆云舟"), &q);
        assert!(s > 0.9, "空串按缺值处理时应得高分：{s}");
    }

    /// 服务侧排序走同一 seam：繁体正确候选排第一，且 breakdown 跟着候选走。
    #[test]
    fn rank_by_engine_attaches_breakdown_and_orders_traditional_first() {
        let q = ReleaseQuery {
            title: "风暴夜".into(),
            artist: Some("陆云舟".into()),
        };
        let cands = vec![
            MatchCand {
                source: "other".into(),
                release_id: "wrong".into(),
                title: "完全不同的歌".into(),
                artist: Some("完全不同的歌手".into()),
                album: None,
                year: None,
                track_count: None,
                score: 0.0,
                duration_sec: None,
                track_no: None,
                breakdown: None,
                fusion: None,
            },
            MatchCand {
                source: "musicbrainz".into(),
                release_id: "traditional".into(),
                title: "風暴夜".into(),
                artist: Some("陸雲舟".into()),
                album: None,
                year: None,
                track_count: None,
                score: 0.0,
                duration_sec: None,
                track_no: None,
                breakdown: None,
                fusion: None,
            },
        ];
        let metas = cands
            .iter()
            .map(|c| TrackMeta {
                title: Some(c.title.clone()),
                artist: c.artist.clone(),
                album: None,
                duration_sec: 0,
                track_no: None,
                year: None,
                source_trust: 0.9,
                album_artist: None,
                disc_no: None,
            })
            .collect();
        let ranked = rank_by_engine(&release_local(&q), cands, metas);
        assert_eq!(ranked[0].release_id, "traditional");
        assert!(ranked[0].score > ranked[1].score);
        assert!(ranked[0].breakdown.is_some(), "匹配页需要 breakdown");
    }

    fn evidence_cand(id: &str, source: &str, title: &str, artist: Option<&str>) -> MatchCand {
        MatchCand {
            source: source.into(),
            release_id: id.into(),
            title: title.into(),
            artist: artist.map(str::to_string),
            album: None,
            year: None,
            track_count: None,
            score: 0.9,
            duration_sec: None,
            track_no: None,
            breakdown: None,
            fusion: None,
        }
    }

    /// issue #7：两个独立数据源给出同一值时，证据应显式记 agree，而不是把
    /// 「只有一家说」的高分当成已被证实。
    #[test]
    fn evidence_counts_agreement_from_independent_sources() {
        let mb = evidence_cand("mb", "musicbrainz", "晚风", Some("陆云舟"));
        let qq = evidence_cand("qq", "qq", "晚风", Some("陆云舟"));
        let netease = evidence_cand("ne", "netease", "晚风", Some("陆云舟"));
        let all = vec![mb.clone(), qq, netease];
        let ev = field_evidence(&mb, &all);
        let title = ev.iter().find(|e| e.field == "title").expect("标题证据");
        let artist = ev.iter().find(|e| e.field == "artist").expect("艺术家证据");
        assert_eq!(title.agree, 2, "另外两个源都同意标题");
        assert_eq!(title.conflict, 0);
        assert_eq!(artist.agree, 2);
        assert_eq!(artist.conflict, 0);
    }

    /// 冲突值不能被平均分掩盖：一个源说是 Live，界面必须看得到分歧。
    #[test]
    fn evidence_reports_conflicting_values() {
        let mb = evidence_cand("mb", "musicbrainz", "晚风", Some("陆云舟"));
        let qq = evidence_cand("qq", "qq", "晚风 Live", Some("陆云舟"));
        let netease = evidence_cand("ne", "netease", "晚风", Some("陆云舟"));
        let all = vec![mb.clone(), qq, netease];
        let ev = field_evidence(&mb, &all);
        let title = ev.iter().find(|e| e.field == "title").expect("标题证据");
        assert_eq!(title.agree, 1);
        assert_eq!(title.conflict, 1, "Live 版本应记为冲突而不是静默丢掉");
    }

    /// 同一源的多个候选不算独立佐证；缺值也不算冲突。
    #[test]
    fn evidence_ignores_same_source_and_missing_values() {
        let mb = evidence_cand("mb", "musicbrainz", "晚风", Some("陆云舟"));
        let same_source = evidence_cand("mb2", "musicbrainz", "晚风 Live", Some("别人"));
        let other_empty = evidence_cand("qq", "qq", "", Some(""));
        let all = vec![mb.clone(), same_source, other_empty];
        let ev = field_evidence(&mb, &all);
        assert!(
            ev.iter().all(|e| e.agree == 0 && e.conflict == 0),
            "没有独立证据时不能声称一致或冲突：{ev:?}"
        );
    }

    /// 同一家返回了「晚风」和「晚风 Live」时只算这一家冲突，不能一票两用。
    #[test]
    fn evidence_counts_each_source_once_even_when_it_disagrees_with_itself() {
        let mb = evidence_cand("mb", "musicbrainz", "晚风", Some("陆云舟"));
        let same_source_hit = evidence_cand("qq1", "qq", "晚风", Some("陆云舟"));
        let same_source_live = evidence_cand("qq2", "qq", "晚风 Live", Some("陆云舟"));
        let all = vec![mb.clone(), same_source_hit, same_source_live];
        let ev = field_evidence(&mb, &all);
        let title = ev.iter().find(|e| e.field == "title").expect("标题证据");
        assert_eq!(title.agree, 0, "同一家的同意票被自相矛盾抵消");
        assert_eq!(title.conflict, 1, "这一家只算一票冲突");
    }

    /// 繁简写法不制造假冲突（复用统一归一化）。
    #[test]
    fn evidence_uses_shared_normalization() {
        let mb = evidence_cand("mb", "musicbrainz", "晚风", Some("陆云舟"));
        let traditional = evidence_cand("dg", "discogs", "晚风", Some("陸雲舟"));
        let all = vec![mb.clone(), traditional];
        let ev = field_evidence(&mb, &all);
        let artist = ev.iter().find(|e| e.field == "artist").expect("艺术家证据");
        assert_eq!(artist.agree, 1, "繁简应视为同一值");
        assert_eq!(artist.conflict, 0);
    }

    /// issue #20：造一个「指纹已命中」的库，缓存里放的分数是 AcoustID 置信度。
    /// 本地不写任何 tag —— 真实库约 86% 未打标，正是回归最容易被触发的场景。
    fn fp_conn_with_hit(score: f64) -> rusqlite::Connection {
        let conn = mt_db::open_migrated(":memory:").unwrap();
        crate::acoustid::save(
            &conn,
            &crate::acoustid::Config {
                enabled: true,
                api_key: "k".into(),
                ..crate::acoustid::Config::default()
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library (id, name, base_dir) VALUES (1, 't', '/t')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO track (id, library_id, path_key, rel_path) VALUES (1, 1, 'k', 'x.mp3')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO fingerprint (track_id, kind, fp) VALUES (1, 'chromaprint', 'fp')",
            [],
        )
        .unwrap();
        // 用与生产同一份 hash_fp，保证缓存命中、测试永远不碰网络。
        let fp_hash = crate::acoustid::hash_fp("fp");
        let hit = crate::acoustid::LookupResult {
            acoustid_id: "aid".into(),
            score,
            recording_id: None,
            title: Some("Drifting in the Blue".into()),
            artist: Some("Harlow".into()),
            album: Some("21".into()),
            year: Some(2011),
        };
        let payload = serde_json::to_string(&hit).unwrap();
        conn.execute(
            "INSERT INTO acoustid_cache (track_id, fp_hash, status, payload, fetched_at)
             VALUES (1, ?1, 'hit', ?2, unixepoch())",
            params![fp_hash, payload],
        )
        .unwrap();
        conn
    }

    /// 稀疏本地标签时，score_pair 的分母只剩 source_trust=1，
    /// 指纹候选被算成恒 1.0 → api_match 的 `score >= 0.9` 快路径把它当确定匹配。
    #[test]
    fn fingerprint_cand_keeps_acoustid_confidence_with_sparse_local_tags() {
        let conn = fp_conn_with_hit(0.55);
        let cand = fingerprint_cand(&conn, 1).expect("应返回指纹候选");
        assert!(
            (cand.score - 0.55).abs() < 1e-9,
            "指纹候选 score 必须是 AcoustID 置信度 0.55，实际 {}",
            cand.score
        );
        assert!(cand.score < 0.9, "低置信指纹不能命中 api_match 的快路径");
    }

    /// 指纹置信度与七维归一化分是两种口径，不能把后者的 breakdown 挂在前者上，
    /// 否则匹配页「贡献」加总与展示的分数对不上。
    #[test]
    fn fingerprint_cand_does_not_claim_breakdown_for_acoustid_confidence() {
        let conn = fp_conn_with_hit(0.95);
        let cand = fingerprint_cand(&conn, 1).expect("应返回指纹候选");
        assert!(
            (cand.score - 0.95).abs() < 1e-9,
            "高置信指纹应保留 AcoustID 置信度，实际 {}",
            cand.score
        );
        assert!(
            cand.breakdown.is_none(),
            "指纹置信度不是七维归一化分，不能附上会对不上分的 breakdown"
        );
    }

    fn sc(
        source: &str,
        external_id: &str,
        title: &str,
        artist: &str,
        album: Option<&str>,
        year: Option<i32>,
    ) -> SourceCandidate {
        SourceCandidate {
            source_id: source.to_string(),
            external_id: external_id.to_string(),
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album: album.map(str::to_string),
            year,
            track_count: None,
            duration_sec: Some(269),
            isrc: None,
            cover_urls: Vec::new(),
            score_hint: 0.0,
            raw: serde_json::Value::Null,
        }
    }

    /// #1031 第 3b-1/3b-2 片：`/api/match` 文本源兜底走 registry 派发结果，
    /// 映射成 MatchCand 后仍由 `rank_by_engine` 排序；两源一致的候选得到
    /// `fuse_candidates` 的高置信度（1.0 / high）。
    #[test]
    fn registry_text_candidates_fuse_two_agreeing_sources_to_high_confidence() {
        let local = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: 269,
            track_no: Some(3),
            year: Some(2003),
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        };
        let outcomes = vec![
            (
                "netease".to_string(),
                Ok(vec![sc(
                    "netease",
                    "ne-1",
                    "晚风",
                    "陆云舟",
                    Some("晨雾岭"),
                    Some(2003),
                )]),
            ),
            (
                "qq".to_string(),
                Ok(vec![sc(
                    "qq",
                    "qq-1",
                    "晚风",
                    "陆云舟",
                    Some("晨雾岭"),
                    Some(2003),
                )]),
            ),
        ];
        let cands =
            registry_text_candidates_with(&local, " 晚风 ", Some("陆云舟"), move |q| {
                assert_eq!(q.title, "晚风");
                assert_eq!(q.artist.as_deref(), Some("陆云舟"));
                assert_eq!(q.album.as_deref(), Some("晨雾岭"));
                assert_eq!(q.year, Some(2003));
                assert_eq!(q.duration_ms, Some(269_000));
                outcomes
            });
        assert_eq!(cands.len(), 1, "同标题/歌手跨源去重后只留一条：{cands:?}");
        let fusion = cands[0].fusion.as_ref().expect("应附多源融合视图");
        assert!(
            (fusion.confidence - 1.0).abs() < 1e-6,
            "两源在所有字段一致应为高置信，实际 {} ({})",
            fusion.confidence,
            fusion.tier
        );
        assert_eq!(fusion.tier, "high");
        assert_eq!(fusion.tier_label, "高置信");
        let title = fusion
            .fields
            .iter()
            .find(|f| f.field == "title")
            .expect("title 融合字段");
        assert!(
            title.sources.contains(&"netease".to_string())
                && title.sources.contains(&"qq".to_string()),
            "融合证据要保留两个来源：{:?}",
            title.sources
        );
    }

    /// 单源启用时融合置信度只能是 0.5（低置信），且不会伪造第二票。
    #[test]
    fn registry_text_candidates_single_source_stays_low_confidence() {
        let local = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: 269,
            track_no: None,
            year: Some(2003),
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        };
        let outcomes = vec![(
            "netease".to_string(),
            Ok(vec![sc(
                "netease",
                "ne-1",
                "晚风",
                "陆云舟",
                Some("晨雾岭"),
                Some(2003),
            )]),
        )];
        let cands =
            registry_text_candidates_with(&local, "晚风", Some("陆云舟"), move |_| outcomes);
        assert_eq!(cands.len(), 1);
        let fusion = cands[0].fusion.as_ref().expect("单源也附融合视图");
        assert!(
            (fusion.confidence - 0.5).abs() < 1e-6,
            "单源置信度只能是 0.5，实际 {}",
            fusion.confidence
        );
        assert_eq!(fusion.tier, "low");
    }

    /// #1031 迭代 9：本地侧车文件源（`nfo` 派发 id，候选 `source_id = "nfo"` /
    /// `"mt.json"`）与文本源一起进入 `/api/match` 兜底候选映射与融合。
    ///
    /// `album.nfo` 没有曲目标题：候选行用本地现值标题占位，元数据维度仍是未知。
    #[test]
    fn registry_text_candidates_maps_and_fuses_local_sidecar_with_text_source() {
        let local = TrackMeta {
            title: Some("占位曲目".into()),
            artist: Some("占位歌手".into()),
            album: Some("占位专辑".into()),
            duration_sec: 269,
            track_no: None,
            year: Some(2003),
            source_trust: 1.0,
            album_artist: None,
            disc_no: None,
        };
        let outcomes = vec![
            (
                "qq".to_string(),
                Ok(vec![sc(
                    "qq",
                    "qq-1",
                    "占位曲目",
                    "占位歌手",
                    Some("占位专辑"),
                    Some(2003),
                )]),
            ),
            (
                // 派发结果键是注册 id `nfo`，候选自报更细的 `source_id = "nfo"`。
                "nfo".to_string(),
                Ok(vec![SourceCandidate {
                    source_id: "nfo".to_string(),
                    external_id: "album.nfo".to_string(),
                    title: None,
                    artist: Some("占位歌手".to_string()),
                    album: Some("占位专辑".to_string()),
                    year: Some(2003),
                    track_count: None,
                    duration_sec: None,
                    isrc: None,
                    cover_urls: Vec::new(),
                    score_hint: 0.0,
                    raw: serde_json::Value::Null,
                }]),
            ),
        ];
        let cands =
            registry_text_candidates_with(&local, "占位曲目", Some("占位歌手"), move |_| outcomes);
        assert!(
            !cands.is_empty(),
            "本地侧车候选必须进入 /api/match 候选列表"
        );
        // 去重后可能只剩一条（本地侧车与文本源同标题/歌手），但融合字段保留两源证据。
        let fusion = cands[0].fusion.as_ref().expect("应附多源融合视图");
        let artist = fusion
            .fields
            .iter()
            .find(|f| f.field == "artist")
            .expect("artist 融合字段");
        assert!(
            artist.sources.contains(&"qq".to_string())
                && artist.sources.contains(&"nfo".to_string()),
            "融合证据须同时含本地侧车与文本源：{:?}",
            artist.sources
        );
        assert_eq!(artist.confidence, 1.0, "两源同值满信心");
        assert_eq!(
            artist.calibrated_decision, "auto",
            "nfo 0.95 + qq 0.55 同值、胜出信任 0.95 ≥ 0.85 → auto"
        );
        assert_eq!(fusion.calibrated_decision, "auto");
    }

    /// `mt.json` 候选（`source_id = "mt.json"`）带曲目标题，按共享信任表 1.0 校准。
    #[test]
    fn registry_text_candidates_maps_mt_json_candidate_with_title() {
        let local = TrackMeta {
            title: Some("占位曲目".into()),
            ..Default::default()
        };
        let outcomes = vec![(
            "nfo".to_string(),
            Ok(vec![SourceCandidate {
                source_id: "mt.json".to_string(),
                external_id: "mt.json".to_string(),
                title: Some("占位曲目".into()),
                artist: Some("占位歌手".into()),
                album: Some("占位专辑".into()),
                year: Some(2003),
                track_count: None,
                duration_sec: None,
                isrc: None,
                cover_urls: Vec::new(),
                score_hint: 0.0,
                raw: serde_json::json!({ "track_no": 3 }),
            }]),
        )];
        let cands = registry_text_candidates_with(&local, "占位曲目", None, move |_| outcomes);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].source, "mt.json");
        assert_eq!(cands[0].title, "占位曲目");
        assert_eq!(cands[0].track_no, Some(3));
        let fusion = cands[0].fusion.as_ref().expect("单源也附融合视图");
        let title = fusion
            .fields
            .iter()
            .find(|f| f.field == "title")
            .expect("title 融合字段");
        assert_eq!(title.winner_trust, Some(1.0), "mt.json 共享信任表 1.0");
        assert_eq!(
            title.calibrated_decision, "review",
            "单源 support=1 不得 auto"
        );
    }

    /// 两源冲突时保留 alternative，候选置信度不得被误报成高置信。
    #[test]
    fn fusion_candidates_keep_alternatives_and_lower_conflicting_candidate() {
        let local = TrackMeta {
            title: Some("晚风".into()),
            artist: Some("陆云舟".into()),
            ..Default::default()
        };
        let cands = registry_text_candidates_with(&local, "晚风", Some("陆云舟"), |_| {
            vec![
                (
                    "netease".to_string(),
                    Ok(vec![sc(
                        "netease",
                        "ne-1",
                        "晚风",
                        "陆云舟",
                        None,
                        Some(2003),
                    )]),
                ),
                (
                    "qq".to_string(),
                    Ok(vec![sc("qq", "qq-1", "晚风 (Live)", "陆云舟", None, None)]),
                ),
            ]
        });
        let winner = cands
            .iter()
            .find(|c| c.title == "晚风")
            .expect("保留原版候选");
        let fusion = winner.fusion.as_ref().expect("winner fusion");
        assert!(
            fusion.confidence < 0.85,
            "标题 1:1 冲突时不能给高置信，实际 {}",
            fusion.confidence
        );
        let title = fusion
            .fields
            .iter()
            .find(|f| f.field == "title")
            .expect("title 融合字段");
        assert_eq!(title.confidence, 0.5, "1:1 冲突融合置信度为 0.5");
        assert!(
            title
                .alternatives
                .iter()
                .any(|a| a.source == "qq" && a.value == "晚风 (Live)"),
            "冲突值要进 alternatives：{:?}",
            title.alternatives
        );
    }

    /// `fuse_match_candidates` 映射：不改变候选自身 score，只产出可解释字段。
    #[test]
    fn fuse_match_candidates_emits_fields_without_touching_scores() {
        let mut a = evidence_cand("mb", "musicbrainz", "晚风", Some("陆云舟"));
        a.album = Some("晨雾岭".into());
        let mut b = evidence_cand("qq", "qq", "晚风", Some("陆云舟"));
        b.album = Some("晨雾岭".into());
        let before: Vec<f64> = vec![a.score, b.score];
        let fused = fuse_match_candidates(&[a.clone(), b.clone()], &FuseCurrent::default());
        assert_eq!(before, vec![a.score, b.score], "融合不能改候选分数");
        let title = fused.iter().find(|p| p.field == "title").expect("title");
        assert_eq!(title.confidence, 1.0, "两源一致 title 满信心");
        let views = fused_field_views(&fused);
        assert_eq!(views.len(), 3, "title/artist/album：{views:?}");
        assert_eq!(overall_fusion_tier(&views), ConfidenceTier::High);
    }

    /// 迭代 8：融合字段视图带出信任校准证据与决策（高质源多数 auto，低质源多数 review）。
    #[test]
    fn fused_field_views_carry_trust_calibration_evidence() {
        let cur = FuseCurrent::default();
        let trusted = fuse_source_candidates(
            &[
                sc(
                    "musicbrainz",
                    "mb-1",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
                sc(
                    "discogs",
                    "dg-1",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
            ],
            &cur,
        );
        let views = fused_field_views(&trusted);
        let title = views.iter().find(|v| v.field == "title").expect("title");
        assert_eq!(title.confidence, 1.0);
        assert_eq!(title.winner_trust, Some(0.9));
        assert_eq!(title.dissent_trust, None);
        assert!(!title.trust_conflict);
        assert_eq!(title.calibrated_decision, "auto");
        assert_eq!(overall_calibrated_decision(&views), "auto");

        let low = fuse_source_candidates(
            &[
                sc(
                    "netease",
                    "ne-1",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
                sc(
                    "qq",
                    "qq-1",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
            ],
            &cur,
        );
        let low_views = fused_field_views(&low);
        let low_title = low_views
            .iter()
            .find(|v| v.field == "title")
            .expect("title");
        assert_eq!(
            low_title.confidence, 1.0,
            "低质源一致仍是 1.0（confidence 不改）"
        );
        assert_eq!(low_title.winner_trust, Some(0.6));
        assert_eq!(low_title.calibrated_decision, "review");
        assert_eq!(overall_calibrated_decision(&low_views), "review");
    }

    /// 迭代 8：信任冲突（反对源 trust 更高）与未知源（生产表默认 0.0）都不得 auto。
    #[test]
    fn fused_field_views_flag_trust_conflict_and_unknown_sources() {
        let cur = FuseCurrent::default();
        let conflict = fuse_source_candidates(
            &[
                sc(
                    "itunes",
                    "it-1",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
                sc(
                    "deezer",
                    "dz-1",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
                sc(
                    "musicbrainz",
                    "mb-1",
                    "Willow Lane (Live)",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
            ],
            &cur,
        );
        let views = fused_field_views(&conflict);
        let title = views.iter().find(|v| v.field == "title").expect("title");
        assert_eq!(title.confidence, 0.8);
        assert_eq!(title.winner_trust, Some(0.85), "iTunes 0.8 + Deezer 0.85");
        assert_eq!(title.dissent_trust, Some(0.9), "反对源 MusicBrainz 0.9");
        assert!(title.trust_conflict);
        assert_eq!(title.calibrated_decision, "review");
        assert_eq!(overall_calibrated_decision(&views), "review");

        let unknown = fuse_source_candidates(
            &[
                sc(
                    "fixture-unknown-a",
                    "u-a",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
                sc(
                    "fixture-unknown-b",
                    "u-b",
                    "Willow Lane",
                    "The Lanterns",
                    Some("Willow Lane"),
                    Some(1969),
                ),
            ],
            &cur,
        );
        let unknown_views = fused_field_views(&unknown);
        let unknown_title = unknown_views
            .iter()
            .find(|v| v.field == "title")
            .expect("title");
        assert_eq!(unknown_title.winner_trust, Some(0.0));
        assert_eq!(unknown_title.calibrated_decision, "review");
        assert_eq!(overall_calibrated_decision(&unknown_views), "review");
    }

    /// 迭代 8：同字段同值合并后按合并后的全部来源重新校准，不能停在单条候选的旧决策。
    #[test]
    fn merge_candidate_fusion_fields_recalibrates_with_merged_sources() {
        let view = |source: &str| FusedFieldView {
            field: "title".into(),
            value: "Willow Lane".into(),
            from: Some(source.into()),
            sources: vec![source.into()],
            alternatives: Vec::new(),
            confidence: 0.8,
            tier: "high".into(),
            tier_label: "高置信".into(),
            winner_trust: Some(mt_sources::trust::source_trust(source)),
            dissent_trust: None,
            trust_conflict: false,
            calibrated_decision: "review".into(),
        };
        let mut a = evidence_cand("mb-1", "musicbrainz", "Willow Lane", Some("The Lanterns"));
        a.fusion = Some(CandidateFusion {
            confidence: 0.8,
            tier: "high".into(),
            tier_label: "高置信".into(),
            calibrated_decision: "review".into(),
            fields: vec![view("musicbrainz")],
        });
        let mut b = evidence_cand("dg-1", "discogs", "Willow Lane", Some("The Lanterns"));
        b.fusion = Some(CandidateFusion {
            confidence: 0.8,
            tier: "high".into(),
            tier_label: "高置信".into(),
            calibrated_decision: "review".into(),
            fields: vec![view("discogs")],
        });
        let merged = merge_candidate_fusion_fields(&[a, b]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources.len(), 2, "两源来源合并");
        assert_eq!(merged[0].winner_trust, Some(0.9));
        assert!(!merged[0].trust_conflict);
        assert_eq!(
            merged[0].calibrated_decision, "auto",
            "合并后 2 源支持 + trust 0.9 -> auto"
        );
        assert_eq!(overall_calibrated_decision(&merged), "auto");
    }
}
