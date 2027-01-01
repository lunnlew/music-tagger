//! 运行时专辑级对齐的**影子**：只算分歧、不写盘、不改提案（#13 选项 1）。
//!
//! 背景：#621 裁决「按照建议顺序处理」= 先做选项 1（#13：运行时只做影子专辑级对齐），
//! 后做选项 2（#15 的 `legacy | shadow | v2` 开关）。
//!
//! 现行提案路径是**逐曲独立**打分（`routes/scrape.rs::propose_one_core` →
//! `matcher::rank_by_engine` → `mt_core::recognize`），运行时从不做专辑级全局对齐；
//! `mt_core::align` 只被离线 `mt-eval` 用（`crates/mt-eval/src/shadow.rs`）。于是
//! 「轨号整体错位、缺轨、多文件」的库在运行时永远对不上。
//!
//! 本模块把 `mt_core::align` 接到运行时，但**只做影子**：
//!
//! - 只对「有专辑结构」的组算（同一 album + album_artist、track_no 非空、≥2 首）；
//! - 只数分歧，写进日志与提案 payload 供界面显示；
//! - 不改提案内容、不写标签、不写库 —— 逐曲路径的行为完全不变，整段可回退。
//!
//! 「分歧」的口径：逐曲路径隐含假设「本地第 N 首 = 源第 N 首」，全局对齐给出的是
//! 真实配对。两者不一致的位置（`moved`）与源里根本没配上的本地轨（`unmatched`），
//! 就是切到 v2 口径后会变的条目。这个口径只依赖「源曲目表的顺序就是源第 N 首」，
//! 不依赖任何逐曲分数，因此不会与逐曲路径自证同源。
//!
//! `v2` 档（#810）时同一份对齐结果**成为结论**：见 [`align_conclusions`]，
//! 调用方（批量刮削）据此给出曲名 / 曲序建议。

use mt_core::score::{TrackMeta, Weights};

/// 每份报告最多记几条样例：够界面显示与人工抽看，不把 payload 撑大。
pub const SAMPLE_LIMIT: usize = 3;

/// 参与影子比对的一首本地曲目。
#[derive(Debug, Clone, PartialEq)]
pub struct LocalTrack {
    pub track_id: i64,
    pub meta: TrackMeta,
}

/// 源曲目表的一行（#812）：曲名 + **这一行**的源字段。
///
/// `artist` / `album` 取自同一次源查询的发行信息（**不另起一次查询**），
/// 所以同一张专辑的每一行目前带的是同一份值；逐曲艺术家接入后即可逐行不同
/// —— 结构不变，调用方不用改。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SourceTrack {
    /// 源曲目表里这一首的曲名
    pub title: String,
    /// 源曲目表里这一首的艺术家
    pub artist: Option<String>,
    /// 源曲目表里这一首的专辑名
    pub album: Option<String>,
    /// 源曲目表里这一首的曲序号（缺省时调用方按顺序填）
    pub track_no: Option<u32>,
    /// 源曲目表里这一首的碟号（Discogs position；没有就是 None）
    pub disc_no: Option<u32>,
}

/// 影子比对的一条输入：一组曲目里的一首。
///
/// `source_tracks` 是该专辑的源曲目表（按源的碟内顺序，第 N 项 = 源第 N 首）。
/// 同一组的每一条都带同一份曲目表——分组与抓源由调用方负责（批量路径已有
/// `album_sources_by_group` 做「每组只查一次」）。
#[derive(Debug, Clone)]
pub struct Entry {
    pub track_id: i64,
    /// 本地专辑名（原值，用于分组与显示）
    pub album: String,
    /// 专辑艺术家（缺省时调用方传空串）
    pub album_artist: String,
    pub local: LocalTrack,
    pub source_tracks: Vec<SourceTrack>,
}

/// 一条「会变」的样例。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Sample {
    pub track_id: i64,
    pub title: Option<String>,
    /// 本地轨号（1 起）
    pub local_track_no: u32,
    /// 全局对齐给出的源曲目位置（1 起）；`None` = 源里没有对应曲目
    pub aligned_track_no: Option<u32>,
}

/// 一组的影子报告（只读，不落库）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Report {
    pub album: String,
    pub album_artist: String,
    /// 组内曲目数
    pub tracks: usize,
    /// 已与源曲目配上的条数
    pub paired: usize,
    /// 配上了，但位置与本地轨号不一致（轨号错位）
    pub moved: usize,
    /// 源里没有对应曲目（缺轨 / 多文件）
    pub unmatched: usize,
    /// `moved + unmatched`：切到专辑级口径后会变的条数
    pub changed: usize,
    pub samples: Vec<Sample>,
}

/// 分组 + 比对：返回每组的报告与组内曲目 id。
///
/// 分组键与生产路径的专辑级缓存一致（`mt_core::search::normalized` 归一后的
/// album + album_artist），否则同一张专辑会因为大小写/简繁差异被拆成两组。
pub fn compare_groups(entries: &[Entry]) -> Vec<GroupReport> {
    let mut out = Vec::new();
    for (_, _, items) in group_entries(entries) {
        let source_tracks = first_source_tracks(&items);
        let local: Vec<LocalTrack> = items.iter().map(|e| e.local.clone()).collect();
        if let Some(report) = compare(
            &items[0].album,
            &items[0].album_artist,
            &local,
            &source_tracks,
        ) {
            out.push(GroupReport {
                track_ids: items.iter().map(|e| e.track_id).collect(),
                report,
            });
        }
    }
    out
}

