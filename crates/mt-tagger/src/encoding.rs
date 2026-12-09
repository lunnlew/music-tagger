//! 编码修复（§6.2 / T20）：
//!
//! 汉化场景最常见的伤：文件标签用 GBK/Shift_JIS/BIG5/CP1252 存储，被
//! 按 Latin-1 误解码后，每个汉字变成两个「拉丁怪字符」。修复思路：
//! 把当前字符串当 Latin-1 逐字节取回，再用候选编码逐一解码打分；
//! **歧义（Top1−Top2 < 阈值）绝不写**（误改率 0 的底线）。

use encoding_rs::{BIG5, GB18030, SHIFT_JIS, UTF_8, WINDOWS_1252};

/// 歧义判定阈值：Top1 与 Top2 分差小于它 → `Ambiguous`，永不写。
pub const AMBIGUITY_THRESHOLD: f32 = 15.0;

#[derive(Debug, Clone, PartialEq)]
pub enum EncDecision {
    /// 不需要修（本身干净，或命中保护规则）
    Ok,
    /// 建议修复为 `text`
    RepairTo(String),
    /// 有两种以上解释，且分差过小 → 人工复核，绝不写
    Ambiguous(Vec<EncCandidate>),
    /// 没法可靠解释（如真·拉丁文本），保持原样
    NotRepairable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EncCandidate {
    pub label: &'static str,
    pub text: String,
    pub score: f32,
}

/// 常用汉字（音乐元数据词汇 + 高频字）——「解出的是真中文」的概率信号。
/// 说明：v1 用小型词表（覆盖常见曲名/歌手/专辑用字），T43 换完整频率表。
const COMMON_HAN: &str = "的一是不了人我在有他这中大来上国个到说们为子和你地出道也时年得就那要下以生会自着去之过家学对可她里后小么心多天而能好都然没日于起还发成事只作当想看文无开手十用主行方又如前所本见经头面公同三已老从动两长知民样现分将外但身些与高意进把法此实回二理美点月明其种声全工闻最位任每活军间少四白目却乐音专歌曲风琴花雪晴叶惠父儒懦夫东破爱悬崖梯田刀周杰伦寓新房客彼岸百年孤寂光翼不留当时月亮分裂开荼蘼单行道九月温柔倔强真快乐突然想知道志春娇海海满知足彩虹照顾时光如烟唯事情现在做辈黄青花瓷千里秘密里七里香乱舞春秋困兽斗地盘搁浅借口外婆园游会将军止战殇蓝色风暴发如雪听妈妈话夜曲枫逆鳞珊瑚海黑色毛衣本草纲目退后心雨白色风车迷迭香菊花台夜第七张蒲公英甜甜牛仔很忙阳光乔克叔叔魔术先生烟花易冷雨整晚超人飞起笑天地无情人有情岁月偷偷偷走很多东西曾经沧海难为水除去巫山不是云";

fn char_type(c: char) -> (f32, f32, f32, f32, f32) {
    // (common_han, rare_han, kana, hangul, latin1)
    let han =
        matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}');
    let kana = matches!(c, '\u{3040}'..='\u{30FF}');
    let hangul = matches!(c, '\u{AC00}'..='\u{D7AF}');
    let latin1 = ('\u{0080}'..='\u{00FF}').contains(&c);
    if han {
        if COMMON_HAN.contains(c) {
            (1.0, 0.0, 0.0, 0.0, 0.0)
        } else {
            (0.0, 1.0, 0.0, 0.0, 0.0)
        }
    } else if kana {
        (0.0, 0.0, 1.0, 0.0, 0.0)
    } else if hangul {
        (0.0, 0.0, 0.0, 1.0, 0.0)
    } else if latin1 {
        (0.0, 0.0, 0.0, 0.0, 1.0)
    } else {
        (0.0, 0.0, 0.0, 0.0, 0.0)
    }
}

/// 文本质量分（越高越像「正确解出的中文/日文/韩文」）。
pub fn text_score(text: &str) -> f32 {
    let total = text.chars().count().max(1) as f32;
    let mut common = 0.0;
    let mut rare = 0.0;
    let mut kana = 0.0;
    let mut hangul = 0.0;
    let mut latin = 0.0;
    let mut ctrl = 0.0;

    for c in text.chars() {
        if c == '\u{FFFD}' {
            return -1000.0;
        }
        let (a, b, k, h, l) = char_type(c);
        common += a;
        rare += b;
        kana += k;
        hangul += h;
        latin += l;
        if c.is_control() {
            ctrl += 1.0;
        }
    }

    common / total * 75.0 + rare / total * 15.0 + kana / total * 45.0 + hangul / total * 10.0
        - latin / total * 40.0
        - ctrl / total * 80.0
}

