//! 专辑级全局对齐：匈牙利算法 + 时长硬约束（§7.1）。
//! 不做逐曲独立决策——整张专辑一起分配，避免「轨号整体错位」这类系统性错误。

use crate::score::{TrackMeta, Weights, score};

/// 时长差超过该值不参与配对（软约束：只是极差，不是硬归零）。
///
/// issue #6：旧的 10s 硬禁配把跨版次（差 11s）整张归零；
/// 评分函数已有分级软否决（超差接近 0），这里放宽到 20s 只挡明显不是同一录音的。
pub const MAX_DURATION_DIFF: u32 = 20;

const FORBIDDEN_COST: f64 = 1_000_000.0;
const PAD_COST: f64 = 100.0;

#[derive(Debug, Clone, PartialEq)]
pub struct AlignResult {
    /// 每个本地曲目 → 远端下标；None 表示本专辑没有对应曲目
    pub pairs: Vec<Option<usize>>,
    /// 已配对曲目的总分（用于和次优方案比较）
    pub total: f32,
}

pub fn align(local: &[TrackMeta], remote: &[TrackMeta], w: &Weights) -> AlignResult {
    let n = local.len();
    let m = remote.len();
    if n == 0 || m == 0 {
        return AlignResult {
            pairs: vec![None; n],
            total: 0.0,
        };
    }

    let size = n.max(m);
    let mut cost = vec![vec![PAD_COST; size]; size];

    for i in 0..n {
        for j in 0..m {
            let dur_ok = local[i].duration_sec == 0
                || remote[j].duration_sec == 0
                || local[i].duration_sec.abs_diff(remote[j].duration_sec) <= MAX_DURATION_DIFF;
            cost[i][j] = if dur_ok {
                // 保留 raw score 的尺度：Golden 门禁按此标定，切换归一化会改动阈值含义。
                // issue #6 的时长/碟号/年份字段处理已在 score() 内部生效。
                let s = score(&local[i], &remote[j], w).total;
                (1.0 - s as f64) * 100.0
            } else {
                FORBIDDEN_COST
            };
        }
    }

    let assign = hungarian(&cost);

    let mut pairs = vec![None; n];
    let mut total = 0.0f32;
    for (i, slot) in pairs.iter_mut().enumerate() {
        let j = assign[i];
        if j < m && cost[i][j] < FORBIDDEN_COST {
            *slot = Some(j);
            total += score(&local[i], &remote[j], w).total;
        }
    }

    AlignResult { pairs, total }
}

/// 经典 O(n²m) 匈牙利（最小代价），要求 rows <= cols；方阵直接可用。
fn hungarian(a: &[Vec<f64>]) -> Vec<usize> {
    let n = a.len();
    let m = a[0].len();
    let mut u = vec![0.0f64; n + 1];
    let mut v = vec![0.0f64; m + 1];
    let mut p = vec![0usize; m + 1];
    let mut way = vec![0usize; m + 1];

    for i in 1..=n {
        p[0] = i;
        let mut j0 = 0usize;
        let mut minv = vec![f64::INFINITY; m + 1];
        let mut used = vec![false; m + 1];

        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = f64::INFINITY;
            let mut j1 = 0usize;
            for j in 1..=m {
                if !used[j] {
                    let cur = a[i0 - 1][j - 1] - u[i0] - v[j];
                    if cur < minv[j] {
                        minv[j] = cur;
                        way[j] = j0;
                    }
                    if minv[j] < delta {
                        delta = minv[j];
                        j1 = j;
                    }
                }
            }
            for j in 0..=m {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }

        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }

    let mut ans = vec![usize::MAX; n];
    for j in 1..=m {
        if p[j] != 0 && p[j] - 1 < n {
            ans[p[j] - 1] = j - 1;
        }
    }
    ans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, no: u32, dur: u32) -> TrackMeta {
        TrackMeta {
            disc_no: None,
            title: Some(title.into()),
            artist: Some("周杰伦".into()),
            album: Some("叶惠美".into()),
            duration_sec: dur,
            track_no: Some(no),
            year: Some(2003),
            source_trust: 0.9,
        }
    }

    #[test]
    fn picks_by_duration_when_track_numbers_shifted() {
        // 本地轨号 1..3，远端整体错位为 2..4：应对上真实曲目而不是按轨号硬配
        let local = vec![
            track("以父之名", 1, 342),
            track("懦夫", 2, 231),
            track("晴天", 3, 269),
        ];
        let remote = vec![
            track("懦夫", 2, 231),
            track("晴天", 3, 269),
            track("以父之名", 4, 342),
        ];
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![Some(2), Some(0), Some(1)]);
        assert!(r.total > 2.4, "total={}", r.total);
    }

    #[test]
    fn missing_track_leaves_none() {
        let local = vec![track("晴天", 1, 269), track("东风破", 2, 320)];
        let remote = vec![track("晴天", 1, 269)];
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![Some(0), None]);
    }

    #[test]
    fn duration_hard_constraint_blocks() {
        let local = vec![track("晴天", 1, 269)];
        let remote = vec![track("晴天", 1, 400)]; // 差 131s
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![None]);
    }

    #[test]
    fn empty_sides_are_safe() {
        let r = align(&[], &[track("x", 1, 100)], &Weights::default());
        assert!(r.pairs.is_empty());
        let r2 = align(&[track("x", 1, 100)], &[], &Weights::default());
        assert_eq!(r2.pairs, vec![None]);
    }
}