/// 按「归一后的 album + album_artist」分组，组内保持输入顺序。
///
/// 影子（[`compare_groups`]）与 `v2` 结论（[`align_conclusions`]）**必须用同一套
/// 分组键**：两条路各写一份分组逻辑时，同一张专辑会被拆成两组，`changed` 与结论
/// 就会互相矛盾。
fn group_entries(entries: &[Entry]) -> Vec<(String, String, Vec<&Entry>)> {
    let mut groups: Vec<(String, String, Vec<&Entry>)> = Vec::new();
    for e in entries {
        let album = e.album.trim();
        if album.is_empty() {
            continue;
        }
        let key = (
            mt_core::search::normalized(album),
            mt_core::search::normalized(&e.album_artist),
        );
        match groups
            .iter_mut()
            .find(|(a, b, _)| *a == key.0 && *b == key.1)
        {
            Some((_, _, items)) => items.push(e),
            None => groups.push((key.0, key.1, vec![e])),
        }
    }
    groups
}

/// 组内共享的源曲目表：取第一条非空的（同一组每首都带同一份）。
fn first_source_tracks(items: &[&Entry]) -> Vec<SourceTrack> {
    items
        .iter()
        .find(|e| !e.source_tracks.is_empty())
        .map(|e| e.source_tracks.clone())
        .unwrap_or_default()
}

/// 把「源曲目表」变成可比对的远端元数据。
///
/// 源曲目表只有标题（Discogs 详情不给时长）：时长留 0 = 未知，
/// `align` 对未知时长不做硬约束（`align.rs` 的 dur_ok 分支），只按标题/轨号打分。
///
/// 远端 track artist 留空、专辑沿用**本地**专辑名，但源发行艺术家放进
/// `album_artist`：单碟发行可参与艺术家维度，VA 发行则触发 VA 对单人的扣分。
fn remote_metas(album: &str, source_tracks: &[SourceTrack]) -> Vec<TrackMeta> {
    source_tracks
        .iter()
        .enumerate()
        .map(|(i, track)| TrackMeta {
            title: Some(track.title.clone()),
            artist: None,
            album: Some(album.to_string()),
            duration_sec: 0,
            track_no: track.track_no.or_else(|| u32::try_from(i + 1).ok()),
            year: None,
            // 源曲目表只来自 Discogs 详情（见 `routes::scrape::album_shadow_entry`），
            // 可信度取共享信任表而非硬编码。
            source_trust: mt_sources::trust::source_trust("discogs"),
            album_artist: track.artist.clone(),
            disc_no: track.disc_no,
        })
        .collect()
}

/// 一组的比对结果 + 组内曲目 id（界面按 track_id 找自己那组的提示）。
#[derive(Debug, Clone, PartialEq)]
pub struct GroupReport {
    pub track_ids: Vec<i64>,
    pub report: Report,
}

/// 报告口径说明码：**「现行错误数」运行期算不出来**。
///
/// 它要正确答案做基准（`mt-eval shadow` 拿录制夹具才知道「现在哪些条是错的」），
/// 批量刮削跑的时候没有基准，只能给「会改变多少条」。界面按这个**稳定码**翻三语文案，
/// 不要把中文写死进 API——前端 i18n 的唯一形式是「中文原文 key」。
pub const NOTE_CURRENT_ERRORS_OFFLINE_ONLY: &str = "current_errors_offline_only";

/// 一次批量里所有影子组的**跨组**汇总（#15 AC2 / #790 验收 3）。
///
/// 为什么必须单独算而不能把逐首 payload 相加：报告是**按组**算、贴到组内每一首的
/// payload 上的（同一张专辑 8 首各带一份一模一样的报告）。直接相加会把同一组
/// 重复算 8 次，「这一批会改变多少条」就被放大成 8 倍。这里按分组键去重。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Summary {
    /// 参与比对的组数
    pub groups: usize,
    /// 参与比对的曲目数（各组 `tracks` 之和）
    pub tracks: usize,
    /// 会改变条数（各组 `changed` 之和；切到专辑级口径后会变的条数）
    pub changed: usize,
    /// 源里没配上的曲目数（各组 `unmatched` 之和）
    pub unmatched: usize,
    /// 报告口径说明码（当前恒为 [`NOTE_CURRENT_ERRORS_OFFLINE_ONLY`]）：
    /// 「现行错误数」只有离线工具给得出，界面据此补一句说明。
    pub note: &'static str,
}