/// 把字符串按 Latin-1 还原成字节（字符 >U+00FF 跳过，视为已不可逆）。
fn as_latin1_bytes(s: &str) -> Vec<u8> {
    s.chars()
        .filter(|c| !c.is_ascii())
        .map(|c| if (c as u32) <= 0xFF { c as u8 } else { 0xFF })
        .collect()
}

/// 用候选编码逐一解码打分。
pub fn decode_candidates(latin1: &[u8]) -> Vec<EncCandidate> {
    let mut out = Vec::new();
    for (label, enc) in [
        ("GB18030", GB18030),
        ("BIG5", BIG5),
        ("SHIFT_JIS", SHIFT_JIS),
        ("WINDOWS_1252", WINDOWS_1252),
        ("UTF-8", UTF_8),
    ] {
        let (text, had_errors) = enc.decode_without_bom_handling(latin1);
        if had_errors {
            continue; // 解不出来的一律出局
        }
        out.push(EncCandidate {
            label,
            text: text.as_ref().to_string(),
            score: text_score(&text),
        });
    }
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// 判定。
pub fn decide(cands: &[EncCandidate]) -> EncDecision {
    match cands.first() {
        None => EncDecision::NotRepairable,
        Some(top) => {
            if top.score <= 0.0 {
                return EncDecision::NotRepairable;
            }
            let second = cands.get(1);
            if let Some(sec) = second
                && top.score - sec.score < AMBIGUITY_THRESHOLD
            {
                return EncDecision::Ambiguous(cands.to_vec());
            }
            EncDecision::RepairTo(top.text.clone())
        }
    }
}

/// 判定 + 证据：最高分候选的编码名、分数、与第二名的分差。
///
/// `detect_and_fix` 只关心「改成什么」，把「凭什么」丢掉了；编码体检页要回答
/// 用户「这条修复基于哪种编码、分数多高」，所以证据得单独带出来（#906）。
pub struct EncVerdict {
    pub decision: EncDecision,
    /// 判定所依据的候选编码名（`GB18030` / `BIG5` / …）；干净或不可修时为空。
    pub encoding: Option<&'static str>,
    /// 最高分候选的质量分；与 `encoding` 同生共死。
    pub score: Option<f32>,
    /// 第一名与第二名的分差；只有一个候选、或判定不看证据时为空。
    pub margin: Option<f32>,
}

fn no_evidence() -> EncVerdict {
    EncVerdict {
        decision: EncDecision::Ok,
        encoding: None,
        score: None,
        margin: None,
    }
}

/// 对外入口：检测 → 决策（含证据）。
pub fn detect_with_evidence(s: &str) -> EncVerdict {
    // 干净文本（无 Latin-1 高分辨字符、无替换符）直接放行
    if s.is_empty() || s.is_ascii() {
        return no_evidence();
    }
    let bytes = as_latin1_bytes(s);
    if bytes.is_empty() {
        return no_evidence();
    }
    // 中文原本就被正确存储时（如"晴天"），Latin-1 字节化会丢失信息
    // （CJK 字符 > U+00FF 被压成 0xFF）。此时字节流全部是 0xFF，无修复价值。
    if bytes.iter().all(|b| *b == 0xFF) {
        return no_evidence();
    }

    let cands = decode_candidates(&bytes);
    let decided = match decide(&cands) {
        // 修出结果但仍以 Latin-1 为主 → 网络浮动，宁可不动
        EncDecision::RepairTo(t) if t.is_ascii() => EncDecision::Ok,
        other => other,
    };
    let keep = matches!(
        decided,
        EncDecision::RepairTo(_) | EncDecision::Ambiguous(_)
    );
    let top = if keep { cands.first() } else { None };
    let margin = match (top, cands.get(1)) {
        (Some(t), Some(second)) => Some(t.score - second.score),
        _ => None,
    };
    EncVerdict {
        decision: decided,
        encoding: top.map(|c| c.label),
        score: top.map(|c| c.score),
        margin,
    }
}

/// 对外入口：检测 → 决策。
pub fn detect_and_fix(s: &str) -> EncDecision {
    detect_with_evidence(s).decision
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gbk_bytes(s: &str) -> Vec<u8> {
        let (b, _, had) = GB18030.encode(s);
        assert!(!had, "夹具必须是可编码的：{s}");
        b.into_owned()
    }

    fn shiftjis_bytes(s: &str) -> Vec<u8> {
        let (b, _, had) = SHIFT_JIS.encode(s);
        assert!(!had, "夹具必须是可编码的：{s}");
        b.into_owned()
    }

    fn mojibake(bytes: &[u8]) -> String {
        // 真实场景：字节被当成 Latin-1 读
        bytes.iter().map(|b| char::from(*b)).collect::<String>()
    }

    #[test]
    fn repairs_gbk_mojibake() {
        let m = mojibake(&gbk_bytes("晴天"));
        assert_eq!(m, "ÇçÌì");
        match detect_and_fix(&m) {
            EncDecision::RepairTo(t) => assert_eq!(t, "晴天"),
            other => panic!("期望修复，实际 {other:?}"),
        }
    }

    #[test]
    fn repairs_shiftjis_mojibake() {
        let m = mojibake(&shiftjis_bytes("こんにちは"));
        match detect_and_fix(&m) {
            EncDecision::RepairTo(t) => assert_eq!(t, "こんにちは"),
            other => panic!("期望修复，实际 {other:?}"),
        }
    }

    /// #906：判定要带上证据（哪种编码赢的、分数多少、领先多少），
    /// 编码体检页才解释得了「为什么建议改成这样」。
    #[test]
    fn evidence_names_the_winning_encoding() {
        let gbk = detect_with_evidence(&mojibake(&gbk_bytes("晴天")));
        assert_eq!(gbk.encoding, Some("GB18030"), "GBK 字节应判给 GB18030");
        assert!(matches!(gbk.decision, EncDecision::RepairTo(ref t) if t == "晴天"));
        assert!(gbk.score.unwrap_or(0.0) > 0.0, "赢家必须有正分");
        assert!(
            gbk.margin.unwrap_or(0.0) >= AMBIGUITY_THRESHOLD,
            "判定为可修就必须有超过歧义阈值的分差"
        );

        let sjis = detect_with_evidence(&mojibake(&shiftjis_bytes("こんにちは")));
        assert_eq!(sjis.encoding, Some("SHIFT_JIS"), "Shift-JIS 字节应判给它");
        assert!(sjis.score.unwrap_or(0.0) > 0.0);

        // 干净文本没有「证据」可言：不许编一个编码名出来
        let clean = detect_with_evidence("晴天");
        assert_eq!(clean.decision, EncDecision::Ok);
        assert_eq!(clean.encoding, None);
        assert_eq!(clean.score, None);
        assert_eq!(clean.margin, None);
    }

    #[test]
    fn keeps_clean_chinese_untouched() {
        assert_eq!(detect_and_fix("晴天"), EncDecision::Ok);
        assert_eq!(detect_and_fix("Hello World"), EncDecision::Ok);
    }

    #[test]
    fn protects_western_text() {
        // Céline Dion：合法 CP1252/UTF-8 文本，不是 mojibake，不许乱改
        let m = "Céline Dion";
        match detect_and_fix(m) {
            EncDecision::Ok | EncDecision::NotRepairable => {}
            other => panic!("西文被误改: {other:?}"),
        }
    }

    #[test]
    fn garbage_never_repairs() {
        // 纯控制/不可打印串 → 不可修复
        let m = "\u{00E9}\u{00E9}\u{00E9}";
        assert!(matches!(
            detect_and_fix(m),
            EncDecision::Ok | EncDecision::NotRepairable
        ));
    }

    #[test]
    fn ambiguous_case_is_flagged() {
        // 构造一个两种解释都「说得通」的短字节串，验证歧义路径
        // 0xA4 0xB5 0xA9 0x40 等是 BIG5/GB 都有定义的低歧义区，这里直接
        // 断言 decide 的阈值逻辑：两个接近的候选 → Ambiguous
        let cands = vec![
            EncCandidate {
                label: "a",
                text: "测试甲".into(),
                score: 40.0,
            },
            EncCandidate {
                label: "b",
                text: "测试乙".into(),
                score: 38.0,
            },
        ];
        assert!(matches!(decide(&cands), EncDecision::Ambiguous(_)));
        let far = vec![
            EncCandidate {
                label: "a",
                text: "测试甲".into(),
                score: 60.0,
            },
            EncCandidate {
                label: "b",
                text: "测试乙".into(),
                score: 30.0,
            },
        ];
        assert!(matches!(decide(&far), EncDecision::RepairTo(_)));
    }

    #[test]
    fn score_favors_cjk_when_preferred() {
        let a = text_score("晴天");
        let b = text_score("ï¿½ï¿½");
        assert!(a > b);
    }
}
