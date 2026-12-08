//! 从文件名 / 目录结构推断标签。
//!
//! 用途：很多文件的标签是空的（转存时被剥掉），但文件名和目录名里有信息。
//! 这里把它们**猜**出来——猜的，不是查数据库查出来的：
//!
//! - 纯本地、零网络、瞬间完成（刮削要联网查 MusicBrainz/Discogs）；
//! - **只在没有标签时用**，绝不覆盖已有标签；
//! - 拆不准宁可不拆（`屋顶-周杰伦_温岚.wma` 整体当标题，别猜出个假歌手）；
//! - 每个字段带置信度，调用方可以只采纳高置信度的。
//!
//! 真实例子（都来自本机曲库）：
//!
//! | 路径 | 结果 |
//! |---|---|
//! | `周杰伦 - 不爱我就拉倒.wma` | artist=周杰伦, title=不爱我就拉倒 |
//! | `- 粤韵风华.flac` | title=粤韵风华（剥掉前导 `- `） |
//! | `-Jason嘉- - 思念成风飘向你.flac` | artist=Jason嘉, title=思念成风飘向你 |
//! | `我是如此相信-《天火》电影主题曲.wma` | title=我是如此相信, comment=《天火》电影主题曲 |
//! | `屋顶-周杰伦_温岚.wma` | title=屋顶-周杰伦_温岚（没有可靠分隔符，不拆） |
//! | `Beyond/Beyond (15) - 黄家驹原作精选/01 - 旧日的足迹.flac` | artist=Beyond, album=黄家驹原作精选, track_no=1 |

use crate::model::TagSet;

/// 置信度：0..1。调用方按阈值采纳（建议 ≥0.6 才写库）。
#[derive(Debug, Clone, PartialEq)]
pub struct Inferred {
    pub tags: TagSet,
    /// 整体置信度（取各字段里最低的那个）
    pub confidence: f32,
    /// 哪些字段是推断出来的（便于界面标「推断值」）
    pub fields: Vec<&'static str>,
}

/// 目录名里这些词说明它是「合集」而不是专辑名，不能当 album。
const NOT_ALBUM: &[&str] = &[
    "其他单曲",
    "未收录的单曲",
    "单曲",
    "杂项",
    "新建文件夹",
    "music",
    "音乐",
    "下载",
    "downloads",
    "各种",
];