/// 从批量 items 里读出影子报告的跨组汇总。
///
/// 分组的键与 [`compare_groups`] 完全一致（归一后的 album + album_artist），
/// 否则同一张专辑的简繁两种写法会被当成两组、款数翻倍。
///
/// 返回 `None` = 这批没有任何组的影子报告（`legacy` 档、平铺库、或没拿到源曲目表）。
/// 调用方据此**不加**这个键 —— `legacy` 档的响应体形状因此完全不变。
pub fn summarize_payloads(items: &[serde_json::Value]) -> Option<Summary> {
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut out = Summary {
        groups: 0,
        tracks: 0,
        changed: 0,
        unmatched: 0,
        note: NOTE_CURRENT_ERRORS_OFFLINE_ONLY,
    };
    for item in items {
        let Some(report) = item.get("album_shadow") else {
            continue;
        };
        let field = |k: &str| {
            report
                .get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        };
        let key = (
            mt_core::search::normalized(field("album")),
            mt_core::search::normalized(field("album_artist")),
        );
        if !seen.insert(key) {
            // 同一组的另一首：报告是同一份，跳过（否则组数与款数都会被放大）
            continue;
        }
        let count = |k: &str| {
            report
                .get(k)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize
        };
        out.groups += 1;
        out.tracks += count("tracks");
        out.changed += count("changed");
        out.unmatched += count("unmatched");
    }
    if out.groups == 0 {
        return None;
    }
    Some(out)
}

/// 「有专辑结构」的判定口径（#621 选项 1 定下的那条）。
///
/// 同一 album + album_artist、track_no 非空（且 >0）、**≥2 首**。平铺库（没有专辑名、
/// 或每首单独一个专辑、或没有轨号）一律不满足 ⇒ 不参与影子比对，行为完全不变。
pub fn album_structured(tracks: &[LocalTrack]) -> bool {
    tracks.len() >= 2
        && tracks.iter().all(|t| {
            t.meta.track_no.is_some_and(|n| n > 0)
                && t.meta
                    .album
                    .as_deref()
                    .is_some_and(|a| !a.trim().is_empty())
        })
}

/// 影子比对：本地一组曲目 vs 源曲目表。
///
/// 返回 `None` 表示这组不该参与（不满足「有专辑结构」或源没给曲目表）——
/// 调用方据此**什么都不写**，平铺库与无源曲目表的专辑路径完全不变。
pub fn compare(
    album: &str,
    album_artist: &str,
    local: &[LocalTrack],
    source_tracks: &[SourceTrack],
) -> Option<Report> {
    if !album_structured(local) || source_tracks.is_empty() {
        return None;
    }
    let local_metas: Vec<TrackMeta> = local.iter().map(|t| t.meta.clone()).collect();
    let remote = remote_metas(album, source_tracks);
    let aligned = mt_core::align(&local_metas, &remote, &Weights::default());

    let mut paired = 0usize;
    let mut moved = 0usize;
    let mut unmatched = 0usize;
    let mut samples = Vec::new();
    for (i, local_track) in local.iter().enumerate() {
        let Some(track_no) = local_track.meta.track_no.filter(|n| *n > 0) else {
            continue;
        };
        match aligned.pairs.get(i).copied().flatten() {
            Some(j) => {
                paired += 1;
                let aligned_no = u32::try_from(j + 1).ok();
                if aligned_no != Some(track_no) {
                    moved += 1;
                    if samples.len() < SAMPLE_LIMIT {
                        samples.push(Sample {
                            track_id: local_track.track_id,
                            title: local_track.meta.title.clone(),
                            local_track_no: track_no,
                            aligned_track_no: aligned_no,
                        });
                    }
                }
            }
            None => {
                unmatched += 1;
                if samples.len() < SAMPLE_LIMIT {
                    samples.push(Sample {
                        track_id: local_track.track_id,
                        title: local_track.meta.title.clone(),
                        local_track_no: track_no,
                        aligned_track_no: None,
                    });
                }
            }
        }
    }

    Some(Report {
        album: album.to_string(),
        album_artist: album_artist.to_string(),
        tracks: local.len(),
        paired,
        moved,
        unmatched,
        changed: moved + unmatched,
        samples,
    })
}

/// 一首本地曲目的对齐结论（`v2` 档，见 [`align_conclusions`]）。
#[derive(Debug, Clone, PartialEq)]
pub struct Alignment {
    /// 源曲目表里的位置（1 起；有 position 时是碟内曲序）
    pub source_track_no: u32,
    /// 源碟号（Discogs position；没有就是 None）
    pub source_disc_no: Option<u32>,
    /// 源曲目表里那一首的曲名
    pub source_title: String,
    /// 源曲目表里**那一行**的艺术家（#812）
    pub source_artist: Option<String>,
    /// 源曲目表里**那一行**的专辑名（#812）
    pub source_album: Option<String>,
}

/// `v2` 档的对齐结论（#810）。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Conclusions {
    /// 配上对的曲目 → 源曲目表里的位置与曲名
    pub pairs: std::collections::HashMap<i64, Alignment>,
    /// 参与过对齐的曲目（组内有专辑结构、且这次拿到了源曲目表）。
    ///
    /// **与 `pairs` 的差集 = 「对齐过了但没配上」**：这种曲目不产生结论（不能猜）。
    /// 不在 `considered` 里的是「这组根本没有可比对的专辑结构」（平铺库、批次里只
    /// 选了专辑的 1 首）—— 调用方据此退回旧的逐曲口径，否则 `v2` 用户会比 `legacy`
    /// 少拿曲序建议。
    pub considered: std::collections::HashSet<i64>,
}

/// `v2` 档（#810）：按组算出「每首本地曲目对到源曲目表的哪一首」。
///
/// 与 [`compare`] 的区别不是算法，而是**用途**：影子只数分歧，这里把同一份对齐
/// 结果交给调用方当结论（曲名 / 曲序建议）。
///
/// 只收**配上**的曲目：没配上的（缺轨 / 多文件）不进 `pairs`，调用方据此**不产生**
/// 该曲的结论 —— 不知道该对到哪一首时不要猜。平铺库、没有源曲目表 ⇒ 两个集合都为空，
/// 逐曲路径的行为完全不受影响。
pub fn align_conclusions(entries: &[Entry]) -> Conclusions {
    let mut out = Conclusions::default();
    for (_, _, items) in group_entries(entries) {
        let source_tracks = first_source_tracks(&items);
        let local: Vec<LocalTrack> = items.iter().map(|e| e.local.clone()).collect();
        if !album_structured(&local) || source_tracks.is_empty() {
            continue;
        }
        let local_metas: Vec<TrackMeta> = local.iter().map(|t| t.meta.clone()).collect();
        let remote = remote_metas(&items[0].album, &source_tracks);
        let aligned = mt_core::align(&local_metas, &remote, &Weights::default());
        for (i, entry) in items.iter().enumerate() {
            // 这一组是可比的 ⇒ 组内每首都算「参与过」（没配上的另行处理）。
            out.considered.insert(entry.track_id);
            let Some(j) = aligned.pairs.get(i).copied().flatten() else {
                continue;
            };
            let Some(source_track) = source_tracks.get(j) else {
                continue;
            };
            let source_track_no = source_track
                .track_no
                .or_else(|| u32::try_from(j + 1).ok())
                .unwrap_or(0);
            out.pairs.insert(
                entry.track_id,
                Alignment {
                    source_track_no,
                    source_disc_no: source_track.disc_no,
                    source_title: source_track.title.clone(),
                    // #812：艺术家 / 专辑名取**同一行**的源字段（不另起一次查询）。
                    source_artist: source_track.artist.clone(),
                    source_album: source_track.album.clone(),
                },
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, no: u32, title: &str, dur: u32) -> LocalTrack {
        LocalTrack {
            track_id: id,
            meta: TrackMeta {
                title: Some(title.into()),
                artist: Some("陆云舟".into()),
                album: Some("晨雾岭".into()),
                duration_sec: dur,
                track_no: Some(no),
                year: Some(2003),
                source_trust: 1.0,
                album_artist: None,
                disc_no: None,
            },
        }
    }

    /// 源曲目表：只带曲名（艺术家 / 专辑名由调用方按需填）。
    fn tracks(v: &[&str]) -> Vec<SourceTrack> {
        v.iter()
            .map(|s| SourceTrack {
                title: s.to_string(),
                artist: None,
                album: None,
                track_no: None,
                disc_no: None,
            })
            .collect()
    }

    #[test]
    fn remote_metas_carry_disc_and_source_track_no() {
        let source = vec![SourceTrack {
            title: "第二碟第一首".into(),
            artist: Some("Various Artists".into()),
            track_no: Some(1),
            disc_no: Some(2),
            ..Default::default()
        }];
        let metas = remote_metas("2CD", &source);
        assert_eq!(metas[0].track_no, Some(1));
        assert_eq!(metas[0].disc_no, Some(2), "源碟号必须进打分口径");
        assert_eq!(
            metas[0].album_artist.as_deref(),
            Some("Various Artists"),
            "源发行艺术家要进 album_artist，VA 才能参与消歧"
        );
        assert_eq!(
            metas[0].source_trust,
            mt_sources::trust::source_trust("discogs"),
            "Discogs 源曲目表的打分可信度必须取共享信任表（0.9）"
        );
    }

    /// 源顺序与本地轨号一致 ⇒ 零分歧（四首正常专辑）。
    #[test]
    fn aligned_order_reports_no_divergence() {
        let local = vec![
            track(1, 1, "长夜将明", 342),
            track(2, 2, "旅人", 231),
            track(3, 3, "晚风", 269),
            track(4, 4, "五年三班", 284),
        ];
        let r = compare(
            "晨雾岭",
            "陆云舟",
            &local,
            &tracks(&["长夜将明", "旅人", "晚风", "五年三班"]),
        )
        .expect("有专辑结构且有源曲目表必须产出报告");
        assert_eq!(r.tracks, 4);
        assert_eq!(r.paired, 4);
        assert_eq!(r.moved, 0);
        assert_eq!(r.unmatched, 0);
        assert_eq!(r.changed, 0, "顺序一致时不该报「会改变」");
        assert!(r.samples.is_empty());
    }

    /// 轨号整体错位：源曲目表把第一首排到了最后 ⇒ 3 条会变。
    #[test]
    fn shifted_track_numbers_are_counted_as_moved() {
        let local = vec![
            track(1, 1, "长夜将明", 342),
            track(2, 2, "旅人", 231),
            track(3, 3, "晚风", 269),
        ];
        let r = compare(
            "晨雾岭",
            "陆云舟",
            &local,
            &tracks(&["旅人", "晚风", "长夜将明"]),
        )
        .expect("应当产出报告");
        assert_eq!(r.paired, 3);
        assert_eq!(r.moved, 3, "全部位置都变了");
        assert_eq!(r.unmatched, 0);
        assert_eq!(r.changed, 3);
        // 样例按本地顺序取前三条
        assert_eq!(r.samples.len(), 3);
        assert_eq!(r.samples[0].track_id, 1);
        assert_eq!(r.samples[0].local_track_no, 1);
        assert_eq!(
            r.samples[0].aligned_track_no,
            Some(3),
            "「长夜将明」在源里排第 3"
        );
    }

    /// 缺轨：源曲目表比本地少一首 ⇒ 那首记为 unmatched（缺轨）。
    #[test]
    fn missing_source_track_is_unmatched() {
        let local = vec![track(1, 1, "晚风", 269), track(2, 2, "西窗烛", 320)];
        let r = compare("晨雾岭", "陆云舟", &local, &tracks(&["晚风"])).expect("应当产出报告");
        assert_eq!(r.paired, 1);
        assert_eq!(r.unmatched, 1, "「西窗烛」源里没有");
        assert_eq!(r.changed, 1);
        assert_eq!(r.samples[0].track_id, 2);
        assert_eq!(r.samples[0].aligned_track_no, None);
    }

    /// 多文件：本地同一专辑里混进一首源里没有的额外曲 ⇒ 只那一首 unmatched，
    /// 其余配对不变（不允许把整组判成错位）。
    #[test]
    fn extra_local_file_is_isolated() {
        let local = vec![
            track(1, 1, "长夜将明", 342),
            track(2, 2, "旅人", 231),
            track(3, 3, "晚风", 269),
            track(9, 9, "附赠访谈", 60),
        ];
        let r = compare(
            "晨雾岭",
            "陆云舟",
            &local,
            &tracks(&["长夜将明", "旅人", "晚风"]),
        )
        .expect("应当产出报告");
        assert_eq!(r.paired, 3, "三首正片照常配上");
        assert_eq!(r.moved, 0);
        assert_eq!(r.unmatched, 1, "源里没有「附赠访谈」");
        assert_eq!(r.samples[0].track_id, 9);
        assert_eq!(r.samples[0].aligned_track_no, None);
    }

    /// 平铺库：没有轨号 / 只有一首 ⇒ 一律不出报告（逐曲路径完全不变）。
    #[test]
    fn flat_library_produces_no_report() {
        let mut no_track_no = vec![track(1, 1, "晚风", 269), track(2, 2, "西窗烛", 320)];
        for t in &mut no_track_no {
            t.meta.track_no = None;
        }
        assert!(compare("晨雾岭", "陆云舟", &no_track_no, &tracks(&["晚风"])).is_none());

        let single = vec![track(1, 1, "晚风", 269)];
        assert!(compare("晨雾岭", "陆云舟", &single, &tracks(&["晚风"])).is_none());

        // 没有专辑名（平铺库的另一形态）
        let mut no_album = vec![track(1, 1, "晚风", 269), track(2, 2, "西窗烛", 320)];
        for t in &mut no_album {
            t.meta.album = None;
        }
        assert!(compare("", "", &no_album, &tracks(&["晚风"])).is_none());
    }

    /// 源没给曲目表（Discogs 不可用）⇒ 不出报告，不凭空造分歧。
    #[test]
    fn no_source_tracklist_produces_no_report() {
        let local = vec![track(1, 1, "晚风", 269), track(2, 2, "西窗烛", 320)];
        assert!(compare("晨雾岭", "陆云舟", &local, &[]).is_none());
    }

    /// 分组：同一张专辑归一组（简繁/大小写归一），不同专辑各一组，
    /// 且平铺库条目被跳过。
    #[test]
    fn compare_groups_merges_normalized_album_and_skips_flat() {
        let entry = |id: i64, no: u32, album: &str| Entry {
            track_id: id,
            album: album.into(),
            album_artist: "陆云舟".into(),
            local: track(id, no, &format!("曲{id}"), 200),
            source_tracks: tracks(&["曲1", "曲2"]),
        };
        let entries = vec![
            entry(1, 1, "晨雾岭"),
            entry(2, 2, "晨霧嶺"), // 简繁不同写法：归一到同一组
            entry(3, 1, "春街雨"),
            entry(5, 2, "春街雨"),
            // 平铺库：没有专辑名
            Entry {
                track_id: 4,
                album: "  ".into(),
                album_artist: String::new(),
                local: track(4, 1, "曲4", 200),
                source_tracks: tracks(&["曲4"]),
            },
        ];
        let groups = compare_groups(&entries);
        assert_eq!(groups.len(), 2, "简繁写法必须归到同一组：{groups:?}");
        let first = groups
            .iter()
            .find(|g| g.track_ids.contains(&1))
            .expect("第一组必须含 track 1");
        assert_eq!(first.track_ids, vec![1, 2]);
        assert_eq!(first.report.tracks, 2);
        assert!(
            groups.iter().all(|g| !g.track_ids.contains(&4)),
            "平铺库条目不得参与"
        );
    }

    /// #777 R1：分组键含 `album_artist` —— 同名但艺人不同的两张专辑必须各成一组。
    ///
    /// 变异（分组键只留 album、去掉 `album_artist`）下四首并成一组、`groups.len()==1`，
    /// 报告里的艺人也挂错（顾清和那张被记成陆云舟）：本用例红。
    #[test]
    fn compare_groups_keeps_same_album_with_distinct_artists_apart() {
        let entry = |id: i64, no: u32, artist: &str| Entry {
            track_id: id,
            album: "晨雾岭".into(),
            album_artist: artist.into(),
            local: track(id, no, &format!("曲{id}"), 200),
            source_tracks: tracks(&["曲1", "曲2"]),
        };
        let entries = vec![
            entry(1, 1, "陆云舟"),
            entry(2, 2, "陆云舟"),
            entry(3, 1, "顾清和"),
            entry(4, 2, "顾清和"),
        ];
        let groups = compare_groups(&entries);
        assert_eq!(
            groups.len(),
            2,
            "同名但艺人不同的两张专辑不得并成一组：{groups:?}"
        );
        for (artist, ids) in [("陆云舟", vec![1, 2]), ("顾清和", vec![3, 4])] {
            let g = groups
                .iter()
                .find(|g| g.track_ids == ids)
                .unwrap_or_else(|| panic!("{artist} 那张专辑必须自成一组成员 {ids:?}：{groups:?}"));
            assert_eq!(g.report.album_artist, artist, "组报告必须带本组艺人");
            assert_eq!(g.report.tracks, 2, "每组只算自己的两首");
        }
    }

    fn shadow_payload(
        album: &str,
        artist: &str,
        tracks: u64,
        changed: u64,
        unmatched: u64,
    ) -> serde_json::Value {
        serde_json::json!({
            "album": album,
            "album_artist": artist,
            "tracks": tracks,
            "paired": tracks - unmatched,
            "moved": changed - unmatched,
            "unmatched": unmatched,
            "changed": changed,
            "samples": [],
        })
    }

    /// #802 / #15 AC2：跨组汇总必须**按组去重**。
    ///
    /// 同一张专辑 3 首各带一份同样的报告（生产路径就是这么贴的），汇总仍算 1 组；
    /// 变异（删掉 `seen` 去重、改成逐首相加）下 `groups=3`、`changed=9`，本用例红。
    #[test]
    fn summary_counts_each_group_once_even_when_pasted_on_every_track() {
        let items = vec![
            serde_json::json!({"track_id": 1, "album_shadow": shadow_payload("晨雾岭", "陆云舟", 4, 3, 1)}),
            serde_json::json!({"track_id": 2, "album_shadow": shadow_payload("晨雾岭", "陆云舟", 4, 3, 1)}),
            serde_json::json!({"track_id": 3, "album_shadow": shadow_payload("晨雾岭", "陆云舟", 4, 3, 1)}),
            // 另一张专辑：2 首、1 条会变、0 未匹配
            serde_json::json!({"track_id": 4, "album_shadow": shadow_payload("春街雨", "陆云舟", 2, 1, 0)}),
            // 没有 album_shadow 的项（平铺库 / legacy 档）必须被忽略
            serde_json::json!({"track_id": 9, "proposals": []}),
        ];
        let s = summarize_payloads(&items).expect("有两个组必须给出汇总");
        assert_eq!(s.groups, 2, "三首同组只算一组：{s:?}");
        assert_eq!(s.tracks, 6);
        assert_eq!(s.changed, 4, "同组的 changed 不得被乘 3：{s:?}");
        assert_eq!(s.unmatched, 1, "只有第一组有 1 条未匹配：{s:?}");
    }

    /// #802：分组键含 `album_artist`（与 `compare_groups` 同一口径）。
    ///
    /// 同名不同艺人的两张专辑必须算两组，否则款数会被并成一组。
    #[test]
    fn summary_keeps_same_album_with_distinct_artists_apart() {
        let items = vec![
            serde_json::json!({"track_id": 1, "album_shadow": shadow_payload("晨雾岭", "陆云舟", 3, 3, 0)}),
            serde_json::json!({"track_id": 2, "album_shadow": shadow_payload("晨雾岭", "顾清和", 2, 1, 1)}),
        ];
        let s = summarize_payloads(&items).expect("两张专辑两个组");
        assert_eq!(s.groups, 2, "同名但艺人不同不得并成一组：{s:?}");
        assert_eq!(s.tracks, 5);
        assert_eq!(s.changed, 4);
        assert_eq!(s.unmatched, 1);
    }

    /// #802：没有任何组的报告 ⇒ `None`（`legacy` 档不加这个键的前提）。
    #[test]
    fn summary_is_absent_without_any_group_report() {
        assert!(summarize_payloads(&[]).is_none());
        let flat = vec![
            serde_json::json!({"track_id": 1, "proposals": []}),
            serde_json::json!({"track_id": 2, "ok": false, "error": true}),
        ];
        assert!(summarize_payloads(&flat).is_none(), "没有组就不该有汇总");
    }

    /// #790 验收 3：「现行错误数」运行期算不出来，汇总必须带上这条说明码。
    ///
    /// 变异（把 `note` 填成空串 / 别的码）下本用例红。界面靠这个稳定码补文案，
    /// 所以它必须是**契约的一部分**，不能只写在文档里。
    #[test]
    fn summary_carries_the_offline_only_note() {
        let items = vec![serde_json::json!({
            "track_id": 1,
            "album_shadow": shadow_payload("晨雾岭", "陆云舟", 4, 3, 1),
        })];
        let s = summarize_payloads(&items).expect("有一组就必须有汇总");
        assert_eq!(
            s.note, NOTE_CURRENT_ERRORS_OFFLINE_ONLY,
            "汇总必须说明「现行错误数」只在离线 mt-eval shadow 给得出：{s:?}"
        );
    }

    /// #777 R1：组内**只要有一首**没轨号，整组就不出报告（口径是「全部有轨号」）。
    ///
    /// `flat_library_produces_no_report` 只覆盖「整组都没有轨号」，所以把
    /// `album_structured` 的 `.all(` 改成 `.any(` 时它仍绿；本用例补上缺的那一半，
    /// 且同时钉住生产路径（`compare_groups` 不为该组产出报告）。
    #[test]
    fn partially_numbered_group_produces_no_report() {
        let mut unnumbered = track(2, 2, "西窗烛", 320);
        unnumbered.meta.track_no = None;
        let local = vec![track(1, 1, "晚风", 269), unnumbered.clone()];
        assert!(
            compare("晨雾岭", "陆云舟", &local, &tracks(&["晚风", "西窗烛"])).is_none(),
            "组内有一首没轨号 ⇒ 整组不参与影子比对"
        );

        let entries = vec![
            Entry {
                track_id: 1,
                album: "晨雾岭".into(),
                album_artist: "陆云舟".into(),
                local: track(1, 1, "晚风", 269),
                source_tracks: tracks(&["晚风", "西窗烛"]),
            },
            Entry {
                track_id: 2,
                album: "晨雾岭".into(),
                album_artist: "陆云舟".into(),
                local: unnumbered,
                source_tracks: tracks(&["晚风", "西窗烛"]),
            },
        ];
        assert!(
            compare_groups(&entries).is_empty(),
            "轨号不全的组不该产出报告"
        );
    }

    /// #810：`v2` 档的对齐结论 —— 轨号整体错位时，每首对到源曲目表的哪一首。
    ///
    /// 变异（把 `align_conclusions` 换成「位置即配对」）下第 1 首的
    /// `source_track_no` 会变成 1（曲2），本用例红。
    #[test]
    fn align_conclusions_maps_shifted_group_to_source_positions() {
        let entry = |id: i64, title: &str, no: u32| Entry {
            track_id: id,
            album: "晨雾岭".into(),
            album_artist: "陆云舟".into(),
            local: track(id, no, title, 200),
            source_tracks: tracks(&["曲2", "曲3", "曲1"]),
        };
        let entries = vec![entry(1, "曲1", 1), entry(2, "曲2", 2), entry(3, "曲3", 3)];
        let map = align_conclusions(&entries);
        assert_eq!(map.pairs.len(), 3, "三首都必须配上：{map:?}");
        assert_eq!(
            map.pairs.get(&1),
            Some(&Alignment {
                source_track_no: 3,
                source_disc_no: None,
                source_title: "曲1".into(),
                source_artist: None,
                source_album: None,
            }),
            "「曲1」在源里排第 3"
        );
        assert_eq!(map.pairs.get(&2).map(|a| a.source_track_no), Some(1));
        assert_eq!(map.pairs.get(&3).map(|a| a.source_track_no), Some(2));
    }

    /// #812：对齐结论带上**对齐到的那一行**的源字段（艺术家 / 专辑名）。
    ///
    /// 变异（`Alignment` 只带曲名，或从别的行取源字段）下本用例红。
    #[test]
    fn align_conclusions_carries_the_aligned_row_source_fields() {
        let entry = |id: i64, title: &str, no: u32| Entry {
            track_id: id,
            album: "晨雾岭".into(),
            album_artist: "陆云舟".into(),
            local: track(id, no, title, 200),
            // 源顺序反过来 ⇒ 两首各对到不同的一行，两行的源字段也不同。
            source_tracks: vec![
                SourceTrack {
                    title: "曲2".into(),
                    artist: Some("发行甲".into()),
                    album: Some("专辑甲".into()),
                    track_no: None,
                    disc_no: None,
                },
                SourceTrack {
                    title: "曲1".into(),
                    artist: Some("发行乙".into()),
                    album: Some("专辑乙".into()),
                    track_no: None,
                    disc_no: None,
                },
            ],
        };
        let entries = vec![entry(1, "曲1", 1), entry(2, "曲2", 2)];
        let map = align_conclusions(&entries);
        let first = map.pairs.get(&1).expect("第 1 首必须配上");
        assert_eq!(first.source_track_no, 2, "「曲1」在源里排第 2");
        assert_eq!(
            first.source_artist.as_deref(),
            Some("发行乙"),
            "艺术家必须取**同一行**的源字段"
        );
        assert_eq!(
            first.source_album.as_deref(),
            Some("专辑乙"),
            "专辑名必须取**同一行**的源字段"
        );
        let second = map.pairs.get(&2).expect("第 2 首必须配上");
        assert_eq!(second.source_track_no, 1);
        assert_eq!(second.source_artist.as_deref(), Some("发行甲"));
    }

    /// #810：没配上的曲目（源里没有）不进结论表 —— 不知道该对到哪一首就不要猜。
    /// 平铺库（无专辑结构）同样进不去。
    #[test]
    fn align_conclusions_skips_unmatched_and_flat_library() {
        let entries = vec![
            Entry {
                track_id: 1,
                album: "晨雾岭".into(),
                album_artist: "陆云舟".into(),
                local: track(1, 1, "晚风", 269),
                source_tracks: tracks(&["晚风"]),
            },
            Entry {
                track_id: 2,
                album: "晨雾岭".into(),
                album_artist: "陆云舟".into(),
                local: track(2, 2, "西窗烛", 320),
                source_tracks: tracks(&["晚风"]),
            },
        ];
        let map = align_conclusions(&entries);
        assert_eq!(
            map.pairs.get(&1).map(|a| a.source_track_no),
            Some(1),
            "「晚风」对到源第 1 首"
        );
        assert!(
            map.considered.contains(&2),
            "组内参与过对齐的曲目必须记进 considered（与「配上」分开）：{map:?}"
        );
        assert!(
            !map.pairs.contains_key(&2),
            "源里没有的曲目不得进结论表：{map:?}"
        );

        let flat = vec![Entry {
            track_id: 9,
            album: "晨雾岭".into(),
            album_artist: "陆云舟".into(),
            local: LocalTrack {
                track_id: 9,
                meta: TrackMeta {
                    track_no: None,
                    ..track(9, 1, "散曲", 100).meta
                },
            },
            source_tracks: tracks(&["散曲"]),
        }];
        assert_eq!(
            align_conclusions(&flat),
            Conclusions::default(),
            "平铺库不得产生 v2 结论，也不得算「参与过对齐」"
        );
    }

    /// #793（父单 #13 验收 4）：大库影子对齐的耗时上界。
    ///
    /// 造 20 张专辑 × 20 首 = 400 首（全带专辑结构与轨号、一份源曲目表），
    /// 跑一次 [`compare_groups`] —— 生产批量路径 `annotate_album_shadow` 调的就是它，
    /// 影子对齐的成本主要在这里（分组是线性查找 × 组数，再对每组跑一次匈牙利）。
    ///
    /// 上界取 debug 构建实测值（见 `UPPER_BOUND_MS` 注释）的约 5 倍：
    /// 门禁机器是 Docker 里的 debug 构建，比 release 慢得多，上界按 debug 实测定、
    /// 不是会随机假红的紧值。若哪天有人把分组退化成平方、或把 `mt_core::align`
    /// 换成显著更贵的算法，这道上界会先红 —— 那时按 #793 的要求另开单优化，
    /// 不在本用例里改实现。
    #[test]
    fn large_library_shadow_alignment_within_time_bound() {
        use std::time::{Duration, Instant};

        fn build(albums: usize, per_album: usize) -> Vec<Entry> {
            let mut out = Vec::with_capacity(albums * per_album);
            let mut id = 1i64;
            for a in 0..albums {
                let album = format!("专辑{a:02}");
                let artist = format!("艺人{a:02}");
                let titles: Vec<String> =
                    (0..per_album).map(|t| format!("曲{a:02}-{t:02}")).collect();
                let source_tracks: Vec<SourceTrack> = titles
                    .iter()
                    .map(|s| SourceTrack {
                        title: s.clone(),
                        artist: Some(artist.clone()),
                        album: Some(album.clone()),
                        track_no: None,
                        disc_no: None,
                    })
                    .collect();
                for (t, title) in titles.iter().enumerate() {
                    let mut meta = track(id, (t + 1) as u32, title, 200).meta;
                    meta.album = Some(album.clone());
                    meta.artist = Some(artist.clone());
                    out.push(Entry {
                        track_id: id,
                        album: album.clone(),
                        album_artist: artist.clone(),
                        local: LocalTrack { track_id: id, meta },
                        source_tracks: source_tracks.clone(),
                    });
                    id += 1;
                }
            }
            out
        }

        let entries = build(20, 20);
        assert_eq!(entries.len(), 400, "夹具应为 20 专辑 × 20 首 = 400 首");

        // 预热：排除首次 Lazy 初始化 / 代码页冷启动，计时只量稳态对齐成本。
        let _ = compare_groups(&entries);
        let t0 = Instant::now();
        let groups = compare_groups(&entries);
        let elapsed = t0.elapsed();
        assert_eq!(groups.len(), 20, "20 张专辑应各成一组");
        assert_eq!(
            groups.iter().map(|g| g.track_ids.len()).sum::<usize>(),
            400,
            "400 首都应参与对齐"
        );
        eprintln!("SHADOW_PERF_400={}ms", elapsed.as_millis());

        // debug 实测（rust:1.96 容器、本仓库 CI 机）400 首约 1.4 秒（连续 4 次
        // 1.361 / 1.390 / 1.408 / 1.452s）；上界 7000ms ≈ 实测的 5 倍，留出慢机器 /
        // 调度抖动余量，正常机器上连跑不会假红。若有人把分组退化成平方、
        // 或把 `mt_core::align` 换成显著更贵的算法，这道上界会先红 —— 那时按 #793
        // 另开优化单，不要在本用例里放宽上界。
        const UPPER_BOUND_MS: u128 = 7000;
        assert!(
            elapsed < Duration::from_millis(UPPER_BOUND_MS as u64),
            "400 首影子对齐耗时 {elapsed:?} 超过上界 {UPPER_BOUND_MS}ms（debug 实测约 5 倍）；\
             若明显超线性，按 #793 另开优化单，不要在本用例里放宽上界"
        );
    }
}