/// 从相对路径推断。`rel` 用 `/` 或 `\` 分隔都行。
pub fn from_rel_path(rel: &str) -> Inferred {
    let rel = rel.replace('\\', "/");
    let segs: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let Some(file_name) = segs.last().copied() else {
        return Inferred {
            tags: TagSet::default(),
            confidence: 0.0,
            fields: Vec::new(),
        };
    };

    let stem = strip_ext(file_name);
    let mut tags = TagSet::default();
    let mut conf: Vec<(&'static str, f32)> = Vec::new();

    // 纯 ID 文件名（抓取残留）不推：推出来只会是「1754827482118493005_video」
    // 这种垃圾标题，写进库比空着更糟
    if looks_like_id(stem) {
        return Inferred {
            tags: TagSet::default(),
            confidence: 0.0,
            fields: Vec::new(),
        };
    }

    // —— 1) 音轨号：`01 - xxx` / `01. xxx` / `01 xxx` / `1-01 xxx` ——
    let (track_no, after_track) = split_track_no(stem);
    if let Some(n) = track_no {
        tags.track_no = Some(n);
        conf.push(("track_no", 0.8));
    }
    // —— 1b) 碟号：文件名前缀 `1-07` 的盘号 ——
    // `split_track_no` 把 `1-07` 解读成「音轨 7」并把 1 丢掉；多碟专辑里
    // CD1-07 与 CD2-07 因此完全等价。这里把盘号收回 `disc_no`。
    // 只在**已经认出音轨号**时才取盘号：`2020-01-01 现场` 这类日期不会被当盘号。
    if track_no.is_some()
        && let Some(d) = disc_no_from_stem(stem)
    {
        tags.disc_no = Some(d);
        conf.push(("disc_no", 0.6));
    }

    // —— 2) 拆「艺术家 - 标题」——
    let (artist, title, title_conf) = split_artist_title(after_track);
    if let Some(a) = artist {
        tags.artist = Some(a);
        conf.push(("artist", 0.7));
    }
    // 标题里可能还残留曲号：`周杰伦 - 01.可爱女人`（艺术家在前、曲号在后）
    let (inner_no, title_clean) = split_track_no(&title);
    if tags.track_no.is_none()
        && let Some(n) = inner_no
    {
        tags.track_no = Some(n);
        conf.push(("track_no", 0.8));
    }
    tags.title = Some(title_clean.to_string());
    conf.push(("title", title_conf));

    // —— 2b) 合作艺人 `feat. XXX` / `prod.by XXX` → 挪到注释 ——
    // 真实库里的写法五花八门：`冰feat.魏彤德莱`、`Faith _feat. Laura White_`、
    // `Cry For Me (feat. Ami)`。留在标题里会让人搜「冰」搜不到。
    if let Some(feat) = split_feat(tags.title.as_deref().unwrap_or("")) {
        tags.title = Some(feat.0);
        if tags.comment.is_none() {
            tags.comment = Some(feat.1);
            conf.push(("comment", 0.55));
        }
    }

    // —— 2c) 标题两端的残留分隔符（`_` `-` 空格）——
    if let Some(t) = tags.title.take() {
        let t = t
            .trim()
            .trim_matches(['_', '-', ' ', '.'])
            .trim()
            .to_string();
        tags.title = if t.is_empty() { None } else { Some(t) };
    }

    // —— 3) 副标题 `-《…》` / `(Live)` 之类，单独放 comment ——
    if let Some((main, sub)) = split_subtitle(tags.title.as_deref().unwrap_or("")) {
        tags.title = Some(main);
        tags.comment = Some(sub);
        conf.push(("comment", 0.5));
    }

    // —— 4) 专辑：最近一级目录名（跳过「其他单曲」这类合集名）——
    // 分片目录（CD1 / Disc 2 / DVD1 / 第1碟）同时给出**碟号**：取离文件最近的一级。
    // 没有数字的分片目录名（`Disc`）不算碟号 —— 只有明确数字才写。
    if segs.len() >= 2 {
        let mut d = segs.len() - 2;
        loop {
            if !is_disc_dir(segs[d]) {
                break;
            }
            if tags.disc_no.is_none()
                && let Some(n) = disc_number(segs[d])
            {
                tags.disc_no = Some(n);
                conf.push(("disc_no", 0.6));
            }
            if d == 0 {
                break;
            }
            d -= 1;
        }
    }
    if segs.len() >= 2 {
        // 分片目录（CD1 / Disc 2 / DVD1 / 第1碟）不是专辑名：再往上走一层。
        // 否则多碟/现场专辑的 album 会变成「CD3」，专辑分组全乱，
        // 刮削还会因为「专辑不可用」把源的录音室专辑盖上去。
        let mut idx = segs.len() - 2;
        while idx > 0 && is_disc_dir(segs[idx]) {
            idx -= 1;
        }
        let parent = segs[idx];
        if let Some(album) = album_from_dir(parent) {
            tags.album = Some(album);
            conf.push(("album", 0.55));
        }
        // 目录形如「艺术家 - 专辑」时也能补 artist
        if tags.artist.is_none()
            && let Some((a, _)) = split_dir_artist_album(parent)
        {
            tags.artist = Some(a);
            conf.push(("artist", 0.5));
        }
    }

    // —— 5) 年份：目录名或文件名里的 `(2015)` / `[2015]` ——
    let hay = format!("{} {}", segs.join("/"), stem);
    if let Some(y) = find_year(&hay) {
        tags.year = Some(y);
        conf.push(("year", 0.6));
    }

    // 取平均而不是最小值：字段多、每个都中等可信，不该被最弱那个一票否决
    let confidence = if conf.is_empty() {
        0.0
    } else {
        conf.iter().map(|(_, c)| *c).sum::<f32>() / conf.len() as f32
    };

    // 来源标记：全库的 SQL 靠 `extras_json LIKE '%InferredFrom%'` 判断
    // 「这条是推断的、还没被刮削」。少了它，推断值会被当成真实标签，
    // 「谁需要刮削」的查询就会漏掉这些曲目。
    if tags.title.is_some() || tags.artist.is_some() || tags.album.is_some() {
        tags.extras
            .insert("InferredFrom".to_string(), "filename".to_string());
    }
    let fields: Vec<&'static str> = conf.iter().map(|(f, _)| *f).collect();
    Inferred {
        tags,
        confidence: if conf.is_empty() { 0.0 } else { confidence },
        fields,
    }
}

fn strip_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// `01 - 标题` → (Some(1), "标题")；`1-01 标题` → (Some(1), "标题")
fn split_track_no(stem: &str) -> (Option<u32>, &str) {
    let s = stem.trim_start();
    let mut digits = 0usize;
    for ch in s.chars() {
        if ch.is_ascii_digit() && digits < 3 {
            digits += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return (None, stem);
    }
    let (num, rest) = s.split_at(digits);
    // 只有明确的分隔符才算音轨号：`-` `.` `、` `_`；
    // 或者「两位以内的数字 + 一个空格」（`01 Song`）。
    // 三位以上的数字后面跟空格，多半是名字的一部分——
    // 真实案例：`163 braces - 小船.flac` 的 163 是乐队名，不是音轨号。
    let rest_trim = rest.trim_start();
    let explicit_sep = rest_trim.starts_with(['-', '.', '、', '_']);
    let space_sep = digits <= 2 && rest.starts_with(' ') && !rest_trim.is_empty();
    if !explicit_sep && !space_sep {
        return (None, stem);
    }
    // `1-01 标题`：盘号-音轨号
    let mut n = num.parse::<u32>().ok();
    let mut tail = rest_trim
        .trim_start_matches(['-', '.', '、', '_', ' '])
        .trim();
    if let Some(pos) = tail.find([' ', '-', '.'])
        && let Ok(second) = tail[..pos].parse::<u32>()
        && second < 100
        && tail[..pos].chars().all(|c| c.is_ascii_digit())
    {
        n = Some(second);
        tail = tail[pos..]
            .trim_start_matches(['-', '.', '、', '_', ' '])
            .trim();
    }
    if tail.is_empty() {
        return (n, stem);
    }
    (n, tail)
}

/// 文件名看起来只是个 ID / 抓取残留（`1754827482118493005_video.mp3`）。
///
/// 这类名字推不出任何有意义的信息，强行当标题写进库只会污染列表。
fn looks_like_id(stem: &str) -> bool {
    let chars: Vec<char> = stem.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.is_empty() {
        return false;
    }
    let digits = chars.iter().filter(|c| c.is_ascii_digit()).count();
    let letters = chars.iter().filter(|c| c.is_alphabetic()).count();

    // 十六进制哈希（32/40 位，如 0a914ad0b8985d99e2b8a5a298b9c274.mp3）
    let hex_like = chars.len() >= 16 && chars.iter().all(|c| c.is_ascii_hexdigit());
    if hex_like && chars.len().is_multiple_of(8) {
        return true;
    }

    // 连续 10 位以上数字 = 雪花 ID / 时间戳（`1754827482118493005_video`）
    let mut run = 0usize;
    let mut max_run = 0usize;
    for c in &chars {
        if c.is_ascii_digit() {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    if max_run >= 10 {
        return true;
    }
    // 六成以上是数字、字母不超过 3 个 → 也当成 ID
    digits * 10 >= chars.len() * 6 && letters <= 3
}

/// 把「合作艺人」从标题里摘出来：`冰feat.魏彤德莱` → ("冰", "feat.魏彤德莱")
///
/// 只在标题中段（不是开头）出现时才拆，避免把 `Feat. 某某` 这种本来就叫这名的
/// 曲目拆成空标题。
fn split_feat(title: &str) -> Option<(String, String)> {
    let lower = title.to_lowercase();
    const MARKERS: &[&str] = &[
        "feat.",
        "feat ",
        "featuring",
        "prod.by",
        "prod. by",
        "(with ",
        "（with ",
    ];
    let mut best: Option<usize> = None;
    for m in MARKERS {
        if let Some(i) = lower.find(m)
            && i > 0
        {
            best = Some(best.map_or(i, |b: usize| b.min(i)));
        }
    }
    let i = best?;
    let main = title[..i]
        .trim()
        .trim_matches(['_', '-', ' ', '(', '（'])
        .trim();
    let feat = title[i..]
        .trim()
        .trim_matches(['_', '-', ' ', '(', '（', ')', '）'])
        .trim();
    if main.is_empty() || feat.is_empty() {
        return None;
    }
    Some((main.to_string(), feat.to_string()))
}

/// 一条「查询假设」：这个名字可能怎么读。
///
/// 刮削时拿它去 MusicBrainz 查，谁的候选分高用谁。实测（本库 18 个搜不到的
/// 曲目）：整串标题查 0 命中，按假设拆开后 7 个拿到满分命中——
/// 比如 `一千个伤心的理由-张学友-刻骨铭心` 整串查不到，
/// 拆成「歌名-歌手-专辑」立刻 100 分。
#[derive(Debug, Clone, PartialEq)]
pub struct Hypothesis {
    pub title: String,
    pub artist: Option<String>,
    /// 这个假设是怎么来的（日志/界面提示用）
    pub why: &'static str,
}

/// 生成查询假设。第一条永远是「整串当标题」（最保守），后面按分隔符给几种读法。
pub fn hypotheses(rel: &str) -> Vec<Hypothesis> {
    let name = rel.replace('\\', "/");
    let file_name = name.rsplit('/').next().unwrap_or(&name);
    let stem = strip_ext(file_name).trim();
    if stem.is_empty() {
        return Vec::new();
    }

    let mut out = vec![Hypothesis {
        title: stem.to_string(),
        artist: None,
        why: "整串",
    }];

    // `艺术家 - 标题`
    if let Some((a, t)) = stem.split_once(" - ") {
        let (a, t) = (a.trim(), t.trim());
        if !a.is_empty() && !t.is_empty() {
            out.push(Hypothesis {
                title: t.to_string(),
                artist: Some(a.to_string()),
                why: "' - '：艺术家-标题",
            });
        }
    }

    // 连字符连写：`标题-艺术家-专辑` / `标题-艺术家`
    let parts: Vec<&str> = stem
        .split('-')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() == 3 {
        out.push(Hypothesis {
            title: parts[0].to_string(),
            artist: Some(parts[1].to_string()),
            why: "连字符三段：歌名-歌手-专辑",
        });
        out.push(Hypothesis {
            title: parts[1].to_string(),
            artist: Some(parts[0].to_string()),
            why: "连字符三段：歌手-歌名-专辑",
        });
    } else if parts.len() == 2 {
        out.push(Hypothesis {
            title: parts[0].to_string(),
            artist: Some(parts[1].to_string()),
            why: "连字符两段：歌名-歌手",
        });
        out.push(Hypothesis {
            title: parts[1].to_string(),
            artist: Some(parts[0].to_string()),
            why: "连字符两段：歌手-歌名",
        });
    }

    // 去掉「翻自/翻唱/Cover」这类尾巴再试一次（它们会显著拉低匹配）
    if let Some(cut) = [" 翻自", " 翻唱", " Cover", "(Cover)", "（Cover）"]
        .iter()
        .filter_map(|m| stem.find(m))
        .min()
        && cut > 1
    {
        let trimmed = stem[..cut].trim();
        if !trimmed.is_empty() && trimmed != stem {
            out.push(Hypothesis {
                title: trimmed.to_string(),
                artist: None,
                why: "去掉翻唱/封面标记",
            });
        }
    }

    out
}

/// 拆「艺术家 - 标题」。宁可返回整体标题，也不瞎拆。
fn split_artist_title(s: &str) -> (Option<String>, String, f32) {
    let s = s.trim();
    if s.is_empty() {
        return (None, String::new(), 0.0);
    }

    // 前导 `- ` 是很多下载工具留下的垃圾，先剥掉
    let cleaned = s.trim_start_matches(['-', '—', ' ']).trim();
    let base = if cleaned.is_empty() { s } else { cleaned };

    // 候选分隔符：` - `（两侧有空格）最可靠；其次 `－`（全角）
    for sep in [" - ", " – ", " — ", "－"] {
        if let Some((l, r)) = base.split_once(sep) {
            let l = clean_name(l);
            let r = r.trim();
            if !l.is_empty() && !r.is_empty() && l.chars().count() <= 40 {
                // 方向判定：`05.怎么了 - 周杰伦 袁咏琳` 是「序号.歌名 - 歌手」，
                // 左边歌名、右边一串合作歌手。只按「艺术家 - 标题」处理会把歌名
                // 当成歌手（实测库里出现 artist=怎么了 / 我要夏天）。
                // 只在很窄的形态上翻转：右边 2~4 个、每个 2~4 汉字的名字列表，
                // 左边是短中文串。`周杰伦 - 稻香` 右边只有一个名字，不受影响。
                if looks_like_artist_list(r) && is_short_cjk(&l) {
                    return (Some(r.to_string()), l, 0.7);
                }
                return (Some(l), r.to_string(), 0.85);
            }
        }
    }

    // 名字形如 `-Jason嘉- - 标题` 已经在上面命中；这里处理「-名字- 标题」连写
    if let Some((l, r)) = split_leading_dash_name(base) {
        return (Some(l), r, 0.6);
    }

    (None, base.to_string(), 0.9)
}

/// 右边是不是「一串合作歌手」：`周杰伦 袁咏琳` / `周杰伦 梁心颐 杨瑞代`。
///
/// 判定要窄：2~4 个 token，每个 2~4 个汉字（或 2~20 位非汉字的名字）。
/// 歌名极少长成这样，所以拿它当「方向翻转」的信号是安全的。
fn looks_like_artist_list(s: &str) -> bool {
    let toks: Vec<&str> = s.split_whitespace().collect();
    if !(2..=4).contains(&toks.len()) {
        return false;
    }
    toks.iter().all(|t| {
        let n = t.chars().count();
        let cjk = t.chars().all(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
        (cjk && (2..=4).contains(&n)) || (!cjk && (2..=20).contains(&n))
    })
}

/// 左边是不是「短中文串」（标题那侧）：1~10 个汉字，不含空白。
fn is_short_cjk(s: &str) -> bool {
    let n = s.chars().count();
    (1..=10).contains(&n) && s.chars().all(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

/// 从**库根目录名**推一个歌手线索：`02.周杰伦 29张 wma 320kbps (转存即听)` → `周杰伦`。
///
/// 用途：库里大量曲目的文件名/标签都没有歌手（`01. 明明就.wma`），刮削时
/// 「候选歌手与已知歌手是否矛盾」这条校验就无从比较，翻唱版容易混进来。
/// 库根目录名往往就是歌手名，可以当兜底线索。
///
/// 判定要保守——**推错比不推更糟**（会拦掉正确的建议），所以：
/// - 先剥序号前缀、括号内容；
/// - 取第一个词；
/// - 汉字要求 2~6 字，非汉字要求 2~30 位；
/// - 含格式/容量关键词（wma/mp3/flac/ape/无损/320kbps…）一律拒绝。
pub fn artist_hint_from_root(root_basename: &str) -> Option<String> {
    const FORMAT_WORDS: &[&str] = &[
        "wma", "mp3", "flac", "ape", "m4a", "aac", "wav", "320", "128", "kbps", "无损", "格式",
        "合集", "精选", "专辑", "cd", "disc",
    ];
    let mut s = root_basename.trim().to_string();
    // 括号内容（`(转存即听)` / `【无损FLAC格式】`）先去掉
    for (open, close) in [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')] {
        while let (Some(a), Some(b)) = (s.find(open), s.rfind(close)) {
            if b <= a {
                break;
            }
            s = format!("{}{}", &s[..a], &s[b + close.len_utf8()..]);
        }
    }
    // 序号前缀：`02.` / `02 ` / `02 - `
    let s = s.trim();
    let s = match s.find(|c: char| !c.is_ascii_digit()) {
        Some(i) if i > 0 => s[i..].trim_start_matches(['.', '-', '_', ' ', '、']),
        _ => s,
    };
    let first = s.split_whitespace().next()?.trim();
    if first.is_empty() {
        return None;
    }
    let lower = first.to_lowercase();
    if FORMAT_WORDS.iter().any(|w| lower.contains(w)) {
        return None;
    }
    // 纯数字（`12`、`320`）不是歌手名
    if first.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n = first.chars().count();
    let all_cjk = first
        .chars()
        .all(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
    let ok = if all_cjk {
        (2..=6).contains(&n)
    } else {
        (2..=30).contains(&n) && !first.contains(['/', '\\', '|'])
    };
    if ok { Some(first.to_string()) } else { None }
}

/// `-Jason嘉- 思念成风` → ("Jason嘉", "思念成风")
fn split_leading_dash_name(s: &str) -> Option<(String, String)> {
    if !s.starts_with('-') {
        return None;
    }
    let rest = &s[1..];
    let end = rest.find('-')?;
    let name = rest[..end].trim();
    let title = rest[end + 1..].trim_start_matches(['-', ' ']).trim();
    if name.is_empty() || title.is_empty() || name.chars().count() > 30 {
        return None;
    }
    Some((name.to_string(), title.to_string()))
}

fn clean_name(s: &str) -> String {
    s.trim()
        .trim_start_matches(['-', '—', '_'])
        .trim_end_matches(['-', '—', '_'])
        .trim()
        .to_string()
}

/// 副标题：`我是如此相信-《天火》电影主题曲` → ("我是如此相信", "《天火》电影主题曲")
fn split_subtitle(title: &str) -> Option<(String, String)> {
    for marker in ["-《", "-(", "-（", " (Live)", "(Live)", " (feat", "（feat"] {
        if let Some(i) = title.find(marker) {
            if i == 0 {
                return None;
            }
            let main = title[..i].trim().to_string();
            let sub = title[i..].trim_start_matches(['-', ' ']).trim().to_string();
            if !main.is_empty() && !sub.is_empty() {
                return Some((main, sub));
            }
        }
    }
    None
}

/// 目录名 → 专辑名。合集/占位目录返回 None。
/// 分片目录名：CD1 / Disc 2 / Disk3 / DVD1 / 第1碟 / 碟2。
///
/// 这类名字是「一张多碟专辑的第几张」，不是专辑名。推断专辑时要跳过它们。
pub fn is_disc_dir(dir: &str) -> bool {
    disc_number(dir).is_some()
}

/// 分片目录名里的碟号：`CD1` → 1、`Disc 2` → 2、`Disk3` → 3、`第1碟` → 1、`碟2` → 2。
///
/// 与 [`is_disc_dir`] 同一套归一化（trim / 去空白 / 小写 / 去尾部 `.`），
/// 不满足形态一律 `None` —— 猜错碟号会把整张专辑的归类弄乱。
pub fn disc_number(dir: &str) -> Option<u32> {
    let d: String = dir
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if d.is_empty() {
        return None;
    }
    for prefix in ["cd", "disc", "disk", "dvd", "第", "碟"] {
        if let Some(rest) = d.strip_prefix(prefix) {
            let rest = rest.trim_end_matches('碟').trim_end_matches('.');
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return rest.parse::<u32>().ok();
            }
        }
    }
    None
}

/// 文件名前缀 `盘-轨` 里的盘号：`1-07 标题` → 1、`2-03.标题` → 2。
///
/// 只认「1–2 位数字 + `-` + 1–3 位数字 + 明确分隔符」这一种形态：
/// `2020-01-01 现场`（日期）与 `163 braces`（乐队名）都不会被当盘号。
fn disc_no_from_stem(stem: &str) -> Option<u32> {
    let s = stem.trim_start();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i < 2 {
        i += 1;
    }
    if i == 0 || i >= bytes.len() || bytes[i] != b'-' {
        return None;
    }
    let disc = s[..i].parse::<u32>().ok()?;
    let start = i + 1;
    let mut j = start;
    while j < bytes.len() && bytes[j].is_ascii_digit() && j - start < 3 {
        j += 1;
    }
    if j == start {
        return None;
    }
    let rest = &s[j..];
    let rest_trim = rest.trim_start();
    let explicit_sep = rest_trim.starts_with(['-', '.', '、', '_']);
    let space_sep = rest.starts_with(' ') && !rest_trim.is_empty() && j - start <= 2;
    if !explicit_sep && !space_sep {
        return None;
    }
    Some(disc)
}

fn album_from_dir(dir: &str) -> Option<String> {
    let d = dir.trim();
    if d.is_empty() || d.starts_with('.') {
        return None;
    }
    if NOT_ALBUM.iter().any(|w| d.eq_ignore_ascii_case(w)) {
        return None;
    }
    // `Beyond (15) - 黄家驹原作精选` → 取 ` - ` 后面的部分当专辑；
    // 但 `周杰伦 - 其他单曲` 的右半是合集名，那就不是专辑名，直接放弃
    if let Some((left, right)) = d.split_once(" - ") {
        let right = right.trim();
        if right.is_empty()
            || left.chars().count() > 40
            || NOT_ALBUM.iter().any(|w| right.eq_ignore_ascii_case(w))
        {
            return None;
        }
        return Some(right.to_string());
    }
    let d = d
        .trim_start_matches(['[', '【'])
        .trim_end_matches([']', '】'])
        .trim();
    if d.is_empty() {
        None
    } else {
        Some(d.to_string())
    }
}

/// `Beyond (15) - 黄家驹原作精选` → ("Beyond", "黄家驹原作精选")
fn split_dir_artist_album(dir: &str) -> Option<(String, String)> {
    let (l, r) = dir.split_once(" - ")?;
    let artist = clean_name(l.split(" (").next().unwrap_or(l));
    let album = r.trim();
    if artist.is_empty() || album.is_empty() {
        return None;
    }
    // 左边是日期或纯数字时不是歌手——真实案例：
    // `2007.08.13 - 不能说的秘密 原声带` 的 2007.08.13 是发行日期
    if looks_like_date_or_number(&artist) {
        return None;
    }
    Some((artist, album.to_string()))
}

/// 形如 `2007.08.13` / `2011-11-11` / `1998` / 纯数字：不是歌手名。
fn looks_like_date_or_number(s: &str) -> bool {
    let digits = s.chars().filter(|c| c.is_ascii_digit()).count();
    let others = s.chars().filter(|c| !c.is_ascii_digit()).count();
    if others == 0 {
        return true; // 纯数字
    }
    // 数字占多数、且其余只有日期分隔符
    digits >= 4
        && s.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '/' | '年' | '月' | '日'))
}

/// 找年份：`(2015)` `[1998]` `2015年`，范围 1900..2100。
fn find_year(s: &str) -> Option<i32> {
    let bytes: Vec<char> = s.chars().collect();
    for i in 0..bytes.len().saturating_sub(3) {
        if !bytes[i].is_ascii_digit() {
            continue;
        }
        let cand: String = bytes[i..i + 4].iter().collect();
        if let Ok(y) = cand.parse::<i32>()
            && (1900..2100).contains(&y)
        {
            let before_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
            let after_ok = bytes
                .get(i + 4)
                .map(|c| !c.is_ascii_digit())
                .unwrap_or(true);
            if before_ok && after_ok {
                return Some(y);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(rel: &str) -> TagSet {
        from_rel_path(rel).tags
    }

    #[test]
    fn splits_artist_and_title() {
        let tags = t("周杰伦 - 不爱我就拉倒.wma");
        assert_eq!(tags.artist.as_deref(), Some("周杰伦"));
        assert_eq!(tags.title.as_deref(), Some("不爱我就拉倒"));
        assert_eq!(tags.track_no, None);
    }

    #[test]
    fn strips_leading_dash_garbage() {
        let tags = t("- 粤韵风华.flac");
        assert_eq!(tags.title.as_deref(), Some("粤韵风华"), "前导 '- ' 要剥掉");
        assert_eq!(tags.artist, None);
    }

    #[test]
    fn leading_dash_wrapped_artist() {
        let tags = t("-Jason嘉- - 思念成风飘向你.flac");
        assert_eq!(tags.artist.as_deref(), Some("Jason嘉"));
        assert_eq!(tags.title.as_deref(), Some("思念成风飘向你"));
    }

    #[test]
    fn no_reliable_separator_keeps_whole_title() {
        let tags = t("屋顶-周杰伦_温岚.wma");
        assert_eq!(tags.artist, None, "没有 ' - ' 就不该硬拆出歌手");
        assert_eq!(tags.title.as_deref(), Some("屋顶-周杰伦_温岚"));
    }

    #[test]
    fn subtitle_goes_to_comment() {
        let tags = t("我是如此相信-《天火》电影主题曲.wma");
        assert_eq!(tags.title.as_deref(), Some("我是如此相信"));
        assert_eq!(tags.comment.as_deref(), Some("《天火》电影主题曲"));
    }

    #[test]
    fn track_number_and_album_from_dirs() {
        let tags = t("Beyond/Beyond (15) - 黄家驹原作精选/01 - 旧日的足迹.flac");
        assert_eq!(tags.track_no, Some(1));
        assert_eq!(tags.title.as_deref(), Some("旧日的足迹"));
        assert_eq!(tags.album.as_deref(), Some("黄家驹原作精选"));
        assert_eq!(tags.artist.as_deref(), Some("Beyond"), "从目录名补歌手");
    }

    #[test]
    fn generic_collection_dir_is_not_an_album() {
        let tags = t("02.周杰伦 29张 wma 320kbps (转存即听)/周杰伦 - 其他单曲/Mojito.wma");
        assert_eq!(tags.title.as_deref(), Some("Mojito"));
        assert_eq!(tags.album, None, "「其他单曲」是合集目录，不能当专辑名");
        assert_eq!(tags.artist.as_deref(), Some("周杰伦"));
    }

    #[test]
    fn year_from_path() {
        let tags = t("Beatles/Abbey Road (1969)/01 - Come Together.flac");
        assert_eq!(tags.year, Some(1969));
        assert_eq!(tags.track_no, Some(1));
    }

    #[test]
    fn dot_track_prefix() {
        let tags = t("album/03. Song Name.flac");
        assert_eq!(tags.track_no, Some(3));
        assert_eq!(tags.title.as_deref(), Some("Song Name"));
    }

    #[test]
    fn disc_track_prefix_takes_track_number() {
        let tags = t("album/1-07 标题.flac");
        assert_eq!(tags.track_no, Some(7));
        assert_eq!(tags.title.as_deref(), Some("标题"));
    }

    #[test]
    fn disc_track_prefix_also_gives_disc_number() {
        // 父单 #1 故事 7：`1-07` 的 1 是盘号，不能丢。
        let tags = t("album/1-07 标题.flac");
        assert_eq!(tags.disc_no, Some(1), "盘号来自文件名前缀");
        assert_eq!(tags.track_no, Some(7));
    }

    #[test]
    fn disc_number_from_disc_dir() {
        // 分片目录给出碟号；专辑名仍取它的上一级。
        let tags = t("周杰伦/叶惠美/CD2/01 - 东风破.flac");
        assert_eq!(tags.disc_no, Some(2));
        assert_eq!(tags.album.as_deref(), Some("叶惠美"), "分片目录不是专辑名");
        assert_eq!(tags.track_no, Some(1));
        // 只有一级分片目录（没地方放 album）也要认碟号。
        let tags = t("CD1/01 - 标题.flac");
        assert_eq!(tags.disc_no, Some(1));
        let tags = t("专辑/第2碟/03. 标题.flac");
        assert_eq!(tags.disc_no, Some(2));
    }

    #[test]
    fn no_disc_hint_keeps_disc_number_none() {
        // 没有碟号线索就不写：日期形态、没有数字的分片目录名都不算。
        let tags = t("album/01 - 标题.flac");
        assert_eq!(tags.disc_no, None);
        let tags = t("2020-01-01 现场.flac");
        assert_eq!(tags.disc_no, None, "日期不是盘号");
        let tags = t("Disc/01 - 标题.flac");
        assert_eq!(tags.disc_no, None, "没有数字的分片目录名不算碟号");
        assert_eq!(tags.album.as_deref(), Some("Disc"));
    }

    #[test]
    fn numeric_artist_name_is_not_a_track_number() {
        // 真实案例：乐队名就叫「163 braces」
        let tags = t("163 braces - 小船.flac");
        assert_eq!(tags.track_no, None, "163 是乐队名的一部分，不是音轨号");
        assert_eq!(tags.artist.as_deref(), Some("163 braces"));
        assert_eq!(tags.title.as_deref(), Some("小船"));
    }

    #[test]
    fn id_like_filenames_are_not_inferred() {
        // 抓取残留：整串数字 + _video，推不出任何东西
        let inf = from_rel_path("1754827482118493005_video.mp3");
        assert!(inf.tags.title.is_none(), "ID 型文件名不该当标题");
        assert_eq!(inf.confidence, 0.0);
        assert!(inf.fields.is_empty());
    }

    #[test]
    fn feat_goes_to_comment() {
        // 真实库里的几种写法
        let a = t("S1NK_魏彤德莱 - 冰feat.魏彤德莱.mp3");
        assert_eq!(a.title.as_deref(), Some("冰"));
        assert_eq!(a.comment.as_deref(), Some("feat.魏彤德莱"));
        assert_eq!(a.artist.as_deref(), Some("S1NK_魏彤德莱"));

        let b = t("ChiliChill - 山遥路远 _Feat 乐正绫_.flac");
        assert_eq!(b.title.as_deref(), Some("山遥路远"));
        assert_eq!(b.comment.as_deref(), Some("Feat 乐正绫"));
    }

    #[test]
    fn hash_like_filenames_are_not_inferred() {
        let inf = from_rel_path("0a914ad0b8985d99e2b8a5a298b9c274.mp3");
        assert!(inf.tags.title.is_none(), "32 位十六进制哈希不是歌名");
        assert_eq!(inf.confidence, 0.0);
    }

    #[test]
    fn trailing_separators_are_trimmed() {
        let tags = t("Ariel _ie - 剪辑20250915_上午212_1_.mp3");
        assert_eq!(tags.title.as_deref(), Some("剪辑20250915_上午212_1"));
        assert!(!tags.title.unwrap().ends_with('_'));
    }

    #[test]
    fn hypotheses_cover_hyphen_and_dash_forms() {
        let h = hypotheses("一千个伤心的理由-张学友-刻骨铭心.mp3");
        assert!(
            h.iter()
                .any(|x| x.title == "一千个伤心的理由" && x.artist.as_deref() == Some("张学友"))
        );

        let h = hypotheses("moon tang - 恋人絮语.flac");
        assert!(
            h.iter()
                .any(|x| x.title == "恋人絮语" && x.artist.as_deref() == Some("moon tang"))
        );

        // 第一条永远是整串（最保守）
        assert_eq!(h[0].why, "整串");
        assert_eq!(h[0].title, "moon tang - 恋人絮语");
    }

    #[test]
    fn hypotheses_drop_cover_suffix() {
        let h = hypotheses("Zh - 最后祝福 翻自 黄宗泽.flac");
        assert!(
            h.iter().any(|x| x.title == "Zh - 最后祝福"),
            "去掉「翻自 …」应产生一条假设: {h:?}"
        );
    }

    #[test]
    fn hypotheses_never_empty_for_weird_input() {
        for s in ["", "/", "a.mp3", "-", "--.mp3"] {
            let _ = hypotheses(s);
        }
        assert_eq!(hypotheses("").len(), 0);
    }

    #[test]
    fn date_prefixed_dir_is_not_an_artist() {
        // 真实案例：`2007.08.13 - 不能说的秘密 原声带`
        let inf = from_rel_path("2007.08.13 - 不能说的秘密 原声带/Angel.wma");
        assert_eq!(inf.tags.artist, None, "2007.08.13 是日期，不是歌手");
        assert_eq!(inf.tags.album.as_deref(), Some("不能说的秘密 原声带"));
        assert_eq!(inf.tags.title.as_deref(), Some("Angel"));
    }

    #[test]
    fn inferred_tags_are_marked_with_inferred_from() {
        // 少这个标记，推断值会被当成真标签，「谁需要刮削」的查询就会漏掉它们
        let tags = t("Adele - Rolling in the Deep.flac");
        assert_eq!(
            tags.extras.get("InferredFrom").map(String::as_str),
            Some("filename")
        );
    }

    #[test]
    fn richer_paths_fill_more_fields() {
        let strong = from_rel_path("Beyond/Album/01 - Song.flac");
        let weak = from_rel_path("x.flac");
        assert!(
            strong.fields.len() >= 2,
            "有结构的路径应能填出多个字段: {:?}",
            strong.fields
        );
        assert_eq!(weak.fields, vec!["title"], "光秃秃的文件名只能填标题");
        assert!(weak.confidence >= 0.5, "只有文件名时标题仍可用");
        assert!(strong.confidence >= 0.6, "结构化信息应在可采纳区间");
    }

    #[test]
    fn never_panics_on_weird_input() {
        for s in [
            "",
            ".",
            "..",
            "/",
            "a/b/",
            "..hidden.mp3",
            "01",
            "01 ",
            " - ",
            "《》.flac",
        ] {
            let _ = from_rel_path(s);
        }
    }

    #[test]
    fn artist_hint_from_root_is_conservative() {
        // 真实库根目录
        assert_eq!(
            artist_hint_from_root("02.周杰伦 29张 wma 320kbps (转存即听)").as_deref(),
            Some("周杰伦")
        );
        assert_eq!(artist_hint_from_root("TFBOYS").as_deref(), Some("TFBOYS"));
        assert_eq!(
            artist_hint_from_root("凤凰传奇").as_deref(),
            Some("凤凰传奇")
        );
        assert_eq!(
            artist_hint_from_root("Z - 周杰伦（Jay Chou）"),
            None,
            "首词是单字母 Z，推错不如不推"
        );
        assert_eq!(
            artist_hint_from_root("【无损FLAC格式】美国Billboard专辑榜2024年年度TOP100专辑"),
            None
        );
        assert_eq!(
            artist_hint_from_root("久石让经典作品无损合集"),
            None,
            "含『无损』『合集』不认识"
        );
        assert_eq!(artist_hint_from_root(""), None);
        assert_eq!(artist_hint_from_root("01. 12"), None);
    }

    #[test]
    fn title_first_filename_flips_artist_list() {
        // 实测：库里 artist 变成了「怎么了」「我要夏天」（歌名被当成歌手）
        let t = from_rel_path("2014.12.26 - 哎呦，不错哦/05.怎么了 - 周杰伦 袁咏琳.wma");
        assert_eq!(t.tags.title.as_deref(), Some("怎么了"));
        assert_eq!(t.tags.artist.as_deref(), Some("周杰伦 袁咏琳"));
        let t2 = from_rel_path("x/07.我要夏天 - 周杰伦 杨瑞代.wma");
        assert_eq!(t2.tags.artist.as_deref(), Some("周杰伦 杨瑞代"));
        // 常规「艺术家 - 标题」不能被翻转
        let t3 = from_rel_path("叶惠美/01. 周杰伦 - 稻香.flac");
        assert_eq!(t3.tags.artist.as_deref(), Some("周杰伦"));
        assert_eq!(t3.tags.title.as_deref(), Some("稻香"));
        // 右边只有一个名字也不翻转
        let t4 = from_rel_path("x/02. 晴天 - 一个歌手.wma");
        assert_eq!(t4.tags.artist.as_deref(), Some("晴天"));
    }

    #[test]
    fn disc_dirs_are_skipped_for_album() {
        // 多碟专辑：专辑名是「演唱会 2CD」，不是「CD1」
        let t = from_rel_path("2016.05.10 - 魔天伦世界巡回演唱会 2CD/CD1/01. 明明就.wma");
        assert_eq!(t.tags.album.as_deref(), Some("魔天伦世界巡回演唱会 2CD"));
        // 没有分片目录时行为不变
        let t2 = from_rel_path("叶惠美/01. 以父之名.flac");
        assert_eq!(t2.tags.album.as_deref(), Some("叶惠美"));
        // 单曲目录仍按原样
        assert!(!is_disc_dir("叶惠美"));
        assert!(is_disc_dir("CD1"));
        assert!(is_disc_dir("Disc 2"));
        assert!(is_disc_dir("第1碟"));
        assert!(is_disc_dir("dvd10"));
        assert!(!is_disc_dir("CD"));
    }
}
